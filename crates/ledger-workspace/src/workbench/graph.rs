//! Builds the read-only trace graph from recorded tool calls, runs and
//! transform results (ADR-005, ADR-016). Only facts present in the records are
//! used; reads performed by processes inside the container cannot be observed
//! and are never inferred.

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use ledger_types::{
    ArtifactChange, DatasetRef, RunRecord, ToolCallRecord, TraceEdge, TraceEdgeKind, TraceGraph,
    TraceNode, TraceNodeKind, TransformKind, TransformRecord, TransformStatus,
};

const LABEL_LIMIT: usize = 96;

/// Derives the graph from the given records. Pure: the caller decides which
/// calls, runs and transforms to include.
pub fn build(
    tool_calls: &[ToolCallRecord],
    runs: &[RunRecord],
    transforms: &[TransformRecord],
) -> TraceGraph {
    let known_runs: BTreeSet<&str> = runs.iter().map(|run| run.id.as_str()).collect();
    let known_transforms: BTreeSet<&str> = transforms
        .iter()
        .map(|transform| transform.transform_id.as_str())
        .collect();
    let mut nodes: BTreeMap<String, TraceNode> = BTreeMap::new();
    let mut edges: Vec<TraceEdge> = Vec::new();

    for call in tool_calls {
        let call_id = call_node_id(call);
        nodes.entry(call_id.clone()).or_insert_with(|| TraceNode {
            id: call_id.clone(),
            kind: TraceNodeKind::ToolCall,
            label: call.tool.clone(),
            detail: if call.target.is_empty() {
                truncate(&call.request_summary)
            } else {
                truncate(&call.target)
            },
        });

        match call.tool.as_str() {
            "project_dir.read" => {
                if !call.target.is_empty() {
                    let file = file_node(&mut nodes, &call.target, "工作区文件");
                    push(
                        &mut edges,
                        file,
                        call_id.clone(),
                        TraceEdgeKind::Consumed,
                        format!("读取 {}", call.target),
                    );
                }
            }
            "project_dir.write" => {
                if !call.target.is_empty() {
                    let file = file_node(&mut nodes, &call.target, "工作区文件");
                    push(
                        &mut edges,
                        call_id.clone(),
                        file,
                        TraceEdgeKind::Produced,
                        format!("写入 {}", call.target),
                    );
                }
            }
            _ => {
                if let Some(path) = call
                    .artifact_path
                    .as_deref()
                    .filter(|path| !path.is_empty())
                {
                    let file = file_node(&mut nodes, path, "工作区文件");
                    push(
                        &mut edges,
                        call_id.clone(),
                        file,
                        TraceEdgeKind::Produced,
                        format!("保存 {path}"),
                    );
                }
            }
        }

        // Only link runs that are part of this graph; the run list is bounded
        // while the audit log is not.
        if let Some(run_id) = call.run_id.as_deref().filter(|id| known_runs.contains(id)) {
            push(
                &mut edges,
                call_id,
                run_node_id(run_id),
                TraceEdgeKind::Triggered,
                format!("发起运行 {run_id}"),
            );
        }
    }

    for run in runs {
        let run_id = run_node_id(&run.id);
        nodes.entry(run_id.clone()).or_insert_with(|| TraceNode {
            id: run_id.clone(),
            kind: TraceNodeKind::Run,
            label: truncate(&run.command),
            detail: run_detail(run),
        });
        for artifact in &run.artifacts {
            let file = file_node(
                &mut nodes,
                &artifact.path,
                &format!("{} 字节", artifact.size_bytes),
            );
            let (kind, detail) = match artifact.change {
                ArtifactChange::Created => {
                    (TraceEdgeKind::Produced, format!("新增 {}", artifact.path))
                }
                ArtifactChange::Modified => {
                    (TraceEdgeKind::Changed, format!("修改 {}", artifact.path))
                }
                ArtifactChange::Deleted => {
                    (TraceEdgeKind::Changed, format!("删除 {}", artifact.path))
                }
            };
            push(&mut edges, run_id.clone(), file, kind, detail);
        }
    }

    // Transform results are nodes beside runs and files: the run that produced
    // them points at them, and their content-fixed inputs point into them
    // (ADR-016 decisions one and six).
    for transform in transforms {
        let node_id = transform_node_id(&transform.transform_id);
        nodes.entry(node_id.clone()).or_insert_with(|| TraceNode {
            id: node_id.clone(),
            kind: TraceNodeKind::Transform,
            label: transform_label(transform),
            detail: transform_detail(transform),
        });

        if let Some(run_id) = transform
            .parent_run_id
            .as_deref()
            .filter(|id| known_runs.contains(id))
        {
            push(
                &mut edges,
                run_node_id(run_id),
                node_id.clone(),
                TraceEdgeKind::Produced,
                format!("产出变换结果 {}", transform.name),
            );
        }

        for input in &transform.inputs {
            match &input.table {
                DatasetRef::ProjectFile { path, .. } => {
                    let file = file_node(&mut nodes, path, "工作区文件");
                    push(
                        &mut edges,
                        file,
                        node_id.clone(),
                        TraceEdgeKind::Consumed,
                        format!("读取 {path}"),
                    );
                }
                DatasetRef::TransformResult { transform_id, .. }
                    if known_transforms.contains(transform_id.as_str()) =>
                {
                    push(
                        &mut edges,
                        transform_node_id(transform_id),
                        node_id.clone(),
                        TraceEdgeKind::Consumed,
                        format!("使用变换结果 {transform_id}"),
                    );
                }
                // Extractions and backups are records, not files in the graph;
                // no edge is invented for them.
                _ => {}
            }
        }
    }

    edges.sort_by(|left, right| {
        (&left.from, &left.to, left.kind).cmp(&(&right.from, &right.to, right.kind))
    });
    edges.dedup_by(|left, right| {
        left.from == right.from && left.to == right.to && left.kind == right.kind
    });

    TraceGraph {
        nodes: nodes.into_values().collect(),
        edges,
    }
}

