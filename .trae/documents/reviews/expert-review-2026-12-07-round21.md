# Expert Review — Round 21: ADR-040 Two-Phase Review Model

- Date: 2026-12-07
- Scope: plan — ADR-040 seven decisions as claims, verified against implementation
- Mode: single repo (ledger)

## 1. Anchor

| Field | Value |
|---|---|
| Repo | /Users/worldzhy/src/ledger |
| Branch | dev |
| HEAD | 4afe367 |
| Dirty files | 11 modified + 2 untracked — all outside review domain (conversation/sidebar/settings/restore/run) |
| Review domain | transform review (crates/ledger-types, ledger-workspace, src-tauri, src/features/dataset, examples/example01) |
| Provisional | No — review domain is clean |

## 2. Claims and Verdicts

| # | Claim | Verdict | Evidence |
|---|---|---|---|
| D1 | Two phases: review and resolution | **不成立（部分实现）** | Resolution pending queue label mismatch (R21-01) |
| D2 | `_determination` column | **成立** | transform.rs:29-31, register.rs:308-332, resolve_accounts.py:235-240 |
| D3 | Actions: accept, reject, takeover, resolve, revert | **成立** | transform.rs:129-157 |
| D4 | State derivation from reviews.jsonl | **不成立（部分成立）** | Core logic correct; preview() skips replacement when status=None (R21-04) |
| D5 | State machine | **成立** | review.rs:162-185 exhaustive allowlist |
| D6 | Reviewable columns declaration | **不成立** | No declaration mechanism; keep.first() heuristic (R21-02) |
| D7 | Downstream gate | **不成立** | Blocking correct; resolve value delivery has stale-value bug (R21-03) |

## 3. Findings

### R21-01: Resolution pending queue label mismatch — P1

| Field | Value |
|---|---|
| Severity | P1 |
| Confidence | static (file:line) |
| Reachability | Any user opening Resolution tab |
| Impact | Correctness — resolution queue shows zero rows |

**Claim**: Resolution phase filter values `"pending"` and `"resolved"` do not match the derived RowState labels.

**Evidence**:
- Frontend requests filter `"pending"` for Resolution tab: `src/features/dataset/review-panel.tsx:17-19`
- `RowState::ResolutionPending` serializes as `"resolution_pending"`: `crates/ledger-types/src/data/types/transform.rs:218-226`
- `RowState::Rejected` serializes as `"rejected"`: same file
- Preview filtering requires exact label match: `crates/ledger-workspace/src/transform/preview.rs:85`

**Reproduction**: Open Resolution tab. Undetermined rows have label `"resolution_pending"` (not `"pending"`), rejected rows have label `"rejected"` (not `"pending"`). Neither matches the `"pending"` filter, so the resolution queue appears empty.

**Additional issue**: Switching between Review and Resolution tabs while both use `"pending"` filter does not trigger a refetch because `phase` is absent from the preview effect dependencies: `src/features/dataset/review-panel.tsx:105-132`.

**Fix direction**: Resolution tab filters should be `["resolution_pending", "resolved"]` or the preview should accept a phase-aware filter. The effect dependency array must include `phase`.

### R21-02: Reviewable columns declaration not implemented — P1

| Field | Value |
|---|---|
| Severity | P1 |
| Confidence | static (file:line) |
| Reachability | Any resolve action on a multi-column result |
| Impact | Correctness — resolve value written to wrong column |

**Claim**: `reviewed_subset` uses `keep.first()` to select the resolve target column. This is the first non-reserved column, which may not be the intended reviewable column.

**Evidence**:
- Target selection: `crates/ledger-workspace/src/transform/review.rs:330-332`
- TODO comment: `crates/ledger-workspace/src/transform/review.rs:331`
- No declaration mechanism exists in `TransformRecord`, `TransformNodeConfig`, or `RegisterTransform`
- `ResolutionAction::Resolve` carries only `value: String`, no target column

**Reproduction**: Example01 columns are `_row_id, _determination, source, name, email, ..., classification, ...`. After stripping reserved columns, `keep.first()` selects `source`, not `classification`. A resolve value of `"same_person"` would be written to the `source` column.

