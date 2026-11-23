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
    "AppSnapshot",
    "ApprovalAction",
    "ApprovalDecision",
    "ApprovalRequest",
    "Artifact",
    "ArtifactChange",
    "ArtifactPreview",
    "AuthorizationSource",
    "ChatMessage",
    "ChatRole",
    "CheckRuleResult",
    "CheckStatus",
    "ColumnInfo",
    "ConnectionProfile",
    "ConversationSession",
    "ConversationSummary",
    "ContextRecord",
    "DbDriver",
    "DependencyInfo",
    "DependencyKind",
    "EngineCandidate",
    "EngineKind",
    "ModelEndpoint",
    "ModelSettings",
    "ModelToolCall",
    "MountSpec",
    "NetworkPolicy",
    "OutputStream",
    "PolicyGrant",
    "PreviewKind",
    "ProjectPolicy",
    "RepeatableTask",
    "ResourceLimits",
    "RunObservation",
    "RunRecord",
    "RunRequest",
    "SelfCheckReport",
    "SelfCheckStep",
    "SnapshotGranularity",
    "SnapshotInfo",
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
        ModelToolCall => "ModelToolCall",
        ChatMessage => "ChatMessage",
        ConversationSession => "ConversationSession",
        ConversationSummary => "ConversationSummary",
        ContextRecord => "ContextRecord",
        AgentEventKind => "AgentEventKind",
        AgentEvent => "AgentEvent",
        DbDriver => "DbDriver",
        ConnectionProfile => "ConnectionProfile",
        ModelEndpoint => "ModelEndpoint",
        ModelSettings => "ModelSettings",
        PolicyGrant => "PolicyGrant",
        ProjectPolicy => "ProjectPolicy",
        TestOutcome => "TestOutcome",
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
