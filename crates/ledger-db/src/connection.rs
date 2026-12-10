//! Connection registration and discovery snapshots (ADR-044).
//!
//! The connection table is the parent of extraction, catalog and policy rows.
//! Catalog replacement is transactional so readers never observe a mixture of
//! two discovery results.

use serde::{de::DeserializeOwned, Deserialize, Serialize};
use serde_json::Value;
use sqlx::{Row, SqlitePool};

use crate::error::{DbError, Result};
use ledger_types::{Catalog, Connection, ConnectionTransport, Resource};

/// One row of the `connection` table.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConnectionRow {
    pub connection_id: String,
    pub label: String,
    pub kind: String,
    pub config: Value,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ConnectionConfig {
    endpoint: String,
    credential_ref: String,
    transport: ConnectionTransport,
}

impl ConnectionRow {
    pub fn from_connection(connection: &Connection) -> Result<Self> {
        Ok(Self {
            connection_id: connection.connection_id.clone(),
            label: connection.label.clone(),
            kind: enum_text(connection.kind)?,
            config: serde_json::to_value(ConnectionConfig {
                endpoint: connection.endpoint.clone(),
                credential_ref: connection.credential_ref.clone(),
                transport: connection.transport.clone(),
            })?,
        })
    }

    pub fn into_connection(self) -> Result<Connection> {
        let config: ConnectionConfig = serde_json::from_value(self.config)
            .map_err(|error| DbError::Decode(format!("connection config: {error}")))?;
        Ok(Connection {
            connection_id: self.connection_id,
            kind: decode_enum(&self.kind, "connection kind")?,
            label: self.label,
            endpoint: config.endpoint,
            credential_ref: config.credential_ref,
            transport: config.transport,
        })
    }
}

pub(crate) fn enum_text<T: Serialize>(value: T) -> Result<String> {
    match serde_json::to_value(value)? {
        Value::String(text) => Ok(text),
        _ => Err(DbError::Serde(String::from("enum did not encode as text"))),
    }
}

pub(crate) fn decode_enum<T: DeserializeOwned>(text: &str, field: &str) -> Result<T> {
    serde_json::from_value(Value::String(text.to_string()))
        .map_err(|error| DbError::Decode(format!("{field}: {error}")))
}

/// Inserts or updates a connection row.
pub async fn upsert(pool: &SqlitePool, row: &ConnectionRow) -> Result<()> {
    sqlx::query(
        "INSERT INTO connection (connection_id, label, kind, config, created_at, updated_at)
         VALUES (?, ?, ?, ?, datetime('now'), datetime('now'))
         ON CONFLICT(connection_id) DO UPDATE SET
            label = excluded.label,
            kind = excluded.kind,
            config = excluded.config,
            updated_at = datetime('now')",
    )
    .bind(&row.connection_id)
    .bind(&row.label)
    .bind(&row.kind)
    .bind(&row.config)
    .execute(pool)
    .await?;
    Ok(())
}

/// Fetches a connection row by id.
pub async fn get(pool: &SqlitePool, connection_id: &str) -> Result<Option<ConnectionRow>> {
    let row = sqlx::query(
        "SELECT connection_id, label, kind, config
         FROM connection WHERE connection_id = ?",
    )
    .bind(connection_id)
    .fetch_optional(pool)
    .await?;
    row.as_ref().map(connection_from_row).transpose()
}

/// Lists connection rows in registration order.
pub async fn list(pool: &SqlitePool) -> Result<Vec<ConnectionRow>> {
    let rows =
        sqlx::query("SELECT connection_id, label, kind, config FROM connection ORDER BY rowid")
            .fetch_all(pool)
            .await?;
    rows.iter().map(connection_from_row).collect()
}

/// Deletes a connection and its catalog/grants. Referenced extraction history
/// still prevents deletion through its existing foreign key.
pub async fn delete(pool: &SqlitePool, connection_id: &str) -> Result<bool> {
    let outcome = sqlx::query("DELETE FROM connection WHERE connection_id = ?")
        .bind(connection_id)
        .execute(pool)
        .await?;
    Ok(outcome.rows_affected() > 0)
}

