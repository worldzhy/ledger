//! Writes the generated TypeScript bindings and JSON Schema files.
//!
//! Run from the repository root:
//!
//! ```text
//! cargo run -p ledger-types --bin export-types
//! ```

use std::fs;
use std::path::{Path, PathBuf};

use ledger_types::*;
use ts_rs::TS;

macro_rules! export {
    ($config:expr, $schema_dir:expr, $names:expr, $($ty:ty => $name:literal),* $(,)?) => {
        $(
            <$ty>::export_all($config)?;
            write_schema::<$ty>($schema_dir, $name)?;
            $names.push($name);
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

    let mut exported: Vec<&'static str> = Vec::new();
    export!(
        &config,
        &schema_dir,
        exported,
        ErrorCode => "ErrorCode",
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
        ProjectDirSummary => "ProjectDirSummary",
        SnapshotGranularity => "SnapshotGranularity",
        SnapshotInfo => "SnapshotInfo",
        SnapshotUsage => "SnapshotUsage",
        RunRecord => "RunRecord",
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
        TransformStatus => "TransformStatus",
        TransformKind => "TransformKind",
        ScriptLanguage => "ScriptLanguage",
        TransformScript => "TransformScript",
        TransformInput => "TransformInput",
        TransformRecord => "TransformRecord",
        TransformAttempt => "TransformAttempt",
        Determination => "Determination",
        ReviewAction => "ReviewAction",
        ResolutionAction => "ResolutionAction",
        EntryAction => "EntryAction",
        ReviewState => "ReviewState",
        ResolutionState => "ResolutionState",
        RowState => "RowState",
        ReviewCounts => "ReviewCounts",
        ReviewEntry => "ReviewEntry",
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
        ProjectFile => "ProjectFile",
        ImportedFile => "ImportedFile",
        GeneratedFile => "GeneratedFile",
        WriteMode => "WriteMode",
        ConnectionKind => "ConnectionKind",
        ConnectionTransport => "ConnectionTransport",
        ResourceKind => "ResourceKind",
        LogicalType => "LogicalType",
        ColumnSchema => "ColumnSchema",
        Resource => "Resource",
        Catalog => "Catalog",
        Connection => "Connection",
        BatchFile => "BatchFile",
        ExtractionBatchSummary => "ExtractionBatchSummary",
        ExtractionStatus => "ExtractionStatus",
        DatasetRef => "DatasetRef",
        RecordKind => "RecordKind",
        RecordRef => "RecordRef",
        Initiator => "Initiator",
        LanguagePreference => "LanguagePreference",
        Locale => "Locale",
        DiffStatus => "DiffStatus",
        SchemaDeltaEntry => "SchemaDeltaEntry",
        SchemaDelta => "SchemaDelta",
        DiffCounts => "DiffCounts",
        DiffRecord => "DiffRecord",
        DiffAttempt => "DiffAttempt",
        ChangeKind => "ChangeKind",
        WriteStrategy => "WriteStrategy",
        ActivityKind => "ActivityKind",
        DeliverColumnMap => "DeliverColumnMap",
        DeliverPlan => "DeliverPlan",
        RowImpact => "RowImpact",
        DeliverRecord => "DeliverRecord",
        DeliverReconciliation => "DeliverReconciliation",
    );

    // One barrel line per exported type, kept alphabetical so the generated
    // file stays stable regardless of the declaration order above.
    exported.sort_unstable();
    let mut barrel = String::from(
        "// Generated from crates/ledger-types. Do not edit by hand.\n// Run `npm run types:generate` to refresh.\n\n",
    );
    for name in exported {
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
    // schemars 1.x emits serde_json::Value directly. Inject $id so cross-file
    // $ref resolves by URI; fall back when title is missing (schemars only
    // emits title from a Rust doc comment).
    let mut value = serde_json::to_value(&schema)?;
    if let Some(obj) = value.as_object_mut() {
        obj.insert(
            "$id".to_string(),
            serde_json::json!(format!("/schemas/{name}.json")),
        );
        if !obj.contains_key("title") {
            obj.insert("title".to_string(), serde_json::json!(name));
        }
    }
    let text = serde_json::to_string_pretty(&value)?;
    fs::write(dir.join(format!("{name}.json")), format!("{text}\n"))?;
    Ok(())
}
