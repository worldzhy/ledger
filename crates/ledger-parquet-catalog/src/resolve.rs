//! Resolves a `DatasetRef` to a concrete file with hash verification, and
//! tracks cross-kind references.

use ledger_types::DatasetRef;
use std::fs;
use std::path::{Component, Path, PathBuf};

use super::paths::parquet_file;
use super::CatalogError;

fn hash_file(path: &Path) -> Result<String, CatalogError> {
    let bytes = fs::read(path)?;
    Ok(ledger_types::sha256_hex(&bytes))
}

/// Resolves a complete content hash through the canonical Parquet path and
/// rejects missing or mutated blobs.
pub fn resolve_parquet_hash(project_dir: &Path, hash: &str) -> Result<PathBuf, CatalogError> {
    let path = parquet_file(project_dir, hash)?;
    if !path.is_file() {
        return Err(CatalogError::NotFound);
    }
    if hash_file(&path)? != hash {
        return Err(CatalogError::InputChanged(
            "parquet blob no longer matches its hash".to_string(),
        ));
    }
    Ok(path)
}

/// Resolves an input to a concrete file, checking that its content still
/// matches the recorded hash (ADR-013 decision one).
pub fn resolve_dataset_ref(
    project_dir: &Path,
    table: &DatasetRef,
) -> Result<PathBuf, CatalogError> {
    let path = match table {
        DatasetRef::ExtractionBatch {
            connection_id: _,
            resource: _,
            extraction_id,
        } => {
            // ADR-032: the artifact lives at `.ledger/parquet/<hash>.parquet`;
            // ledger.db is the source of truth for which hash.
            let extraction_id_owned = extraction_id.clone();
            let record = ledger_db::run_sync(project_dir, move |pool| {
                let extraction_id = extraction_id_owned.clone();
                Box::pin(async move {
                    let row = ledger_db::get_extraction(&pool, &extraction_id)
                        .await
                        .map_err(|e| ledger_db::DbError::Other(e.to_string()))?
                        .ok_or_else(|| ledger_db::DbError::Other("not found".to_string()))?;
                    Ok((row.status, row.file_hash))
                })
            })
            .map_err(|e| CatalogError::Io(std::io::Error::other(e.to_string())))?;
            if record.0 != "committed" {
                return Err(CatalogError::Conflict(
                    "extraction batch is not committed".to_string(),
                ));
            }
            let file_hash = record.1.as_deref().ok_or_else(|| {
                CatalogError::Conflict("extraction record has no file hash".to_string())
            })?;
            resolve_parquet_hash(project_dir, file_hash)?
        }
        DatasetRef::ImportedFile {
            imported_file_id,
            sha256,
        } => {
            let project = project_dir.to_path_buf();
            let id = imported_file_id.clone();
            let expected_for_store = sha256.clone();
            let project_for_store = project.clone();
            ledger_db::run_sync(&project, move |pool| {
                Box::pin(async move {
                    let store = ledger_db::ContentStore::new(&project_for_store, pool).await?;
                    store.imported_path(&id, &expected_for_store).await
                })
            })
            .map_err(|error| match error {
                ledger_db::DbError::NotFound(_) => CatalogError::NotFound,
                ledger_db::DbError::Other(message) if message.contains("hash mismatch") => {
                    CatalogError::InputChanged(message)
                }
                other => CatalogError::Io(std::io::Error::other(other.to_string())),
            })?
        }
        DatasetRef::ProjectFile { path, sha256 } => {
            let relative = Path::new(path);
            if relative.components().any(|component| {
                matches!(
                    component,
                    Component::Normal(name) if name == ".ledger" || name == ".git"
                )
            }) {
                return Err(CatalogError::Conflict(
                    "project_dir file must not live under .ledger or .git".to_string(),
                ));
            }
            let path = ledger_types::path::resolve_within(project_dir, path)
                .map_err(|_| CatalogError::InvalidId(path.clone()))?;
            if !path.is_file() || path.symlink_metadata()?.file_type().is_symlink() {
                return Err(CatalogError::NotFound);
            }
            if hash_file(&path)? != *sha256 {
                return Err(CatalogError::InputChanged(
                    "project_dir file hash does not match".to_string(),
                ));
            }
            path
        }
        DatasetRef::TransformResult {
            transform_id,
            semantic_hash,
        } => {
            // ADR-038 decision one: a transform product is resolved through its
            // authority record; the semantic hash pins the flow version and its
            // inputs, the recorded result hash pins the file content.
            let record = super::transform::load_transform(project_dir, transform_id)?;
            if record.status != ledger_types::TransformStatus::Succeeded {
                return Err(CatalogError::Conflict(
                    "transform did not produce a result".to_string(),
                ));
            }
            if record.semantic_hash.as_deref() != Some(semantic_hash.as_str()) {
                return Err(CatalogError::InputChanged(
                    "transform result no longer matches its reference".to_string(),
                ));
            }
            let result_hash = record.result_hash.as_deref().ok_or_else(|| {
                CatalogError::Conflict("transform record has no result hash".to_string())
            })?;
            resolve_parquet_hash(project_dir, result_hash)?
        }
        DatasetRef::Backup { backup_id, sha256 } => {
            // ADR-032: a backup references the unified parquet blob store.
            let backup_id_owned = backup_id.clone();
            let row = ledger_db::run_sync(project_dir, move |pool| {
                let backup_id = backup_id_owned.clone();
                Box::pin(async move {
                    ledger_db::get_backup(&pool, &backup_id)
                        .await
                        .map_err(|e| ledger_db::DbError::Other(e.to_string()))?
                        .ok_or_else(|| ledger_db::DbError::Other("not found".to_string()))
                })
            })
            .map_err(|e| CatalogError::Io(std::io::Error::other(e.to_string())))?;
            if row.file_hash != *sha256 {
                return Err(CatalogError::InputChanged(
                    "backup reference no longer matches its manifest".to_string(),
                ));
            }
            resolve_parquet_hash(project_dir, &row.file_hash)?
        }
    };
    Ok(path)
}

