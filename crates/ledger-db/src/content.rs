//! Immutable project content and its SQLite current-version projections.

use std::path::{Component, Path, PathBuf};

use ledger_types::{GeneratedFile, ImportedFile, ScriptLanguage, TransformScript};
use sqlx::{Row, SqlitePool};
use tokio::fs;

use crate::error::{DbError, Result};

#[derive(Debug, Clone)]
pub struct GeneratedFileVersion {
    pub logical_path: String,
    pub content_hash: String,
    pub size_bytes: u64,
    pub session_id: Option<String>,
    pub run_id: Option<String>,
    pub created_at: String,
}

/// Owns every physical path below imports/, scripts/ and generated/.
pub struct ContentStore {
    root: PathBuf,
    pool: SqlitePool,
}

impl ContentStore {
    pub async fn new(project_root: &Path, pool: SqlitePool) -> Result<Self> {
        let root = project_root.join(".ledger");
        for directory in ["imports", "scripts", "generated/objects", "generated/tmp"] {
            let path = root.join(directory);
            fs::create_dir_all(&path).await.map_err(|error| {
                DbError::Io(format!(
                    "cannot create content directory `{path:?}`: {error}"
                ))
            })?;
        }
        Ok(Self { root, pool })
    }

    pub async fn put_imported(
        &self,
        imported_file_id: &str,
        filename: &str,
        format: &str,
        bytes: &[u8],
    ) -> Result<ImportedFile> {
        validate_id(imported_file_id)?;
        let filename = validate_filename(filename)?;
        let content_hash = ledger_types::sha256_hex(bytes);
        let directory = self.root.join("imports").join(&content_hash);
        fs::create_dir_all(&directory)
            .await
            .map_err(|error| DbError::Io(format!("cannot create `{directory:?}`: {error}")))?;
        let path = directory.join(&filename);
        write_immutable(&path, bytes).await?;
        let record = ImportedFile {
            imported_file_id: imported_file_id.to_string(),
            filename,
            content_hash,
            size_bytes: bytes.len() as u64,
            format: format.to_string(),
            imported_at: ledger_types::now(),
        };
        sqlx::query(
            "INSERT INTO imported_file (
                imported_file_id, filename, content_hash, size_bytes, format, imported_at
             ) VALUES (?, ?, ?, ?, ?, ?)",
        )
        .bind(&record.imported_file_id)
        .bind(&record.filename)
        .bind(&record.content_hash)
        .bind(record.size_bytes as i64)
        .bind(&record.format)
        .bind(&record.imported_at)
        .execute(&self.pool)
        .await?;
        Ok(record)
    }

    pub async fn get_imported(&self, imported_file_id: &str) -> Result<Option<ImportedFile>> {
        let row = sqlx::query(
            "SELECT imported_file_id, filename, content_hash, size_bytes, format, imported_at
             FROM imported_file WHERE imported_file_id = ?",
        )
        .bind(imported_file_id)
        .fetch_optional(&self.pool)
        .await?;
        row.as_ref().map(imported_from_row).transpose()
    }

    pub async fn list_imported(&self) -> Result<Vec<ImportedFile>> {
        let rows = sqlx::query(
            "SELECT imported_file_id, filename, content_hash, size_bytes, format, imported_at
             FROM imported_file ORDER BY imported_at DESC, imported_file_id",
        )
        .fetch_all(&self.pool)
        .await?;
        rows.iter().map(imported_from_row).collect()
    }

    pub async fn imported_path(
        &self,
        imported_file_id: &str,
        expected_hash: &str,
    ) -> Result<PathBuf> {
        let record = self
            .get_imported(imported_file_id)
            .await?
            .ok_or_else(|| DbError::NotFound(format!("imported file `{imported_file_id}`")))?;
        if record.content_hash != expected_hash {
            return Err(DbError::Other(format!(
                "imported file `{imported_file_id}` hash mismatch"
            )));
        }
        let path = self
            .root
            .join("imports")
            .join(&record.content_hash)
            .join(&record.filename);
        verify_file(&path, &record.content_hash).await?;
        Ok(path)
    }

    pub async fn put_script(&self, source_code: &str, origin: &str) -> Result<String> {
        self.put_script_in_language(source_code, ScriptLanguage::Python, origin)
            .await
    }

    pub async fn put_transform_script(
        &self,
        script_id: &str,
        name: &str,
        language: ScriptLanguage,
        source_code: &str,
        origin: &str,
    ) -> Result<TransformScript> {
        validate_id(script_id)?;
        let script_hash = self
            .put_script_in_language(source_code, language, origin)
            .await?;
        let created_at = ledger_types::now();
        sqlx::query(
            "INSERT INTO transform_script (script_id, name, language, script_hash, created_at)
             VALUES (?, ?, ?, ?, ?)",
        )
        .bind(script_id)
        .bind(name)
        .bind(language.as_str())
        .bind(&script_hash)
        .bind(&created_at)
        .execute(&self.pool)
        .await?;
        Ok(TransformScript {
            script_id: script_id.to_string(),
            name: name.to_string(),
            language,
            script_hash,
            created_at,
        })
    }

    pub async fn get_transform_script(&self, script_id: &str) -> Result<Option<TransformScript>> {
        validate_id(script_id)?;
        let row = sqlx::query(
            "SELECT script_id, name, language, script_hash, created_at
             FROM transform_script WHERE script_id = ?",
        )
        .bind(script_id)
        .fetch_optional(&self.pool)
        .await?;
        row.as_ref().map(transform_script_from_row).transpose()
    }

    pub async fn list_transform_scripts(&self) -> Result<Vec<TransformScript>> {
        let rows = sqlx::query(
            "SELECT script_id, name, language, script_hash, created_at
             FROM transform_script ORDER BY created_at DESC, script_id",
        )
        .fetch_all(&self.pool)
        .await?;
        rows.iter().map(transform_script_from_row).collect()
    }

    pub async fn transform_script_source(&self, script_id: &str) -> Result<String> {
        let script = self
            .get_transform_script(script_id)
            .await?
            .ok_or_else(|| DbError::NotFound(format!("transform script `{script_id}`")))?;
        let path = self
            .script_path_in_language(&script.script_hash, script.language)
            .await?;
        fs::read_to_string(&path)
            .await
            .map_err(|error| DbError::Io(format!("cannot read `{path:?}`: {error}")))
    }

    async fn put_script_in_language(
        &self,
        source_code: &str,
        language: ScriptLanguage,
        origin: &str,
    ) -> Result<String> {
        let hash = ledger_types::sha256_hex(source_code.as_bytes());
        let path = self
            .root
            .join("scripts")
            .join(format!("{hash}.{}", language.extension()));
        write_immutable(&path, source_code.as_bytes()).await?;
        sqlx::query(
            "INSERT INTO script (script_hash, language, source, created_at)
             VALUES (?, ?, ?, ?)
             ON CONFLICT(script_hash, language) DO NOTHING",
        )
        .bind(&hash)
        .bind(language.as_str())
        .bind(origin)
        .bind(ledger_types::now())
        .execute(&self.pool)
        .await?;
        Ok(hash)
    }

    pub async fn script_path(&self, script_hash: &str) -> Result<PathBuf> {
        self.script_path_in_language(script_hash, ScriptLanguage::Python)
            .await
    }

    async fn script_path_in_language(
        &self,
        script_hash: &str,
        language: ScriptLanguage,
    ) -> Result<PathBuf> {
        validate_hash(script_hash)?;
        let exists: Option<String> = sqlx::query_scalar(
            "SELECT script_hash FROM script WHERE script_hash = ? AND language = ?",
        )
        .bind(script_hash)
        .bind(language.as_str())
        .fetch_optional(&self.pool)
        .await?;
        if exists.is_none() {
            return Err(DbError::NotFound(format!("script `{script_hash}`")));
        }
        let path = self
            .root
            .join("scripts")
            .join(format!("{script_hash}.{}", language.extension()));
        verify_file(&path, script_hash).await?;
        Ok(path)
    }

    pub async fn put_generated(
        &self,
        logical_path: &str,
        bytes: &[u8],
        source: &str,
        session_id: Option<&str>,
        run_id: Option<&str>,
    ) -> Result<GeneratedFile> {
        let staging_id = run_id.or(session_id).unwrap_or("manual");
        let current = self
            .write_generated_object(logical_path, bytes, source, staging_id)
            .await?;
        let mut transaction = self.pool.begin().await?;
        upsert_generated(&mut transaction, &current, session_id, run_id).await?;
        transaction.commit().await?;
        Ok(current)
    }

    /// Writes a Run output's immutable object without changing any database
    /// state. The Run aggregate commits its version and current pointer later.
    pub async fn stage_run_generated(
        &self,
        logical_path: &str,
        bytes: &[u8],
        run_id: &str,
    ) -> Result<GeneratedFile> {
        self.write_generated_object(logical_path, bytes, "run", run_id)
            .await
    }

    async fn write_generated_object(
        &self,
        logical_path: &str,
        bytes: &[u8],
        source: &str,
        staging_id: &str,
    ) -> Result<GeneratedFile> {
        let logical_path = validate_logical_path(logical_path)?;
        let content_hash = ledger_types::sha256_hex(bytes);
        let filename = validate_filename(
            Path::new(&logical_path)
                .file_name()
                .and_then(|name| name.to_str())
                .ok_or_else(|| DbError::Other("generated path has no filename".into()))?,
        )?;
        validate_id(staging_id)?;
        let staging = self.root.join("generated/tmp").join(staging_id);
        fs::create_dir_all(&staging)
            .await
            .map_err(|error| DbError::Io(format!("cannot create `{staging:?}`: {error}")))?;
        let temporary = staging.join(format!("{content_hash}.{filename}.tmp"));
        fs::write(&temporary, bytes)
            .await
            .map_err(|error| DbError::Io(format!("cannot write `{temporary:?}`: {error}")))?;

        let object_directory = self.root.join("generated/objects").join(&content_hash);
        fs::create_dir_all(&object_directory)
            .await
            .map_err(|error| {
                DbError::Io(format!("cannot create `{object_directory:?}`: {error}"))
            })?;
        let object = object_directory.join(&filename);
        if object.exists() {
            verify_file(&object, &content_hash).await?;
            fs::remove_file(&temporary)
                .await
                .map_err(|error| DbError::Io(format!("cannot remove `{temporary:?}`: {error}")))?;
        } else {
            fs::rename(&temporary, &object)
                .await
                .map_err(|error| DbError::Io(format!("cannot commit `{object:?}`: {error}")))?;
        }

        Ok(GeneratedFile {
            logical_path,
            current_hash: content_hash,
            size_bytes: bytes.len() as u64,
            source: source.to_string(),
            updated_at: ledger_types::now(),
        })
    }

    pub async fn get_generated(&self, logical_path: &str) -> Result<Option<GeneratedFile>> {
        let row = sqlx::query(
            "SELECT logical_path, current_hash, size_bytes, source, updated_at
             FROM generated_file WHERE logical_path = ?",
        )
        .bind(logical_path)
        .fetch_optional(&self.pool)
        .await?;
        row.as_ref().map(generated_from_row).transpose()
    }

    pub async fn list_generated(&self) -> Result<Vec<GeneratedFile>> {
        let rows = sqlx::query(
            "SELECT logical_path, current_hash, size_bytes, source, updated_at
             FROM generated_file ORDER BY logical_path",
        )
        .fetch_all(&self.pool)
        .await?;
        rows.iter().map(generated_from_row).collect()
    }

    pub async fn generated_path(&self, logical_path: &str, hash: &str) -> Result<PathBuf> {
        validate_logical_path(logical_path)?;
        validate_hash(hash)?;
        let row = sqlx::query(
            "SELECT logical_path FROM generated_file_version
             WHERE logical_path = ? AND content_hash = ?",
        )
        .bind(logical_path)
        .bind(hash)
        .fetch_optional(&self.pool)
        .await?;
        if row.is_none() {
            return Err(DbError::NotFound(format!(
                "generated version `{logical_path}@{hash}`"
            )));
        }
        let filename = Path::new(logical_path)
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or_else(|| DbError::Other("generated path has no filename".into()))?;
        let path = self
            .root
            .join("generated/objects")
            .join(hash)
            .join(filename);
        verify_file(&path, hash).await?;
        Ok(path)
    }

    pub async fn generated_version(
        &self,
        logical_path: &str,
        hash: &str,
    ) -> Result<Option<GeneratedFileVersion>> {
        let row = sqlx::query(
            "SELECT logical_path, content_hash, size_bytes, session_id, run_id, created_at
             FROM generated_file_version WHERE logical_path = ? AND content_hash = ?",
        )
        .bind(logical_path)
        .bind(hash)
        .fetch_optional(&self.pool)
        .await?;
        row.as_ref().map(generated_version_from_row).transpose()
    }

    /// Atomically replaces the Generated current projection with a snapshot's
    /// exact logical-path/hash list. Immutable objects are never rewritten.
    pub async fn restore_generated(
        &self,
        versions: &[(String, String)],
        source: &str,
    ) -> Result<()> {
        let mut unique = std::collections::BTreeMap::new();
        for (logical_path, hash) in versions {
            validate_logical_path(logical_path)?;
            validate_hash(hash)?;
            self.generated_path(logical_path, hash).await?;
            if unique.insert(logical_path, hash).is_some() {
                return Err(DbError::Conflict(format!(
                    "duplicate generated snapshot path `{logical_path}`"
                )));
            }
        }

        let now = ledger_types::now();
        let mut transaction = self.pool.begin().await?;
        sqlx::query("DELETE FROM generated_file")
            .execute(&mut *transaction)
            .await?;
        for (logical_path, hash) in unique {
            let size: i64 = sqlx::query_scalar(
                "SELECT size_bytes FROM generated_file_version
                 WHERE logical_path = ? AND content_hash = ?",
            )
            .bind(logical_path)
            .bind(hash)
            .fetch_one(&mut *transaction)
            .await?;
            sqlx::query(
                "INSERT INTO generated_file (
                    logical_path, current_hash, size_bytes, source, updated_at
                 ) VALUES (?, ?, ?, ?, ?)",
            )
            .bind(logical_path)
            .bind(hash)
            .bind(size)
            .bind(source)
            .bind(&now)
            .execute(&mut *transaction)
            .await?;
        }
        transaction.commit().await?;
        Ok(())
    }

    /// Removes only the current pointer. Immutable versions remain available to
    /// runs and snapshots that still reference them. Reclamation is a separate
    /// step after the referencing-row changes have committed.
    pub async fn delete_generated_current(&self, logical_path: &str) -> Result<bool> {
        let result = sqlx::query("DELETE FROM generated_file WHERE logical_path = ?")
            .bind(logical_path)
            .execute(&self.pool)
            .await?;
        Ok(result.rows_affected() != 0)
    }

    /// Reclaims one version after its final persistent reference disappears.
    /// Reference discovery and version-row deletion share one transaction, so a
    /// concurrent writer cannot slip a reference between the check and delete.
    /// The object is shared by equal path filenames and is removed only when no
    /// other version needs it.
    pub async fn reclaim_generated_version(&self, logical_path: &str, hash: &str) -> Result<bool> {
        let logical_path = validate_logical_path(logical_path)?;
        validate_hash(hash)?;
        let filename = validate_filename(
            Path::new(&logical_path)
                .file_name()
                .and_then(|name| name.to_str())
                .ok_or_else(|| DbError::Other("generated path has no filename".into()))?,
        )?;

        let mut transaction = self.pool.begin().await?;
        let exists: Option<(String,)> = sqlx::query_as(
            "SELECT logical_path FROM generated_file_version
             WHERE logical_path = ? AND content_hash = ?",
        )
        .bind(&logical_path)
        .bind(hash)
        .fetch_optional(&mut *transaction)
        .await?;
        if exists.is_none() {
            transaction.rollback().await?;
            return Ok(false);
        }
        if generated_reference_count(&mut transaction, &logical_path, hash).await? != 0 {
            transaction.rollback().await?;
            return Ok(false);
        }

        sqlx::query(
            "DELETE FROM generated_file_version
             WHERE logical_path = ? AND content_hash = ?",
        )
        .bind(&logical_path)
        .bind(hash)
        .execute(&mut *transaction)
        .await?;
        let remaining: Vec<(String,)> = sqlx::query_as(
            "SELECT logical_path FROM generated_file_version WHERE content_hash = ?",
        )
        .bind(hash)
        .fetch_all(&mut *transaction)
        .await?;
        let object_in_use = remaining.iter().any(|(other_path,)| {
            Path::new(other_path)
                .file_name()
                .and_then(|name| name.to_str())
                == Some(filename.as_str())
        });
        transaction.commit().await?;

        if !object_in_use {
            let directory = self.root.join("generated/objects").join(hash);
            let object = directory.join(filename);
            match fs::remove_file(&object).await {
                Ok(()) => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => {
                    return Err(DbError::Io(format!(
                        "cannot remove unreferenced Generated object `{object:?}`: {error}"
                    )));
                }
            }
            // Another filename may share the hash directory. Empty-directory
            // cleanup is cosmetic and must not turn a committed reclaim into an
            // error.
            let _ = fs::remove_dir(directory).await;
        }
        Ok(true)
    }

    /// Retention sweep for versions orphaned by deleted current pointers, Runs,
    /// Snapshots, or dataset records. Call after the referencing-row deletion
    /// (or after a Run's complete artifact/snapshot insert) has committed.
    pub async fn reclaim_unreferenced_generated(&self) -> Result<usize> {
        let versions: Vec<(String, String)> = sqlx::query_as(
            "SELECT logical_path, content_hash FROM generated_file_version
             ORDER BY logical_path, content_hash",
        )
        .fetch_all(&self.pool)
        .await?;
        let mut reclaimed = 0;
        for (logical_path, hash) in versions {
            reclaimed += usize::from(self.reclaim_generated_version(&logical_path, &hash).await?);
        }
        Ok(reclaimed)
    }
}

