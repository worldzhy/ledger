//! Synchronous catalog repository facade for hosts and connector callers.

use std::path::Path;

use ledger_types::Catalog;

use crate::{validate_id, SettingsError};

pub fn load(project_dir: &Path, connection_id: &str) -> Result<Option<Catalog>, SettingsError> {
    validate_id(connection_id)?;
    let connection_id = connection_id.to_string();
    Ok(ledger_db::run_sync(project_dir, move |pool| {
        Box::pin(async move { ledger_db::get_catalog(&pool, &connection_id).await })
    })?)
}

/// Atomically replaces the catalog and all resources of one saved connection.
pub fn replace(project_dir: &Path, catalog: &Catalog) -> Result<(), SettingsError> {
    validate_id(&catalog.connection_id)?;
    let catalog = catalog.clone();
    ledger_db::run_sync(project_dir, move |pool| {
        Box::pin(async move { ledger_db::replace_catalog(&pool, &catalog).await })
    })?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use ledger_types::{Connection, ConnectionKind, ConnectionTransport};

    #[test]
    fn catalog_facade_uses_only_the_project_database() {
        let directory = tempfile::tempdir().expect("temp dir");
        let project_dir = directory.path();
        let connection = Connection {
            connection_id: String::from("conn-1"),
            label: String::from("database"),
            kind: ConnectionKind::Sqlite,
            endpoint: String::new(),
            credential_ref: String::new(),
            transport: ConnectionTransport::Direct,
        };
        crate::config::save_connection(project_dir, &connection).expect("connection");
        let catalog = Catalog {
            connection_id: connection.connection_id,
            resources: Vec::new(),
            discovered_at: String::from("2026-12-09T00:00:00Z"),
            fingerprint: String::from("fingerprint"),
        };
        replace(project_dir, &catalog).expect("replace");
        assert_eq!(load(project_dir, "conn-1").expect("load"), Some(catalog));
        assert!(project_dir.join(".ledger/ledger.db").is_file());
    }
}
