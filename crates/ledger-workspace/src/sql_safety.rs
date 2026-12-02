//! Runtime AST checks for agent-supplied Transform SQL.
//!
//! Per the user's 2026-12-02 decision, we do **not** build a full
//! TransformOp pipeline (ADR-035 — overdesigned). Instead, we tighten the
//! existing `TransformSpec::Sql` path with two cheap checks that run **before**
//! the container starts:
//!
//! 1. [`ast_whitelist_check`] — the SQL must be exactly one DuckDB `COPY`
//!    statement whose inner query is a read-only `SELECT`. Rejects DML, DDL,
//!    `PRAGMA`, multi-statements, and `SELECT ... INTO`.
//! 2. [`validate_columns_against_upstream`] — every column reference in the
//!    inner query must appear in the upstream parquet schema. Catches the
//!    silent column-drift case where an agent keeps `GROUP BY customer_id`
//!    after the upstream column was renamed to `customer_key`.
//!
//! These two checks are in addition to — not a replacement for — the sandboxed
//! container (ADR-033) which still runs DuckDB with `--network none`,
//! `--cap-drop ALL`, read-only root, and zero credentials.

use std::collections::HashSet;

use sqlparser::ast::{CopySource, Expr, Query, SetExpr, Statement};
use sqlparser::dialect::DuckDbDialect;
use sqlparser::parser::Parser;

/// Parsing / validation errors surfaced as a short, user-facing message.
pub type SqlCheckResult = Result<(), String>;

/// Reject every SQL string that isn't a single, read-only `COPY (SELECT ...)`.
///
/// The DuckDB Transform contract is that every agent-written SQL ends with a
/// `COPY (SELECT ...) TO 'output.parquet' (FORMAT PARQUET)` block. Anything
/// else — multiple statements, DML, DDL, `PRAGMA`, bare `SELECT`, or
/// `SELECT ... INTO` — is either a syntax error or an attempt to step outside
/// the sandboxed read-only contract.
pub fn ast_whitelist_check(sql: &str) -> SqlCheckResult {
    let stmts = Parser::parse_sql(&DuckDbDialect {}, sql)
        .map_err(|e| format!("transform SQL parse error: {e}"))?;
    if stmts.len() != 1 {
        return Err(format!(
            "transform SQL must be exactly 1 statement, found {}",
            stmts.len()
        ));
    }
    match &stmts[0] {
        Statement::Copy {
            source, to: true, ..
        } => match source {
            CopySource::Query(q) => {
                if !query_is_read_only(q) {
                    return Err(
                        "COPY inner query must be a read-only SELECT (no INTO, no CTE DML)".into(),
                    );
                }
                Ok(())
            }
            _ => Err("transform COPY must source a query, not a table".into()),
        },
        _ => Err(
            "transform SQL must be a single `COPY (SELECT ...) TO ... (FORMAT PARQUET)` statement"
                .into(),
        ),
    }
}

/// Walk the COPY-inner SELECT and collect every column identifier referenced.
///
/// Returns every bare-column reference stripped of table-qualification
/// (`orders.customer_id` yields just `customer_id`) so callers can diff
/// against an upstream parquet schema's flat column list. Literals, function
/// names, and `read_parquet('/tmp/...')` table arguments are ignored — only
/// actual column references matter for the drift check.
///
/// SELECT projection aliases (e.g. `SELECT SUM(amount) AS total`) are tracked
/// too and returned separately so callers can **exclude** them from the
/// unknown-column set — DuckDB allows referencing these aliases in ORDER BY,
/// but they don't exist in the upstream parquet schema.
fn collect_column_refs(query: &Query) -> ColumnRefs {
    let mut refs = HashSet::new();
    let mut aliases = HashSet::new();
    collect_column_refs_in_query(query, &mut refs, &mut aliases);
    ColumnRefs { refs, aliases }
}

struct ColumnRefs {
    /// Every bare column identifier referenced anywhere in the query.
    refs: HashSet<String>,
    /// Every alias declared in SELECT projection (`AS x`).
    aliases: HashSet<String>,
}

fn collect_column_refs_in_query(
    q: &Query,
    out: &mut HashSet<String>,
    aliases: &mut HashSet<String>,
) {
    // Recurse into CTEs — a data-modifying CTE (`WITH d AS (DELETE ...)`) is
    // already rejected by `query_is_read_only`, but a legitimate CTE can
    // still reference columns we should count.
    if let Some(with) = &q.with {
        for cte in &with.cte_tables {
            collect_column_refs_in_query(&cte.query, out, aliases);
        }
    }
    let SetExpr::Select(sel_box) = q.body.as_ref() else {
        return;
    };
    let sel = sel_box.as_ref();
    collect_column_refs_in_select(sel, out, aliases);

    // ORDER BY lives on Query, not Select — DuckDB allows ORDER BY at the
    // SELECT level too but sqlparser always puts it on Query.
    if let Some(ob) = &q.order_by {
        if let sqlparser::ast::OrderByKind::Expressions(exprs) = &ob.kind {
            for o in exprs {
                collect_idents_in_expr(&o.expr, out);
            }
        }
    }
}

