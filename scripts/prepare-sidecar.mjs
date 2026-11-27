// Builds the two companion binaries and stages them where Tauri expects
// external binaries: src-tauri/binaries/<name>-<target-triple>.
//
// Tauri copies those files next to the app executable at dev and bundle time.
// Run through `npm run sidecar:dev` or `npm run sidecar:release`.

import { execFileSync } from "node:child_process";
import { copyFileSync, existsSync, mkdirSync, renameSync, rmSync, statSync } from "node:fs";
import { homedir } from "node:os";
import { join } from "node:path";

const release = process.argv.includes("--release");
const profile = release ? "release" : "debug";

/** Prefer the rustup shims when the shell PATH does not carry them. */
function tool(name) {
  const shim = join(homedir(), ".cargo", "bin", name);
  return existsSync(shim) ? shim : name;
}

const cargo = tool("cargo");
const rustc = tool("rustc");

const hostTriple = execFileSync(rustc, ["-vV"], { encoding: "utf8" })
  .split("\n")
  .find((line) => line.startsWith("host: "))
  ?.slice("host: ".length)
  .trim();
if (!hostTriple) {
  throw new Error("rustc -vV reported no host triple");
}

const suffix = process.platform === "win32" ? ".exe" : "";
const destinationRoot = join("src-tauri", "binaries");
mkdirSync(destinationRoot, { recursive: true });

const sidecarNames = ["ledger-query-worker", "ledger-connector-host"];

// Skip cargo build if all staged binaries exist and are newer than their
// source artifacts. This avoids re-triggering the expensive duckdb C++ build
// on every `tauri dev` when nothing has changed.
const stagedFresh = sidecarNames.every((name) => {
  const source = join("target", profile, `${name}${suffix}`);
  const destination = join(destinationRoot, `${name}-${hostTriple}${suffix}`);
  try {
    return (
      existsSync(destination) &&
      statSync(destination).mtimeMs >= statSync(source).mtimeMs
    );
  } catch {
    return false;
  }
});

if (!stagedFresh) {
  const args = ["build", "-p", "ledger-query-worker", "-p", "ledger-connector-host"];
  if (release) args.push("--release");
  execFileSync(cargo, args, { stdio: "inherit" });
}

for (const name of sidecarNames) {
  const source = join("target", profile, `${name}${suffix}`);
  const destination = join(destinationRoot, `${name}-${hostTriple}${suffix}`);
  // Replace through a rename: overwriting an executable in place leaves macOS
  // with a stale code-signature cache and the next launch is killed.
  const staged = `${destination}.tmp`;
  rmSync(staged, { force: true });
  copyFileSync(source, staged);
  renameSync(staged, destination);
}
