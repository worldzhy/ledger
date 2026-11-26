#!/usr/bin/env python3
"""Resolve Solidcore accounts that share an email address (use case 1).

Two sources hold client information: billing accounts and booking accounts.
An account row is identified by ``source:id``. Rows sharing the same
normalized email are compared pairwise:

- same person: the phone matches, or the birthday matches and the names are
  similar enough;
- shared email: nothing besides the email (and possibly the address) agrees;
- undetermined: signals conflict, e.g. same birthday but different phones and
  dissimilar names. These are the rows a reviewer must decide.

The result is one row per account, evidence is one row per account and partner.
Both carry the reserved ``_row_id`` column required by reviewable flows.

Run ``--check`` for a dependency-free classification summary; the normal path
writes Parquet and an input manifest with pyarrow.
"""

from __future__ import annotations

import argparse
import csv
import hashlib
import json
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
    return re.sub(r"[^a-z0-9\u4e00-\u9fff]+", " ", value.strip().lower()).strip()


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


def load_accounts(data_dir: Path) -> list[dict[str, str]]:
    accounts: list[dict[str, str]] = []
    for path in sorted(data_dir.glob("*.csv")):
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
                    }
                )
    accounts.sort(key=lambda account: account["_row_id"])
    return accounts


def pair_signals(left: dict[str, str], right: dict[str, str]) -> list[str]:
    signals: list[str] = []
    if left["phone_key"] and left["phone_key"] == right["phone_key"]:
        signals.append("phone")
    if left["birthday_key"] and left["birthday_key"] == right["birthday_key"]:
        signals.append("birthday")
    if left["address_key"] and left["address_key"] == right["address_key"]:
        signals.append("address")
    similarity = name_similarity(left["name"], right["name"])
    if similarity >= 0.8:
        signals.append("name")
    return signals


def classify_group(members: list[dict[str, str]]) -> str:
    if len(members) <= 1:
        return CLASS_SINGLE
    phone_match = False
    birthday_match = False
    name_match = False
    for index, left in enumerate(members):
        for right in members[index + 1 :]:
            signals = pair_signals(left, right)
            phone_match = phone_match or "phone" in signals
            birthday_match = birthday_match or "birthday" in signals
            name_match = name_match or "name" in signals
    if phone_match:
        return CLASS_SAME
    if birthday_match and name_match:
        return CLASS_SAME
    if birthday_match:
        # Same birthday, different phones and names: conflicting evidence.
        return CLASS_UNDETERMINED
    return CLASS_SHARED


def resolve(accounts: list[dict[str, str]]) -> list[dict[str, object]]:
    groups: dict[str, list[dict[str, str]]] = {}
    for account in accounts:
        key = account["email_key"] or f"__no_email__:{account['_row_id']}"
        groups.setdefault(key, []).append(account)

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


def write_outputs(rows: list[dict[str, object]], data_dir: Path, output_dir: Path) -> None:
    import pyarrow as pa
    import pyarrow.parquet as pq

    output_dir.mkdir(parents=True, exist_ok=True)
    result = pa.Table.from_pylist(rows)
    pq.write_table(result, output_dir / "result.parquet")
    pq.write_table(
        pa.Table.from_pylist(evidence_rows(rows)),
        output_dir / "evidence.parquet",
    )

    inputs = []
    for path in sorted(data_dir.glob("*.csv")):
        relative = path.relative_to(data_dir.parent).as_posix()
        inputs.append(
            {
                "kind": "table",
                "table": {
                    "kind": "workspaceFile",
                    "path": relative,
                    "sha256": hashlib.sha256(path.read_bytes()).hexdigest(),
                },
            }
        )
    (output_dir / "inputs.json").write_text(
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
    parser.add_argument("--data", default="data", type=Path)
    parser.add_argument("--output", default="outputs", type=Path)
    parser.add_argument(
        "--check",
        action="store_true",
        help="print the classification summary without writing Parquet",
    )
    args = parser.parse_args()

    rows = resolve(load_accounts(args.data))
    if args.check:
        print(json.dumps(summary(rows), ensure_ascii=False, sort_keys=True))
        return 0

    write_outputs(rows, args.data, args.output)
    print(json.dumps(summary(rows), ensure_ascii=False, sort_keys=True))
    return 0


if __name__ == "__main__":
    sys.exit(main())
