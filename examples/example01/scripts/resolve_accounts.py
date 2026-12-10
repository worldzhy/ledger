#!/usr/bin/env python3
"""Resolve accounts that may belong to the same person (use case 1).

Four data sources hold client information:

- ``billing_accounts.csv`` and ``booking_accounts.csv``: the two main sources
  with ``name``, ``email``, ``phone``, ``birthday`` and ``address``.
- ``email_aliases.xlsx``: maps one canonical email to its aliases, so two
  accounts with different but linked emails are compared too.
- ``device_fingerprints.xlsx``: records which device each account logged in
  from; a shared device is a strong same-person signal.

An account row is identified by ``source:id``. Rows are grouped by their
effective email (canonical email resolved through the alias table) and compared
pairwise:

- same person: the phone matches, the device matches, or the birthday matches
  and the names are similar enough;
- shared email: nothing besides the email (and possibly the address) agrees;
- undetermined: signals conflict, e.g. same birthday but different phones and
  dissimilar names. These are the rows a reviewer must decide.

The result is one row per account, evidence is one row per account and partner.
Both carry the reserved ``_row_id`` column required by reviewable flows.

Run ``--check`` for a dependency-free classification summary; the normal path
writes Parquet and an input manifest with pyarrow. The ``--check`` path reads
CSV only, so it stays dependency-free.
"""

from __future__ import annotations

import argparse
import csv
import hashlib
import json
import os
import re
import sys
from pathlib import Path

NAME_THRESHOLD = 0.5

CLASS_SAME = "same_person"
CLASS_SHARED = "shared_email"
CLASS_UNDETERMINED = "undetermined"
CLASS_SINGLE = "single"


def normalize_email(value: str) -> str:
    return value.strip().lower()


def normalize_phone(value: str) -> str:
    return re.sub(r"\D", "", value)


def normalize_name(value: str) -> str:
    return re.sub(r"[^a-z0-9一-鿿]+", " ", value.strip().lower()).strip()


def name_tokens(value: str) -> set[str]:
    return {token for token in normalize_name(value).split(" ") if token}


def name_similarity(left: str, right: str) -> float:
    left_tokens = name_tokens(left)
    right_tokens = name_tokens(right)
    if not left_tokens or not right_tokens:
        return 0.0
    return len(left_tokens & right_tokens) / len(left_tokens | right_tokens)


def normalize_address(value: str) -> str:
    return re.sub(r"\s+", " ", value.strip().lower())


def normalize_birthday(value: str) -> str:
    return value.strip().replace("/", "-")


def input_paths(data_dir: Path) -> list[Path]:
    declared = os.environ.get("LEDGER_INPUT_PATHS", "")
    if declared:
        return [Path(value) for value in declared.split(os.pathsep) if value]
    single = os.environ.get("LEDGER_INPUT_PATH", "")
    if single:
        return [Path(single)]
    return sorted(
        path for path in data_dir.iterdir() if path.suffix.lower() in {".csv", ".xlsx"}
    )


def load_accounts(paths: list[Path]) -> list[dict[str, str]]:
    accounts: list[dict[str, str]] = []
    for path in sorted((path for path in paths if path.suffix.lower() == ".csv"), key=lambda path: path.name):
        with path.open(newline="", encoding="utf-8") as handle:
            for row in csv.DictReader(handle):
                account_id = f"{path.stem}:{row['id'].strip()}"
                accounts.append(
                    {
                        "_row_id": account_id,
                        "source": path.stem,
                        "name": row.get("name", "").strip(),
                        "email": row.get("email", "").strip(),
                        "phone": row.get("phone", "").strip(),
                        "birthday": row.get("birthday", "").strip(),
                        "address": row.get("address", "").strip(),
                        "email_key": normalize_email(row.get("email", "")),
                        "phone_key": normalize_phone(row.get("phone", "")),
                        "birthday_key": normalize_birthday(row.get("birthday", "")),
                        "address_key": normalize_address(row.get("address", "")),
                        "device_keys": "",
                    }
                )
    accounts.sort(key=lambda account: account["_row_id"])
    return accounts


