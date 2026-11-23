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
    "AppSnapshot",
    "Artifact",
    "ArtifactChange",
    "DependencyInfo",
    "DependencyKind",
    "EngineCandidate",
    "EngineKind",
    "MountSpec",
    "NetworkPolicy",
    "OutputStream",
    "ResourceLimits",
    "RunRecord",
    "RunRequest",
    "SelfCheckReport",
    "SelfCheckStep",
    "SnapshotGranularity",
    "SnapshotInfo",
    "WorkspaceSummary",
];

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

    EngineKind::export_all(&config)?;
    EngineCandidate::export_all(&config)?;
    NetworkPolicy::export_all(&config)?;
    ResourceLimits::export_all(&config)?;
    MountSpec::export_all(&config)?;
    SelfCheckStep::export_all(&config)?;
    SelfCheckReport::export_all(&config)?;
    ArtifactChange::export_all(&config)?;
    Artifact::export_all(&config)?;
    DependencyKind::export_all(&config)?;
    DependencyInfo::export_all(&config)?;
    OutputStream::export_all(&config)?;
    RunRecord::export_all(&config)?;
    RunRequest::export_all(&config)?;
    WorkspaceSummary::export_all(&config)?;
    SnapshotGranularity::export_all(&config)?;
    SnapshotInfo::export_all(&config)?;
    AppSnapshot::export_all(&config)?;

    let mut barrel = String::from(
        "// Generated from crates/ledger-core. Do not edit by hand.\n// Run `npm run types:generate` to refresh.\n\n",
    );
    for name in TYPES {
        barrel.push_str(&format!("export type {{ {name} }} from \"./{name}\";\n"));
    }
    fs::write(types_dir.join("index.ts"), barrel)?;

    write_schema::<EngineKind>(&schema_dir, "EngineKind")?;
    write_schema::<EngineCandidate>(&schema_dir, "EngineCandidate")?;
    write_schema::<NetworkPolicy>(&schema_dir, "NetworkPolicy")?;
    write_schema::<ResourceLimits>(&schema_dir, "ResourceLimits")?;
    write_schema::<MountSpec>(&schema_dir, "MountSpec")?;
    write_schema::<SelfCheckStep>(&schema_dir, "SelfCheckStep")?;
    write_schema::<SelfCheckReport>(&schema_dir, "SelfCheckReport")?;
    write_schema::<ArtifactChange>(&schema_dir, "ArtifactChange")?;
    write_schema::<Artifact>(&schema_dir, "Artifact")?;
    write_schema::<DependencyKind>(&schema_dir, "DependencyKind")?;
    write_schema::<DependencyInfo>(&schema_dir, "DependencyInfo")?;
    write_schema::<OutputStream>(&schema_dir, "OutputStream")?;
    write_schema::<WorkspaceSummary>(&schema_dir, "WorkspaceSummary")?;
    write_schema::<SnapshotGranularity>(&schema_dir, "SnapshotGranularity")?;
    write_schema::<SnapshotInfo>(&schema_dir, "SnapshotInfo")?;
    write_schema::<RunRecord>(&schema_dir, "RunRecord")?;
    write_schema::<RunRequest>(&schema_dir, "RunRequest")?;
    write_schema::<AppSnapshot>(&schema_dir, "AppSnapshot")?;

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
