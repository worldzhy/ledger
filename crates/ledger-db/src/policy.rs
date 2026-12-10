//! Project policy and permanent grants stored in the project database.

use sqlx::{Row, Sqlite, SqlitePool, Transaction};

use crate::connection::{decode_enum, enum_text};
use crate::error::{DbError, Result};
use ledger_types::{ConnectionGrant, PolicyGrant, ProjectPolicy};

/// Loads the complete policy projection. An absent project_policy row means
/// the domain defaults; grants, when present, are still loaded normally.
pub async fn load_policy(pool: &SqlitePool) -> Result<ProjectPolicy> {
    let mut transaction = pool.begin().await?;
    let policy_row = sqlx::query("SELECT version, context FROM project_policy WHERE policy_id = 1")
        .fetch_optional(&mut *transaction)
        .await?;
    let (version, context) = match policy_row {
        Some(row) => {
            let stored: i64 = row.try_get("version")?;
            let version = u32::try_from(stored)
                .map_err(|error| DbError::Decode(format!("policy version: {error}")))?;
            let context: serde_json::Value = row.try_get("context")?;
            let context = serde_json::from_value(context)
                .map_err(|error| DbError::Decode(format!("policy context: {error}")))?;
            (version, context)
        }
        None => {
            let default = ProjectPolicy::default();
            (default.version, default.context)
        }
    };

    let grant_rows =
        sqlx::query("SELECT tool, target, category, created_at FROM policy_grant ORDER BY rowid")
            .fetch_all(&mut *transaction)
            .await?;
    let mut grants = Vec::with_capacity(grant_rows.len());
    for row in &grant_rows {
        let category: String = row.try_get("category")?;
        grants.push(PolicyGrant {
            tool: row.try_get("tool")?,
            target: row.try_get("target")?,
            category: decode_enum(&category, "grant category")?,
            created_at: row.try_get("created_at")?,
        });
    }

    let connection_rows = sqlx::query(
        "SELECT connection_id, resource, action, fingerprint, created_at
         FROM connection_policy_grant ORDER BY rowid",
    )
    .fetch_all(&mut *transaction)
    .await?;
    let mut connection_grants = Vec::with_capacity(connection_rows.len());
    for row in &connection_rows {
        let action: String = row.try_get("action")?;
        connection_grants.push(ConnectionGrant {
            connection_id: row.try_get("connection_id")?,
            resource: row.try_get("resource")?,
            action: decode_enum(&action, "connection grant action")?,
            fingerprint: row.try_get("fingerprint")?,
            created_at: row.try_get("created_at")?,
        });
    }

    transaction.commit().await?;
    Ok(ProjectPolicy {
        version,
        grants,
        connection_grants,
        context,
    })
}

/// A permanent approval deferred until its tool result and audit can commit.
#[derive(Debug, Clone)]
pub enum PermanentGrant {
    Tool(PolicyGrant),
    Connection(ConnectionGrant),
}

/// Inserts one permanent grant inside an existing transaction. Duplicate keys
/// are idempotent; foreign-key and other failures roll back the caller's work.
pub async fn insert_permanent_grant_in_transaction(
    transaction: &mut Transaction<'_, Sqlite>,
    grant: &PermanentGrant,
) -> Result<()> {
    match grant {
        PermanentGrant::Tool(grant) => {
            sqlx::query(
                "INSERT INTO policy_grant (tool, target, category, created_at)
                 VALUES (?, ?, ?, ?) ON CONFLICT(tool, target, category) DO NOTHING",
            )
            .bind(&grant.tool)
            .bind(&grant.target)
            .bind(enum_text(grant.category)?)
            .bind(&grant.created_at)
            .execute(&mut **transaction)
            .await?;
        }
        PermanentGrant::Connection(grant) => {
            sqlx::query(
                "INSERT INTO connection_policy_grant (
                    connection_id, resource, action, fingerprint, created_at
                 ) VALUES (?, ?, ?, ?, ?)
                 ON CONFLICT(connection_id, resource, action, fingerprint) DO NOTHING",
            )
            .bind(&grant.connection_id)
            .bind(&grant.resource)
            .bind(enum_text(grant.action)?)
            .bind(&grant.fingerprint)
            .bind(&grant.created_at)
            .execute(&mut **transaction)
            .await?;
        }
    }
    Ok(())
}

