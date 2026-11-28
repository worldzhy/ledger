//! Local table reading and profiling (ADR-018 decision four).
//!
//! One reader covers every supported format — CSV, TSV, XLSX, XLS, JSON,
//! JSON Lines and Parquet — and produces the canonical
//! `(Vec<ColumnSchema>, Vec<Row>)` shape. The format set is closed, so the
//! dispatch is an exhaustive match over the extension with explicit policy
//! parameters, not a trait or a registry.
//!
//! `ledger-parquet-io` keeps canonical Parquet writing, reading and hashing; this
//! crate delegates the Parquet arm to it.

mod profile;
mod reader;
mod scalar;

pub use ledger_parquet_io::Row;
pub use profile::{
    is_cn_mobile, is_date, is_email, profile, ColumnProfile, ProfileOptions, TableProfile,
};
pub use reader::{
    read, read_preview, read_strict, BadRowPolicy, Error, HeaderMode, ReadOptions, TableData,
};
pub use scalar::cell_text;
