//! Worker wire types, shared with the control plane through `ledger-core`.

pub use ledger_core::{
    WorkerDiffRequest as DiffRequest, WorkerDiffResponse as DiffResponse,
    WorkerEnvelope as Envelope, WorkerError as DiffError, WorkerPreviewRequest as PreviewRequest,
    WorkerQueryInput as QueryInput, WorkerQueryRequest as QueryRequest,
    WorkerQueryResponse as QueryResponse, WorkerRequest as Request,
};
