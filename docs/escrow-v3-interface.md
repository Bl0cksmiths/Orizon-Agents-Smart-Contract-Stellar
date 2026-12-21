# PaymentEscrow v3 — frozen interface

Status: **frozen** for S2-12 (ingester), S2-21 (deploy), S2-30 (backend settle
and sweeper), S2-31 (buyer dispute signing) and S2-32 (ReputationLedger v3).
Change it only by a commit to this file, announced to every lane. A deployed
contract cannot be upgraded: a change after S2-21 means a new contract id.

Crates: `contract/payment-escrow-v3` (package `orizon-payment-escrow-v3`, wasm
`orizon_payment_escrow_v3.wasm`) and `contract/escrow-v3-types` (package
`orizon-escrow-v3-types`, the types ReputationLedger v3 also decodes).

## What changes from v2

v2 pays each operator inside `settle`, so a dispute can only be refunded from
the platform's own balance. v3 holds each payout for a dispute window:

- `settle` writes one **Hold** per payout instead of paying it, and returns the
  unspent remainder to the payer at once.
- Inside the window the paying wallet may `open_dispute` a hold. Only the
  arbiter can then `resolve` it, refunding `refund_bps` of it to the payer and
  paying the rest to the operator.
- Once the window has closed, **anyone** can `release` an undisputed hold to
  the owner recorded at settle.
- Ids come from the caller's inputs, never from a counter in instance storage.
  Two transactions simulated against the same ledger always compute the same
  keys they later write, so there is no footprint mismatch (v2's
  `Error(Storage, ExceededLimit)` under concurrency). Runs still share the
  escrow's and a payer's SAC balance entries; those writes serialize, but
  they are fixed footprint keys, so simulation and execution agree.