/// Applies all Generated current changes inside the owning Run transaction.
pub(crate) async fn commit_run_generated(
    transaction: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    run_id: &str,
    files: &[GeneratedFile],
    deletions: &[String],
) -> Result<()> {
    for file in files {
        validate_logical_path(&file.logical_path)?;
        validate_hash(&file.current_hash)?;
        upsert_generated(transaction, file, None, Some(run_id)).await?;
    }
    for logical_path in deletions {
        validate_logical_path(logical_path)?;
        sqlx::query("DELETE FROM generated_file WHERE logical_path = ?")
            .bind(logical_path)
            .execute(&mut **transaction)
            .await?;
    }
    Ok(())
}

async fn upsert_generated(
    transaction: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    file: &GeneratedFile,
    session_id: Option<&str>,
    run_id: Option<&str>,
) -> Result<()> {
    sqlx::query(
        "INSERT INTO generated_file_version (
            logical_path, content_hash, size_bytes, session_id, run_id, created_at
         ) VALUES (?, ?, ?, ?, ?, ?)
         ON CONFLICT(logical_path, content_hash) DO NOTHING",
    )
    .bind(&file.logical_path)
    .bind(&file.current_hash)
    .bind(file.size_bytes as i64)
    .bind(session_id)
    .bind(run_id)
    .bind(&file.updated_at)
    .execute(&mut **transaction)
    .await?;
    sqlx::query(
        "INSERT INTO generated_file (
            logical_path, current_hash, size_bytes, source, updated_at
         ) VALUES (?, ?, ?, ?, ?)
         ON CONFLICT(logical_path) DO UPDATE SET
            current_hash = excluded.current_hash,
            size_bytes = excluded.size_bytes,
            source = excluded.source,
            updated_at = excluded.updated_at",
    )
    .bind(&file.logical_path)
    .bind(&file.current_hash)
    .bind(file.size_bytes as i64)
    .bind(&file.source)
    .bind(&file.updated_at)
    .execute(&mut **transaction)
    .await?;
    Ok(())
}

