// Builds companion binaries before starting Tauri so a cold build cannot block
// the frontend development server and trigger Tauri's dev URL timeout.

import { spawnSync } from "node:child_process";
import { homedir } from "node:os";
import { delimiter, join } from "node:path";

function run(executable, args, environment = process.env) {
  const result = spawnSync(executable, args, { stdio: "inherit", env: environment });
  if (result.error) throw result.error;
  if (result.status !== 0) process.exit(result.status ?? 1);
}

const tauriArguments = process.argv.slice(2);
const [command] = tauriArguments;

if (command === "dev" || command === "build") {
  const sidecarArguments = ["scripts/prepare-sidecar.mjs"];
  if (command === "build") sidecarArguments.push("--release");
  run(process.execPath, sidecarArguments);
}

const environment = {
  ...process.env,
  PATH: [join(homedir(), ".cargo", "bin"), process.env.PATH].filter(Boolean).join(delimiter),
};
const tauriExecutable = process.platform === "win32" ? "tauri.cmd" : "tauri";
run(tauriExecutable, tauriArguments, environment);
