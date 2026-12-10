#!/usr/bin/env python3
"""Ledger transform container entry point (ADR-033).

Runs one agent-generated transform inside the sandboxed container. The host
writes a manifest plus the agent script/query into the work directory before
starting the container; all host absolute paths in the agent code have already
been translated to container paths under /work by the host.

Sandbox contract enforced here (defense-in-depth; container mounts and
--network none are the primary boundary):
  * DuckDB configuration is locked and extension autoload disabled (R16-09).
  * DuckDB allowed_paths is restricted to /work (the only mounted area).
  * The process exits non-zero and writes /work/status.json on any failure,
    so the host can fail-closed without trusting container stdout.
"""
import json
import os
import sys

WORK = "/work"
MANIFEST = os.path.join(WORK, "manifest.json")
STATUS = os.path.join(WORK, "status.json")


def fail(message):
    sys.stderr.write(f"ledger-transform: {message}\n")
    try:
        with open(STATUS, "w") as handle:
            json.dump({"ok": False, "error": message}, handle)
    except Exception:
        pass
    sys.exit(1)


def run_sql(manifest):
    query_file = manifest.get("query_file") or os.path.join(WORK, "query.sql")
    output = manifest.get("output") or os.path.join(WORK, "output.parquet")
    try:
        with open(query_file) as handle:
            query = handle.read()
    except Exception as error:
        fail(f"cannot read query file {query_file}: {error}")
    if not query.strip():
        fail("query is empty")

    try:
        import duckdb
    except Exception as error:
        fail(f"duckdb is not available in the container image: {error}")

    connection = duckdb.connect()
    # Mirror the host DuckDB hardening (ledger-tabular-engine sql/mod.rs):
    # disable extension auto-install/load, restrict file access to /work, and
    # disable external access — then lock the configuration so the agent SQL
    # cannot relax any of it. `lock_configuration` must come LAST, after every
    # other setting, or the locked connection rejects the later SETs.
    connection.execute("SET autoinstall_known_extensions = false")
    connection.execute("SET autoload_known_extensions = false")
    connection.execute("SET allowed_paths = ['/work']")
    # Spill into the writable work mount instead of the (tmpfs) /tmp, so large
    # transforms are bounded by host disk rather than the in-memory tmpfs.
    connection.execute("SET temp_directory = '/work'")
    connection.execute("SET enable_external_access = false")
    connection.execute("SET lock_configuration = true")
    try:
        connection.execute(query)
    except Exception as error:
        fail(f"sql execution failed: {error}")
    if not os.path.exists(output):
        fail(f"sql did not produce output at {output}")


def run_python(manifest):
    script_file = manifest.get("script_file") or os.path.join(WORK, "script.py")
    output = manifest.get("output") or os.path.join(WORK, "output.parquet")
    inputs = manifest.get("inputs") or []
    if inputs:
        os.environ["LEDGER_INPUT_PATH"] = inputs[0]
    else:
        os.environ["LEDGER_INPUT_PATH"] = ""
    os.environ["LEDGER_INPUT_PATHS"] = os.pathsep.join(inputs)
    input_ids = manifest.get("input_ids") or []
    os.environ["LEDGER_INPUT_IDS"] = os.pathsep.join(input_ids)
    os.environ["LEDGER_OUTPUT_PATH"] = output
    # ADR-038: a reviewable transform writes per-row evidence here.
    os.environ["LEDGER_EVIDENCE_PATH"] = os.path.join(WORK, "evidence.parquet")

    import runpy
    try:
        runpy.run_path(script_file, run_name="__main__")
    except SystemExit as error:
        # Scripts commonly finish through `sys.exit(main())`. A zero exit is a
        # normal return from runpy, so the wrapper must still write status.json.
        if error.code not in (None, 0):
            fail(f"python execution exited with status {error.code}")
    except Exception as error:
        fail(f"python execution failed: {error}")
    if not os.path.exists(output):
        fail(f"python did not produce output at {output}")


def main():
    try:
        with open(MANIFEST) as handle:
            manifest = json.load(handle)
    except Exception as error:
        fail(f"cannot read manifest {MANIFEST}: {error}")

    kind = manifest.get("kind")
    if kind == "sql":
        run_sql(manifest)
    elif kind == "python":
        run_python(manifest)
    else:
        fail(f"unknown transform kind: {kind!r}")

    output = manifest.get("output") or os.path.join(WORK, "output.parquet")
    try:
        with open(STATUS, "w") as handle:
            json.dump({"ok": True, "output": output}, handle)
    except Exception as error:
        fail(f"cannot write status: {error}")


if __name__ == "__main__":
    main()
