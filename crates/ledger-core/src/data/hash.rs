//! `logicalHash` construction (ADR-011, ADR-013 decision five).
//!
//! The hash is a versioned header followed by the canonical row stream. It is
//! computed while rows are written, so the worker never needs the full result
//! in memory.

use sha2::{Digest, Sha256};

use super::codec::{
    canonical_schema_bytes, frame_diff_row, frame_row, put_bytes, sha256_hex, EncodingError,
    ENCODING_VERSION,
};
use super::types::{
    ChangeType, ColumnSchema, DiffCounts, LogicalType, ScalarValue, SchemaDelta, SchemaDeltaEntry,
};

fn put_u32(out: &mut Vec<u8>, value: u32) {
    out.extend_from_slice(&value.to_be_bytes());
}

fn put_string(out: &mut Vec<u8>, value: &str) {
    put_bytes(out, value.as_bytes());
}

fn put_schema_hash(out: &mut Vec<u8>, hash: &str) -> Result<(), EncodingError> {
    let valid = hash.len() == 64
        && hash
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte));
    if !valid {
        return Err(EncodingError::InvalidSchemaHash);
    }
    put_string(out, hash);
    Ok(())
}

fn encode_type(out: &mut Vec<u8>, logical_type: &LogicalType) {
    out.push(logical_type.tag());
    if let LogicalType::Decimal { precision, scale } = logical_type {
        put_u32(out, *precision);
        out.extend_from_slice(&scale.to_be_bytes());
    }
}

fn encode_delta_entries(out: &mut Vec<u8>, entries: &[SchemaDeltaEntry]) {
    put_u32(out, entries.len() as u32);
    for entry in entries {
        put_string(out, &entry.name);
        encode_type(out, &entry.logical_type);
    }
}

/// Header fields of a diff hash, in the fixed order of ADR-013 decision five.
#[derive(Debug, Clone)]
pub struct DiffHashHeader<'a> {
    /// Already normalized: sorted by UTF-8 bytes, duplicates rejected.
    pub key_columns: &'a [String],
    pub left_schema_hash: &'a str,
    pub right_schema_hash: &'a str,
    pub union_schema: &'a [ColumnSchema],
    pub schema_delta: &'a SchemaDelta,
    pub counts: DiffCounts,
}

impl DiffHashHeader<'_> {
    fn validate(&self) -> Result<(), EncodingError> {
        for pair in self.key_columns.windows(2) {
            if pair[0].as_bytes() >= pair[1].as_bytes() {
                return Err(EncodingError::DuplicateKeyColumn(pair[0].clone()));
            }
        }
        Ok(())
    }

    /// Encodes the header exactly as it enters the hash.
    pub fn encode(&self) -> Result<Vec<u8>, EncodingError> {
        self.validate()?;
        let mut out = Vec::new();
        put_u32(&mut out, ENCODING_VERSION);

        put_u32(&mut out, self.key_columns.len() as u32);
        for key in self.key_columns {
            put_string(&mut out, key);
        }

        put_schema_hash(&mut out, self.left_schema_hash)?;
        put_schema_hash(&mut out, self.right_schema_hash)?;

        let union = canonical_schema_bytes(self.union_schema)?;
        put_bytes(&mut out, &union);

        encode_delta_entries(&mut out, &self.schema_delta.left_only);
        encode_delta_entries(&mut out, &self.schema_delta.right_only);

        for count in [
            self.counts.added,
            self.counts.removed,
            self.counts.changed,
            self.counts.unchanged,
        ] {
            out.extend_from_slice(&count.to_be_bytes());
        }
        Ok(out)
    }
}

/// Streaming diff hash. Rows must be pushed in the canonical order defined by
/// ADR-013 decision five.
pub struct DiffHasher {
    hasher: Sha256,
}

impl DiffHasher {
    pub fn new(header: &DiffHashHeader<'_>) -> Result<Self, EncodingError> {
        let mut hasher = Sha256::new();
        hasher.update(header.encode()?);
        Ok(Self { hasher })
    }

    pub fn push_row(
        &mut self,
        change: ChangeType,
        columns: &[LogicalType],
        values: &[Option<&ScalarValue>],
    ) -> Result<(), EncodingError> {
        self.hasher.update(frame_diff_row(change, columns, values)?);
        Ok(())
    }

