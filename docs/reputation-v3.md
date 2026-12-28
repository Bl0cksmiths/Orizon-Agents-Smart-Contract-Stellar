# ReputationLedger v3 — ratings bound to escrow v3 receipts

Status: **frozen** for S2-33 (backend automatic ratings, buyer `rate`, merged
reads) and S2-12 (ingester). A deployed contract cannot be upgraded: a change
after the deploy means a new contract id.

Crate: `contract/reputation-ledger-v3` (package `orizon-reputation-ledger-v3`,
wasm `orizon_reputation_ledger_v3.wasm`). The legacy ledger
`contract/reputation-ledger` ("ReputationLedger v2", book key
`reputation_ledger`) stays deployed as the read-only history source.

## What changes from the legacy ledger

The legacy `submit` trusts the scorer for everything: the agent, the job, the
weight, the payer and the kind. One leaked or buggy scorer key could
manufacture reputation. Ledger v3 takes none of these from the caller:

- Every write names an escrow and a hold id, and cross-calls the escrow's
  `receipt(hold_id)`. The agent, job, payer and weight come from that receipt.
- The escrow must be on an admin-managed allow-list. Allowing one cross-calls
  its `version()` and requires 3, so a v1 or v2 escrow is refused at
  configuration time.
- The paying wallet can sign its own rating with `rate`.
- One rating per paid step and kind: the replay key is
  `(escrow, hold_id, kind)` (R-04).
- The decay math, `RepState` and the score views are the legacy ledger's,
  copied verbatim; `decay_matches_the_legacy_ledger_exactly` proves it.

## Entry points

```rust
fn __constructor(env, admin: Address, scorer: Address);

/// Admin only. allowed = true cross-calls escrow.version() and requires 3.
fn set_escrow_allowed(env, escrow: Address, allowed: bool) -> Result<(), Error>;

/// Scorer only: the platform's automatic rating. kind must be "auto".
fn submit_for_receipt(env, caller: Address, escrow: Address, hold_id: BytesN<32>,
                      rating_0_to_100: u32, kind: Symbol) -> Result<(), Error>;

/// The receipt's payer, signing its own rating of one paid step.
fn rate(env, payer: Address, escrow: Address, hold_id: BytesN<32>,
        rating_0_to_100: u32) -> Result<(), Error>;

/// Scorer only: a dispute the arbiter upheld (Resolved with a refund).
fn record_dispute(env, caller: Address, escrow: Address, hold_id: BytesN<32>)
    -> Result<(), Error>;

/// Admin only: hands the scorer role to another key; emits ("v3","role").
fn set_scorer(env, new_scorer: Address) -> Result<(), Error>;

// Views (the legacy ledger's): rep_state, avg_bps, rep_bps, dispute_rate_bps,
// payer_weight. Ledger v3's: is_rated(escrow, hold_id, kind),
// escrow_allowed(escrow), scorer(), admin(), version() -> 3.
```

`rating_0_to_100` is stored as basis points (× 100), as in the legacy ledger.

## Weight

Weight is what the payer was charged on the hold: `amount − refunded`, in the
escrow asset's smallest unit, clamped to `MAX_WEIGHT = 120_000_000` (12 units
at 7 decimals, OD-E19). There is no weight argument, so "over-weight" cannot be
submitted; a larger receipt is clamped, never refused. Nothing charged (a
full refund) is `NotSettled`.

- **Units.** The XLM escrow's weight is in XLM stroops, the USDC escrow's in
  USDC stroops. Readers add them as they are (R-05: plain sums, no XLM
  factor); the legacy ledger's testnet weights are XLM stroops already.
- **Timing (disclosed, not fixed).** A rating made while the hold is Held
  keeps its weight if a later `resolve` refunds part of it: "weight ≤ amount
  charged" holds at rating time. The dispute counter is the amendment
  (`record_dispute`). Re-weighting would need a second write path.

## Which receipt states each write accepts

