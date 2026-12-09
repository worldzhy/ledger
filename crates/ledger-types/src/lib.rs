pub mod app;
pub mod capabilities;
pub mod compute;
pub mod conversation;
pub mod data;
pub mod path;
pub mod policy;
pub mod project;
pub mod run;
pub mod settings;
pub mod snapshot;
pub mod task_run;
pub mod tools;
pub mod trace;

pub use app::*;
pub use capabilities::*;
pub use compute::*;
pub use conversation::*;
pub use data::*;
pub use project::*;
pub use run::*;
pub use settings::*;
pub use snapshot::*;
pub use task_run::*;
pub use tools::*;
pub use trace::*;

/// RFC 3339 timestamp with millisecond precision, used by every persisted
/// record. Single source for the settings and workspace layers.
pub fn now() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

/// Session, call and run identifiers are used as directory names, so they
/// must be strictly limited. The settings and workspace layers wrap this
/// predicate with their own error types.
pub fn is_valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id.chars().all(|character| {
            character.is_ascii_alphanumeric() || character == '-' || character == '_'
        })
}

#[cfg(test)]
mod id_tests {
    #[test]
    fn valid_ids_accept_directory_safe_names() {
        assert!(super::is_valid_id("20260101-120000-abcd1234"));
        assert!(super::is_valid_id("call_01"));
        assert!(!super::is_valid_id(""));
        assert!(!super::is_valid_id("../escape"));
        assert!(!super::is_valid_id("a/b"));
        assert!(!super::is_valid_id(&"x".repeat(65)));
    }
}