    pub fn finish(self) -> String {
        format!("{:x}", self.hasher.finalize())
    }
}

/// Hash of one extraction batch: versioned header (schema hash and row count)
/// followed by rows in the order fixed by ADR-011.
pub struct DatasetHasher {
    hasher: Sha256,
}

impl DatasetHasher {
    pub fn new(schema_hash: &str, row_count: u64) -> Result<Self, EncodingError> {
        let mut header = Vec::new();
        put_u32(&mut header, ENCODING_VERSION);
        put_schema_hash(&mut header, schema_hash)?;
        header.extend_from_slice(&row_count.to_be_bytes());
        let mut hasher = Sha256::new();
        hasher.update(header);
        Ok(Self { hasher })
    }

    pub fn push_row(
        &mut self,
        columns: &[LogicalType],
        values: &[Option<&ScalarValue>],
    ) -> Result<(), EncodingError> {
        self.hasher.update(frame_row(&super::codec::encode_row(columns, values)?));
        Ok(())
    }

    pub fn finish(self) -> String {
        format!("{:x}", self.hasher.finalize())
    }
}

/// Convenience wrapper used by tests and small inputs.
pub fn hash_rows(
    schema_hash: &str,
    columns: &[LogicalType],
    rows: &[Vec<Option<ScalarValue>>],
) -> Result<String, EncodingError> {
    let mut hasher = DatasetHasher::new(schema_hash, rows.len() as u64)?;
    for row in rows {
        let values: Vec<Option<&ScalarValue>> = row.iter().map(|value| value.as_ref()).collect();
        hasher.push_row(columns, &values)?;
    }
    Ok(hasher.finish())
}

