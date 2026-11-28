//! Connector implementations loaded by this host process.

use std::sync::Arc;

use ledger_types::ConnectionKind;

use crate::connector::Connector;

/// Connectors compiled into this host binary.
///
/// The control plane never loads these implementations (ADR-012 decision
/// three); it only knows the kinds reported by `Health`.
///
/// A registry holds at least one connector and at most one per kind: an empty
/// host can serve nothing, and two connectors of one kind would leave
/// `Health` and dispatch disagreeing about who answers.
pub struct Registry {
    connectors: Vec<Arc<dyn Connector>>,
}

impl Registry {
    /// `None` when `connectors` is empty or two of them claim one kind; the
    /// process must then refuse to start instead of answering requests with a
    /// guess (ADR-012 decision three).
    pub fn new(connectors: Vec<Arc<dyn Connector>>) -> Option<Self> {
        if connectors.is_empty() {
            return None;
        }
        let mut kinds = Vec::with_capacity(connectors.len());
        for connector in &connectors {
            let kind = connector.kind();
            if kinds.contains(&kind) {
                return None;
            }
            kinds.push(kind);
        }
        Some(Self { connectors })
    }

    pub fn find(&self, kind: ConnectionKind) -> Option<&Arc<dyn Connector>> {
        self.connectors
            .iter()
            .find(|connector| connector.kind() == kind)
    }

    /// Served kinds in declaration order, so `Health` does not depend on the
    /// order connectors were registered in.
    pub fn kinds(&self) -> Vec<ConnectionKind> {
        let mut kinds: Vec<ConnectionKind> = self
            .connectors
            .iter()
            .map(|connector| connector.kind())
            .collect();
        kinds.sort();
        kinds
    }
}
