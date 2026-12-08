use ledger_connector_protocol::ConnectorError;
use sqlparser::ast::{Query, SetExpr, Statement};
use sqlparser::dialect::GenericDialect;
use sqlparser::parser::Parser;

use super::error::invalid;

/// Admits exactly one read-only SQL query.
///
/// Tool annotations describe server capabilities, but they are not a statement
/// boundary: even a writable SQL tool receives only a statement that parsed as
/// a read-only query. The walk descends into CTEs and set operations, so a
/// data-modifying CTE (`WITH d AS (DELETE ...) SELECT ...`) and `SELECT ... INTO`
/// fail too. DML, DDL, configuration commands, empty input and multiple
/// statements all fail before the first MCP RPC.
pub(super) fn validate_read_only_statement(sql: &str) -> Result<(), ConnectorError> {
    let statements = Parser::parse_sql(&GenericDialect {}, sql).map_err(|error| {
        invalid(format!(
            "an MCP query must be one valid read-only SELECT statement: {error}"
        ))
    })?;
    if let [Statement::Query(query)] = statements.as_slice() {
        if query_is_read_only(query) {
            return Ok(());
        }
    }
    Err(invalid(
        "an MCP query must contain exactly one read-only SELECT statement; DML, DDL, SELECT ... INTO and multiple statements are not allowed",
    ))
}

/// A query is read-only when every CTE and every set-operation arm is.
fn query_is_read_only(query: &Query) -> bool {
    let ctes_read_only = query.with.as_ref().is_none_or(|with| {
        with.cte_tables
            .iter()
            .all(|cte| query_is_read_only(&cte.query))
    });
    ctes_read_only && body_is_read_only(&query.body)
}

fn body_is_read_only(body: &SetExpr) -> bool {
    match body {
        SetExpr::Select(select) => select.into.is_none(),
        SetExpr::Query(query) => query_is_read_only(query),
        SetExpr::SetOperation { left, right, .. } => {
            body_is_read_only(left) && body_is_read_only(right)
        }
        SetExpr::Values(_) => true,
        // `Insert`/`Update`/`Delete`/`Merge` and anything added later fail
        // closed rather than being assumed harmless.
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ledger_connector_protocol::ErrorCode;

    #[test]
    fn mcp_queries_admit_only_one_read_only_statement() {
        for sql in [
            "SELECT * FROM orders",
            "SELECT COUNT(*) AS row_count FROM sales.orders",
            "WITH recent AS (SELECT * FROM orders) SELECT * FROM recent",
            "(SELECT 1) UNION (SELECT 2)",
            "SELECT * FROM orders;",
        ] {
            validate_read_only_statement(sql).expect("read-only query");
        }
        for sql in [
            "",
            "DELETE FROM orders",
            "UPDATE orders SET total = 0",
            "CREATE TABLE orders(id INT)",
            "SET GLOBAL enabled = true",
            "SELECT 1; DELETE FROM orders",
            "COPY (SELECT * FROM orders) TO 'orders.parquet'",
            "WITH d AS (DELETE FROM orders RETURNING *) SELECT * FROM d",
            "SELECT * INTO orders_backup FROM orders",
        ] {
            let error = validate_read_only_statement(sql).expect_err("unsafe statement");
            assert_eq!(error.code, ErrorCode::InvalidRequest);
        }
    }
}
