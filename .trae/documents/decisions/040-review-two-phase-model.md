# 040 Review two-phase model

- Status: accepted
- Date: 2026-12-07
- Supersedes: ADR-016 decision four (review status model)
- Related: ADR-016, ADR-038

## Background

ADR-016 decision four modeled row-level review as a flat status enum
(`pending / accepted / rejected / deferred`) with three reviewer actions
(accept, reject, defer). The solidcore account-identity example
(`examples/example01`) exposed several problems with this model:

1. **Operation-semantics mismatch.** `reject` was a row-level operation carrying
   a rule-level meaning ("the classification rule is wrong, change the script").
   No mechanism aggregated per-row rejections into a rule-level signal, and no
   mechanism forced the reviewer to actually change the rule.

2. **No first-class path for human correction.** When a transform's output was
   wrong on a specific row but the rule itself was sound, the reviewer had no
   way to override the value. Rejecting meant "change the rule and re-run" even
   for one-off corrections.

3. **`undetermined` was a business-column value, not a system concept.** The
   review system could not distinguish "transform could not decide" from
   "reviewer has not looked yet" without parsing business-column semantics.

4. **`deferred` allowed indefinite postponement.** A deferred row blocked
   downstream delivery forever (ADR-038 gate) with no forcing function.

This ADR replaces the flat review model with a two-phase model that addresses
all four problems.

## Decision one: two phases — review and resolution

Row-level review splits into two phases with distinct semantics:

| Phase | Input rows | Reviewer does | Terminal state |
| --- | --- | --- | --- |
| **Review** | `_determination = "determined"` | Accept or reject the transform's judgment | `accepted` |
| **Resolution** | `_determination = "undetermined"` + rows transferred from review | Give the final value for the row | `resolved` |

Review is a low-cognitive-burden verification pass. Resolution is a
high-cognitive-burden decision pass. The UI presents them as separate stages,
not a single interleaved queue.

## Decision two: `_determination` column

A new reserved column `_determination` is written by the transform at output
time. It is immutable — reviewer actions never modify it.

| Value | Meaning | Phase assignment |
| --- | --- | --- |
| `determined` | The transform produced a definitive result for this row | Review |
| `undetermined` | The transform could not produce a definitive result | Resolution |

The review system reads `_determination` to route rows to the correct phase
without parsing business-column semantics. A transform that supports review
must write this column on every row.

## Decision three: actions — accept, reject, takeover, resolve, revert

Five actions replace the old flat enum. They belong to different structural
levels:

```rust
pub enum ReviewAction {
    Accept,
    Reject,
}

pub enum ResolutionAction {
    Resolve { value: String },
}

pub enum EntryAction {
    Review(ReviewAction),
    Resolution(ResolutionAction),
    Takeover,
    Revert,
}
```

| Action | Level | Effect |
| --- | --- | --- |
| `Accept` | Review phase internal | Row accepted as-is. Terminal. |
| `Reject` | Review phase internal | Row rejected. Eligible for resolution. |
| `Takeover` | **Inter-phase transition** | Transfers row from review to resolution. |
| `Resolve { value }` | Resolution phase internal | Reviewer provides the final value. Terminal. |
| `Revert` | Universal | Returns row to its initial pending state. |

The reject-to-resolution linkage is a UI concern, not a data-model constraint.
Both flows are valid:

- **Auto-flow**: rejected rows appear in the resolution queue automatically.
- **Manual transfer**: reviewer explicitly takeovers rows (including a
  "takeover all" batch action) to move them into the resolution queue.

A rejected row can be resolved directly (auto-flow) or takeover-then-resolved
(manual transfer). The data model permits both.

## Decision four: state derivation from reviews.jsonl

The `_review_status` column in the result parquet is the transform's immutable
initial marker (always `"pending"`). The current row state is derived from
`reviews.jsonl`:

```
current_state(row) =
  if review_entries(row).is_empty() → initial_state(row._determination)
  else → derive_from(review_entries(row).last())

initial_state(determined)   = review pending
initial_state(undetermined) = resolution pending

derive_from(Accept)   = accepted (terminal)
derive_from(Reject)   = rejected
derive_from(Takeover) = resolution pending
derive_from(Resolve)  = resolved (terminal)
derive_from(Revert)   = initial_state(row._determination)
```

`Revert` always returns to the initial state determined by `_determination`,
regardless of how many actions precede it. The full action history is preserved
in `reviews.jsonl` for audit.

## Decision five: state machine

```
determined row:
  review: pending → accept   → accepted (terminal)
  review: pending → reject   → rejected
  review: pending → takeover → resolution: pending
  rejected        → resolve  → resolved (terminal)
  rejected        → takeover → resolution: pending
  resolution: pending → resolve → resolved (terminal)

undetermined row:
  resolution: pending → resolve → resolved (terminal)

any non-pending state → revert → initial pending
```

`Resolve` carries the final value. It modifies only the columns declared as
reviewable by the transform — never the original source data. The original
data correction path remains `DiffRecord`.

## Decision six: reviewable columns declaration

A reviewable transform declares which columns the reviewer may modify during
`Resolve`. This is a whitelist — the type system prevents the reviewer from
modifying undeclared columns. The declaration lives in the transform's
registration metadata.

The old model's implicit assumption that only a `classification` column could
be modified is replaced by this explicit declaration, generalizing to any
transform that modifies fields (phone normalization, spam flagging, name
concatenation, etc.).

## Decision seven: downstream gate

The downstream delivery gate (ADR-038) is updated:

- `accepted` rows: delivered with the transform's original values.
- `resolved` rows: delivered with the reviewer's override values.
- `pending` / `rejected` rows: **blocked** — they must reach a terminal state
  before delivery.

The gate remains blocking. Unreviewed or unresolved rows never leak to
downstream consumers.

## Rejected alternatives

| Alternative | Rejection reason |
| --- | --- |
| Single-phase flat model (ADR-016 original) | Operation-semantics mismatch on reject; no correction path; undetermined not a system concept |
| Separate state machines per phase with independent logs | Cross-phase revert requires reading two logs; row history fragmented |
| Takeover as resolution-internal action carrying a value | Takeover is a transition, not an internal action. Resolve carries the value |
| Accept renamed to Confirm | Accept is precise for its remaining scope (review-phase only). Renaming is unnecessary after the two-phase split |
| Deferred retained as a fourth action | Deferred rows block downstream forever. Indefinite postponement is replaced by takeover-to-resolution which forces a decision |

## Impact

- `ledger-types`: `ReviewStatus` replaced by `EntryAction`, `ReviewAction`,
  `ResolutionAction`, `ReviewState`, `ResolutionState`, `Determination`. New
  `DETERMINATION_COLUMN` constant. `ReviewEntry.action` type changes.
  `ReviewCounts` restructured.
- `ledger-workspace`: `set_review_status` replaced by `apply_entry_action`.
  State derivation logic reads reviews.jsonl instead of overwriting the
  `_review_status` column. `prepare_reviewable` writes `_determination`.
  `reviewed_subset` gate updated for new terminal states.
- IPC: `transform_review_rows` accepts `EntryAction` instead of `ReviewStatus`.
- Frontend: review panel splits into review and resolution stages.
- `examples/example01`: writes `_determination` column.
