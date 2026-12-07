# Solidcore account identity (use case 1)

Decide whether accounts that share an email address belong to the same person or
to different people using one inbox, then let a human review the borderline
groups. This example is a complete transform flow for ADR-016: deterministic
matching, reviewable result, per-row evidence, and input manifest.

All data here is synthetic.

## Data

Two sources with the same client fields (`name`, `email`, `phone`, `birthday`,
`address`) and an `id` per source:

| Source | File |
| --- | --- |
| Billing | `data/billing_accounts.csv` |
| Booking | `data/booking_accounts.csv` |

Rows are identified as `source:id`, so the same person can appear in both
sources under different ids.

## Matching rules

Rows with the same normalized email are compared pairwise:

- **same_person**: phone matches, or birthday matches and name similarity is at
  least 0.5 (token Jaccard).
- **shared_email**: no phone or birthday agreement; only the email (and
  possibly the address) coincides.
- **undetermined**: signals conflict, e.g. same birthday but different phones
  and dissimilar names. Reviewers decide these.
- **single**: the email occurs once, nothing to decide.

Emails are compared case-insensitively; phones are reduced to digits; names are
lowercased and split into tokens; addresses are whitespace-normalized. There is
no cross-email linking: a person using two addresses stays in two groups.

## Outputs

`scripts/resolve_accounts.py` writes:

- `outputs/result.parquet`: one row per account with `_row_id`, source values,
  `classification`, `group_size`, `match_signals`, `partners`.
- `outputs/evidence.parquet`: one `_row_id`/`partner_id` row per pair, plus a
  blank-partner row for single accounts so every result row has evidence.
- `outputs/inputs.json`: both CSVs as `workspaceFile` refs with SHA-256.

`_row_id` is unique in the result and every result id has at least one evidence
row, which is what a reviewable flow requires.

## Run it

From the project workspace root:

```bash
python3 scripts/resolve_accounts.py
```

Dependency-free classification check (used by the repository test):

```bash
python3 scripts/resolve_accounts.py --check --data data
```

Expected summary: 12 accounts, 6 groups, 4 same-person accounts, 5 shared-email
accounts, 2 undetermined accounts, 1 single account.

To register the run as a transform result, save the task with:

| Field | Value |
| --- | --- |
| Command | `python3 scripts/resolve_accounts.py` |
| Transform | `solidcore-account-identity` |
| Result path | `outputs/result.parquet` |
| Evidence path | `outputs/evidence.parquet` |
| Input manifest | `outputs/inputs.json` |
| Implementation file | `scripts/resolve_accounts.py` |
| Requires review | yes |

The result resolves to "needs human review". Each row carries a `_determination`
column (ADR-040): `determined` rows enter the **review phase** (accept or
reject), `undetermined` rows enter the **resolution phase** (reviewer provides
the final classification via `resolve`). Rejected rows can be resolved directly
or taken over into the resolution queue. All rows must reach a terminal state
(`accepted` or `resolved`) before the result can be delivered downstream.

## Privacy

The model only receives workspace metadata: column names, types, null rates,
distinct counts and format-validity rates. Email, phone, birthday and address
values are detected as sensitive and kept out of L3 samples; raw values stay in
the workspace and in the local review panel. The input manifest fixes both
source files by hash, so editing a CSV after a run voids the result instead of
silently reusing it.