async fn generated_reference_count(
    transaction: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    logical_path: &str,
    hash: &str,
) -> Result<i64> {
    let count: i64 = sqlx::query_scalar(
        "SELECT
             (SELECT COUNT(*) FROM generated_file
              WHERE logical_path = ? AND current_hash = ?) +
             (SELECT COUNT(*) FROM run_artifact
              WHERE path = ? AND content_hash = ?) +
             (SELECT COUNT(*) FROM snapshot_file
              WHERE kind = 'generated' AND logical_path = ? AND content_hash = ?) +
             (SELECT COUNT(*) FROM tool_call
              WHERE artifact_path = ? AND artifact_hash = ?)",
    )
    .bind(logical_path)
    .bind(hash)
    .bind(logical_path)
    .bind(hash)
    .bind(logical_path)
    .bind(hash)
    .bind(logical_path)
    .bind(hash)
    .fetch_one(&mut **transaction)
    .await?;
    if count != 0 {
        return Ok(count);
    }

    // Dataset references are persisted as JSON. Match path+hash objects
    // structurally instead of relying on one particular DatasetRef variant so
    // historical Diff/Transform/Task records also pin Generated content.
    for statement in [
        "SELECT left FROM diff_run",
        "SELECT right FROM diff_run",
        "SELECT inputs FROM transform_run",
        "SELECT COALESCE(dag, 'null') FROM task",
        "SELECT COALESCE(inputs, 'null') FROM task_run",
        "SELECT COALESCE(plan, 'null') FROM task_run",
        "SELECT COALESCE(source_ref, 'null') FROM task_run",
        "SELECT plan FROM task_run_deliverable",
        "SELECT COALESCE(deliver, 'null') FROM run",
    ] {
        let documents: Vec<(String,)> = sqlx::query_as(statement)
            .fetch_all(&mut **transaction)
            .await?;
        for (document,) in documents {
            let value: serde_json::Value = serde_json::from_str(&document).map_err(|error| {
                DbError::Decode(format!("persistent dataset reference JSON: {error}"))
            })?;
            if json_references_generated(&value, logical_path, hash) {
                return Ok(1);
            }
        }
    }
    Ok(0)
}