/// Resolves a succeeded transform's immutable result blob.
pub fn resolve_transform_result(
    project_dir: &Path,
    transform_id: &str,
) -> Result<PathBuf, CatalogError> {
    let record = super::transform::load_transform(project_dir, transform_id)?;
    if record.status != ledger_types::TransformStatus::Succeeded {
        return Err(CatalogError::Conflict(
            "transform did not produce a result".to_string(),
        ));
    }
    let hash = record
        .result_hash
        .as_deref()
        .ok_or_else(|| CatalogError::Conflict("transform record has no result hash".to_string()))?;
    resolve_parquet_hash(project_dir, hash)
}

/// Resolves a transform's immutable evidence blob.
pub fn resolve_transform_evidence(
    project_dir: &Path,
    transform_id: &str,
) -> Result<PathBuf, CatalogError> {
    let record = super::transform::load_transform(project_dir, transform_id)?;
    if record.status != ledger_types::TransformStatus::Succeeded {
        return Err(CatalogError::Conflict(
            "transform did not produce evidence".to_string(),
        ));
    }
    let hash = record.evidence_hash.as_deref().ok_or_else(|| {
        CatalogError::Conflict("transform record has no evidence hash".to_string())
    })?;
    resolve_parquet_hash(project_dir, hash)
}

/// Whether any diff record references this input.
pub fn referenced_by_diff(project_dir: &Path, target: &DatasetRef) -> Result<bool, CatalogError> {
    // ADR-029: read diff records from ledger.db.
    let target_json = serde_json::to_value(target)
        .map_err(|e| CatalogError::Conflict(format!("serialize target: {e}")))?;
    let result = ledger_db::run_sync(project_dir, move |pool| {
        let target_json = target_json.clone();
        Box::pin(async move {
            let rows = ledger_db::list_diff_runs(&pool, 1000)
                .await
                .map_err(|e| ledger_db::DbError::Other(e.to_string()))?;
            for row in rows {
                if row.left == target_json || row.right == target_json {
                    return Ok(true);
                }
            }
            Ok(false)
        })
    })
    .map_err(|e| CatalogError::Conflict(format!("ledger.db: {e}")))?;
    Ok(result)
}

/// Every frozen task DAG in the project, as raw JSON.
///
/// A finalized DAG is a durable reference: re-running a deliverable task
/// resolves its load input through [`resolve_dataset_ref`], so the artifact it
/// names must survive retention even when no record cites it.
pub fn task_dags(project_dir: &Path) -> Result<Vec<serde_json::Value>, CatalogError> {
    let rows = ledger_db::run_sync(project_dir, |pool| {
        Box::pin(async move {
            ledger_db::list_tasks(&pool)
                .await
                .map_err(|e| ledger_db::DbError::Other(e.to_string()))
        })
    })
    .map_err(|e| CatalogError::Io(std::io::Error::other(e.to_string())))?;
    Ok(rows.into_iter().filter_map(|row| row.dag).collect())
}