**Fix direction**: Implement reviewable columns declaration in transform registration metadata. Resolve action should target the declared column(s), not `keep.first()`.

### R21-03: Stale resolve values survive Revert — P1

| Field | Value |
|---|---|
| Severity | P1 |
| Confidence | static (file:line) |
| Reachability | Any Resolve → Revert → Accept sequence |
| Impact | Correctness — accepted row receives stale override value |

**Claim**: `resolve_values` in `reviewed_subset` is populated from every historical Resolve entry and is never cleared by Revert.

**Evidence**:
- `resolve_values` populated from all Resolve entries: `crates/ledger-workspace/src/transform/review.rs:280-290`
- Application checks only whether a historical value exists, not whether current state is Resolved: `:334-345`
- Revert → Accept is legal: `crates/ledger-workspace/src/transform/review.rs:163-177`

**Reproduction**: Reviewer resolves row r1 with value `"same_person"`, then reverts r1, then accepts r1. The delivered subset for r1 contains `"same_person"` (stale override) instead of the original transform value.

**Fix direction**: Only apply resolve values for rows whose current derived state is `Resolved`. Check `state == RowState::Resolved` before applying the override, not just whether a resolve entry exists.

### R21-04: Preview without filter does not replace _review_status — P2

| Field | Value |
|---|---|
| Severity | P2 |
| Confidence | static (file:line) |
| Reachability | Any preview call without status filter |
| Impact | Correctness — badge shows "pending" for all rows |

**Evidence**: `crates/ledger-workspace/src/transform/preview.rs:37-45` — when `status` is `None`, the function delegates to `crate::preview::read_parquet` without deriving or replacing the status column.

**Note**: In practice the frontend always passes a filter (default `"pending"`), so this path is rarely exercised. Severity P2.

### R21-05: Frontend test file uses old model — P2

| Field | Value |
|---|---|
| Severity | P2 |
| Confidence | static (file:line) |
| Reachability | Test suite |
| Impact | Test correctness |

**Evidence**: `src/features/dataset/review-panel.test.tsx` still references old model:
- Old `pending`/`deferred` review-count shape at `:32` and `:72`
- Expects old string action `"accepted"` at `:81`, while component now submits `EntryAction` objects

## 4. False Positives Excluded

None — all candidates confirmed by at least one agent with file:line evidence.

## 5. Verified Invariants

| Invariant | Evidence |
|---|---|
| `derive_row_state` handles all five EntryAction variants correctly | transform.rs:237-251 |
| `apply_entry_action` never writes to _review_status in parquet | review.rs:60-61,132-147 |
| Revert returns to determination-specific initial state | transform.rs:243-246 |
| `validate_action` implements exhaustive allowlist, rejects all other combinations | review.rs:162-185 |
| `_determination` is written by transform and never modified by reviewer actions | register.rs:308-332, review.rs:132-156 |
| Reserved columns stripped from delivered subset | review.rs:317-328 |
| Frontend badge shows derived state (filtered preview path) | preview.rs:95-101 |
| No stale ReviewStatus references in executable code | Grep confirmed |

## 6. Coverage

| Domain | Reviewed | Not Reviewed |
|---|---|---|
| Type definitions (transform.rs) | ✅ | |
| State derivation logic | ✅ | |
| Action validation | ✅ | |
| Review logic (review.rs) | ✅ | |
| Preview logic (preview.rs) | ✅ | |
| Registration (register.rs) | ✅ | |
| IPC commands | ✅ | |
| Frontend review panel | ✅ | |
| Frontend tests | ✅ (found stale) | |
| Example01 | ✅ | |
| Generated bindings | ✅ | |
| Runtime behavior | | Not verified (static analysis only) |
| Multi-column resolve targeting | | Not testable (no declaration mechanism) |

## 7. Fix Priority

| Priority | Finding | Action |
|---|---|---|
| P1 | R21-01 Resolution label mismatch | Fix filter values + add phase to effect deps |
| P1 | R21-02 Reviewable columns declaration | Implement declaration mechanism |
| P1 | R21-03 Stale resolve values | Gate resolve application on current state == Resolved |
| P2 | R21-04 Preview without filter | Replace _review_status in unfiltered path |
| P2 | R21-05 Stale frontend test | Update test to new model |
