use std::fs;
use std::path::Path;
use std::process::Command;

use chrono::{SecondsFormat, Utc};
use ledger_types::{EngineKind, SelfCheckReport, SelfCheckStep};
use uuid::Uuid;

use crate::command::tail;
use crate::image::image_exists;

const PROBE_MEMORY_BYTES: u64 = 256 * 1024 * 1024;

/// Runs the first-start capability self-check (ADR-003).
///
/// Every step is a real container run, so engine differences surface at start
/// time instead of during the first business task.
pub fn run_self_check(
    engine: EngineKind,
    engine_version: &str,
    image: &str,
    image_digest: &str,
) -> SelfCheckReport {
    let mut steps = Vec::new();
    let probe_root = std::env::temp_dir().join(format!("ledger-selfcheck-{}", Uuid::new_v4()));
    let setup_error = fs::create_dir_all(&probe_root).err();

    let image_present = image_exists(engine);
    steps.push(SelfCheckStep {
        id: String::from("image"),
        passed: image_present,
        detail: if image_present {
            format!("image {image} is available")
        } else {
            format!("image {image} is missing")
        },
    });

    // Mount, read/write and working directory in one run.
    let mount_directory = probe_root.join("workspace");
    let mount_step: Result<String, String> = match setup_error {
        Some(error) => Err(error.to_string()),
        None => match fs::create_dir_all(&mount_directory) {
            Err(error) => Err(error.to_string()),
            Ok(()) => run_step(
                engine,
                image,
                "mount",
                &[],
                Some(&mount_directory),
                "printf ledger > /workspace/probe.txt && pwd",
            )
            .and_then(|(exit_code, output)| {
                let written = fs::read_to_string(mount_directory.join("probe.txt"))
                    .map(|content| content == "ledger")
                    .unwrap_or(false);
                if exit_code == Some(0) && written && output.contains("/workspace") {
                    Ok(String::from(
                        "workspace is mounted read-write with working directory /workspace",
                    ))
                } else {
                    Err(format!(
                        "mount probe failed (exit code {exit_code:?}): {}",
                        tail(&output, 500)
                    ))
                }
            }),
        },
    };
    steps.push(step_from("mount", mount_step));

    let network_disabled = run_step(
        engine,
        image,
        "network-disabled",
        &["--network".into(), "none".into()],
        None,
        "if [ -e /sys/class/net/eth0 ]; then echo 'default interface present'; exit 1; fi",
    )
    .and_then(|(exit_code, output)| {
        if exit_code == Some(0) {
            Ok(String::from("network mode none is available"))
        } else {
            Err(format!(
                "network none probe failed (exit code {exit_code:?}): {}",
                tail(&output, 500)
            ))
        }
    });
    steps.push(step_from("network-disabled", network_disabled));

    let network_enabled = run_step(
        engine,
        image,
        "network-enabled",
        &[],
        None,
        "if [ ! -e /sys/class/net/eth0 ]; then echo 'default interface missing'; exit 1; fi",
    )
    .and_then(|(exit_code, output)| {
        if exit_code == Some(0) {
            Ok(String::from("default network is available"))
        } else {
            Err(format!(
                "network probe failed (exit code {exit_code:?}): {}",
                tail(&output, 500)
            ))
        }
    });
    steps.push(step_from("network-enabled", network_enabled));

    let limit_script = format!(
        "mem_file=/sys/fs/cgroup/memory.max; \
         if [ -f \"$mem_file\" ]; then mem=$(cat \"$mem_file\"); \
         else mem=$(cat /sys/fs/cgroup/memory/memory.limit_in_bytes); fi; \
         if [ \"$mem\" = max ]; then echo 'memory limit is not applied'; exit 1; fi; \
         if [ \"$mem\" -gt {PROBE_MEMORY_BYTES} ]; then echo \"memory limit too high: $mem\"; exit 1; fi; \
         if [ -f /sys/fs/cgroup/cpu.max ]; then \
           read quota period < /sys/fs/cgroup/cpu.max; \
           if [ \"$quota\" = max ] || [ \"$quota\" -gt \"$period\" ]; then echo \"cpu limit missing: $quota/$period\"; exit 1; fi; \
         else \
           quota=$(cat /sys/fs/cgroup/cpu/cpu.cfs_quota_us); \
           period=$(cat /sys/fs/cgroup/cpu/cpu.cfs_period_us); \
           if [ \"$quota\" -le 0 ] || [ \"$quota\" -gt \"$period\" ]; then echo \"cpu limit missing: $quota/$period\"; exit 1; fi; \
         fi; \
         echo \"memory=$mem cpu=${{quota:-ok}}/${{period:-ok}}\""
    );
    let limits = run_step(
        engine,
        image,
        "resource-limits",
        &[
            "--memory".into(),
            String::from("256m"),
            "--cpus".into(),
            String::from("1"),
        ],
        None,
        &limit_script,
    )
    .and_then(|(exit_code, output)| {
        if exit_code == Some(0) {
            Ok(format!(
                "memory and cpu limits are enforced ({})",
                tail(&output, 200)
            ))
        } else {
            Err(format!(
                "resource limit probe failed (exit code {exit_code:?}): {}",
                tail(&output, 500)
            ))
        }
    });
    steps.push(step_from("resource-limits", limits));

    let exit_code_step = run_step(engine, image, "exit-code", &[], None, "exit 7").and_then(
        |(exit_code, output)| {
            if exit_code == Some(7) {
                Ok(String::from("container exit code is propagated"))
            } else {
                Err(format!(
                    "expected exit code 7, got {exit_code:?}: {}",
                    tail(&output, 500)
                ))
            }
        },
    );
    steps.push(step_from("exit-code", exit_code_step));

    let _ = fs::remove_dir_all(&probe_root);

    let passed = steps.iter().all(|step| step.passed);
    SelfCheckReport {
        engine,
        engine_version: engine_version.to_string(),
        image: image.to_string(),
        image_digest: image_digest.to_string(),
        passed,
        steps,
        checked_at: Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true),
    }
}

fn step_from(id: &str, result: Result<String, String>) -> SelfCheckStep {
    match result {
        Ok(detail) => SelfCheckStep {
            id: String::from(id),
            passed: true,
            detail,
        },
        Err(detail) => SelfCheckStep {
            id: String::from(id),
            passed: false,
            detail,
        },
    }
}

type StepOutcome = Result<(Option<i32>, String), String>;

fn run_step(
    engine: EngineKind,
    image: &str,
    step: &str,
    extra: &[String],
    mount: Option<&Path>,
    script: &str,
) -> StepOutcome {
    let mut args = vec![
        String::from("run"),
        String::from("--rm"),
        String::from("--name"),
        format!("ledger-selfcheck-{}-{step}", short_id()),
        String::from("--label"),
        crate::reclaim::owner_label(),
        String::from("--cap-drop"),
        String::from("ALL"),
    ];
    args.extend(extra.iter().cloned());
    if let Some(directory) = mount {
        args.push(String::from("--volume"));
        args.push(format!("{}:/workspace:rw", directory.display()));
        args.push(String::from("--workdir"));
        args.push(String::from("/workspace"));
    }
    args.push(image.to_string());
    args.push(String::from("/bin/sh"));
    args.push(String::from("-c"));
    args.push(script.to_string());

    let out = Command::new(engine.binary())
        .args(&args)
        .output()
        .map_err(|error| error.to_string())?;
    Ok((
        out.status.code(),
        format!(
            "{}\n{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        ),
    ))
}

fn short_id() -> String {
    let id = Uuid::new_v4().simple().to_string();
    id[..8].to_string()
}