fn connection_from_row(row: &sqlx::sqlite::SqliteRow) -> Result<ConnectionRow> {
    Ok(ConnectionRow {
        connection_id: row.try_get("connection_id")?,
        label: row.try_get("label")?,
        kind: row.try_get("kind")?,
        config: row.try_get("config")?,
    })
}

/// Atomically replaces one connection's complete discovery snapshot.
pub async fn replace_catalog(pool: &SqlitePool, catalog: &Catalog) -> Result<()> {
    let mut transaction = pool.begin().await?;
    sqlx::query("DELETE FROM connection_catalog WHERE connection_id = ?")
        .bind(&catalog.connection_id)
        .execute(&mut *transaction)
        .await?;
    sqlx::query(
        "INSERT INTO connection_catalog (connection_id, discovered_at, fingerprint)
         VALUES (?, ?, ?)",
    )
    .bind(&catalog.connection_id)
    .bind(&catalog.discovered_at)
    .bind(&catalog.fingerprint)
    .execute(&mut *transaction)
    .await?;

    for resource in &catalog.resources {
        let schema = resource
            .schema
            .as_ref()
            .map(serde_json::to_value)
            .transpose()?;
        sqlx::query(
            "INSERT INTO connection_resource (
                connection_id, resource, kind, write_mode, schema, primary_key
             ) VALUES (?, ?, ?, ?, ?, ?)",
        )
        .bind(&catalog.connection_id)
        .bind(&resource.resource)
        .bind(enum_text(resource.kind)?)
        .bind(enum_text(resource.write_mode)?)
        .bind(schema)
        .bind(serde_json::to_value(&resource.primary_key)?)
        .execute(&mut *transaction)
        .await?;
    }
    transaction.commit().await?;
    Ok(())
}

