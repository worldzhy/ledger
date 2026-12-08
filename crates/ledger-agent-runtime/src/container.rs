use std::fs::File;
use std::io::Read;
use std::path::Path;
use std::process::Stdio;
use std::thread::sleep;
use std::time::{Duration, Instant};

use ledger_types::{EngineKind, OutputStream};

use crate::command;
use crate::error::{format_command, AgentRuntimeError};

/// Outputs above this size stay on disk and only the path is returned.
pub const INLINE_OUTPUT_LIMIT: u64 = 1024 * 1024;

/// Result of one container invocation.
#[derive(Debug)]
pub struct Outcome {
    pub exit_code: Option<i32>,
    pub timed_out: bool,
    pub duration_ms: u64,
}

/// Runs the container engine with `args` under a hard timeout.
///
/// Both streams go straight to files, so large outputs never pass through
/// memory (ADR-006).
pub fn run(
    engine: EngineKind,
    args: &[String],
    container_name: &str,
    timeout: Duration,
    stdout_path: &Path,
    stderr_path: &Path,
) -> Result<Outcome, AgentRuntimeError> {
    let start = Instant::now();
    let mut child = command::engine_command(engine)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::from(File::create(stdout_path)?))
        .stderr(Stdio::from(File::create(stderr_path)?))
        .spawn()
        .map_err(|error| AgentRuntimeError::CommandFailed {
            command: format_command(command::resolve_engine_program(engine), args),
            detail: error.to_string(),
        })?;

    let time_limit = timeout.max(Duration::from_secs(1));
    let mut timed_out = false;
    let exit_status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if start.elapsed() >= time_limit {
            timed_out = true;
            let _ = command::engine_command(engine)
                .args(["stop", "--time", "1", container_name])
                .output();
            let deadline = Instant::now() + Duration::from_secs(5);
            loop {
                match child.try_wait()? {
                    Some(_) => break,
                    None if Instant::now() >= deadline => {
                        let _ = child.kill();
                        break;
                    }
                    None => sleep(Duration::from_millis(50)),
                }
            }
            break child.wait()?;
        }
        sleep(Duration::from_millis(100));
    };

    Ok(Outcome {
        exit_code: exit_status.code(),
        timed_out,
        duration_ms: start.elapsed().as_millis() as u64,
    })
}

/// Reads a captured stream, inlining content below the size limit.
pub fn read_stream(path: &Path) -> Result<OutputStream, AgentRuntimeError> {
    let bytes = std::fs::metadata(path).map(|meta| meta.len()).unwrap_or(0);
    let inline = if bytes <= INLINE_OUTPUT_LIMIT {
        let mut buffer = Vec::new();
        File::open(path)?.read_to_end(&mut buffer)?;
        Some(String::from_utf8_lossy(&buffer).to_string())
    } else {
        None
    };
    Ok(OutputStream {
        path: path.to_string_lossy().to_string(),
        inline,
        bytes,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn small_streams_are_inlined_and_large_streams_stay_on_disk() {
        let directory = tempfile::tempdir().expect("temp dir");
        let small = directory.path().join("small.log");
        std::fs::write(&small, "hello").expect("write small");

        let stream = read_stream(&small).expect("small stream");
        assert_eq!(stream.bytes, 5);
        assert_eq!(stream.inline.as_deref(), Some("hello"));

        let large = directory.path().join("large.log");
        let content = vec![b'a'; (INLINE_OUTPUT_LIMIT + 1) as usize];
        std::fs::write(&large, &content).expect("write large");

        let stream = read_stream(&large).expect("large stream");
        assert!(stream.inline.is_none());
        assert_eq!(stream.bytes, INLINE_OUTPUT_LIMIT + 1);
    }
}
