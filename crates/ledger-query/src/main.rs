use std::io::{Read, Write};
use std::process::ExitCode;

use ledger_query::{run, DiffError, DiffFailure, Envelope, Request};

fn main() -> ExitCode {
    let mut input = String::new();
    if let Err(error) = std::io::stdin().read_to_string(&mut input) {
        let failure = DiffFailure {
            code: String::from("INTERNAL"),
            message: error.to_string(),
        };
        return emit(
            Envelope::Failed(DiffError {
                code: failure.code,
                message: failure.message,
            }),
            false,
        );
    }
    let request: Request = match serde_json::from_str(&input) {
        Ok(request) => request,
        Err(error) => {
            let failure = DiffFailure {
                code: String::from("INVALID_REQUEST"),
                message: error.to_string(),
            };
            return emit(
                Envelope::Failed(DiffError {
                    code: failure.code,
                    message: failure.message,
                }),
                false,
            );
        }
    };
    let envelope = match request {
        Request::Diff(request) => match run(request) {
            Ok(response) => Envelope::Succeeded(response),
            Err(error) => Envelope::Failed(DiffError {
                code: error.code,
                message: error.message,
            }),
        },
    };
    let succeeded = matches!(envelope, Envelope::Succeeded(_));
    emit(envelope, succeeded)
}

fn emit(envelope: Envelope, succeeded: bool) -> ExitCode {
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
