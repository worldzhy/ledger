use std::collections::HashMap;
use std::sync::Mutex;

use crate::error::DataError;
use crate::store;

/// Reads and writes secrets. The concrete store is the OS keychain; tests use
/// the in-memory implementation.
pub trait CredentialStore: Send + Sync {
    fn get(&self, reference: &str) -> Result<String, DataError>;
    fn set(&self, reference: &str, secret: &str) -> Result<(), DataError>;
    fn delete(&self, reference: &str) -> Result<(), DataError>;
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

    fn entry(&self, reference: &str) -> Result<keyring::Entry, DataError> {
        if reference.is_empty() {
            return Err(DataError::Unauthorized(String::from(
                "credential reference is empty",
            )));
        }
        keyring::Entry::new(&self.service, reference)
            .map_err(|error| DataError::Credential(error.to_string()))
    }
}

impl Default for KeychainStore {
    fn default() -> Self {
        Self::new()
    }
}

impl CredentialStore for KeychainStore {
    fn get(&self, reference: &str) -> Result<String, DataError> {
        match self.entry(reference)?.get_password() {
            Ok(secret) => Ok(secret),
            Err(keyring::Error::NoEntry) => Err(DataError::Unauthorized(String::from(
                "credential is not stored in the keychain",
            ))),
            Err(error) => Err(DataError::Credential(error.to_string())),
        }
    }

    fn set(&self, reference: &str, secret: &str) -> Result<(), DataError> {
        self.entry(reference)?
            .set_password(secret)
            .map_err(|error| DataError::Credential(error.to_string()))
    }

    fn delete(&self, reference: &str) -> Result<(), DataError> {
        match self.entry(reference)?.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(error) => Err(DataError::Credential(error.to_string())),
        }
    }
}

#[derive(Default)]
pub struct MemoryStore {
    values: Mutex<HashMap<String, String>>,
}

impl CredentialStore for MemoryStore {
    fn get(&self, reference: &str) -> Result<String, DataError> {
        self.values
            .lock()
            .map_err(|_| DataError::Credential(String::from("lock poisoned")))?
            .get(reference)
            .cloned()
            .ok_or_else(|| DataError::Unauthorized(String::from("credential is not stored")))
    }

    fn set(&self, reference: &str, secret: &str) -> Result<(), DataError> {
        self.values
            .lock()
            .map_err(|_| DataError::Credential(String::from("lock poisoned")))?
            .insert(reference.to_string(), secret.to_string());
        Ok(())
    }

    fn delete(&self, reference: &str) -> Result<(), DataError> {
        self.values
            .lock()
            .map_err(|_| DataError::Credential(String::from("lock poisoned")))?
            .remove(reference);
        Ok(())
    }
}

/// Binds a permanent grant to the actual destination, so editing a profile's
/// address, endpoint or credential invalidates existing approvals instead of
/// inheriting them. SQL profiles keep their old fingerprint because their
/// endpoint is empty and the DSN alone identifies the destination.
///
/// Lives alongside credentials because the input `material` is the credential
/// material the fingerprint is derived from.
pub fn destination_key(profile: &str, endpoint: &str, material: &str) -> String {
    let hash = if endpoint.is_empty() {
        store::sha256_hex(material.as_bytes())
    } else {
        store::sha256_hex(format!("{endpoint}\0{material}").as_bytes())
    };
    format!("{profile}#{}", &hash[..12])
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
