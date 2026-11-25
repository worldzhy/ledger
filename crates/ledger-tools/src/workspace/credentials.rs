use std::collections::HashMap;
use std::sync::Mutex;

use crate::error::ToolError;

/// Reads and writes secrets. The concrete store is the OS keychain; tests use
/// the in-memory implementation.
pub trait CredentialStore: Send + Sync {
    fn get(&self, reference: &str) -> Result<String, ToolError>;
    fn set(&self, reference: &str, secret: &str) -> Result<(), ToolError>;
    fn delete(&self, reference: &str) -> Result<(), ToolError>;
}

pub struct KeychainStore {
    service: String,
}

impl KeychainStore {
    pub fn new() -> Self {
        Self {
            service: String::from("ledger"),
        }
    }

    fn entry(&self, reference: &str) -> Result<keyring::Entry, ToolError> {
        if reference.is_empty() {
            return Err(ToolError::Unauthorized(String::from(
                "credential reference is empty",
            )));
        }
        keyring::Entry::new(&self.service, reference)
            .map_err(|error| ToolError::Credential(error.to_string()))
    }
}

impl Default for KeychainStore {
    fn default() -> Self {
        Self::new()
    }
}

impl CredentialStore for KeychainStore {
    fn get(&self, reference: &str) -> Result<String, ToolError> {
        match self.entry(reference)?.get_password() {
            Ok(secret) => Ok(secret),
            Err(keyring::Error::NoEntry) => Err(ToolError::Unauthorized(String::from(
                "credential is not stored in the keychain",
            ))),
            Err(error) => Err(ToolError::Credential(error.to_string())),
        }
    }

    fn set(&self, reference: &str, secret: &str) -> Result<(), ToolError> {
        self.entry(reference)?
            .set_password(secret)
            .map_err(|error| ToolError::Credential(error.to_string()))
    }

    fn delete(&self, reference: &str) -> Result<(), ToolError> {
        match self.entry(reference)?.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(error) => Err(ToolError::Credential(error.to_string())),
        }
    }
}

#[derive(Default)]
pub struct MemoryStore {
    values: Mutex<HashMap<String, String>>,
}

impl CredentialStore for MemoryStore {
    fn get(&self, reference: &str) -> Result<String, ToolError> {
        self.values
            .lock()
            .map_err(|_| ToolError::Credential(String::from("lock poisoned")))?
            .get(reference)
            .cloned()
            .ok_or_else(|| ToolError::Unauthorized(String::from("credential is not stored")))
    }

    fn set(&self, reference: &str, secret: &str) -> Result<(), ToolError> {
        self.values
            .lock()
            .map_err(|_| ToolError::Credential(String::from("lock poisoned")))?
            .insert(reference.to_string(), secret.to_string());
        Ok(())
    }

    fn delete(&self, reference: &str) -> Result<(), ToolError> {
        self.values
            .lock()
            .map_err(|_| ToolError::Credential(String::from("lock poisoned")))?
            .remove(reference);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memory_store_round_trips_and_deletes() {
        let store = MemoryStore::default();
        assert!(store.get("missing").is_err());
        store.set("ref", "secret").expect("set");
        assert_eq!(store.get("ref").expect("get"), "secret");
        store.delete("ref").expect("delete");
        assert!(store.get("ref").is_err());
    }
}