fn json_references_generated(value: &serde_json::Value, logical_path: &str, hash: &str) -> bool {
    match value {
        serde_json::Value::Object(object) => {
            let path_matches = ["path", "logicalPath", "logical_path"]
                .into_iter()
                .any(|key| {
                    object.get(key).and_then(serde_json::Value::as_str) == Some(logical_path)
                });
            let hash_matches = ["sha256", "contentHash", "content_hash", "currentHash"]
                .into_iter()
                .any(|key| object.get(key).and_then(serde_json::Value::as_str) == Some(hash));
            (path_matches && hash_matches)
                || object
                    .values()
                    .any(|child| json_references_generated(child, logical_path, hash))
        }
        serde_json::Value::Array(items) => items
            .iter()
            .any(|child| json_references_generated(child, logical_path, hash)),
        _ => false,
    }
}

fn imported_from_row(row: &sqlx::sqlite::SqliteRow) -> Result<ImportedFile> {
    Ok(ImportedFile {
        imported_file_id: row.try_get("imported_file_id")?,
        filename: row.try_get("filename")?,
        content_hash: row.try_get("content_hash")?,
        size_bytes: row.try_get::<i64, _>("size_bytes")? as u64,
        format: row.try_get("format")?,
        imported_at: row.try_get("imported_at")?,
    })
}