| Hold state | `submit_for_receipt` (auto) | `rate` (buyer) | `record_dispute` |
|---|---|---|---|
| no hold (unsettled auth or made-up id) | NotSettled | NotSettled | NotSettled |
| Held | yes, weight = amount | yes | ReceiptMismatch |
| Disputed | NotSettled | NotSettled (OD-S32-C) | ReceiptMismatch |
| Released | yes | yes | ReceiptMismatch |
| Resolved, refund 0 (rejected) | yes, weight = amount | yes | ReceiptMismatch |
| Resolved, refund r > 0 | yes if amount − r > 0, weight = amount − r | same | yes (OD-S32-B) |

Every hold is created by `settle`, so Held already proves the step was settled
and charged into the hold.

`rate` also refuses (`ReceiptMismatch`) a payer that is not the receipt's, and
a payer that owns the agent it paid (OD-S32-A, self-pay). `submit_for_receipt`
leaves self-pay to the backend, which excludes it from every count (OD-B6).

## Errors (u32)

| Code | Name | Returned when |
|---|---|---|
| 1 | Unauthorized | `submit_for_receipt` / `record_dispute` caller is not the scorer |
| 2 | NotFound | a role is not stored (cannot happen after the constructor) |
| 7 | Replay | this `(escrow, hold_id, kind)` is already recorded |
| 20 | NotAllowed | the escrow is not allow-listed; at allow time, not a v3 escrow or not a contract |
| 21 | ReceiptMismatch | another payer; self-pay; no refunded dispute; the receipt echoes another hold id |
| 22 | NotSettled | no hold; a disputed hold; nothing charged |
| 100 | OutOfRange | rating above 100; a kind other than `auto` on `submit_for_receipt` |

Every code has a test asserting it. A signature that is missing or for the
wrong address is a host error (the call traps), not a contract error.

## Counters

- `count` counts accepted ratings, automatic and buyer, so one paid step can
  add 2. Never decayed.
- `disputed` counts recorded (refunded) disputes, at most one per hold.
- `dispute_rate_bps = disputed × 10_000 / count`, clamped to 10,000: a dispute
  can be recorded on a step whose automatic rating never landed.

## Events (frozen for S2-12)

| Topics | Data |
|---|---|
| `("v3", "rated", agent_id)` | `(hold_id: BytesN<32>, job_id: BytesN<16>, payer: Address, rating: u32, weight: i128, rater_kind: Symbol)` |
| `("v3", "disputed", agent_id)` | `(hold_id, job_id, payer)` |
| `("v3", "allow")` | `(escrow: Address, allowed: bool)` |
| `("v3", "role")` | `("scorer", old: Address, new: Address)` |

`("v3", "disputed")` has the same topics as the escrow's own dispute event,
with other data: key on the contract id first (R-15). `rater_kind` separates
`auto` from `buyer` for the "≥ 5 payer-signed ratings" count.

## Authorization and cost