/// Builds the declared lineage for one task run. Only transforms produced by
/// that run are roots; their upstream transform and file ancestors provide
/// context without pulling in unrelated workspace executions.
pub fn for_task_run(task_run_id: &str, transforms: &[TransformRecord]) -> TraceGraph {
    let graph = build(&[], &[], transforms);
    let mut included: BTreeSet<String> = transforms
        .iter()
        .filter(|transform| transform.parent_run_id.as_deref() == Some(task_run_id))
        .map(|transform| transform_node_id(&transform.transform_id))
        .collect();
    let mut pending: VecDeque<String> = included.iter().cloned().collect();

    while let Some(node_id) = pending.pop_front() {
        for edge in graph.edges.iter().filter(|edge| edge.to == node_id) {
            if included.insert(edge.from.clone()) {
                pending.push_back(edge.from.clone());
            }
        }
    }

    TraceGraph {
        nodes: graph
            .nodes
            .into_iter()
            .filter(|node| included.contains(&node.id))
            .collect(),
        edges: graph
            .edges
            .into_iter()
            .filter(|edge| included.contains(&edge.from) && included.contains(&edge.to))
            .collect(),
    }
}

fn call_node_id(call: &ToolCallRecord) -> String {
    format!("call:{}:{}", call.session_id, call.id)
}

fn run_node_id(run_id: &str) -> String {
    format!("run:{run_id}")
}

fn transform_node_id(transform_id: &str) -> String {
    format!("transform:{transform_id}")
}

fn file_node(nodes: &mut BTreeMap<String, TraceNode>, path: &str, detail: &str) -> String {
    let id = format!("file:{path}");
    nodes.entry(id.clone()).or_insert_with(|| TraceNode {
        id: id.clone(),
        kind: TraceNodeKind::Artifact,
        label: path.to_string(),
        detail: detail.to_string(),
    });
    id
}

fn push(edges: &mut Vec<TraceEdge>, from: String, to: String, kind: TraceEdgeKind, detail: String) {
    edges.push(TraceEdge {
        from,
        to,
        kind,
        detail,
    });
}

fn run_detail(run: &RunRecord) -> String {
    let status = match (run.timed_out, run.exit_code) {
        (true, _) => String::from("超时"),
        (false, Some(code)) => format!("退出码 {code}"),
        (false, None) => String::from("没有退出码"),
    };
    format!("{status} · {}", run.started_at)
}

/// Node label: an ad-hoc transform has no node name, so it is labelled by the
/// first line of the SQL it ran.
fn transform_label(transform: &TransformRecord) -> String {
    if transform.kind == TransformKind::Adhoc {
        return truncate(
            transform
                .implementation
                .lines()
                .next()
                .unwrap_or(&transform.name),
        );
    }
    truncate(&transform.name)
}

fn transform_detail(transform: &TransformRecord) -> String {
    let status = match transform.status {
        TransformStatus::Succeeded => "成功",
        TransformStatus::Failed => "失败",
    };
    let mut detail = status.to_string();
    if let Some(rows) = transform.row_count {
        detail.push_str(&format!(" · {rows} 行"));
    }
    if let Some(counts) = transform
        .review_counts
        .filter(|counts| counts.review_pending + counts.resolution_pending > 0)
    {
        detail.push_str(&format!(
            " · 待复核 {}",
            counts.review_pending + counts.resolution_pending
        ));
    }
    detail.push_str(&format!(" · {}", transform.started_at));
    detail
}

fn truncate(text: &str) -> String {
    let flat = text.trim().replace('\n', " ");
    let mut value: String = flat.chars().take(LABEL_LIMIT).collect();
    if flat.chars().count() > LABEL_LIMIT {
        value.push('…');
    }
    value
}