fn transform_script_from_row(row: &sqlx::sqlite::SqliteRow) -> Result<TransformScript> {
    let language: String = row.try_get("language")?;
    Ok(TransformScript {
        script_id: row.try_get("script_id")?,
        name: row.try_get("name")?,
        language: ScriptLanguage::from_stored(&language).map_err(DbError::Other)?,
        script_hash: row.try_get("script_hash")?,
        created_at: row.try_get("created_at")?,
    })
}

fn generated_from_row(row: &sqlx::sqlite::SqliteRow) -> Result<GeneratedFile> {
    Ok(GeneratedFile {
        logical_path: row.try_get("logical_path")?,
        current_hash: row.try_get("current_hash")?,
        size_bytes: row.try_get::<i64, _>("size_bytes")? as u64,
        source: row.try_get("source")?,
        updated_at: row.try_get("updated_at")?,
    })
}

fn generated_version_from_row(row: &sqlx::sqlite::SqliteRow) -> Result<GeneratedFileVersion> {
    Ok(GeneratedFileVersion {
        logical_path: row.try_get("logical_path")?,
        content_hash: row.try_get("content_hash")?,
        size_bytes: row.try_get::<i64, _>("size_bytes")? as u64,
        session_id: row.try_get("session_id")?,
        run_id: row.try_get("run_id")?,
        created_at: row.try_get("created_at")?,
    })
}