- The payer's tree for `rate` is the single node `rate(payer, escrow, hold_id,
  rating)` with no sub-invocations (asserted by
  `the_payer_signs_its_own_rating_and_nothing_else`): the `receipt` cross-call
  is a view and needs no authorization. A wallet that is also the transaction
  source signs only the envelope (source-account credentials). If a relay or
  a fee bump ever sends it, the payer signs the auth entry instead.
- The backend sends `submit_for_receipt` and `record_dispute` with the scorer
  as the operation source, also source-account credentials: three writes
  (`Rep`, `Rated`, `PayerW`), no nonce. The tests' fourth write is the mocked
  signature's nonce.
- Measured on the built wasm (escrow native): `submit_for_receipt` 0.87 M
  instructions and 1.28 MB; `rate` 0.87 M and 1.27 MB. With the escrow as wasm
  too, about 1.4 M and 2.5 MB. Testnet's per-transaction limits on protocol 30
  are 400 M instructions and 40 MiB. The `receipt` cross-call extends the
  hold's TTL, a small rent the rater pays.

## Storage lifetime (TTL)

Every write extends the instance and the entries it touches (`Rep`, `Rated`,
`PayerW`, `Allowed`) to the shared maximum (`orizon_shared::ttl`); reads
extend what they read. `make ttl-extend` covers every contract in the book,
ledger v3 included.

## The legacy ledger: read-only history path

1. **Kept.** The legacy ledger (`reputation_ledger`, `CDCSOBEV…22ZT`) stays
   deployed and is never redeployed. Ledger v3 is a new id
   (`reputation_ledger_v3`). Nothing in ledger v3 calls the legacy ledger.
2. **Writes stop at S2-33's cutover.** The backend sends every v3 run's
   automatic rating to ledger v3 through `submit_for_receipt`; v2 runs, v2
   disputes and the undo path still write legacy until they are gone.
   Optionally, later (OD-D7, not in Week 3), the admin calls legacy
   `set_scorer(<ledger v3 id>)`. Ledger v3 has no `__check_auth` and never
   calls the legacy ledger, so it can never authorize a legacy `submit`: the
   legacy ledger then becomes provably read-only. The admin can reverse it.
3. **Reads merge by addition.** Both ledgers decay with the same epoch
   (`timestamp / 604_800`) and λ = 0.925, so a reader decays each to now
   through its own `rep_state` view (simulated; nothing is written) and adds
   the fields:

   ```python
   def merged_state(agent_id: str) -> dict:
       legacy = read_rep_state(LEGACY_LEDGER, agent_id)  # see 4
       v3 = read_rep_state(LEDGER_V3, agent_id) or ZERO
       return {k: legacy[k] + v3[k] for k in ("sum_w", "weight", "count", "disputed")}

   def merged_rep_bps(agent_id: str, prior_bps: int, prior_weight: int) -> int:
       s = merged_state(agent_id)
       total = prior_weight + s["weight"]
       if total <= 0:
           return prior_bps
       return max(0, min(10_000, (prior_weight * prior_bps + s["sum_w"]) // total))
   ```

   Decaying two ledgers separately differs from decaying their sum by at most
   one unit of `sum_w` and of `weight` per ledger per epoch, far below a basis
   point.
4. **Archival is not a failure.** Since protocol 23, RPC simulation reads an
   archived entry, and a submitted call restores an archived key in its
   footprint (the restore is paid as a write). So an archived legacy `Rep`
   still reads, and a rating on an archived hold still lands (the rater pays
   the restore). A legacy read fails only on an RPC error: the reader then
   uses the last legacy value it stored, and reports a failed read if it has
   none (OD-E25); it never falls back to the prior alone. `make ttl-extend`
   keeps the legacy entries live for cost and hygiene, not for correctness.
5. **Labels.** Legacy disputes stay in `legacy.disputed`. Legacy weights are
   scorer-asserted; any view that splits the two ledgers labels them so.

## Deploy and allow-list

`make preflight-ledger-v3 EXPECTED_SHA256=<CI line>` checks the roles and the
book, builds the wasm and requires its sha256 to equal the CI wasm job's line,
then simulates the upload and builds the create transaction (wasm hash and
constructor `(admin, scorer)` decoded and checked). It signs and sends nothing.

`make deploy-ledger-v3 EXPECTED_SHA256=<same>` sends up to four transactions
from the admin, each link printed the moment it is sent:

1. upload (skipped when the code is already on chain);
2. create, with the constructor in the same transaction (admin = the book's
   admin, scorer = the platform key, OD-D6), then `version`, `admin`,
   `scorer` and the on-chain sha256 verified; the book gains
   `reputation_ledger_v3` and its `_scorer`, `_admin` and `_wasm_sha256` keys;
3. and 4. `set_escrow_allowed(payment_escrow_v3_xlm, true)` and
   `(payment_escrow_v3_usdc, true)`, each simulated first and checked with
   `escrow_allowed` after.

A re-run resumes: it verifies the recorded ledger instead of creating
another, and skips an escrow already allowed. `REDEPLOY=yes` creates a new
ledger. After the deploy, the wasm's line goes into `deployed-wasm-hashes.txt`
so CI proves the deployed ledger still reproduces.

**Undo.** Until S2-33 sets `REPUTATION_LEDGER_V3`, nothing reads the new id:
abandon it and drop its book keys. A wrongly allowed escrow is removed with
`set_escrow_allowed(escrow, false)`, effective on the next rating. Recorded
ratings are permanent; a bad batch means a new ledger id, never an edit.
