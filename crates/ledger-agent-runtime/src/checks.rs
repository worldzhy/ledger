//! Declarative project checks (ADR-009).
//!
//! The rule file is captured before a run starts, so rewriting it mid-run
//! cannot change the verdict. Rules only describe data relationships; they
//! never execute arbitrary code.

use std::collections::HashSet;
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::time::Instant;

use chrono::{SecondsFormat, Utc};
use ledger_types::{CheckRuleResult, CheckStatus, VerificationResult};
use serde::Deserialize;
use sha2::{Digest, Sha256};

use crate::error::AgentRuntimeError;

/// Project-level check list at the workspace root.
pub const CHECKS_FILE: &str = "ledger.checks.json";
const FLOAT_TOLERANCE: f64 = 1e-6;

/// Rules captured in memory before the run starts. The canonical JSON is
/// persisted with the run verification; no run-directory copy is created.
#[derive(Debug, Clone)]
pub struct PreparedChecks {
    pub rules_hash: String,
    pub rules_snapshot: String,
    source: Vec<u8>,
}

/// Captures `ledger.checks.json`, if present.
pub fn prepare(root: &Path) -> Result<Option<PreparedChecks>, AgentRuntimeError> {
    let source = root.join(CHECKS_FILE);
    if !source.is_file() {
        return Ok(None);
    }
    let bytes = fs::read(&source)?;
    let rules_snapshot = match serde_json::from_slice::<serde_json::Value>(&bytes) {
        Ok(value) => serde_json::to_string(&value)?,
        Err(_) => String::from("null"),
    };
    Ok(Some(PreparedChecks {
        rules_hash: sha256(&bytes),
        rules_snapshot,
        source: bytes,
    }))
}

/// Evaluates captured rules against logical files in the supplied Generated
/// staging directory (or another explicit logical-file root in tests).
pub fn evaluate(root: &Path, prepared: &PreparedChecks) -> VerificationResult {
    let started = Instant::now();
    let evaluated_at = Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true);

    let file = match serde_json::from_slice::<ChecksFile>(&prepared.source) {
        Ok(file) => file,
        Err(error) => {
            return verdict(
                prepared,
                evaluated_at,
                started,
                vec![error_rule(
                    0,
                    "checks",
                    CHECKS_FILE,
                    format!("规则文件无法解析：{error}"),
                )],
            )
        }
    };

    let mut results = Vec::new();
    if file.rules.is_empty() {
        results.push(error_rule(
            0,
            "checks",
            CHECKS_FILE,
            String::from("规则清单为空，无法判定可信"),
        ));
    }
    for (index, rule) in file.rules.iter().enumerate() {
        results.push(evaluate_one(root, index, rule));
    }
    verdict(prepared, evaluated_at, started, results)
}

fn verdict(
    prepared: &PreparedChecks,
    evaluated_at: String,
    started: Instant,
    rules: Vec<CheckRuleResult>,
) -> VerificationResult {
    VerificationResult {
        rules_hash: prepared.rules_hash.clone(),
        rules_snapshot: prepared.rules_snapshot.clone(),
        applicable: true,
        passed: !rules.is_empty() && rules.iter().all(|rule| rule.status == CheckStatus::Passed),
        evaluated_at,
        duration_ms: started.elapsed().as_millis() as u64,
        rules,
    }
}

#[derive(Debug, Deserialize)]
struct ChecksFile {
    #[serde(default)]
    rules: Vec<Rule>,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
enum Rule {
    RowCount {
        file: String,
        #[serde(default)]
        equals: Option<u64>,
        #[serde(default)]
        min: Option<u64>,
        #[serde(default)]
        max: Option<u64>,
    },
    RowCountConserved {
        left: String,
        right: String,
    },
    Unique {
        file: String,
        columns: Vec<String>,
    },
    NotNull {
        file: String,
        columns: Vec<String>,
    },
    Columns {
        file: String,
        columns: Vec<String>,
    },
    SumEquals {
        file: String,
        column: String,
        #[serde(default)]
        equals: Option<f64>,
        #[serde(default, rename = "otherFile")]
        other_file: Option<String>,
        #[serde(default, rename = "otherColumn")]
        other_column: Option<String>,
    },
}

enum RuleFailure {
    Mismatch(String),
    Error(String),
}

impl RuleFailure {
    fn mismatch(detail: impl Into<String>) -> Self {
        RuleFailure::Mismatch(detail.into())
    }