fn validate_id(value: &str) -> Result<()> {
    if ledger_types::is_valid_id(value) {
        Ok(())
    } else {
        Err(DbError::Other(format!("invalid content id `{value}`")))
    }
}

fn validate_hash(value: &str) -> Result<()> {
    if value.len() == 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    {
        Ok(())
    } else {
        Err(DbError::Other(format!("invalid SHA-256 `{value}`")))
    }
}

fn validate_filename(value: &str) -> Result<String> {
    if value.is_empty()
        || value == "."
        || value == ".."
        || value.contains(['/', '\\'])
        || value.contains('\0')
    {
        Err(DbError::Other(format!("invalid filename `{value}`")))
    } else {
        Ok(value.to_string())
    }
}

fn validate_logical_path(value: &str) -> Result<String> {
    let path = Path::new(value);
    if value.is_empty()
        || path.is_absolute()
        || path.components().any(|component| {
            !matches!(component, Component::Normal(_)) || component.as_os_str().to_str().is_none()
        })
    {
        Err(DbError::Other(format!(
            "invalid generated logical path `{value}`"
        )))
    } else {
        Ok(value.to_string())
    }
}

async fn write_immutable(path: &Path, bytes: &[u8]) -> Result<()> {
    if path.exists() {
        return verify_file(path, &ledger_types::sha256_hex(bytes)).await;
    }
    let temporary = path.with_extension("tmp");
    fs::write(&temporary, bytes)
        .await
        .map_err(|error| DbError::Io(format!("cannot write `{temporary:?}`: {error}")))?;
    match fs::rename(&temporary, path).await {
        Ok(()) => Ok(()),
        Err(_error) if path.exists() => {
            fs::remove_file(&temporary)
                .await
                .map_err(|remove| DbError::Io(format!("cannot remove temporary file: {remove}")))?;
            verify_file(path, &ledger_types::sha256_hex(bytes)).await
        }
        Err(error) => Err(DbError::Io(format!("cannot commit `{path:?}`: {error}"))),
    }
}