/// Replaces the policy projection in one transaction. Uniqueness and
/// connection ownership are enforced by the schema's keys and foreign keys.
pub async fn save_policy(pool: &SqlitePool, policy: &ProjectPolicy) -> Result<()> {
    let mut transaction = pool.begin().await?;
    sqlx::query(
        "INSERT INTO project_policy (policy_id, version, context) VALUES (1, ?, ?)
         ON CONFLICT(policy_id) DO UPDATE SET
            version = excluded.version,
            context = excluded.context",
    )
    .bind(i64::from(policy.version))
    .bind(serde_json::to_value(&policy.context)?)
    .execute(&mut *transaction)
    .await?;

    sqlx::query("DELETE FROM policy_grant")
        .execute(&mut *transaction)
        .await?;
    for grant in &policy.grants {
        sqlx::query(
            "INSERT INTO policy_grant (tool, target, category, created_at) VALUES (?, ?, ?, ?)",
        )
        .bind(&grant.tool)
        .bind(&grant.target)
        .bind(enum_text(grant.category)?)
        .bind(&grant.created_at)
        .execute(&mut *transaction)
        .await?;
    }

    sqlx::query("DELETE FROM connection_policy_grant")
        .execute(&mut *transaction)
        .await?;
    for grant in &policy.connection_grants {
        sqlx::query(
            "INSERT INTO connection_policy_grant (
                connection_id, resource, action, fingerprint, created_at
             ) VALUES (?, ?, ?, ?, ?)",
        )
        .bind(&grant.connection_id)
        .bind(&grant.resource)
        .bind(enum_text(grant.action)?)
        .bind(&grant.fingerprint)
        .bind(&grant.created_at)
        .execute(&mut *transaction)
        .await?;
    }
    transaction.commit().await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{upsert_connection, ConnectionRow};
    use ledger_types::{
        Connection, ConnectionKind, ConnectionTransport, ContextPolicy, PolicyAction, ToolCategory,
    };

    fn grant(target: &str) -> PolicyGrant {
        PolicyGrant {
            tool: String::from("http.fetch"),
            target: target.to_string(),
            category: ToolCategory::OutboundDataTransfer,
            created_at: String::from("2026-12-09T00:00:00Z"),
        }
    }

    fn connection_grant(fingerprint: &str) -> ConnectionGrant {
        ConnectionGrant {
            connection_id: String::from("conn-1"),
            resource: String::from("orders"),
            action: PolicyAction::Read,
            fingerprint: fingerprint.to_string(),
            created_at: String::from("2026-12-09T00:00:00Z"),
        }
    }

    #[tokio::test]
    async fn policy_defaults_load_without_a_policy_row() {
        let dir = tempfile::tempdir().expect("tempdir");
        let pool = crate::open(dir.path()).await.expect("open");
        let loaded = load_policy(&pool).await.expect("load");
        assert!(loaded.grants.is_empty());
        assert!(loaded.connection_grants.is_empty());
        assert!(loaded.context.samples.columns.is_empty());
    }

    #[tokio::test]
    async fn policy_context_and_grants_round_trip_and_revoke() {
        let dir = tempfile::tempdir().expect("tempdir");
        let pool = crate::open(dir.path()).await.expect("open");
        let connection = Connection {
            connection_id: String::from("conn-1"),
            label: String::from("database"),
            kind: ConnectionKind::Sqlite,
            endpoint: String::new(),
            credential_ref: String::new(),
            transport: ConnectionTransport::Direct,
        };
        upsert_connection(
            &pool,
            &ConnectionRow::from_connection(&connection).expect("connection row"),
        )
        .await
        .expect("connection");

        let mut policy = ProjectPolicy {
            version: 6,
            grants: vec![grant("https://example.com")],
            connection_grants: vec![connection_grant("before"), connection_grant("after")],
            context: ContextPolicy::default(),
        };
        policy.context.samples.rows = 5;
        policy.context.samples.columns = vec![String::from("order_id")];
        save_policy(&pool, &policy).await.expect("save");
        let loaded = load_policy(&pool).await.expect("load");
        assert_eq!(loaded.version, 6);
        assert_eq!(
            serde_json::to_value(&loaded.grants).expect("grants"),
            serde_json::to_value(&policy.grants).expect("grants")
        );
        assert_eq!(
            serde_json::to_value(&loaded.connection_grants).expect("connection grants"),
            serde_json::to_value(&policy.connection_grants).expect("connection grants")
        );
        assert_eq!(loaded.context, policy.context);

        assert!(ledger_types::policy::revoke(
            &mut policy,
            "http.fetch",
            "https://example.com",
            ToolCategory::OutboundDataTransfer,
        ));
        assert!(ledger_types::policy::revoke_connection(
            &mut policy,
            "conn-1",
            "orders",
            PolicyAction::Read,
        ));
        save_policy(&pool, &policy).await.expect("save revocation");
        let loaded = load_policy(&pool).await.expect("load revocation");
        assert!(loaded.grants.is_empty());
        assert!(loaded.connection_grants.is_empty());
        assert_eq!(loaded.context, policy.context);
    }

    #[tokio::test]
    async fn duplicate_full_grant_keys_are_rejected_without_losing_the_old_policy() {
        let dir = tempfile::tempdir().expect("tempdir");
        let pool = crate::open(dir.path()).await.expect("open");
        let policy = ProjectPolicy {
            version: 6,
            grants: vec![grant("https://example.com")],
            ..ProjectPolicy::default()
        };
        save_policy(&pool, &policy).await.expect("save");
        let mut duplicate = ProjectPolicy {
            grants: vec![grant("https://example.com"), grant("https://example.com")],
            ..policy.clone()
        };
        duplicate.context.samples.rows = 1;
        assert!(save_policy(&pool, &duplicate).await.is_err());
        let loaded = load_policy(&pool).await.expect("load");
        assert_eq!(loaded.grants.len(), 1);
        assert_eq!(loaded.context, policy.context);
    }
}
