//! Conversion between DuckDB/Arrow representations and the canonical row model.

use duckdb::arrow::array::{
    Array, ArrayRef, BinaryArray, BooleanArray, Date32Array, Decimal128Array, Float32Array,
    Float64Array, Int16Array, Int32Array, Int64Array, Int8Array, StringArray,
    TimestampMicrosecondArray, UInt16Array, UInt32Array, UInt8Array,
};
use duckdb::arrow::datatypes::DataType;
use duckdb::arrow::record_batch::RecordBatch;
use duckdb::ffi;
use ledger_error_codes::ErrorCode;
use ledger_parquet_io::Row;
use ledger_tabular_protocol::WorkerError;
use ledger_types::{ColumnSchema, LogicalType, ScalarValue};

use crate::failure;

pub(crate) fn canonical_type(
    logical: ffi::duckdb_logical_type,
    index: ffi::idx_t,
) -> Result<LogicalType, WorkerError> {
    // SAFETY: `logical` is a live handle returned by DuckDB and is destroyed by
    // the caller after this read-only inspection.
    let id = unsafe { ffi::duckdb_get_type_id(logical) };
    let unsupported = || {
        failure(
            ErrorCode::UnsupportedType,
            format!(
                "query result column {} has an unsupported DuckDB type",
                index + 1
            ),
        )
    };
    Ok(match id {
        ffi::DUCKDB_TYPE_DUCKDB_TYPE_BOOLEAN => LogicalType::Boolean,
        ffi::DUCKDB_TYPE_DUCKDB_TYPE_TINYINT
        | ffi::DUCKDB_TYPE_DUCKDB_TYPE_SMALLINT
        | ffi::DUCKDB_TYPE_DUCKDB_TYPE_INTEGER
        | ffi::DUCKDB_TYPE_DUCKDB_TYPE_BIGINT
        | ffi::DUCKDB_TYPE_DUCKDB_TYPE_UTINYINT
        | ffi::DUCKDB_TYPE_DUCKDB_TYPE_USMALLINT
        | ffi::DUCKDB_TYPE_DUCKDB_TYPE_UINTEGER => LogicalType::Int64,
        ffi::DUCKDB_TYPE_DUCKDB_TYPE_FLOAT | ffi::DUCKDB_TYPE_DUCKDB_TYPE_DOUBLE => {
            LogicalType::Double
        }
        // DuckDB exposes HUGEINT through Arrow as Decimal128(38, 0).
        ffi::DUCKDB_TYPE_DUCKDB_TYPE_HUGEINT => LogicalType::Decimal {
            precision: 38,
            scale: 0,
        },
        ffi::DUCKDB_TYPE_DUCKDB_TYPE_DECIMAL => {
            // SAFETY: the type id was just checked, so decimal metadata is valid.
            let precision = unsafe { ffi::duckdb_decimal_width(logical) } as u32;
            let scale = unsafe { ffi::duckdb_decimal_scale(logical) } as i32;
            if precision == 0 || precision > 38 || scale < 0 || scale > precision as i32 {
                return Err(failure(
                    ErrorCode::TypeOutOfRange,
                    format!(
                        "query result column {} has an invalid decimal type",
                        index + 1
                    ),
                ));
            }
            LogicalType::Decimal { precision, scale }
        }
        ffi::DUCKDB_TYPE_DUCKDB_TYPE_VARCHAR => LogicalType::String,
        ffi::DUCKDB_TYPE_DUCKDB_TYPE_BLOB => LogicalType::Binary,
        ffi::DUCKDB_TYPE_DUCKDB_TYPE_DATE => LogicalType::Date,
        ffi::DUCKDB_TYPE_DUCKDB_TYPE_TIMESTAMP => LogicalType::TimestampWithoutTimezone,
        ffi::DUCKDB_TYPE_DUCKDB_TYPE_TIMESTAMP_TZ => LogicalType::TimestampWithTimezone,
        _ => return Err(unsupported()),
    })
}