#[cfg(test)]
mod tests {
    use super::*;
    use ledger_types::{
        Artifact, EngineKind, Initiator, NetworkPolicy, OutputStream, ResourceLimits, ToolCategory,
        ToolStatus, TransformInput,
    };

    fn stream() -> OutputStream {
        OutputStream {
            path: String::from("/tmp/stdout.log"),
            inline: None,
            bytes: 0,
        }
    }

    fn call(id: &str, tool: &str, target: &str) -> ToolCallRecord {
        ToolCallRecord {
            id: id.to_string(),
            tool: tool.to_string(),
            target: target.to_string(),
            category: ToolCategory::InboundRead,
            request_summary: String::new(),
            request_hash: String::new(),
            approval: None,
            authorization: None,
            status: ToolStatus::Succeeded,
            bytes_in: 0,
            bytes_out: 0,
            artifact_path: None,
            artifact_hash: None,
            row_count: None,
            error_code: None,
            error_message: None,
            started_at: String::from("2026-11-23T00:00:00Z"),
            finished_at: String::from("2026-11-23T00:00:01Z"),
            duration_ms: 1,
            session_id: String::from("s1"),
            run_id: None,
            task_run_id: None,
        }
    }

    fn run(id: &str, artifacts: Vec<Artifact>) -> RunRecord {
        RunRecord {
            id: id.to_string(),
            started_at: String::from("2026-11-23T00:00:00Z"),
            finished_at: String::from("2026-11-23T00:00:02Z"),
            duration_ms: 2000,
            engine: EngineKind::Docker,
            engine_version: String::from("28.5.1"),
            image: String::from("ledger-base"),
            image_digest: String::from("sha256:aaa"),
            mounts: Vec::new(),
            network: NetworkPolicy::Disabled,
            limits: ResourceLimits::default(),
            command: String::from("python3 build.py"),
            task_id: None,
            working_directory: String::from("/project_dir"),
            exit_code: Some(0),
            timed_out: false,
            stdout: stream(),
            stderr: stream(),
            artifacts,
            content_hash: String::from("abc"),
            dependency_lock_hash: None,
            snapshot: None,
            dependencies: None,
            verification: None,
            deliver: None,
        }
    }

    fn artifact(path: &str, change: ArtifactChange) -> Artifact {
        Artifact {
            path: path.to_string(),
            size_bytes: 10,
            content_hash: String::from("def"),
            change,
        }
    }

    #[test]
    fn read_and_write_calls_touch_files() {
        let mut read = call("c1", "project_dir.read", "data/in.csv");
        read.category = ToolCategory::InboundRead;
        let mut write = call("c2", "project_dir.write", "scripts/build.py");
        write.category = ToolCategory::OutboundDataTransfer;
        let graph = build(&[read, write], &[], &[]);

        assert_eq!(graph.nodes.len(), 4);
        assert_eq!(graph.edges.len(), 2);
        assert!(graph.edges.iter().any(|edge| {
            edge.kind == TraceEdgeKind::Consumed
                && edge.from == "file:data/in.csv"
                && edge.to == "call:s1:c1"
        }));
        assert!(graph.edges.iter().any(|edge| {
            edge.kind == TraceEdgeKind::Produced
                && edge.from == "call:s1:c2"
                && edge.to == "file:scripts/build.py"
        }));
    }

    #[test]
    fn run_calls_link_to_runs_and_artifacts() {
        let mut run_call = call("c1", "compute.run", "project_dir");
        run_call.category = ToolCategory::Execute;
        run_call.run_id = Some(String::from("r1"));
        let mut orphan = call("c2", "compute.run", "project_dir");
        orphan.run_id = Some(String::from("missing"));

        let record = run(
            "r1",
            vec![
                artifact("out/report.xlsx", ArtifactChange::Created),
                artifact("out/summary.csv", ArtifactChange::Modified),
                artifact("out/obsolete.csv", ArtifactChange::Deleted),
            ],
        );
        let graph = build(&[run_call, orphan], &[record], &[]);

        assert!(graph
            .edges
            .iter()
            .any(|edge| edge.kind == TraceEdgeKind::Triggered
                && edge.from == "call:s1:c1"
                && edge.to == "run:r1"));
        assert!(graph
            .edges
            .iter()
            .any(|edge| edge.kind == TraceEdgeKind::Produced
                && edge.from == "run:r1"
                && edge.to == "file:out/report.xlsx"));
        assert!(graph
            .edges
            .iter()
            .any(|edge| edge.kind == TraceEdgeKind::Changed
                && edge.from == "run:r1"
                && edge.to == "file:out/summary.csv"));
        assert!(graph.edges.iter().any(|edge| {
            edge.kind == TraceEdgeKind::Changed
                && edge.from == "run:r1"
                && edge.to == "file:out/obsolete.csv"
                && edge.detail == "删除 out/obsolete.csv"
        }));
        // A run id outside the graph must not produce a dangling edge.
        assert!(!graph.edges.iter().any(|edge| edge.to == "run:missing"));
    }

