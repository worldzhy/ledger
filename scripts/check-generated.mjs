// Fails when the generated TypeScript bindings or JSON Schema files differ from
// what crates/ledger-types and the Tauri command surface emit. Run through
// `npm run types:check`.

import { execFileSync } from "node:child_process";
import { existsSync } from "node:fs";
import { homedir } from "node:os";
import { join } from "node:path";

/** Prefer the rustup shims when the shell PATH does not carry them. */
function tool(name) {
  const shim = join(homedir(), ".cargo", "bin", name);
  return existsSync(shim) ? shim : name;
}

const cargo = tool("cargo");
execFileSync(cargo, ["run", "-q", "-p", "ledger-types", "--bin", "export-types"], {
  stdio: "inherit",
});

// `LEDGER_EXPORT_BINDINGS` guards the export test so a plain `cargo test` never
// rewrites the committed bindings.
execFileSync(
  cargo,
  ["test", "-q", "-p", "ledger", "--lib", "bindings::tests::export_typescript_bindings", "--", "--exact"],
  {
    stdio: "inherit",
    env: { ...process.env, LEDGER_EXPORT_BINDINGS: "1" },
  },
);

const dirty = execFileSync(
  "git",
  ["status", "--porcelain", "--", "src/lib/generated", "src/lib/bindings.ts", "schemas"],
  { encoding: "utf8" },
).trim();

if (dirty) {
  console.error("Generated bindings are out of date.");
  console.error("Run `npm run types:generate` and commit the result.\n");
  console.error(dirty);
  process.exit(1);
}