- `authorize`, `settle`, `open_dispute`, `resolve`, `release` and `reclaim`
  write no instance entry (measured: `authorize` writes 4 entries, v2's 5).

v2 stays deployed and keeps settling its own runs.

## Entry points

```rust
/// window_secs: 1 ..= 30 days (MAX_WINDOW_SECS), else panics with BadAmount.
/// S2-21 deploys with 86,400. There is no set_admin: the admin is permanent.
fn __constructor(env, admin: Address, token: Address, registry: Address,
                 settler: Address, arbiter: Address, window_secs: u64);

/// payer.require_auth(); max_amount > 0 (BadAmount); expires_at > now
/// (Expired); (payer, client_nonce) unused (AlreadyExists). Moves max_amount
/// payer -> escrow in the same invocation, so the payer's one auth entry
/// covers the root call and exactly one sub-invocation: the SAC transfer.
/// `label` is the plan id (`pln_` + 8 hex), as v2's agent_id.
/// Returns auth_id (see Ids). Emits `authd`.
fn authorize(env, payer: Address, client_nonce: BytesN<16>, label: Symbol,
             max_amount: i128, expires_at: u64) -> Result<BytesN<32>, Error>;

/// Settler only (caller.require_auth() and caller == settler, else
/// Unauthorized). Refused for an unknown (NotFound), reclaimed (Revoked) or
/// settled (Replay) authorization. NOT refused after expires_at (v2 rule):
/// whichever of settle and reclaim lands first wins.
/// payouts: 0..=16 (BadPayouts); every amount > 0 and the sum fits an i128
/// (BadAmount); sum <= max_amount (Insufficient).
/// Writes Hold i = hold_id(auth_id, i) for payout i, owner = the registry's
/// owner_of(agent_id) now, release_after = now + window_secs. Returns
/// max_amount - sum to the payer. Emits one `held` per payout, then
/// `returned` (always, even with 0). An empty `payouts` is a full return.
/// Returns the hold ids in payouts order.
fn settle(env, caller: Address, auth_id: BytesN<32>, job_id: BytesN<16>,
          payouts: Vec<Payout>) -> Result<Vec<BytesN<32>>, Error>;

/// payer.require_auth(); payer == hold.payer (Unauthorized); hold is Held
/// (BadState); now < release_after (WindowClosed). No sub-invocations.
/// reason_hash commits to the off-chain reason. Emits `disputed`.
fn open_dispute(env, payer: Address, hold_id: BytesN<32>,
                reason_hash: BytesN<32>) -> Result<(), Error>;

/// arbiter.require_auth() and arbiter == arbiter (Unauthorized);
/// refund_bps <= 10,000 (BadBps); hold is Disputed (BadState).
/// refund = floor(amount * refund_bps / 10,000) to the payer, paid = amount -
/// refund to the owner (the operator keeps the rounding dust). 0 bps is a
/// rejected dispute; 10,000 a full refund. Returns (refund, paid).
/// Emits `resolved`.
fn resolve(env, arbiter: Address, hold_id: BytesN<32>, refund_bps: u32,
           reason_hash: BytesN<32>) -> Result<(i128, i128), Error>;

/// No signature: anyone may call it. Hold is Held (BadState: a Disputed hold
/// waits for the arbiter, a terminal one never moves); now >= release_after
/// (WindowOpen). Pays the whole hold to the owner recorded at settle.
/// Returns the amount paid. Emits `released`.
fn release(env, hold_id: BytesN<32>) -> Result<i128, Error>;

/// v2 semantics. payer.require_auth(); payer == auth.payer (Unauthorized);
/// not settled (Replay); not reclaimed (Revoked); now > expires_at (Locked).
/// Returns max_amount to the payer. Emits `reclaimd`.
fn reclaim(env, payer: Address, auth_id: BytesN<32>) -> Result<i128, Error>;

/// Admin only (host auth error otherwise). Emit `role`.
fn set_settler(env, new_settler: Address) -> Result<(), Error>;
fn set_arbiter(env, new_arbiter: Address) -> Result<(), Error>;

// Views. A simulated read extends nothing on chain.
fn authorization(env, auth_id: BytesN<32>) -> Result<AuthorizationV3, Error>;
fn hold(env, hold_id: BytesN<32>) -> Result<Hold, Error>;
fn holds_of(env, auth_id: BytesN<32>) -> Result<Vec<BytesN<32>>, Error>; // derived, settle order
fn receipt(env, hold_id: BytesN<32>) -> Result<HoldReceipt, Error>;      // what S2-32 cross-calls
fn auth_id_of(env, payer: Address, client_nonce: BytesN<16>) -> BytesN<32>;
fn version(env) -> u32; // 3
fn window_secs(env) -> u64;
fn admin(env) -> Address;
fn settler(env) -> Address;
fn arbiter(env) -> Address;
fn token(env) -> Address;
```

## Types

```rust
// payment-escrow-v3
pub struct Payout { pub agent_id: Symbol, pub amount: i128 }   // v2's map shape
pub struct AuthorizationV3 {
    pub payer: Address, pub label: Symbol, pub max_amount: i128,
    pub spent: i128,        // Σ holds written at settle
    pub expires_at: u64,
    pub revoked: bool,      // reclaimed by the payer
    pub settled: bool,
    pub holds: u32,         // ids are hold_id(auth_id, 0..holds); no index entry
}
pub struct Hold {
    pub auth_id: BytesN<32>, pub job_id: BytesN<16>, pub index: u32,
    pub agent_id: Symbol, pub owner: Address, pub payer: Address,
    pub amount: i128, pub release_after: u64, pub settled_at: u64,
    pub state: HoldState, pub refunded: i128,
}

// escrow-v3-types
#[repr(u32)] pub enum HoldState { Held = 0, Disputed = 1, Released = 2, Resolved = 3 }
pub struct HoldReceipt {
    pub hold_id: BytesN<32>, pub auth_id: BytesN<32>, pub job_id: BytesN<16>,
    pub agent_id: Symbol, pub owner: Address, pub payer: Address,
    pub amount: i128, pub refunded: i128, pub state: HoldState, pub settled_at: u64,
}
```

- Structs travel as an ScMap keyed by field name, so `scval.to_native` decodes
  them without a helper.
- **`state` is a plain u32 on the wire** (`{"u32": 3}`), not a vector of the
  variant name. Map 0–3 to the names above; never renumber.
- `refunded` is 0 unless the hold is Resolved. `amount - refunded` is what the
  operator was actually paid.
- The type names `AuthorizationV3` and `HoldReceipt` avoid v2's
  `Authorization` and `Receipt`, which are in every contract's spec already.
  Field names, not type names, are what travel.
- `HoldState` and `HoldReceipt` live in their own crate, not in
  `orizon-shared`: every `#[contracttype]` in a dependency enters the
  dependent's wasm spec, so a shared module would change the hash of every
  deployed contract.

## Ids

Both are 32 bytes. Anything downstream that accepts only v2's 16-byte ids
needs a branch by escrow version.

```
auth_id = sha256( ScVal::Address(payer).to_xdr() || client_nonce[16] )
hold_id = sha256( auth_id[32] || index as u32 big-endian[4] )
```

The payer's XDR is the ScVal-wrapped address: 44 bytes for a G-address. The
backend can compute every id before it signs or submits anything.

Golden vector, asserted in Rust by `auth_and_hold_ids_match_the_golden_vector`
and reproduced in Python with stellar-sdk 13.2.1 (the backend's pin):

| Input | Value |
|---|---|
| payer | `GA7AI5TAJEZA27I666DSJC4MUJYBEWUYNNZWPU7R2ONA7IZQVO6R5OQV` |
| payer XDR (44 B) | `00000012 00000000 00000000 3e04766049320d7d1ef787248b8ca270125a986b7367d3f1d39a0fa330abbd1e` |
| client_nonce | `11` × 16 |
| auth_id | `69674817df02349835cafafe3a53ff863ae97c1e0a59806f640afd69d919f958` |
| hold_id(auth, 0) | `0f7b02617ee4b59856059046456fe1d2ab2826ed01e9eefa8edc52371511685f` |
| hold_id(auth, 15) | `548b68fa147a3bf8b9542fe322e8482e98815793e561791b5ccf36580fbfe795` |

```python
import hashlib
from stellar_sdk import scval

auth_id = hashlib.sha256(scval.to_address(payer).to_xdr_bytes() + client_nonce).digest()
hold_id = hashlib.sha256(auth_id + index.to_bytes(4, "big")).digest()
```

`job_id` is not checked for uniqueness. The backend keeps generating 16 random
bytes per settle; ReputationLedger v3's replay key uses it.

## Hold states

```mermaid
stateDiagram-v2
  [*] --> Held: settle (settler) · release_after = now + window
  Held --> Disputed: open_dispute (payer signs) · now < release_after
  Held --> Released: release (anyone) · now ≥ release_after · pays the owner
  Disputed --> Resolved: resolve (arbiter) · refund → payer, rest → owner
  Released --> [*]
  Resolved --> [*]
```

- The boundaries never overlap: `open_dispute` needs `now < release_after`,
  `release` needs `now >= release_after`. `now` is the ledger close time.
- Every move out of the wrong state is BadState (13), including "twice".
- **A Disputed hold has no timeout.** It waits for the arbiter (OD-D3: the
  arbiter answers within 72 h, with an alert at 48 h). The release sweeper
  skips a Disputed hold without retrying it. Because a failed SAC transfer
  can also come back as #13 (see Errors), it reads `hold().state` before
  deciding: Disputed, Released or Resolved means skip; Held means retry.

## Errors (u32, CANON numbering)

| Code | Name | Returned by | Meaning |
|---|---|---|---|
| 1 | Unauthorized | settle, open_dispute, resolve, reclaim | caller is not the settler / the hold's payer / the arbiter / the authorization's payer |
| 2 | NotFound | every id lookup | no such authorization or hold |
| 3 | AlreadyExists | authorize | `(payer, client_nonce)` already used |
| 4 | BadAmount | constructor, authorize, settle, resolve | window out of range, `max_amount <= 0`, a payout `<= 0`, the payout sum overflows, the refund product overflows |
| 5 | Insufficient | settle | payouts sum past `max_amount` |
| 6 | Revoked | settle, reclaim | the payer reclaimed |
| 7 | Replay | settle, reclaim | already settled |
| 8 | Expired | authorize | `expires_at <= now` |
| 9 | Locked | reclaim | `now <= expires_at` |
| 10 | BadPayouts | settle | more than 16 payouts |
| 11 | WindowClosed | open_dispute | `now >= release_after` |
| 12 | WindowOpen | release | `now < release_after` |
| 13 | BadState | open_dispute, resolve, release | the hold is not in the one state that allows the move |
| 14 | BadBps | resolve | `refund_bps > 10,000` |

**Decode by escrow version, never with one table.** Codes 4, 8 and 10 mean
something else in v2 (v2: 4 Expired, 101 BadAmount, 102 BadPayouts). The
backend tells the versions apart by id width (16 bytes v2, 32 bytes v3).

**Errors from the contracts v3 calls come back with their own numbers:**

- A payout naming an agent the registry does not hold reverts the whole
  settle with the **registry's** NotFound, `Error(Contract, #2)`. The backend
  tells it from a missing authorization by checking the authorization first,
  and should leave any step without an on-chain owner out of `payouts`.
- A transfer the asset refuses comes back as the **SAC's** error. A frozen
  (deauthorized) balance is `BalanceDeauthorizedError`, `Error(Contract,
  #11)`: the same number as WindowClosed, which `release` and `resolve` never
  return. A G-address with no trustline is the SAC's #13 (`TrustlineMissingError`),
  the same number as BadState. Read #11 and #13 from `release` and `resolve`
  as "the transfer failed", and check the hold's state before concluding.

## Events

Topics, then data. Data is a tuple published as a Vec. `env.events().publish`
keeps CANON's tuple topics. `HoldState` is never in an event; the topic implies
it.

| Topics | Data | When |
|---|---|---|
| `("v3", "authd", label)` | `(auth_id, payer, max_amount, expires_at)` | authorize |
| `("v3", "held", agent_id)` | `(hold_id, auth_id, job_id, owner, payer, amount, release_after)` | settle, one per payout, in order |
| `("v3", "returned")` | `(auth_id, payer, amount)` | every settle, after the `held` events; amount may be 0 |
| `("v3", "disputed", agent_id)` | `(hold_id, payer, reason_hash)` | open_dispute |
| `("v3", "resolved", agent_id)` | `(hold_id, refund, paid, reason_hash)` | resolve |
| `("v3", "released", agent_id)` | `(hold_id, owner, amount)` | release |
| `("v3", "reclaimd")` | `(auth_id, payer, amount)` | reclaim |
| `("v3", "role")` | `(role: "settler" or "arbiter", old, new)` | set_settler, set_arbiter |

ReputationLedger v3 also emits `("v3", "disputed", agent_id)`, with other data.
Key on the emitting contract id first.

## Authorization trees

| Call | Who signs | Sub-invocations in the signed tree |
|---|---|---|
| authorize | the payer | exactly one: the SAC `transfer(payer, escrow, max_amount)` |
| settle | the settler | none (`owner_of` is a read; transfers out are the escrow's own) |
| open_dispute | the payer | none |
| resolve | the arbiter | none |
| release | nobody | none |
| reclaim | the payer | none |
| set_settler, set_arbiter | the admin | none |

A wallet-side guard that refuses auth entries with sub-invocations must allow
exactly `authorize`'s one SAC transfer. When the payer is the transaction
source, the source-account credential covers `require_auth`; a settler or
arbiter signing for a transaction whose source is a channel account signs an
address-credential auth entry.

## Frozen or trustline-less payees

The testnet USDC issuer (`GBBD47…LFLA5`) is auth-revocable and not clawback
enabled: it can freeze a balance but cannot claw it back.

| Path | Escrow frozen | Owner frozen or without a trustline |
|---|---|---|
| `release` | reverts whole; the hold stays Held; retry after unfreeze | same |
| `resolve`, 1–9,999 bps | reverts whole; the hold stays Disputed | reverts whole: the payer's refund is blocked too |
| `resolve`, 10,000 bps | reverts whole | **works**: no owner transfer, the full refund goes through |
| `resolve`, 0 bps | reverts whole | reverts whole |

Nothing is lost in any row: the custody stays in the escrow and every revert
can be retried. A full refund is the arbiter's escape hatch when an owner
can't be paid. The backend should check an owner's USDC trustline before it
settles on the USDC instance.

## Storage lifetime (TTL)

- Every Auth and Hold read and write extends the entry with
  `orizon_shared::ttl::extend_persistent` (180 days, clamped to the network
  maximum, renewed at most once a day). Every state change extends the
  instance the same way, which only bumps its TTL: the instance stays
  read-only in the footprint.
- With the window capped at 30 days, a hold always lives far past
  `release_after + 1 day` (`ttl_keeps_holds_live_through_the_window_plus_a_day`).
- Simulated views extend nothing. A Disputed hold untouched for about 180 days
  archives. Since protocol 23, a transaction restores archived persistent
  entries listed in the restore footprint that simulation fills in, at a fee;
  the keeper (`scripts/extend_ttl.py`) also covers it.

## Invariants

1. **Custody is conserved.** At settle, Σ hold amounts + returned =
   `max_amount`; over a hold's life, refund + paid = amount; once every hold
   ends, the escrow holds nothing for the authorization.
2. **No payout before the window.** Only `release` (needs `now >=
   release_after`) and `resolve` (needs a dispute, which needs `now <
   release_after`) pay an owner.
3. **No dispute after the window.**
4. **refund <= hold.** `refund_bps <= 10,000`, floor division.
5. **One terminal move per hold**, and settled XOR reclaimed per authorization.
6. **Money leaves only to** `hold.payer`, `hold.owner` (recorded at settle) or
   `auth.payer`.
7. **No instance write** outside the constructor and the role setters (by
   review; measured for `authorize` and `settle`, which write 4 and 20
   entries, none of them the instance).

1–6 each have a test.

## The release path

1. `settle` sets `release_after = settle time + window_secs` on every hold it
   writes. The window starts at settle, not at authorize.
2. Until `release_after`, the payer may `open_dispute`. The buyer's site
   should stop offering a dispute about **60 s** before `release_after`: a
   ledger closes every 5 s and the wallet adds its own latency, and a dispute
   that lands at or after `release_after` is WindowClosed.
3. From `release_after` on, anyone may `release` the hold. The backend's
   sweeper calls it from any funded account, with no contract role. A
   WindowOpen answer means it is early. On #11 or #13 the sweeper reads
   `hold().state` first: Disputed, Released or Resolved is skipped for good;
   a hold still Held means the transfer failed (a frozen or trustline-less
   balance) and is retried later.
4. A disputed hold waits for the arbiter's `resolve`, however long that takes.

**Ledger time under protocol 30.** Testnet and mainnet run protocol 30.
`closeTime` is the millisecond close time rounded down, so two ledgers can
share a second; the contract's `<` and `>=` boundaries stay exact. Ledgers
close every 5.0 s, so the 86,400 s window is 17,280 ledgers. The contract is
built with soroban-sdk 25.3.2 (protocol 25 meta); a protocol 30 network runs
wasm built for an older protocol.

## Settle budget

What limits `settle` is the number of **distinct** agents it pays, not the
number of payouts: it calls the registry's `owner_of` once per distinct agent,
and each call loads the registry's instance entry, which lists every
registered id. Plans have at most 6 steps, so a settle pays at most 6
distinct agents today.

Testnet's per-transaction limits (protocol 30, 21 Dec 2026): 400,000,000
instructions and **41,943,040 bytes of memory**. Memory is the one a settle
can reach.

Measured on the built wasm in the SDK test host (`cargo test --features
wasm-budget`, after `stellar contract build`; CI runs it after every build):

| Registry size | Payouts | Distinct agents | Instructions | Memory | Test bound |
|---|---|---|---|---|---|
| 20 | 16 | 16 | 11.0 M | 21.4 MB | < 30 MiB |
| 1,100 | 16 | 6 | 34.4 M | 24.5 MB | < 30 MiB (regression guard) |
| 1,740 (testnet today) | 16 | 6 | 51.1 M | 33.6 MB | < 41,943,040 B (network limit) |

Every row writes 20 entries (16 holds, the authorization, two SAC balances
and the settler's auth nonce in tests), about 9.8 KB, and about 5.5 KB of
events.

How to read it:

- The test host keeps every registered entry in memory, so large-registry
  rows overstate what the network charges. A real transaction loads only its
  footprint.
- Each distinct payee costs about 3.1 M instructions and 2.0 MB at 1,740
  agents (2.1 M and 1.7 MB at 1,100); a simulated `owner_of` on testnet costs
  2.80 M instructions. The cost per payee grows about 0.47 KB per registered
  agent.
- **Estimate on the network today:** 16 distinct payees about 53 M
  instructions and 35 MB; 6 distinct about 22 M and 14 MB.

**Two ceilings, and the nearer one is the registry's own:**

- **Settle memory.** 16 distinct payees run out of memory at roughly 2,700
  registered agents; 6 distinct at roughly 11,000.
- **Registry entry size.** The registry keeps its ids in one instance entry,
  39,440 B for 1,740 ids today, against the 65,536 B entry limit. At about
  22.5 B per id, `register` itself starts failing at roughly **2,900 ids**.
  With 6-step plans, this binds before settle does.
- The owner's ruling (OD-D4): de-duplicate owners in settle (done) and alert
  at **2,400** registered agents. The fix past that is a registry v2 (SCF
  scope); registered agents are never pruned.

RPC's `simulateTransaction` reports no memory figure, so a settle too large
for the network shows up only as a simulation error. S2-21 re-measures a
6-agent settle by simulation against the live registry; read the
instructions from `transactionData`.