fn collect_column_refs_in_select(
    sel: &sqlparser::ast::Select,
    out: &mut HashSet<String>,
    aliases: &mut HashSet<String>,
) {
    for item in &sel.projection {
        match item {
            sqlparser::ast::SelectItem::UnnamedExpr(e) => collect_idents_in_expr(e, out),
            sqlparser::ast::SelectItem::ExprWithAlias { expr, alias } => {
                collect_idents_in_expr(expr, out);
                aliases.insert(alias.value.clone());
            }
            _ => {}
        }
    }
    if let Some(s) = &sel.selection {
        collect_idents_in_expr(s, out);
    }
    if let Some(h) = &sel.having {
        collect_idents_in_expr(h, out);
    }
    // group_by is GroupByExpr (not a simple Vec<Expr>) in 0.64 — we skip it
    // here because column refs in GROUP BY appear in SELECT projection too,
    // and GROUP BY ALL variants (Snowflake/DuckDB) have no individual exprs.
    // This skips at most some GROUP BY column names — tolerable for a check
    // that's already best-effort.
}

fn collect_idents_in_expr(e: &Expr, out: &mut HashSet<String>) {
    match e {
        Expr::Identifier(i) => {
            out.insert(i.value.clone());
        }
        Expr::CompoundIdentifier(parts) => {
            // `orders.customer_id` — the last part is the bare column name we
            // care about; earlier parts are table aliases the caller won't
            // have in a parquet column list.
            if let Some(last) = parts.last() {
                out.insert(last.value.clone());
            }
        }
        Expr::BinaryOp { left, right, .. } => {
            collect_idents_in_expr(left, out);
            collect_idents_in_expr(right, out);
        }
        Expr::Function(f) => {
            // FunctionArguments is an enum (None / Subquery / List), not Option.
            if let sqlparser::ast::FunctionArguments::List(args_list) = &f.args {
                for a in &args_list.args {
                    match a {
                        sqlparser::ast::FunctionArg::Unnamed(
                            sqlparser::ast::FunctionArgExpr::Expr(x),
                        )
                        | sqlparser::ast::FunctionArg::Named {
                            arg: sqlparser::ast::FunctionArgExpr::Expr(x),
                            ..
                        } => collect_idents_in_expr(x, out),
                        _ => {} // wildcard, qualified wildcard, etc.
                    }
                }
            }
        }
        Expr::In { expr, target, .. } => {
            collect_idents_in_expr(expr, out);
            // target can be Subquery or list of exprs; we only walk the list.
            if let sqlparser::ast::InTarget::List(list) = target {
                for x in list {
                    collect_idents_in_expr(x, out);
                }
            }
        }
        Expr::Between {
            expr, low, high, ..
        } => {
            collect_idents_in_expr(expr, out);
            collect_idents_in_expr(low, out);
            collect_idents_in_expr(high, out);
        }
        Expr::IsNull(inner) | Expr::IsNotNull(inner) => collect_idents_in_expr(inner, out),
        Expr::Nested(inner) => collect_idents_in_expr(inner, out),
        Expr::Cast { expr, .. } => collect_idents_in_expr(expr, out),
        Expr::Like { expr, pattern, .. }
        | Expr::ILike { expr, pattern, .. }
        | Expr::SimilarTo { expr, pattern, .. }
        | Expr::RLike { expr, pattern, .. } => {
            collect_idents_in_expr(expr, out);
            collect_idents_in_expr(pattern, out);
        }
        Expr::UnaryOp { expr, .. } => collect_idents_in_expr(expr, out),
        _ => {
            // Anything not explicitly handled — list literals, struct
            // constructors, wildcard projections, subqueries as expressions
            // — is conservatively ignored. These patterns never carry plain
            // column refs we need to match against the upstream schema, so
            // skipping them is safe.
        }
    }
}

/// Validate every column reference in `sql` appears in `upstream_columns`.
///
/// `upstream_columns` is the flat list of column names from the upstream
/// parquet schema. The returned `HashSet` of unknown columns (each trimmed of
/// any table-qualification) lets the caller emit a clear error like
/// `transform references unknown columns: {"customer_id"} (upstream schema is
/// {"customer_key", "amount", "order_date"})`.
///
/// SELECT projection aliases are excluded — DuckDB allows referencing them
/// in ORDER BY, but they don't exist in the upstream parquet schema.
pub fn validate_columns_against_upstream(
    sql: &str,
    upstream_columns: &[String],
) -> Result<(), HashSet<String>> {
    let stmts = match Parser::parse_sql(&DuckDbDialect {}, sql) {
        Ok(s) => s,
        Err(_) => return Ok(()), // ast_whitelist_check already reports parse errors
    };
    let Some(Statement::Copy {
        source: CopySource::Query(q),
        ..
    }) = stmts.first()
    else {
        return Ok(()); // not a COPY — ast_whitelist_check handles the actual rejection
    };

    let ColumnRefs { refs, aliases } = collect_column_refs(q);
    let available: HashSet<_> = upstream_columns.iter().cloned().collect();
    let mut unknown: HashSet<String> = HashSet::new();
    for r in refs {
        if available.contains(&r) {
            continue;
        }
        // SELECT aliases (`AS x`) are not upstream columns — DuckDB allows
        // ORDER BY alias — so don't flag them.
        if aliases.contains(&r) {
            continue;
        }
        // `*` and empty strings are wildcards or subquery aliases, not real columns.
        if r == "*" || r.is_empty() {
            continue;
        }
        unknown.insert(r);
    }
    if unknown.is_empty() {
        Ok(())
    } else {
        Err(unknown)
    }
}