/// Whether any object inside `dag` equals `target`.
///
/// A [`DatasetRef`] serializes identically wherever a DAG embeds it (node
/// input, node output, delivery source), so structural equality is the whole
/// match — no field list to keep in sync.
pub fn dag_mentions(dag: &serde_json::Value, target: &serde_json::Value) -> bool {
    if dag == target {
        return true;
    }
    match dag {
        serde_json::Value::Array(items) => items.iter().any(|item| dag_mentions(item, target)),
        serde_json::Value::Object(map) => map.values().any(|value| dag_mentions(value, target)),
        _ => false,
    }
}

/// Whether a frozen task DAG names this table as its input or source.
pub fn referenced_by_task(project_dir: &Path, target: &DatasetRef) -> Result<bool, CatalogError> {
    let target = serde_json::to_value(target)
        .map_err(|e| CatalogError::Conflict(format!("serialize target: {e}")))?;
    Ok(task_dags(project_dir)?
        .iter()
        .any(|dag| dag_mentions(dag, &target)))
}

/// Refuses to clean an input that a diff, transform or frozen task still
/// references.
pub fn ensure_not_referenced(project_dir: &Path, target: &DatasetRef) -> Result<(), CatalogError> {
    if referenced_by_diff(project_dir, target)? {
        return Err(CatalogError::Conflict(
            "input is referenced by a diff record and cannot be cleaned".to_string(),
        ));
    }
    if super::transform::referenced_by_transform(project_dir, target)? {
        return Err(CatalogError::Conflict(
            "input is referenced by a transform result and cannot be cleaned".to_string(),
        ));
    }
    if referenced_by_task(project_dir, target)? {
        return Err(CatalogError::Conflict(
            "input is referenced by a finalized task and cannot be cleaned".to_string(),
        ));
    }
    Ok(())
}

/// Resolves the result parquet of a succeeded diff and checks its hash.
pub fn resolve_diff_result(project_dir: &Path, diff_id: &str) -> Result<PathBuf, CatalogError> {
    // ADR-032: artifact lives at `.ledger/parquet/<hash>.parquet`.
    let diff_id_owned = diff_id.to_string();
    let row = ledger_db::run_sync(project_dir, move |pool| {
        let diff_id = diff_id_owned.clone();
        Box::pin(async move {
            ledger_db::get_diff_run(&pool, &diff_id)
                .await
                .map_err(|e| ledger_db::DbError::Other(e.to_string()))?
                .ok_or_else(|| ledger_db::DbError::Other("not found".to_string()))
        })
    })
    .map_err(|e| CatalogError::Io(std::io::Error::other(e.to_string())))?;
    if row.status != "succeeded" {
        return Err(CatalogError::Conflict(
            "diff did not produce a result".to_string(),
        ));
    }
    let result_hash = row
        .result_hash
        .as_deref()
        .ok_or_else(|| CatalogError::Conflict("diff record has no result hash".to_string()))?;
    resolve_parquet_hash(project_dir, result_hash)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn project_file_refs_reject_direct_and_nested_parent_traversal() {
        let directory = tempfile::tempdir().expect("temp dir");
        let project_dir = directory.path().join("project");
        fs::create_dir(&project_dir).expect("project dir");
        let outside = directory.path().join("outside.txt");
        fs::write(&outside, "outside-secret").expect("outside file");
        let sha256 = hash_file(&outside).expect("hash outside file");

        for path in ["../outside.txt", "a/../../outside.txt"] {
            let result = resolve_dataset_ref(
                &project_dir,
                &DatasetRef::ProjectFile {
                    path: path.to_string(),
                    sha256: sha256.clone(),
                },
            );
            assert!(
                matches!(result, Err(CatalogError::InvalidId(_))),
                "{path} must be rejected before reading the outside file"
            );
        }
    }

    #[test]
    fn imported_file_refs_resolve_by_identity_and_detect_tampering() {
        let project = tempfile::tempdir().expect("project");
        let project_dir = project.path().to_path_buf();
        let imported = ledger_db::run_sync(&project_dir.clone(), move |pool| {
            Box::pin(async move {
                let store = ledger_db::ContentStore::new(&project_dir, pool).await?;
                store
                    .put_imported("import-1", "input.csv", "csv", b"id\n1\n")
                    .await
            })
        })
        .expect("import");
        let dataset = DatasetRef::ImportedFile {
            imported_file_id: imported.imported_file_id,
            sha256: imported.content_hash.clone(),
        };
        let path = resolve_dataset_ref(project.path(), &dataset).expect("resolve import");
        assert_eq!(fs::read(&path).expect("read import"), b"id\n1\n");

        fs::write(&path, b"tampered").expect("tamper");
        assert!(matches!(
            resolve_dataset_ref(project.path(), &dataset),
            Err(CatalogError::InputChanged(_))
        ));
    }
}