/// SHA-256 helper re-exported for callers that hash result files.
pub fn hex_digest(bytes: &[u8]) -> String {
    sha256_hex(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data::{
        canonical_schema_bytes, normalize_key_columns, schema_delta, schema_hash, union_schema,
    };

    fn column(name: &str, logical_type: LogicalType) -> ColumnSchema {
        ColumnSchema {
            name: name.to_string(),
            logical_type,
            nullable: false,
        }
    }

    fn sample_inputs() -> (
        Vec<ColumnSchema>,
        Vec<ColumnSchema>,
        Vec<ColumnSchema>,
        Vec<String>,
        SchemaDelta,
        DiffCounts,
        String,
        String,
    ) {
        let left = vec![
            column("id", LogicalType::Int64),
            column("name", LogicalType::String),
        ];
        let right = vec![
            column("id", LogicalType::Int64),
            column("name", LogicalType::String),
            column("flag", LogicalType::Boolean),
        ];
        let union = union_schema(&left, &right).expect("union");
        let keys = normalize_key_columns(&[String::from("id")]).expect("keys");
        let delta = schema_delta(&left, &right).expect("delta");
        let counts = DiffCounts {
            added: 1,
            removed: 0,
            changed: 1,
            unchanged: 2,
        };
        let left_hash = schema_hash(&left).expect("hash");
        let right_hash = schema_hash(&right).expect("hash");
        (left, right, union, keys, delta, counts, left_hash, right_hash)
    }

    #[test]
    fn diff_header_encoding_is_stable() {
        let (_left, _right, union, keys, delta, counts, left_hash, right_hash) = sample_inputs();
        let header = DiffHashHeader {
            key_columns: &keys,
            left_schema_hash: &left_hash,
            right_schema_hash: &right_hash,
            union_schema: &union,
            schema_delta: &delta,
            counts,
        };
        let first = header.encode().expect("header");
        let second = header.encode().expect("header");
        assert_eq!(first, second);
        assert_eq!(&first[..4], &ENCODING_VERSION.to_be_bytes());

        let union_bytes = canonical_schema_bytes(&union).expect("union bytes");
        assert!(first
            .windows(union_bytes.len())
            .any(|window| window == union_bytes.as_slice()));
    }

    #[test]
    fn diff_hash_is_independent_of_row_insertion_order_when_sorted() {
        let (_left, _right, union, keys, delta, counts, left_hash, right_hash) = sample_inputs();
        let header = DiffHashHeader {
            key_columns: &keys,
            left_schema_hash: &left_hash,
            right_schema_hash: &right_hash,
            union_schema: &union,
            schema_delta: &delta,
            counts,
        };
        let types: Vec<LogicalType> = union.iter().map(|c| c.logical_type.clone()).collect();

        let mut first = DiffHasher::new(&header).expect("hasher");
        let id_one = ScalarValue::Int64(1);
        let name_one = ScalarValue::String(String::from("a"));
        let flag_none: Option<ScalarValue> = None;
        first
            .push_row(
                ChangeType::Added,
                &types,
                &[flag_none.as_ref(), Some(&id_one), Some(&name_one)],
            )
            .expect("row");
        let first_hash = first.finish();

        let mut second = DiffHasher::new(&header).expect("hasher");
        second
            .push_row(
                ChangeType::Added,
                &types,
                &[None, Some(&id_one), Some(&name_one)],
            )
            .expect("row");
        assert_eq!(first_hash, second.finish());
    }

    #[test]
    fn dataset_hash_changes_with_row_count_and_values() {
        let schema = vec![column("id", LogicalType::Int64)];
        let hash = schema_hash(&schema).expect("hash");
        let types = vec![LogicalType::Int64];
        let row = vec![vec![Some(ScalarValue::Int64(1))]];

        let one = hash_rows(&hash, &types, &row).expect("hash");
        let repeated = hash_rows(&hash, &types, &row).expect("hash");
        assert_eq!(one, repeated);

        let two = hash_rows(
            &hash,
            &types,
            &[row[0].clone(), row[0].clone()],
        )
        .expect("hash");
        assert_ne!(one, two);

        let different = hash_rows(
            &hash,
            &types,
            &[vec![Some(ScalarValue::Int64(2))]],
        )
        .expect("hash");
        assert_ne!(one, different);
    }

    #[test]
    fn header_rejects_unnormalized_key_columns() {
        let (_left, _right, union, _keys, delta, counts, left_hash, right_hash) = sample_inputs();
        let keys = vec![String::from("b"), String::from("a")];
        let header = DiffHashHeader {
            key_columns: &keys,
            left_schema_hash: &left_hash,
            right_schema_hash: &right_hash,
            union_schema: &union,
            schema_delta: &delta,
            counts,
        };
        assert!(header.encode().is_err());
    }

    #[test]
    fn golden_diff_hash() {
        let (_left, _right, union, keys, delta, counts, left_hash, right_hash) = sample_inputs();
        let header = DiffHashHeader {
            key_columns: &keys,
            left_schema_hash: &left_hash,
            right_schema_hash: &right_hash,
            union_schema: &union,
            schema_delta: &delta,
            counts,
        };
        let types: Vec<LogicalType> = union.iter().map(|c| c.logical_type.clone()).collect();
        let mut hasher = DiffHasher::new(&header).expect("hasher");
        let id = ScalarValue::Int64(1);
        let name = ScalarValue::String(String::from("alpha"));
        let flag = ScalarValue::Boolean(true);
        hasher
            .push_row(
                ChangeType::Added,
                &types,
                &[Some(&flag), Some(&id), Some(&name)],
            )
            .expect("row");
        hasher
            .push_row(ChangeType::Removed, &types, &[None, Some(&id), Some(&name)])
            .expect("row");
        assert_eq!(
            hasher.finish(),
            "7a2e24f7a9d9098018285c5e603759d3ada227f54084559c19549731469d9462"
        );
    }

    #[test]
    fn golden_dataset_hash() {
        let schema = vec![column("id", LogicalType::Int64)];
        let hash = schema_hash(&schema).expect("hash");
        let types = vec![LogicalType::Int64];
        let rows = vec![
            vec![Some(ScalarValue::Int64(1))],
            vec![Some(ScalarValue::Int64(2))],
        ];
        assert_eq!(
            hash_rows(&hash, &types, &rows).expect("hash"),
            "bc6847188adc9e3ab11e798f26c3710349f76a046b5fa2fcc7c7f1c4d4a644b5"
        );
    }
}