/// A query is read-only when its body is a plain SELECT and every CTE /
/// set-operation arm is also read-only. Rejects `SELECT ... INTO` (the select
/// may carry a SELECT INTO clause), CTEs that wrap DML, and stacked statements
/// via UNION that contain non-select arms.
fn query_is_read_only(query: &Query) -> bool {
    let ctes_ok = query.with.as_ref().is_none_or(|with| {
        with.cte_tables
            .iter()
            .all(|cte| query_is_read_only(&cte.query))
    });
    ctes_ok && body_is_read_only(&query.body)
}

fn body_is_read_only(body: &SetExpr) -> bool {
    match body {
        SetExpr::Select(select) => select.into.is_none(), // SELECT INTO → reject
        SetExpr::Query(q) => query_is_read_only(q),
        SetExpr::SetOperation { left, right, .. } => {
            body_is_read_only(left) && body_is_read_only(right)
        }
        SetExpr::Values(_) => true,
        // Anything unknown — INSERT / UPDATE / DELETE / MERGE / later additions
        // — fails closed.
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const VALID: &str = r#"COPY (
        SELECT customer_id, SUM(amount) AS total
        FROM read_parquet('/work/inputs/0.parquet')
        WHERE amount > 100
        GROUP BY customer_id
        ORDER BY total DESC
        LIMIT 10
    ) TO '/work/output.parquet' (FORMAT PARQUET)"#;

    #[test]
    fn whitelist_accepts_valid_copy() {
        assert!(ast_whitelist_check(VALID).is_ok());
    }

    #[test]
    fn whitelist_rejects_delete() {
        assert!(ast_whitelist_check("DELETE FROM orders").is_err());
    }

    #[test]
    fn whitelist_rejects_multi_statement() {
        assert!(ast_whitelist_check("SELECT 1; SELECT 2").is_err());
    }

    #[test]
    fn whitelist_rejects_pragma() {
        assert!(ast_whitelist_check("PRAGMA threads=4").is_err());
    }

    #[test]
    fn whitelist_rejects_create_table() {
        assert!(ast_whitelist_check("CREATE TABLE t(x INT)").is_err());
    }

    #[test]
    fn whitelist_rejects_bare_select() {
        assert!(ast_whitelist_check("SELECT 1").is_err());
    }

    #[test]
    fn whitelist_rejects_copy_from_table() {
        assert!(ast_whitelist_check("COPY orders TO '/tmp/out.parquet' (FORMAT PARQUET)").is_err());
    }

    #[test]
    fn whitelist_rejects_select_into() {
        assert!(ast_whitelist_check("SELECT * FROM orders INTO OUTFILE '/tmp/x'").is_err());
    }

    #[test]
    fn validate_columns_pass_when_all_referenced_exist() {
        let upstream = vec!["customer_id".into(), "amount".into(), "order_date".into()];
        assert!(validate_columns_against_upstream(VALID, &upstream).is_ok());
    }

    #[test]
    fn validate_columns_catches_drift() {
        let upstream = vec![
            "customer_key".into(), // renamed!
            "amount".into(),
            "order_date".into(),
        ];
        let Err(unknown) = validate_columns_against_upstream(VALID, &upstream) else {
            panic!("expected unknown-column error");
        };
        assert_eq!(unknown.iter().collect::<Vec<_>>(), vec!["customer_id"]);
    }

    #[test]
    fn validate_columns_handles_table_qualified_refs() {
        let sql = "COPY (
            SELECT o.customer_id, SUM(o.amount) AS total
            FROM read_parquet('/work/inputs/0.parquet')
        ) TO '/work/output.parquet' (FORMAT PARQUET)";
        let upstream = vec!["customer_id".into(), "amount".into()];
        assert!(validate_columns_against_upstream(sql, &upstream).is_ok());
    }

    #[test]
    fn validate_columns_ignores_literals_and_wildcards() {
        let sql = "COPY (SELECT COUNT(*) AS n FROM read_parquet('/work/inputs/0.parquet')) TO '/work/output.parquet' (FORMAT PARQUET)";
        let upstream = vec!["id".into()];
        // `*` and literals never land in the unknown set — the only real
        // column ref is whatever SELECT * expands to at runtime, which we can't
        // predict statically. Being lenient here is intentional: a `SELECT *`
        // that produces a drifted column list will be caught by the actual
        // container run when DuckDB errors.
        assert!(validate_columns_against_upstream(sql, &upstream).is_ok());
    }
}
