use std::io::{Read, Write};
use std::process::ExitCode;

use ledger_error_codes::ErrorCode;
use ledger_tabular_engine::run;
use ledger_tabular_protocol::{
    WorkerDiffResponse, WorkerEnvelope, WorkerError, WorkerRequest, PROTOCOL_VERSION,
};
use serde::Serialize;

fn main() -> ExitCode {
    if std::env::args().nth(1).as_deref() == Some("--protocol-version") {
        println!("{PROTOCOL_VERSION}");
        return ExitCode::SUCCESS;
    }

    let mut input = String::new();
    if let Err(error) = std::io::stdin().read_to_string(&mut input) {
        return respond(Err::<WorkerDiffResponse, _>(failure(
            ErrorCode::Internal,
            error.to_string(),
        )));
    }
    let request: WorkerRequest = match serde_json::from_str(&input) {
        Ok(request) => request,
        Err(error) => {
            return respond(Err::<WorkerDiffResponse, _>(failure(
                ErrorCode::InvalidRequest,
                error.to_string(),
            )));
        }
    };
    match request {
        WorkerRequest::Diff(request) => respond(run(request).map_err(|error| WorkerError {
            code: error.code,
            message: error.message,
        })),
        WorkerRequest::Preview(request) => respond(ledger_tabular_engine::preview::run(request)),
        WorkerRequest::Query(request) => respond(ledger_tabular_engine::sql::run(request)),
    }
}

fn failure(code: ErrorCode, message: impl Into<String>) -> WorkerError {
    WorkerError {
        code,
        message: message.into(),
    }
}

fn respond<T: Serialize>(result: Result<T, WorkerError>) -> ExitCode {
    let succeeded = result.is_ok();
    let envelope = match result {
        Ok(response) => WorkerEnvelope::Succeeded(response),
        Err(error) => WorkerEnvelope::Failed(error),
    };
    emit(envelope, succeeded)
}

fn emit<T: Serialize>(envelope: WorkerEnvelope<T>, succeeded: bool) -> ExitCode {
    match serde_json::to_string(&envelope) {
        Ok(body) => {
            let mut stdout = std::io::stdout();
            let _ = writeln!(stdout, "{body}");
            let _ = stdout.flush();
        }
        Err(_) => return ExitCode::FAILURE,
    }
    if succeeded {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}
