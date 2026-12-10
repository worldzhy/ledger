// Fails when the generated TypeScript bindings or JSON Schema files differ from
// what crates/ledger-types and the Tauri command surface emit. Run through
// `npm run types:check`.

import { execFileSync } from "node:child_process";
import { createHash } from "node:crypto";
import { existsSync, readFileSync, readdirSync, statSync } from "node:fs";
import { homedir } from "node:os";
import { join } from "node:path";

/** Prefer the rustup shims when the shell PATH does not carry them. */
function tool(name) {
  const shim = join(homedir(), ".cargo", "bin", name);
  return existsSync(shim) ? shim : name;
}

const cargo = tool("cargo");
const targets = ["src/lib/generated", "src/lib/bindings.ts", "schemas"];

function fingerprint(path) {
  if (!existsSync(path)) return `${path}\0missing\n`;
  if (statSync(path).isDirectory()) {
    return readdirSync(path)
      .sort()
      .map((entry) => fingerprint(join(path, entry)))
      .join("");
  }
  const digest = createHash("sha256").update(readFileSync(path)).digest("hex");
  return `${path}\0${digest}\n`;
}

const before = targets.map(fingerprint).join("");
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

if (targets.map(fingerprint).join("") !== before) {
  console.error("Generated bindings are out of date.");
  console.error("Run `npm run types:generate` and review the resulting changes.");
  process.exit(1);
}