    fn error(detail: impl Into<String>) -> Self {
        RuleFailure::Error(detail.into())
    }
}

fn evaluate_one(root: &Path, index: usize, rule: &Rule) -> CheckRuleResult {
    let (name, target, outcome) = match rule {
        Rule::RowCount {
            file,
            equals,
            min,
            max,
        } => (
            "rowCount",
            file.clone(),
            check_row_count(root, file, *equals, *min, *max),
        ),
        Rule::RowCountConserved { left, right } => (
            "rowCountConserved",
            format!("{left} ↔ {right}"),
            check_conserved(root, left, right),
        ),
        Rule::Unique { file, columns } => (
            "unique",
            format!("{}#{}", file, columns.join(",")),
            check_unique(root, file, columns),
        ),
        Rule::NotNull { file, columns } => (
            "notNull",
            format!("{}#{}", file, columns.join(",")),
            check_not_null(root, file, columns),
        ),
        Rule::Columns { file, columns } => {
            ("columns", file.clone(), check_columns(root, file, columns))
        }
        Rule::SumEquals {
            file,
            column,
            equals,
            other_file,
            other_column,
        } => (
            "sumEquals",
            format!("{file}#{column}"),
            check_sum(
                root,
                file,
                column,
                *equals,
                other_file.as_ref(),
                other_column.as_ref(),
            ),
        ),
    };

    match outcome {
        Ok(detail) => result(index, name, target, CheckStatus::Passed, detail),
        Err(RuleFailure::Mismatch(detail)) => {
            result(index, name, target, CheckStatus::Failed, detail)
        }
        Err(RuleFailure::Error(detail)) => result(index, name, target, CheckStatus::Error, detail),
    }
}

fn result(
    index: usize,
    rule: &str,
    target: String,
    status: CheckStatus,
    detail: String,
) -> CheckRuleResult {
    CheckRuleResult {
        index,
        rule: rule.to_string(),
        target,
        status,
        detail,
    }
}

fn error_rule(
    index: usize,
    rule: &str,
    target: impl Into<String>,
    detail: String,
) -> CheckRuleResult {
    result(index, rule, target.into(), CheckStatus::Error, detail)
}

fn check_row_count(
    root: &Path,
    file: &str,
    equals: Option<u64>,
    min: Option<u64>,
    max: Option<u64>,
) -> Result<String, RuleFailure> {
    let table = load_table(root, file)?;
    let actual = table.rows.len() as u64;
    if let Some(expected) = equals {
        return if actual == expected {
            Ok(format!("{actual} 行，符合预期"))
        } else {
            Err(RuleFailure::mismatch(format!(
                "实际 {actual} 行，期望 {expected} 行"
            )))
        };
    }
    let lower = min.unwrap_or(0);
    let upper = max.unwrap_or(u64::MAX);
    if min.is_none() && max.is_none() {
        return Err(RuleFailure::error(String::from(
            "rowCount 需要 equals 或 min/max",
        )));
    }
    if actual < lower || actual > upper {
        return Err(RuleFailure::mismatch(format!(
            "实际 {actual} 行，不在 [{lower}, {upper}] 区间内"
        )));
    }
    Ok(format!("{actual} 行，落在 [{lower}, {upper}] 内"))
}

fn check_conserved(root: &Path, left: &str, right: &str) -> Result<String, RuleFailure> {
    let left_rows = load_table(root, left)?.rows.len();
    let right_rows = load_table(root, right)?.rows.len();
    if left_rows != right_rows {
        return Err(RuleFailure::mismatch(format!(
            "{left} 有 {left_rows} 行，{right} 有 {right_rows} 行"
        )));
    }
    Ok(format!("两侧均为 {left_rows} 行"))
}

fn check_unique(root: &Path, file: &str, columns: &[String]) -> Result<String, RuleFailure> {
    let table = load_table(root, file)?;
    let indexes = column_indexes(&table, file, columns)?;
    let mut seen = HashSet::new();
    for (row_index, row) in table.rows.iter().enumerate() {
        let key = indexes
            .iter()
            .map(|index| row[*index].as_str())
            .collect::<Vec<_>>()
            .join("\u{1f}");
        if !seen.insert(key.clone()) {
            return Err(RuleFailure::mismatch(format!(
                "第 {} 条数据的 {} 重复：{key}",
                row_index + 1,
                columns.join(",")
            )));
        }
    }
    Ok(format!(
        "{} 条数据的 {} 均唯一",
        table.rows.len(),
        columns.join(",")
    ))
}

fn check_not_null(root: &Path, file: &str, columns: &[String]) -> Result<String, RuleFailure> {
    let table = load_table(root, file)?;
    let indexes = column_indexes(&table, file, columns)?;
    for (row_index, row) in table.rows.iter().enumerate() {
        for (column, index) in columns.iter().zip(indexes.iter()) {
            if row[*index].trim().is_empty() {
                return Err(RuleFailure::mismatch(format!(
                    "第 {} 条数据的 {column} 为空",
                    row_index + 1
                )));
            }
        }
    }
    Ok(format!(
        "{} 条数据的 {} 均非空",
        table.rows.len(),
        columns.join(",")
    ))
}

fn check_columns(root: &Path, file: &str, expected: &[String]) -> Result<String, RuleFailure> {
    let table = load_table(root, file)?;
    if table.headers != expected {
        return Err(RuleFailure::mismatch(format!(
            "实际列 [{}]，期望 [{}]",
            table.headers.join(","),
            expected.join(",")
        )));
    }
    Ok(format!("列顺序符合预期：{}", expected.join(",")))
}

fn check_sum(
    root: &Path,
    file: &str,
    column: &str,
    equals: Option<f64>,
    other_file: Option<&String>,
    other_column: Option<&String>,
) -> Result<String, RuleFailure> {
    let table = load_table(root, file)?;
    let actual = sum_column(&table, file, column)?;
    if let Some(expected) = equals {
        return if (actual - expected).abs() <= FLOAT_TOLERANCE {
            Ok(format!("{column} 合计 {actual}，符合预期"))
        } else {
            Err(RuleFailure::mismatch(format!(
                "{column} 合计 {actual}，期望 {expected}"
            )))
        };
    }
    let (Some(other_file), Some(other_column)) = (other_file, other_column) else {
        return Err(RuleFailure::error(String::from(
            "sumEquals 需要 equals，或同时提供 otherFile 与 otherColumn",
        )));
    };
    let other = load_table(root, other_file)?;
    let other_total = sum_column(&other, other_file, other_column)?;
    if (actual - other_total).abs() > FLOAT_TOLERANCE {
        return Err(RuleFailure::mismatch(format!(
            "{file}#{column} 合计 {actual}，{other_file}#{other_column} 合计 {other_total}"
        )));
    }
    Ok(format!("两侧合计均为 {actual}"))
}

fn sum_column(table: &Table, file: &str, column: &str) -> Result<f64, RuleFailure> {
    let index = table
        .headers
        .iter()
        .position(|header| header == column)
        .ok_or_else(|| RuleFailure::error(format!("{file} 没有列 {column}")))?;
    let mut total = 0.0;
    for (row_index, row) in table.rows.iter().enumerate() {
        let cell = row[index].trim();
        let value = cell.parse::<f64>().map_err(|_| {
            RuleFailure::error(format!(
                "{file} 第 {} 条数据的 {column} 不是数字：{cell}",
                row_index + 1
            ))
        })?;
        total += value;
    }
    Ok(total)
}

fn column_indexes(
    table: &Table,
    file: &str,
    columns: &[String],
) -> Result<Vec<usize>, RuleFailure> {
    columns
        .iter()
        .map(|column| {
            table
                .headers
                .iter()
                .position(|header| header == column)
                .ok_or_else(|| RuleFailure::error(format!("{file} 没有列 {column}")))
        })
        .collect()
}

struct Table {
    headers: Vec<String>,
    rows: Vec<Vec<String>>,
}

fn load_table(root: &Path, file: &str) -> Result<Table, RuleFailure> {
    let path = resolve(root, file)?;
    let table = ledger_file_reader::read_strict(&path)
        .map_err(|error| RuleFailure::error(format!("{file}：{}", error.message())))?;
    let headers = table
        .columns
        .iter()
        .map(|column| column.name.clone())
        .collect::<Vec<_>>();
    let rows = table
        .rows
        .iter()
        .map(|row| row.iter().map(ledger_types::cell_text).collect())
        .collect();
    Ok(Table { headers, rows })
}

fn resolve(root: &Path, file: &str) -> Result<PathBuf, RuleFailure> {
    let path = Path::new(file);
    if path.is_absolute() {
        return Err(RuleFailure::error(format!("{file}：必须是工作区相对路径")));
    }
    let mut normal = true;
    let mut first = None;
    for component in path.components() {
        match component {
            Component::Normal(part) => {
                if first.is_none() {
                    first = Some(part.to_string_lossy().to_string());
                }
            }
            _ => normal = false,
        }
    }
    if !normal {
        return Err(RuleFailure::error(format!(
            "{file}：路径不能包含 .、.. 或根前缀"
        )));
    }
    if matches!(first.as_deref(), Some(".ledger") | Some(".git")) {
        return Err(RuleFailure::error(format!(
            "{file}：不能校验 .ledger 或 .git 内的文件"
        )));
    }
    let full = root.join(path);
    if !full.is_file() {
        return Err(RuleFailure::error(format!("{file}：文件不存在")));
    }
    Ok(full)
}

fn sha256(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    format!("{:x}", hasher.finalize())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn workspace(rules: &str) -> tempfile::TempDir {
        let directory = tempfile::tempdir().expect("temp dir");
        fs::write(directory.path().join(CHECKS_FILE), rules).expect("rules");
        fs::write(
            directory.path().join("sales.csv"),
            "month,amount\n1,10\n2,20\n",
        )
        .expect("sales");
        fs::write(
            directory.path().join("summary.csv"),
            "month,amount\n1,10\n2,20\n",
        )
        .expect("summary");
        directory
    }

    fn run(root: &Path) -> VerificationResult {
        let prepared = prepare(root).expect("prepare").expect("rules");
        evaluate(root, &prepared)
    }

    #[test]
    fn captures_rules_before_the_run_and_passes_valid_rules() {
        let directory = workspace(
            r#"{"rules":[
                {"type":"rowCount","file":"sales.csv","equals":2},
                {"type":"rowCountConserved","left":"sales.csv","right":"summary.csv"},
                {"type":"unique","file":"sales.csv","columns":["month"]},
                {"type":"notNull","file":"sales.csv","columns":["month","amount"]},
                {"type":"columns","file":"sales.csv","columns":["month","amount"]},
                {"type":"sumEquals","file":"sales.csv","column":"amount","equals":30},
                {"type":"sumEquals","file":"sales.csv","column":"amount","otherFile":"summary.csv","otherColumn":"amount"}
            ]}"#,
        );
        let verification = run(directory.path());
        assert!(verification.passed, "{:?}", verification.rules);
        assert_eq!(verification.rules.len(), 7);
        assert!(verification
            .rules
            .iter()
            .all(|rule| rule.status == CheckStatus::Passed));
        assert_eq!(verification.rules_hash.len(), 64);
        let snapshot: serde_json::Value =
            serde_json::from_str(&verification.rules_snapshot).expect("canonical rules json");
        assert_eq!(snapshot["rules"].as_array().map(Vec::len), Some(7));
        assert!(!directory
            .path()
            .join(".ledger/runs/test/checks.json")
            .exists());
    }

    #[test]
    fn captured_snapshot_is_canonical_json_without_a_rules_copy() {
        let directory = workspace(
            r#"{ "rules": [ { "file": "sales.csv", "equals": 2, "type": "rowCount" } ] }"#,
        );
        let prepared = prepare(directory.path()).expect("prepare").expect("rules");

        assert_eq!(
            prepared.rules_snapshot,
            r#"{"rules":[{"equals":2,"file":"sales.csv","type":"rowCount"}]}"#
        );
        assert!(!directory
            .path()
            .join(".ledger/runs/test/checks.json")
            .exists());
    }

    #[test]
    fn evaluation_uses_staging_logical_files_not_the_project_root() {
        let directory =
            workspace(r#"{"rules":[{"type":"rowCount","file":"sales.csv","equals":2}]}"#);
        let prepared = prepare(directory.path()).expect("prepare").expect("rules");
        let staging = tempfile::tempdir().expect("staging");
        fs::write(staging.path().join("sales.csv"), "month,amount\n1,10\n").expect("staged");

        let verification = evaluate(staging.path(), &prepared);
        assert!(!verification.passed);
        assert_eq!(verification.rules[0].status, CheckStatus::Failed);
        assert_eq!(
            fs::read_to_string(directory.path().join("sales.csv")).expect("root unchanged"),
            "month,amount\n1,10\n2,20\n"
        );
    }

    #[test]
    fn rule_file_rewrite_during_the_run_does_not_change_the_verdict() {
        let directory =
            workspace(r#"{"rules":[{"type":"rowCount","file":"sales.csv","equals":2}]}"#);
        let prepared = prepare(directory.path()).expect("prepare").expect("rules");

        fs::write(
            directory.path().join(CHECKS_FILE),
            r#"{"rules":[{"type":"rowCount","file":"sales.csv","equals":999}]}"#,
        )
        .expect("rewrite");

        let verification = evaluate(directory.path(), &prepared);
        assert!(verification.passed);
    }

    #[test]
    fn mismatches_are_failures_not_rule_errors() {
        let directory = workspace(
            r#"{"rules":[
                {"type":"rowCount","file":"sales.csv","equals":3},
                {"type":"unique","file":"sales.csv","columns":["month"]},
                {"type":"notNull","file":"sales.csv","columns":["note"]},
                {"type":"columns","file":"sales.csv","columns":["amount","month"]},
                {"type":"sumEquals","file":"sales.csv","column":"amount","equals":31}
            ]}"#,
        );
        fs::write(
            directory.path().join("sales.csv"),
            "month,amount,note\n1,10,x\n1,11,\n",
        )
        .expect("rewrite");
        let verification = run(directory.path());
        assert!(!verification.passed);
        assert!(verification
            .rules
            .iter()
            .all(|rule| rule.status == CheckStatus::Failed));
    }

    #[test]
    fn missing_files_columns_and_empty_lists_are_rule_errors() {
        let directory = workspace(
            r#"{"rules":[
                {"type":"rowCount","file":"missing.csv","equals":1},
                {"type":"unique","file":"sales.csv","columns":["nope"]}
            ]}"#,
        );
        let verification = run(directory.path());
        assert!(!verification.passed);
        assert!(verification
            .rules
            .iter()
            .all(|rule| rule.status == CheckStatus::Error));

        let empty = workspace(r#"{"rules":[]}"#);
        let verification = run(empty.path());
        assert!(!verification.passed);
        assert_eq!(verification.rules.len(), 1);
        assert_eq!(verification.rules[0].status, CheckStatus::Error);
    }

    #[test]
    fn paths_cannot_escape_the_workspace_or_read_internal_directories() {
        let directory = workspace(
            r#"{"rules":[
                {"type":"rowCount","file":"../escape.csv","equals":1},
                {"type":"rowCount","file":".ledger/runs/test/checks.json","equals":1}
            ]}"#,
        );
        let verification = run(directory.path());
        assert!(!verification.passed);
        assert!(verification
            .rules
            .iter()
            .all(|rule| rule.status == CheckStatus::Error));
    }

    #[test]
    fn json_tables_are_supported() {
        let directory = workspace(
            r#"{"rules":[
                {"type":"rowCount","file":"rows.json","equals":2},
                {"type":"sumEquals","file":"rows.json","column":"amount","equals":30}
            ]}"#,
        );
        fs::write(
            directory.path().join("rows.json"),
            r#"[{"amount":10},{"amount":20}]"#,
        )
        .expect("json");
        let verification = run(directory.path());
        assert!(verification.passed, "{:?}", verification.rules);
    }

    #[test]
    fn xlsx_tables_are_supported() {
        let directory = workspace(
            r#"{"rules":[
                {"type":"rowCount","file":"sales.xlsx","equals":2},
                {"type":"columns","file":"sales.xlsx","columns":["month","amount"]},
                {"type":"sumEquals","file":"sales.xlsx","column":"amount","equals":30}
            ]}"#,
        );
        let mut workbook = rust_xlsxwriter::Workbook::new();
        let sheet = workbook.add_worksheet();
        sheet.write_string(0, 0, "month").expect("header");
        sheet.write_string(0, 1, "amount").expect("header");
        sheet.write_string(1, 0, "1").expect("row");
        sheet.write_number(1, 1, 10.0).expect("row");
        sheet.write_string(2, 0, "2").expect("row");
        sheet.write_number(2, 1, 20.0).expect("row");
        workbook
            .save(directory.path().join("sales.xlsx"))
            .expect("xlsx");

        let verification = run(directory.path());
        assert!(verification.passed, "{:?}", verification.rules);
    }
}
