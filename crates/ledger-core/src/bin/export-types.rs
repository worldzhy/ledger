//! Writes the generated TypeScript bindings and JSON Schema files.
//!
//! Run from the repository root:
//!
//! ```text
//! cargo run -p ledger-core --bin export-types
//! ```

use std::fs;
use std::path::{Path, PathBuf};

use ledger_core::*;
use ts_rs::TS;

const TYPES: &[&str] = &[
    "AgentEvent",
    "AgentEventKind",
    "AnalysisAttempt",
    "AnalysisFlowRef",
    "AnalysisInput",
    "AnalysisRecord",
    "AnalysisStatus",
    "AppSnapshot",
    "ApprovalAction",
    "ApprovalDecision",
    "ApprovalRequest",
    "Artifact",
    "ArtifactChange",
    "ArtifactPreview",
    "AuthorizationSource",
    "BatchFile",
    "Catalog",
    "ChangeType",
    "ChatMessage",
    "ChatRole",
    "CheckRuleResult",
    "CheckStatus",
    "ColumnInfo",
    "ColumnSchema",
    "Connection",
    "ConnectionGrant",
    "ConnectionKind",
    "ConnectionProfile",
    "ContextFileDetail",
    "DocumentSummary",
    "ContextPolicy",
    "ConversationSession",
    "ConversationSummary",
    "ContextRecord",
    "DbDriver",
    "DependencyInfo",
    "DependencyKind",
    "DiffAttempt",
    "DiffCounts",
    "DiffRecord",
    "DiffStatus",
    "EngineCandidate",
    "EngineKind",
    "ExtractionBatchSummary",
    "ExtractionStatus",
    "Initiator",
    "LogicalType",
    "ModelEndpoint",
    "ModelEndpointView",
    "ModelSettings",
    "ModelToolCall",
    "MountSpec",
    "NetworkPolicy",
    "OutputStream",
    "PolicyAction",
    "PolicyGrant",
    "PreviewKind",
    "ProjectPolicy",
    "PromptCapabilities",
    "PromptCapability",
    "PromptCapabilityInput",
    "PromptCapabilityKind",
    "PromptCapabilitySource",
    "QueryAttempt",
    "QueryInput",
    "QueryRecord",
    "QueryStatus",
    "RecordKind",
    "RecordRef",
    "RepeatableTask",
    "Resource",
    "ResourceKind",
    "ResourceLimits",
    "ReviewCounts",
    "ReviewEntry",
    "ReviewStatus",
    "RunObservation",
    "RunRecord",
    "RunRequest",
    "SamplePolicy",
    "SchemaDelta",
    "SchemaDeltaEntry",
    "SelfCheckReport",
    "SelfCheckStep",
    "SessionScope",
    "SnapshotGranularity",
    "SnapshotInfo",
    "SnapshotUsage",
    "TableRef",
    "TaskAnalysisSpec",
    "TaskParameter",
    "TaskRunOutcome",
    "TestOutcome",
    "ToolCallRecord",
    "ToolCategory",
    "ToolResult",
    "ToolStatus",
    "TraceEdge",
    "TraceEdgeKind",
    "TraceGraph",
    "TraceNode",
    "TraceNodeKind",
    "VerificationResult",
    "WorkspaceSummary",
    "WorkspaceDataFile",
    "WriteMode",
];

