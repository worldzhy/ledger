use super::*;
use ledger_error_codes::ErrorCode;
use ledger_types::{
    ConnectorSource, DatasetRef, ExecutionMode, ExtractNodeConfig, GraphEdge, GraphNode, InputPort,
    LoadNodeConfig, OutputPort, TaskGraph, TransformInput, TransformNodeConfig, TransformSpec,
};

fn extract_node_for_topology(id: &str) -> GraphNode {
    GraphNode::Extract(ExtractNodeConfig {
        id: id.to_string(),
        connector: ConnectorSource::Connector {
            connection_id: String::from("conn"),
            resource: String::from("public.customers"),
        },
        output: OutputPort {
            name: String::from("main"),
            dataset_ref: None,
        },
    })
}

#[test]
fn topo_order_handles_simple_two_node_graph() {
    let graph = TaskGraph {
        nodes: vec![
            GraphNode::Load(LoadNodeConfig {
                id: "load-1".into(),
                input: InputPort::Upstream {
                    from_node: "transform-1".into(),
                },
                delivery: ledger_types::DeliverPlan {
                    connection_id: "conn".into(),
                    target_table: "public.customers".into(),
                    strategy: ledger_types::WriteStrategy::UpdateListed,
                    match_keys: vec![],
                    column_map: vec![],
                },
            }),
            GraphNode::Transform(TransformNodeConfig {
                id: "transform-1".into(),
                inputs: vec![TransformInput {
                    table: DatasetRef::Backup {
                        backup_id: "bak-1".into(),
                        sha256: "abc".into(),
                    },
                    alias: None,
                }],
                transform: TransformSpec::Script {
                    script_id: "transform".into(),
                },
                requires_review: false,
                reviewable_columns: Vec::new(),
                output: ledger_types::OutputPort {
                    name: "main".into(),
                    dataset_ref: None,
                },
            }),
        ],
        edges: vec![], // transform has Dataset input → no edge
    };

    let order = topological_order(&graph).expect("topo");
    // Alphabetical: load-1 < transform-1, both indegree zero, so load
    // drains first via the sorted VecDeque.
    assert_eq!(order, vec!["load-1", "transform-1"]);
}

#[test]
fn topo_order_handles_three_node_with_edges() {
    let graph = TaskGraph {
        nodes: vec![
            GraphNode::Transform(TransformNodeConfig {
                id: "t".into(),
                inputs: Vec::new(),
                transform: TransformSpec::Script {
                    script_id: "transform".into(),
                },
                requires_review: false,
                reviewable_columns: Vec::new(),
                output: ledger_types::OutputPort {
                    name: "main".into(),
                    dataset_ref: None,
                },
            }),
            GraphNode::Extract(ledger_types::ExtractNodeConfig {
                id: "e".into(),
                connector: ledger_types::ConnectorSource::Connector {
                    connection_id: "conn".into(),
                    resource: "r".into(),
                },
                output: ledger_types::OutputPort {
                    name: "main".into(),
                    dataset_ref: None,
                },
            }),
            GraphNode::Load(LoadNodeConfig {
                id: "l".into(),
                input: InputPort::Upstream {
                    from_node: "t".into(),
                },
                delivery: ledger_types::DeliverPlan {
                    connection_id: "conn".into(),
                    target_table: "public.x".into(),
                    strategy: ledger_types::WriteStrategy::UpdateListed,
                    match_keys: vec![],
                    column_map: vec![],
                },
            }),
        ],
        edges: vec![
            ledger_types::GraphEdge {
                from_node: "e".into(),
                to_node: "t".into(),
            },
            ledger_types::GraphEdge {
                from_node: "t".into(),
                to_node: "l".into(),
            },
        ],
    };

    let order = topological_order(&graph).expect("topo");
    assert_eq!(order, vec!["e", "t", "l"]);
}

#[test]
fn topo_order_reports_an_unknown_from_node_as_invalid_request() {
    let graph = TaskGraph {
        nodes: vec![extract_node_for_topology("present")],
        edges: vec![GraphEdge {
            from_node: String::from("missing"),
            to_node: String::from("present"),
        }],
    };

    let error = topological_order(&graph).expect_err("unknown from_node must fail");
    assert_eq!(error.error_code(), ErrorCode::InvalidRequest);
    assert!(error.to_string().contains("unknown node `missing`"));
    assert!(!error.to_string().contains("cycle"));
}

#[test]
fn topo_order_still_rejects_a_real_cycle() {
    let graph = TaskGraph {
        nodes: vec![extract_node_for_topology("extract-1")],
        edges: vec![GraphEdge {
            from_node: String::from("extract-1"),
            to_node: String::from("extract-1"),
        }],
    };

    let error = topological_order(&graph).expect_err("cycle must fail");
    assert!(error.to_string().contains("cycle"));
}

#[test]
fn a_stepwise_run_pauses_only_while_a_node_remains() {
    assert!(should_pause_after(ExecutionMode::Stepwise, 1, 3));
    // The last node completes the graph; a pause here would look stuck.
    assert!(!should_pause_after(ExecutionMode::Stepwise, 3, 3));
    // A full run never pauses.
    assert!(!should_pause_after(ExecutionMode::Full, 1, 3));
}
