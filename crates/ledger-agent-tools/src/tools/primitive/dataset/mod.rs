//! Dataset-domain primitives: tools that operate on locally materialized
//! datasets (transform, diff).

pub(crate) use super::shared::*;

mod transform;

pub use transform::DatasetTransformTool;
