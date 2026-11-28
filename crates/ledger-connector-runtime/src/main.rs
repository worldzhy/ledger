use std::process::ExitCode;
use std::sync::Arc;

use ledger_connector_runtime::connector::Connector;
use ledger_connector_runtime::connectors::http::Http;
use ledger_connector_runtime::connectors::mcp::McpSource;
use ledger_connector_runtime::connectors::postgres::Postgres;
use ledger_connector_runtime::connectors::s3::S3;
use ledger_connector_runtime::connectors::snowflake::Snowflake;
use ledger_connector_runtime::connectors::sqlite::Sqlite;
use ledger_connector_runtime::{serve, Registry};

/// Connector implementations compiled into this binary.
///
/// Register them here; a host with none cannot serve anything.
fn connectors() -> Vec<Arc<dyn Connector>> {
    vec![
        Arc::new(Postgres),
        Arc::new(Sqlite),
        Arc::new(S3),
        Arc::new(Http),
        Arc::new(Snowflake),
        Arc::new(McpSource),
    ]
}

fn main() -> ExitCode {
    // A host without a connector can serve nothing; failing here makes the
    // deployment error visible instead of answering every request with
    // CONNECTOR_UNAVAILABLE (ADR-012 decision three).
    let Some(registry) = Registry::new(connectors()) else {
        eprintln!("connector host: unusable connector registration (empty, or one kind registered twice); refusing to start");
        return ExitCode::FAILURE;
    };

    let runtime = match tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(error) => {
            eprintln!("connector host: cannot start the runtime: {error}");
            return ExitCode::FAILURE;
        }
    };

    let result = runtime.block_on(async {
        let reader = tokio::io::BufReader::new(tokio::io::stdin());
        serve(reader, tokio::io::stdout(), Arc::new(registry)).await
    });

    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("connector host: {error}");
            ExitCode::FAILURE
        }
    }
}