async fn verify_file(path: &Path, expected_hash: &str) -> Result<()> {
    let bytes = fs::read(path)
        .await
        .map_err(|error| DbError::Io(format!("cannot read `{path:?}`: {error}")))?;
    let actual = ledger_types::sha256_hex(&bytes);
    if actual != expected_hash {
        return Err(DbError::Other(format!(
            "content hash mismatch for `{path:?}`: expected `{expected_hash}`, found `{actual}`"
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn imported_script_and_generated_content_are_content_addressed() {
        let temp = tempfile::tempdir().expect("tempdir");
        let pool = crate::open(temp.path()).await.expect("open");
        let store = ContentStore::new(temp.path(), pool).await.expect("store");

        let imported = store
            .put_imported("import-1", "input.csv", "csv", b"id\n1\n")
            .await
            .expect("import");
        let imported_path = store
            .imported_path("import-1", &imported.content_hash)
            .await
            .expect("resolve import");
        assert_eq!(
            imported_path,
            temp.path()
                .join(".ledger/imports")
                .join(&imported.content_hash)
                .join("input.csv")
        );

        let script_hash = store
            .put_script("print('ok')", "agent")
            .await
            .expect("script");
        assert!(store
            .script_path(&script_hash)
            .await
            .expect("resolve script")
            .ends_with(format!(".ledger/scripts/{script_hash}.py")));

        let current = store
            .put_generated(
                "reports/result.txt",
                b"one",
                "agent",
                Some("session-1"),
                None,
            )
            .await
            .expect("write generated");
        let first_path = store
            .generated_path(&current.logical_path, &current.current_hash)
            .await
            .expect("resolve first generated version");
        let updated = store
            .put_generated(
                "reports/result.txt",
                b"two",
                "agent",
                Some("session-1"),
                None,
            )
            .await
            .expect("update generated");
        assert_ne!(current.current_hash, updated.current_hash);
        assert_eq!(fs::read(&first_path).await.expect("old version"), b"one");
        store
            .restore_generated(
                &[(current.logical_path.clone(), current.current_hash.clone())],
                "snapshot",
            )
            .await
            .expect("restore current pointer");
        let restored = store
            .get_generated(&current.logical_path)
            .await
            .expect("get restored")
            .expect("restored current");
        assert_eq!(restored.current_hash, current.current_hash);
        assert!(store
            .delete_generated_current(&updated.logical_path)
            .await
            .expect("delete"));
        assert!(store
            .get_generated(&updated.logical_path)
            .await
            .expect("get")
            .is_none());
        assert!(store
            .generated_path(&updated.logical_path, &updated.current_hash)
            .await
            .expect("historical version remains")
            .is_file());
    }

    #[tokio::test]
    async fn shared_generated_object_waits_for_the_last_version() {
        let temp = tempfile::tempdir().expect("tempdir");
        let pool = crate::open(temp.path()).await.expect("open");
        let store = ContentStore::new(temp.path(), pool).await.expect("store");
        let first = store
            .put_generated("a/result.txt", b"shared", "agent", None, None)
            .await
            .expect("first version");
        let second = store
            .put_generated("b/result.txt", b"shared", "agent", None, None)
            .await
            .expect("shared version");
        assert_eq!(first.current_hash, second.current_hash);
        let object = store
            .generated_path(&first.logical_path, &first.current_hash)
            .await
            .expect("shared object");
        assert_eq!(
            object,
            store
                .generated_path(&second.logical_path, &second.current_hash)
                .await
                .expect("same object")
        );

        store
            .delete_generated_current(&first.logical_path)
            .await
            .expect("delete first pointer");
        store
            .delete_generated_current(&second.logical_path)
            .await
            .expect("delete second pointer");
        assert!(store
            .reclaim_generated_version(&first.logical_path, &first.current_hash)
            .await
            .expect("reclaim first version"));
        assert!(object.is_file(), "the second version still shares the blob");
        assert!(store
            .generated_version(&second.logical_path, &second.current_hash)
            .await
            .expect("second version")
            .is_some());

        assert_eq!(
            store
                .reclaim_unreferenced_generated()
                .await
                .expect("retention sweep"),
            1
        );
        assert!(!object.exists());
        assert!(!object.parent().expect("hash directory").exists());
    }

    #[tokio::test]
    async fn generated_reclaim_waits_for_run_and_snapshot_references() {
        let temp = tempfile::tempdir().expect("tempdir");
        let pool = crate::open(temp.path()).await.expect("open");
        let store = ContentStore::new(temp.path(), pool.clone())
            .await
            .expect("store");
        let generated = store
            .put_generated(
                "reports/result.txt",
                b"contents",
                "run",
                None,
                Some("run-1"),
            )
            .await
            .expect("generated");
        let object = store
            .generated_path(&generated.logical_path, &generated.current_hash)
            .await
            .expect("object");
        sqlx::query(
            "INSERT INTO run (
                run_id, started_at, finished_at, duration_ms, engine, engine_version,
                image, image_digest, network, limits, command, working_directory,
                timed_out, stdout_path, stderr_path, content_hash
             ) VALUES (
                'run-1', '2026-01-01', '2026-01-01', 0, 'docker', 'test',
                'test', 'test', 'disabled', '{}', 'test', '/workspace',
                0, 'stdout', 'stderr', 'run-hash'
             )",
        )
        .execute(&pool)
        .await
        .expect("run");
        sqlx::query(
            "INSERT INTO run_artifact (run_id, path, size_bytes, content_hash, change)
             VALUES ('run-1', ?, ?, ?, 'deleted')",
        )
        .bind(&generated.logical_path)
        .bind(generated.size_bytes as i64)
        .bind(&generated.current_hash)
        .execute(&pool)
        .await
        .expect("run artifact");
        sqlx::query(
            "INSERT INTO snapshot (
                snapshot_id, run_id, granularity, path, file_count, total_bytes
             ) VALUES ('snapshot-1', 'run-1', 'full', '/snapshot', 1, 8)",
        )
        .execute(&pool)
        .await
        .expect("snapshot");
        sqlx::query(
            "INSERT INTO snapshot_file (snapshot_id, kind, logical_path, content_hash)
             VALUES ('snapshot-1', 'generated', ?, ?)",
        )
        .bind(&generated.logical_path)
        .bind(&generated.current_hash)
        .execute(&pool)
        .await
        .expect("snapshot file");

        assert!(!store
            .reclaim_generated_version(&generated.logical_path, &generated.current_hash)
            .await
            .expect("current pointer pins version"));
        store
            .delete_generated_current(&generated.logical_path)
            .await
            .expect("delete pointer");
        assert!(!store
            .reclaim_generated_version(&generated.logical_path, &generated.current_hash)
            .await
            .expect("snapshot and Run pin version"));
        sqlx::query("DELETE FROM snapshot WHERE snapshot_id = 'snapshot-1'")
            .execute(&pool)
            .await
            .expect("delete snapshot");
        assert!(!store
            .reclaim_generated_version(&generated.logical_path, &generated.current_hash)
            .await
            .expect("Run still pins version"));
        assert!(object.is_file());
        sqlx::query("DELETE FROM run_artifact WHERE run_id = 'run-1'")
            .execute(&pool)
            .await
            .expect("delete last reference");
        assert!(store
            .reclaim_generated_version(&generated.logical_path, &generated.current_hash)
            .await
            .expect("last reference is gone"));
        assert!(!object.exists());
    }

    #[tokio::test]
    async fn generated_reclaim_honors_persistent_dataset_json_references() {
        let temp = tempfile::tempdir().expect("tempdir");
        let pool = crate::open(temp.path()).await.expect("open");
        let store = ContentStore::new(temp.path(), pool.clone())
            .await
            .expect("store");
        let generated = store
            .put_generated("reports/result.txt", b"contents", "agent", None, None)
            .await
            .expect("generated");
        store
            .delete_generated_current(&generated.logical_path)
            .await
            .expect("delete pointer");
        sqlx::query(
            "INSERT INTO diff_run (
                diff_id, left, right, status, initiated_by, started_at, finished_at
             ) VALUES ('diff-1', ?, '{}', 'failed', '{}', '2026-01-01', '2026-01-01')",
        )
        .bind(
            serde_json::json!({
                "kind": "projectFile",
                "path": generated.logical_path.clone(),
                "sha256": generated.current_hash.clone(),
            })
            .to_string(),
        )
        .execute(&pool)
        .await
        .expect("diff reference");
        assert!(!store
            .reclaim_generated_version(&generated.logical_path, &generated.current_hash)
            .await
            .expect("Diff pins version"));
        sqlx::query("DELETE FROM diff_run WHERE diff_id = 'diff-1'")
            .execute(&pool)
            .await
            .expect("delete Diff");
        assert!(store
            .reclaim_generated_version(&generated.logical_path, &generated.current_hash)
            .await
            .expect("last dataset reference is gone"));
    }

    #[tokio::test]
    async fn tampered_content_is_rejected() {
        let temp = tempfile::tempdir().expect("tempdir");
        let pool = crate::open(temp.path()).await.expect("open");
        let store = ContentStore::new(temp.path(), pool).await.expect("store");
        let imported = store
            .put_imported("import-1", "input.csv", "csv", b"id\n1\n")
            .await
            .expect("import");
        let path = store
            .imported_path("import-1", &imported.content_hash)
            .await
            .expect("resolve import");
        fs::write(&path, b"tampered").await.expect("tamper");
        let result = store
            .imported_path("import-1", &imported.content_hash)
            .await;
        assert!(
            matches!(result, Err(DbError::Other(message)) if message.contains("hash mismatch"))
        );
    }
}