/// Loads one connection's current discovery snapshot.
pub async fn get_catalog(pool: &SqlitePool, connection_id: &str) -> Result<Option<Catalog>> {
    let mut transaction = pool.begin().await?;
    let Some(row) = sqlx::query(
        "SELECT connection_id, discovered_at, fingerprint
         FROM connection_catalog WHERE connection_id = ?",
    )
    .bind(connection_id)
    .fetch_optional(&mut *transaction)
    .await?
    else {
        transaction.rollback().await?;
        return Ok(None);
    };
    let resource_rows = sqlx::query(
        "SELECT resource, kind, write_mode, schema, primary_key
         FROM connection_resource WHERE connection_id = ? ORDER BY rowid",
    )
    .bind(connection_id)
    .fetch_all(&mut *transaction)
    .await?;
    let mut resources = Vec::with_capacity(resource_rows.len());
    for row in &resource_rows {
        let schema: Option<Value> = row.try_get("schema")?;
        let primary_key: Value = row.try_get("primary_key")?;
        resources.push(Resource {
            resource: row.try_get("resource")?,
            kind: decode_enum(row.try_get("kind")?, "resource kind")?,
            write_mode: decode_enum(row.try_get("write_mode")?, "resource write mode")?,
            schema: schema
                .map(serde_json::from_value)
                .transpose()
                .map_err(|error| DbError::Decode(format!("resource schema: {error}")))?,
            primary_key: serde_json::from_value(primary_key)
                .map_err(|error| DbError::Decode(format!("resource primary key: {error}")))?,
        });
    }
    transaction.commit().await?;
    Ok(Some(Catalog {
        connection_id: row.try_get("connection_id")?,
        resources,
        discovered_at: row.try_get("discovered_at")?,
        fingerprint: row.try_get("fingerprint")?,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use ledger_types::{ColumnSchema, ConnectionKind, LogicalType, ResourceKind, WriteMode};

    fn connection() -> Connection {
        Connection {
            connection_id: String::from("conn-1"),
            label: String::from("prod pg"),
            kind: ConnectionKind::Postgres,
            endpoint: String::from("postgres.example.com"),
            credential_ref: String::from("credential-1"),
            transport: ConnectionTransport::Direct,
        }
    }

    fn catalog(connection_id: &str, resources: Vec<Resource>) -> Catalog {
        Catalog {
            connection_id: connection_id.to_string(),
            resources,
            discovered_at: String::from("2026-12-09T00:00:00Z"),
            fingerprint: String::from("fingerprint-1"),
        }
    }

    #[tokio::test]
    async fn upsert_is_idempotent_and_updates() {
        let dir = tempfile::tempdir().expect("tempdir");
        let pool = crate::open(dir.path()).await.expect("open");
        let row = ConnectionRow::from_connection(&connection()).expect("connection row");
        upsert(&pool, &row).await.expect("upsert");
        let mut updated = row.clone();
        updated.label = "prod pg (renamed)".to_string();
        upsert(&pool, &updated).await.expect("upsert again");
        let fetched = get(&pool, "conn-1").await.expect("get").expect("row");
        assert_eq!(fetched.label, "prod pg (renamed)");
        assert_eq!(fetched.kind, "postgres");
    }

    #[tokio::test]
    async fn domain_connections_list_resolve_and_delete() {
        let dir = tempfile::tempdir().expect("tempdir");
        let pool = crate::open(dir.path()).await.expect("open");
        let row = ConnectionRow::from_connection(&connection()).expect("connection row");
        upsert(&pool, &row).await.expect("upsert");
        let listed = list(&pool).await.expect("list");
        assert_eq!(listed.len(), 1);
        assert_eq!(
            listed
                .into_iter()
                .next()
                .expect("row")
                .into_connection()
                .expect("connection"),
            connection()
        );
        assert!(delete(&pool, "conn-1").await.expect("delete"));
        assert!(!delete(&pool, "conn-1").await.expect("missing delete"));
        assert!(get(&pool, "conn-1").await.expect("get").is_none());
    }

    #[tokio::test]
    async fn catalog_replacement_swaps_the_whole_resource_snapshot() {
        let dir = tempfile::tempdir().expect("tempdir");
        let pool = crate::open(dir.path()).await.expect("open");
        upsert(
            &pool,
            &ConnectionRow::from_connection(&connection()).expect("connection row"),
        )
        .await
        .expect("upsert");
        let orders = Resource {
            resource: String::from("orders"),
            kind: ResourceKind::Table,
            write_mode: WriteMode::Append,
            schema: Some(vec![ColumnSchema {
                name: String::from("id"),
                logical_type: LogicalType::Int64,
                nullable: false,
            }]),
            primary_key: vec![String::from("id")],
        };
        let customers = Resource {
            resource: String::from("customers"),
            primary_key: Vec::new(),
            ..orders.clone()
        };
        replace_catalog(&pool, &catalog("conn-1", vec![orders.clone(), customers]))
            .await
            .expect("first catalog");

        let mut replacement = catalog("conn-1", vec![orders]);
        replacement.discovered_at = String::from("2026-12-09T01:00:00Z");
        replacement.fingerprint = String::from("fingerprint-2");
        replace_catalog(&pool, &replacement)
            .await
            .expect("replacement");
        assert_eq!(
            get_catalog(&pool, "conn-1").await.expect("load"),
            Some(replacement)
        );

        assert!(delete(&pool, "conn-1").await.expect("delete"));
        assert!(get_catalog(&pool, "conn-1").await.expect("load").is_none());
    }

    #[tokio::test]
    async fn failed_catalog_replacement_preserves_the_previous_snapshot() {
        let dir = tempfile::tempdir().expect("tempdir");
        let pool = crate::open(dir.path()).await.expect("open");
        upsert(
            &pool,
            &ConnectionRow::from_connection(&connection()).expect("connection row"),
        )
        .await
        .expect("upsert");
        let resource = Resource {
            resource: String::from("orders"),
            kind: ResourceKind::Table,
            write_mode: WriteMode::Append,
            schema: None,
            primary_key: vec![String::from("id")],
        };
        let original = catalog("conn-1", vec![resource.clone()]);
        replace_catalog(&pool, &original).await.expect("original");

        let mut duplicate = catalog("conn-1", vec![resource.clone(), resource]);
        duplicate.fingerprint = String::from("fingerprint-2");
        assert!(replace_catalog(&pool, &duplicate).await.is_err());
        assert_eq!(
            get_catalog(&pool, "conn-1").await.expect("load"),
            Some(original)
        );
    }

    #[tokio::test]
    async fn catalog_requires_an_existing_connection() {
        let dir = tempfile::tempdir().expect("tempdir");
        let pool = crate::open(dir.path()).await.expect("open");
        assert!(replace_catalog(&pool, &catalog("missing", Vec::new()))
            .await
            .is_err());
    }
}
