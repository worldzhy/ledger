//! Dataset domain: logical types, canonical encoding and diff records
//! (ADR-011, ADR-013, ADR-014, ADR-015).

pub mod codec;
pub mod hash;
pub mod types;
pub mod worker;

pub use codec::*;
pub use hash::*;
pub use types::*;
pub use worker::*;