macro_rules! export {
    ($config:expr, $schema_dir:expr, $($ty:ty => $name:literal),* $(,)?) => {
        $(
            <$ty>::export_all($config)?;
            write_schema::<$ty>($schema_dir, $name)?;
        )*
    };
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..");

    let types_dir = root.join("src").join("lib").join("generated");
    let schema_dir = root.join("schemas");
    fs::create_dir_all(&types_dir)?;
    fs::create_dir_all(&schema_dir)?;

    let config = ts_rs::Config::new()
        .with_out_dir(&types_dir)
        .with_large_int("number");

    export!(
        &config,
        &schema_dir,
        EngineKind => "EngineKind",
        EngineCandidate => "EngineCandidate",
        NetworkPolicy => "NetworkPolicy",
        ResourceLimits => "ResourceLimits",
        MountSpec => "MountSpec",
        SelfCheckStep => "SelfCheckStep",
        SelfCheckReport => "SelfCheckReport",
        ArtifactChange => "ArtifactChange",
        Artifact => "Artifact",
        CheckStatus => "CheckStatus",
        CheckRuleResult => "CheckRuleResult",
        VerificationResult => "VerificationResult",
        RunObservation => "RunObservation",
        ArtifactPreview => "ArtifactPreview",
        PreviewKind => "PreviewKind",
        DependencyKind => "DependencyKind",
        DependencyInfo => "DependencyInfo",
        OutputStream => "OutputStream",
        WorkspaceSummary => "WorkspaceSummary",
        SnapshotGranularity => "SnapshotGranularity",
        SnapshotInfo => "SnapshotInfo",
        SnapshotUsage => "SnapshotUsage",
        RunRecord => "RunRecord",
        RepeatableTask => "RepeatableTask",
        RunRequest => "RunRequest",
        AppSnapshot => "AppSnapshot",
        ToolCategory => "ToolCategory",
        ToolStatus => "ToolStatus",
        ApprovalAction => "ApprovalAction",
        AuthorizationSource => "AuthorizationSource",
        ApprovalRequest => "ApprovalRequest",
        ApprovalDecision => "ApprovalDecision",
        ColumnInfo => "ColumnInfo",
        ToolResult => "ToolResult",
        ToolCallRecord => "ToolCallRecord",
        TraceNodeKind => "TraceNodeKind",
        TraceNode => "TraceNode",
        TraceEdgeKind => "TraceEdgeKind",
        TraceEdge => "TraceEdge",
        TraceGraph => "TraceGraph",
        ChatRole => "ChatRole",
        SessionScope => "SessionScope",
        ModelToolCall => "ModelToolCall",
        ChatMessage => "ChatMessage",
        ConversationSession => "ConversationSession",
        ConversationSummary => "ConversationSummary",
        ContextRecord => "ContextRecord",
        ContextFileDetail => "ContextFileDetail",
        DocumentSummary => "DocumentSummary",
        ContextPolicy => "ContextPolicy",
        SamplePolicy => "SamplePolicy",
        AgentEventKind => "AgentEventKind",
        AgentEvent => "AgentEvent",
        AnalysisStatus => "AnalysisStatus",
        AnalysisFlowRef => "AnalysisFlowRef",
        AnalysisInput => "AnalysisInput",
        AnalysisRecord => "AnalysisRecord",
        AnalysisAttempt => "AnalysisAttempt",
        ReviewStatus => "ReviewStatus",
        ReviewCounts => "ReviewCounts",
        ReviewEntry => "ReviewEntry",
        DbDriver => "DbDriver",
        ConnectionProfile => "ConnectionProfile",
        ConnectionGrant => "ConnectionGrant",
        ModelEndpoint => "ModelEndpoint",
        ModelEndpointView => "ModelEndpointView",
        ModelSettings => "ModelSettings",
        PolicyGrant => "PolicyGrant",
        PolicyAction => "PolicyAction",
        ProjectPolicy => "ProjectPolicy",
        PromptCapabilities => "PromptCapabilities",
        PromptCapability => "PromptCapability",
        PromptCapabilityInput => "PromptCapabilityInput",
        PromptCapabilityKind => "PromptCapabilityKind",
        PromptCapabilitySource => "PromptCapabilitySource",
        TestOutcome => "TestOutcome",
        WorkspaceDataFile => "WorkspaceDataFile",
        WriteMode => "WriteMode",
        ConnectionKind => "ConnectionKind",
        ResourceKind => "ResourceKind",
        LogicalType => "LogicalType",
        ColumnSchema => "ColumnSchema",
        Resource => "Resource",
        Catalog => "Catalog",
        Connection => "Connection",
        BatchFile => "BatchFile",
        ExtractionBatchSummary => "ExtractionBatchSummary",
        ExtractionStatus => "ExtractionStatus",
        TableRef => "TableRef",
        TaskAnalysisSpec => "TaskAnalysisSpec",
        TaskParameter => "TaskParameter",
        TaskRunOutcome => "TaskRunOutcome",
        RecordKind => "RecordKind",
        RecordRef => "RecordRef",
        Initiator => "Initiator",
        QueryInput => "QueryInput",
        QueryStatus => "QueryStatus",
        QueryRecord => "QueryRecord",
        QueryAttempt => "QueryAttempt",
        DiffStatus => "DiffStatus",
        SchemaDeltaEntry => "SchemaDeltaEntry",
        SchemaDelta => "SchemaDelta",
        DiffCounts => "DiffCounts",
        DiffRecord => "DiffRecord",
        DiffAttempt => "DiffAttempt",
        ChangeType => "ChangeType",
    );

    let mut barrel = String::from(
        "// Generated from crates/ledger-core. Do not edit by hand.\n// Run `npm run types:generate` to refresh.\n\n",
    );
    for name in TYPES {
        barrel.push_str(&format!("export type {{ {name} }} from \"./{name}\";\n"));
    }
    fs::write(types_dir.join("index.ts"), barrel)?;

    println!("TypeScript bindings: {}", types_dir.display());
    println!("JSON Schema: {}", schema_dir.display());
    Ok(())
}

fn write_schema<T: schemars::JsonSchema>(
    dir: &Path,
    name: &str,
) -> Result<(), Box<dyn std::error::Error>> {
    let schema = schemars::schema_for!(T);
    let text = serde_json::to_string_pretty(&schema)?;
    fs::write(dir.join(format!("{name}.json")), format!("{text}\n"))?;
    Ok(())
}
