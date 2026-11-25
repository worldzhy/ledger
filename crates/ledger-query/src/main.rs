use std::io::{Read, Write};
use std::process::ExitCode;

use ledger_core::ArtifactPreview;
use ledger_query::{run, DiffError, DiffResponse, Envelope, QueryResponse, Request};
use serde::Serialize;

fn main() -> ExitCode {
    let mut input = String::new();
    if let Err(error) = std::io::stdin().read_to_string(&mut input) {
        return respond(Err::<DiffResponse, _>(failure(
            "INTERNAL",
            error.to_string(),
        )));
    }
    let request: Request = match serde_json::from_str(&input) {
        Ok(request) => request,
        Err(error) => {
            return respond(Err::<DiffResponse, _>(failure(
                "INVALID_REQUEST",
                error.to_string(),
            )));
        }
    };
    match request {
        Request::Diff(request) => respond(run(request).map_err(|error| DiffError {
            code: error.code,
            message: error.message,
        })),
        Request::Preview(_) => respond(Err::<ArtifactPreview, _>(failure(
            "INVALID_REQUEST",
            "preview command is not available",
        ))),
        Request::Query(_) => respond(Err::<QueryResponse, _>(failure(
            "INVALID_REQUEST",
            "query command is not available",
        ))),
    }
}

fn failure(code: &str, message: impl Into<String>) -> DiffError {
    DiffError {
        code: code.to_string(),
        message: message.into(),
    }
}

fn respond<T: Serialize>(result: Result<T, DiffError>) -> ExitCode {
    let succeeded = result.is_ok();
    let envelope = match result {
        Ok(response) => Envelope::Succeeded(response),
        Err(error) => Envelope::Failed(error),
    };
    emit(envelope, succeeded)
}

fn emit<T: Serialize>(envelope: Envelope<T>, succeeded: bool) -> ExitCode {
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
