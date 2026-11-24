// Builds the two companion binaries and stages them where Tauri expects
// external binaries: src-tauri/binaries/<name>-<target-triple>.
//
// Tauri copies those files next to the app executable at dev and bundle time.
// Run through `npm run sidecar:dev` or `npm run sidecar:release`.

import { execFileSync } from "node:child_process";
import { copyFileSync, existsSync, mkdirSync } from "node:fs";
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

const args = ["build", "-p", "ledger-query", "-p", "ledger-connector-host"];
if (release) args.push("--release");
execFileSync(cargo, args, { stdio: "inherit" });

const hostTriple = execFileSync(rustc, ["-vV"], { encoding: "utf8" })
  .split("\n")
  .find((line) => line.startsWith("host: "))
  ?.slice("host: ".length)
  .trim();
if (!hostTriple) {
  throw new Error("rustc -vV reported no host triple");
}

const suffix = process.platform === "win32" ? ".exe" : "";
const destination = join("src-tauri", "binaries");
mkdirSync(destination, { recursive: true });
for (const name of ["ledger-query", "ledger-connector-host"]) {
  copyFileSync(
    join("target", profile, `${name}${suffix}`),
    join(destination, `${name}-${hostTriple}${suffix}`),
  );
}