def load_email_aliases(paths: list[Path]) -> dict[str, str]:
    """Return a bidirectional alias map: alias_email -> canonical_email."""
    path = next((path for path in paths if path.name == "email_aliases.xlsx"), None)
    if path is None or not path.is_file():
        return {}
    import openpyxl

    workbook = openpyxl.load_workbook(path, read_only=True, data_only=True)
    sheet = workbook.active
    aliases: dict[str, str] = {}
    rows = list(sheet.iter_rows(values_only=True))
    if not rows:
        return aliases
    header = [str(cell).strip().lower() if cell is not None else "" for cell in rows[0]]
    canonical_idx = header.index("canonical_email")
    alias_idx = header.index("alias_email")
    for row in rows[1:]:
        canonical = str(row[canonical_idx] or "").strip().lower()
        alias = str(row[alias_idx] or "").strip().lower()
        if canonical and alias:
            aliases[alias] = canonical
            aliases.setdefault(canonical, canonical)
    return aliases


def load_devices(paths: list[Path]) -> dict[str, set[str]]:
    """Return account_id -> set of device_ids."""
    path = next((path for path in paths if path.name == "device_fingerprints.xlsx"), None)
    if path is None or not path.is_file():
        return {}
    import openpyxl

    workbook = openpyxl.load_workbook(path, read_only=True, data_only=True)
    sheet = workbook.active
    devices: dict[str, set[str]] = {}
    rows = list(sheet.iter_rows(values_only=True))
    if not rows:
        return devices
    header = [str(cell).strip().lower() if cell is not None else "" for cell in rows[0]]
    account_idx = header.index("account_id")
    source_idx = header.index("source")
    device_idx = header.index("device_id")
    for row in rows[1:]:
        account_id = str(row[account_idx] or "").strip()
        source = str(row[source_idx] or "").strip()
        device = str(row[device_idx] or "").strip()
        if not account_id or not source or not device:
            continue
        key = f"{source}:{account_id}"
        devices.setdefault(key, set()).add(device)
    return devices


def pair_signals(left: dict[str, str], right: dict[str, str]) -> list[str]:
    signals: list[str] = []
    if left["phone_key"] and left["phone_key"] == right["phone_key"]:
        signals.append("phone")
    if left["birthday_key"] and left["birthday_key"] == right["birthday_key"]:
        signals.append("birthday")
    if left["address_key"] and left["address_key"] == right["address_key"]:
        signals.append("address")
    left_devices = set(left.get("device_keys", "").split(";")) if left.get("device_keys") else set()
    right_devices = set(right.get("device_keys", "").split(";")) if right.get("device_keys") else set()
    if left_devices & right_devices:
        signals.append("device")
    similarity = name_similarity(left["name"], right["name"])
    if similarity >= 0.8:
        signals.append("name")
    return signals


def classify_group(members: list[dict[str, str]]) -> str:
    if len(members) <= 1:
        return CLASS_SINGLE
    phone_match = False
    device_match = False
    birthday_match = False
    name_match = False
    for index, left in enumerate(members):
        for right in members[index + 1 :]:
            signals = pair_signals(left, right)
            phone_match = phone_match or "phone" in signals
            device_match = device_match or "device" in signals
            birthday_match = birthday_match or "birthday" in signals
            name_match = name_match or "name" in signals
    if phone_match or device_match:
        return CLASS_SAME
    if birthday_match and name_match:
        return CLASS_SAME
    if birthday_match:
        # Same birthday, different phones and names: conflicting evidence.
        return CLASS_UNDETERMINED
    return CLASS_SHARED


def resolve(
    accounts: list[dict[str, str]],
    aliases: dict[str, str] | None = None,
    devices: dict[str, set[str]] | None = None,
) -> list[dict[str, object]]:
    aliases = aliases or {}
    devices = devices or {}
    for account in accounts:
        account["device_keys"] = ";".join(sorted(devices.get(account["_row_id"], set())))

    groups: dict[str, list[dict[str, str]]] = {}
    for account in accounts:
        email_key = account["email_key"]
        canonical = aliases.get(email_key, email_key)
        group_key = canonical or f"__no_email__:{account['_row_id']}"
        groups.setdefault(group_key, []).append(account)

    rows: list[dict[str, object]] = []
    for members in groups.values():
        members.sort(key=lambda account: account["_row_id"])
        classification = classify_group(members)
        for account in members:
            partners = [
                member["_row_id"] for member in members if member["_row_id"] != account["_row_id"]
            ]
            signals = sorted(
                {
                    signal
                    for partner in members
                    if partner["_row_id"] != account["_row_id"]
                    for signal in pair_signals(account, partner)
                }
            )
            rows.append(
                {
                    "_row_id": account["_row_id"],
                    "_determination": (
                        "undetermined" if classification == CLASS_UNDETERMINED else "determined"
                    ),
                    "source": account["source"],
                    "name": account["name"],
                    "email": account["email"],
                    "phone": account["phone"],
                    "birthday": account["birthday"],
                    "address": account["address"],
                    "classification": classification,
                    "group_size": len(members),
                    "match_signals": ";".join(signals),
                    "partners": ";".join(partners),
                }
            )
    rows.sort(key=lambda row: str(row["_row_id"]))
    return rows