    fn transform(
        id: &str,
        run_id: Option<&str>,
        inputs: Vec<TransformInput>,
        requires_review: bool,
    ) -> TransformRecord {
        TransformRecord {
            transform_id: id.to_string(),
            kind: ledger_types::TransformKind::Declared,
            node_id: Some(String::from("phone-normalize")),
            parent_run_id: run_id.map(str::to_string),
            name: String::from("phone normalize"),
            implementation: String::from("SELECT 1"),
            script_hash: String::from("s"),
            requires_review,
            reviewable_columns: Vec::new(),
            inputs,
            schema: None,
            row_count: Some(12),
            bytes: None,
            result_hash: Some(String::from("r")),
            semantic_hash: Some(String::from("l")),
            evidence_hash: None,
            review_counts: None,
            status: TransformStatus::Succeeded,
            error_code: None,
            initiated_by: Initiator::Manual,
            retry_of: None,
            max_rows: None,
            started_at: String::from("2026-11-23T00:00:00Z"),
            finished_at: String::from("2026-11-23T00:00:05Z"),
        }
    }

    #[test]
    fn transforms_link_runs_and_inputs() {
        let record = run("r1", Vec::new());
        let produced = transform(
            "a1",
            Some("r1"),
            vec![TransformInput {
                table: DatasetRef::ProjectFile {
                    path: String::from("data/in.csv"),
                    sha256: String::from("x"),
                },
                alias: None,
            }],
            true,
        );
        let derived = transform(
            "a2",
            Some("missing"),
            vec![TransformInput {
                table: DatasetRef::TransformResult {
                    transform_id: String::from("a1"),
                    semantic_hash: String::from("l"),
                },
                alias: None,
            }],
            false,
        );
        let graph = build(&[], &[record], &[produced, derived]);

        assert!(graph.nodes.iter().any(|node| {
            node.id == "transform:a1"
                && node.kind == TraceNodeKind::Transform
                && node.label == "phone normalize"
        }));
        assert!(graph
            .edges
            .iter()
            .any(|edge| edge.kind == TraceEdgeKind::Produced
                && edge.from == "run:r1"
                && edge.to == "transform:a1"));
        assert!(graph
            .edges
            .iter()
            .any(|edge| edge.kind == TraceEdgeKind::Consumed
                && edge.from == "file:data/in.csv"
                && edge.to == "transform:a1"));
        assert!(graph
            .edges
            .iter()
            .any(|edge| edge.kind == TraceEdgeKind::Consumed
                && edge.from == "transform:a1"
                && edge.to == "transform:a2"));
        // The missing producing run leaves the transform without a run edge.
        assert!(!graph.edges.iter().any(|edge| edge.to == "run:missing"));
        assert!(!graph
            .edges
            .iter()
            .any(|edge| edge.from == "run:missing" && edge.to == "transform:a2"));
    }

    #[test]
    fn task_run_trace_contains_only_run_outputs_and_their_ancestors() {
        let upstream = transform(
            "upstream",
            Some("old-run"),
            vec![TransformInput {
                table: DatasetRef::ProjectFile {
                    path: String::from("data/in.csv"),
                    sha256: String::from("x"),
                },
                alias: None,
            }],
            false,
        );
        let current = transform(
            "current",
            Some("selected-run"),
            vec![TransformInput {
                table: DatasetRef::TransformResult {
                    transform_id: String::from("upstream"),
                    semantic_hash: String::from("l"),
                },
                alias: None,
            }],
            false,
        );
        let unrelated = transform("unrelated", Some("other-run"), Vec::new(), false);

        let graph = for_task_run("selected-run", &[upstream, current, unrelated]);
        let ids: BTreeSet<&str> = graph.nodes.iter().map(|node| node.id.as_str()).collect();

        assert_eq!(
            ids,
            BTreeSet::from([
                "transform:current",
                "transform:upstream",
                "file:data/in.csv"
            ])
        );
        assert_eq!(graph.edges.len(), 2);
    }

    #[test]
    fn repeated_reads_share_one_file_node() {
        let first = call("c1", "project_dir.read", "data/in.csv");
        let second = call("c2", "project_dir.read", "data/in.csv");
        let graph = build(&[first, second], &[], &[]);

        assert_eq!(graph.nodes.len(), 3);
        assert_eq!(
            graph
                .nodes
                .iter()
                .filter(|node| node.id == "file:data/in.csv")
                .count(),
            1
        );
        assert_eq!(graph.edges.len(), 2);
    }
}