pub(crate) fn convert_batch(
    batch: &RecordBatch,
    columns: &[ColumnSchema],
) -> Result<Vec<Row>, WorkerError> {
    if batch.num_columns() != columns.len() {
        return Err(failure(
            ErrorCode::SchemaMismatch,
            "DuckDB batch does not match the result schema",
        ));
    }
    let converted = batch
        .columns()
        .iter()
        .zip(columns)
        .map(|(array, column)| convert_column(array, column, batch.num_rows()))
        .collect::<Result<Vec<_>, _>>()?;
    let mut rows = (0..batch.num_rows())
        .map(|_| Vec::with_capacity(columns.len()))
        .collect::<Vec<Row>>();
    for column in converted {
        for (row, value) in rows.iter_mut().zip(column) {
            row.push(value);
        }
    }
    Ok(rows)
}

fn convert_column(
    array: &ArrayRef,
    column: &ColumnSchema,
    rows: usize,
) -> Result<Vec<Option<ScalarValue>>, WorkerError> {
    macro_rules! values {
        ($array_type:ty, $convert:expr) => {{
            let typed = array
                .as_any()
                .downcast_ref::<$array_type>()
                .ok_or_else(|| {
                    failure(
                        ErrorCode::UnsupportedType,
                        format!("unexpected Arrow representation for `{}`", column.name),
                    )
                })?;
            (0..rows)
                .map(|row| {
                    if typed.is_null(row) {
                        Ok(None)
                    } else {
                        Ok(Some($convert(typed.value(row))))
                    }
                })
                .collect::<Result<Vec<_>, WorkerError>>()
        }};
    }

    match &column.logical_type {
        LogicalType::Boolean => values!(BooleanArray, ScalarValue::Boolean),
        LogicalType::Int64 => match array.data_type() {
            DataType::Int8 => values!(Int8Array, |value| ScalarValue::Int64(i64::from(value))),
            DataType::Int16 => values!(Int16Array, |value| ScalarValue::Int64(i64::from(value))),
            DataType::Int32 => values!(Int32Array, |value| ScalarValue::Int64(i64::from(value))),
            DataType::Int64 => values!(Int64Array, ScalarValue::Int64),
            DataType::UInt8 => values!(UInt8Array, |value| ScalarValue::Int64(i64::from(value))),
            DataType::UInt16 => {
                values!(UInt16Array, |value| ScalarValue::Int64(i64::from(value)))
            }
            DataType::UInt32 => {
                values!(UInt32Array, |value| ScalarValue::Int64(i64::from(value)))
            }
            _ => Err(unexpected_array(column)),
        },
        LogicalType::Double => match array.data_type() {
            DataType::Float32 => {
                values!(Float32Array, |value| ScalarValue::Double(f64::from(value)))
            }
            DataType::Float64 => values!(Float64Array, ScalarValue::Double),
            _ => Err(unexpected_array(column)),
        },
        LogicalType::Decimal { scale, .. } => values!(Decimal128Array, |value| {
            ScalarValue::Decimal {
                unscaled: value,
                scale: *scale,
            }
        }),
        LogicalType::String => {
            let typed = array
                .as_any()
                .downcast_ref::<StringArray>()
                .ok_or_else(|| unexpected_array(column))?;
            Ok((0..rows)
                .map(|row| {
                    if typed.is_null(row) {
                        None
                    } else {
                        Some(ScalarValue::String(typed.value(row).to_string()))
                    }
                })
                .collect())
        }
        LogicalType::Binary => {
            let typed = array
                .as_any()
                .downcast_ref::<BinaryArray>()
                .ok_or_else(|| unexpected_array(column))?;
            Ok((0..rows)
                .map(|row| {
                    if typed.is_null(row) {
                        None
                    } else {
                        Some(ScalarValue::Binary(typed.value(row).to_vec()))
                    }
                })
                .collect())
        }
        LogicalType::Date => values!(Date32Array, ScalarValue::Date),
        LogicalType::TimestampWithTimezone => {
            values!(
                TimestampMicrosecondArray,
                ScalarValue::TimestampWithTimezone
            )
        }
        LogicalType::TimestampWithoutTimezone => {
            values!(
                TimestampMicrosecondArray,
                ScalarValue::TimestampWithoutTimezone
            )
        }
    }
}

fn unexpected_array(column: &ColumnSchema) -> WorkerError {
    failure(
        ErrorCode::UnsupportedType,
        format!("unexpected Arrow representation for `{}`", column.name),
    )
}