def evidence_rows(rows: list[dict[str, object]]) -> list[dict[str, object]]:
    evidence: list[dict[str, object]] = []
    for row in rows:
        partners = [partner for partner in str(row["partners"]).split(";") if partner]
        if not partners:
            evidence.append(
                {
                    "_row_id": row["_row_id"],
                    "partner_id": "",
                    "signals": "",
                }
            )
            continue
        for partner in partners:
            evidence.append(
                {
                    "_row_id": row["_row_id"],
                    "partner_id": partner,
                    "signals": row["match_signals"],
                }
            )
    return evidence


def write_outputs(rows: list[dict[str, object]], paths: list[Path], output_dir: Path) -> None:
    import pyarrow as pa
    import pyarrow.parquet as pq

    output_dir.mkdir(parents=True, exist_ok=True)
    result_path = Path(os.environ.get("LEDGER_OUTPUT_PATH", output_dir / "result.parquet"))
    evidence_path = Path(os.environ.get("LEDGER_EVIDENCE_PATH", output_dir / "evidence.parquet"))
    result_path.parent.mkdir(parents=True, exist_ok=True)
    evidence_path.parent.mkdir(parents=True, exist_ok=True)
    result = pa.Table.from_pylist(rows)
    pq.write_table(result, result_path)
    pq.write_table(pa.Table.from_pylist(evidence_rows(rows)), evidence_path)

    input_ids = [
        value for value in os.environ.get("LEDGER_INPUT_IDS", "").split(os.pathsep) if value
    ]
    if input_ids:
        if len(input_ids) != len(paths):
            raise RuntimeError("LEDGER_INPUT_IDS must match the resolved input paths")
        inputs = [
            {
                "kind": "table",
                "table": {
                    "kind": "importedFile",
                    "importedFileId": imported_file_id,
                    "sha256": hashlib.sha256(path.read_bytes()).hexdigest(),
                },
            }
            for path, imported_file_id in sorted(
                zip(paths, input_ids, strict=True), key=lambda item: item[0].name
            )
        ]
        (result_path.parent / "inputs.json").write_text(
            json.dumps(inputs, ensure_ascii=False, indent=2) + "\n",
            encoding="utf-8",
        )


def summary(rows: list[dict[str, object]]) -> dict[str, object]:
    classifications = {str(row["_row_id"]): row["classification"] for row in rows}
    groups: dict[str, str] = {}
    counts = {CLASS_SAME: 0, CLASS_SHARED: 0, CLASS_UNDETERMINED: 0, CLASS_SINGLE: 0}
    for row in rows:
        counts[str(row["classification"])] = counts.get(str(row["classification"]), 0) + 1
    for row in rows:
        if int(row["group_size"]) > 1:
            groups[str(row["email"]).lower()] = str(row["classification"])
    return {
        "accounts": len(rows),
        "groups": len(groups) + sum(1 for row in rows if int(row["group_size"]) == 1),
        "samePersonAccounts": counts[CLASS_SAME],
        "sharedEmailAccounts": counts[CLASS_SHARED],
        "undeterminedAccounts": counts[CLASS_UNDETERMINED],
        "singleAccounts": counts[CLASS_SINGLE],
        "classifications": classifications,
        "groups_detail": groups,
    }


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--imports", default="imports", type=Path)
    parser.add_argument("--output", default="outputs", type=Path)
    parser.add_argument(
        "--check",
        action="store_true",
        help="print the classification summary without writing Parquet (CSV-only, no xlsx)",
    )
    args = parser.parse_args()

    paths = input_paths(args.imports)
    accounts = load_accounts(paths)
    if args.check:
        # Dependency-free path: CSV only, no xlsx.
        rows = resolve(accounts)
        print(json.dumps(summary(rows), ensure_ascii=False, sort_keys=True))
        return 0

    aliases = load_email_aliases(paths)
    devices = load_devices(paths)
    rows = resolve(accounts, aliases, devices)
    write_outputs(rows, paths, args.output)
    print(json.dumps(summary(rows), ensure_ascii=False, sort_keys=True))
    return 0


if __name__ == "__main__":
    sys.exit(main())
