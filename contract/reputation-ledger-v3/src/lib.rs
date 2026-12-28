#![no_std]

//! # ReputationLedger v3: ratings bound to PaymentEscrow v3 receipts
//!
//! The legacy ledger's evidence model (`contract/reputation-ledger`), with a
//! new source of truth for every rating. Each write cross-calls an
//! admin-allow-listed PaymentEscrow v3 for the hold's `HoldReceipt` and takes
//! the agent, job, payer and weight from it: nothing about the job is
//! caller-supplied.
//!
//! - `submit_for_receipt`: the platform's automatic rating, scorer-signed.
//! - `rate`: the paying wallet's own rating, payer-signed.
//! - `record_dispute`: a dispute the arbiter refunded, scorer-signed.
//!
//! One rating per paid step: the replay key is `(escrow, hold_id, kind)`.
//! The decay math and the views are the legacy ledger's, so a reader merges
//! the two ledgers by adding their `RepState` fields.

use orizon_escrow_v3_types::{HoldReceipt, HoldState};
use orizon_shared::ttl;
use soroban_sdk::{
    contract, contracterror, contractimpl, contracttype, symbol_short, Address, BytesN, Env, Symbol,
};

/// The two PaymentEscrow v3 views the ledger reads. A generated client only:
/// the receipt type comes from `orizon-escrow-v3-types`, never a local copy.
mod escrow {
    use orizon_escrow_v3_types::HoldReceipt;
    use soroban_sdk::{contractclient, BytesN, Env};

    #[allow(dead_code)]
    #[contractclient(name = "EscrowClient")]
    pub trait Escrow {
        fn receipt(env: Env, hold_id: BytesN<32>) -> HoldReceipt;
        fn version(env: Env) -> u32;
    }
}

// ── the legacy ledger's decay constants, verbatim ────────────────────
/// Length of one decay epoch in seconds (1 week).
const EPOCH_SECONDS: u64 = 604_800;
/// Forgetting factor λ = DECAY_NUM / DECAY_DEN = 0.925 per epoch.
const DECAY_NUM: i128 = 925;
const DECAY_DEN: i128 = 1000;
/// Beyond this many idle epochs the evidence is reset to zero.
const MAX_DECAY_EPOCHS: u64 = 96;

// ── ledger v3 ─────────────────────────────────────────────────────────
/// Per-rating weight cap: 12 units of the escrow's asset at 7 decimals
/// (OD-E19, the backend's effective cap). A larger receipt is clamped to it,
/// never refused, so one large job cannot set an agent's score.
pub const MAX_WEIGHT: i128 = 120_000_000;
/// The only escrow version the allow-list admits.
pub const ESCROW_VERSION: u32 = 3;

/// Rater kinds: the replay key's last part and the `rated` event's.
pub const AUTO: Symbol = symbol_short!("auto");
pub const BUYER: Symbol = symbol_short!("buyer");
pub const DISPUTE: Symbol = symbol_short!("dispute");
const V3: Symbol = symbol_short!("v3");

/// Per-agent reputation accumulator, field for field the legacy `RepState`.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RepState {
    /// Σ (rating_bps × weight), decayed.
    pub sum_w: i128,
    /// Σ weight, decayed. Weight is what the payer was charged, in the
    /// escrow asset's smallest unit.
    pub weight: i128,
    /// Lifetime accepted ratings (automatic and buyer); never decayed.
    pub count: u32,
    /// Lifetime recorded disputes; never decayed.
    pub disputed: u32,
    /// Epoch of the last write.
    pub last_epoch: u64,
}

#[contracttype]
pub enum DataKey {
    Admin,
    Scorer,
    /// escrow → true while allowed (persistent; removed on disallow).
    Allowed(Address),
    /// agent_id → RepState (persistent).
    Rep(Symbol),
    /// (escrow, hold_id, rater_kind) replay marker (persistent, R-04). A hold
    /// id is derived from the payer and its nonce, not the escrow, so the
    /// escrow is part of the key.
    Rated(Address, BytesN<32>, Symbol),
    /// (agent_id, payer) → cumulative weight (persistent, never decayed).
    PayerW(Symbol, Address),
}

#[contracterror]
#[derive(Copy, Clone, Debug, Eq, PartialEq, PartialOrd, Ord)]
#[repr(u32)]
pub enum Error {
    /// The caller is not the scorer.
    Unauthorized = 1,
    /// A role is not stored (cannot happen after the constructor).
    NotFound = 2,
    /// This hold already has a rating (or dispute) of this kind.
    Replay = 7,
    /// The escrow is not on the allow-list, or (at allow time) is not v3.
    NotAllowed = 20,
    /// The receipt does not back this write: another payer, the agent's own
    /// owner paying, no refunded dispute, or another hold id echoed.
    ReceiptMismatch = 21,
    /// No hold behind the id, a disputed hold, or nothing charged.
    NotSettled = 22,
    /// Rating above 100, or a kind other than `auto` on `submit_for_receipt`.
    OutOfRange = 100,
}

/// Current decay epoch derived from the ledger timestamp.
fn current_epoch(env: &Env) -> u64 {
    env.ledger().timestamp() / EPOCH_SECONDS
}

/// Lazily decay `state` to `current` epoch: scale `sum_w` and `weight` by
/// λ once per elapsed epoch (both scale together, so the mean is unchanged
/// by pure decay). Beyond MAX_DECAY_EPOCHS the evidence is zeroed outright.
/// Lifetime `count` / `disputed` are never decayed.
fn decay_to(state: &mut RepState, current: u64) {
    if current <= state.last_epoch {
        return;
    }
    let delta = current - state.last_epoch;
    if delta >= MAX_DECAY_EPOCHS {
        state.sum_w = 0;
        state.weight = 0;
    } else {
        for _ in 0..delta {
            state.sum_w = state.sum_w * DECAY_NUM / DECAY_DEN;
            state.weight = state.weight * DECAY_NUM / DECAY_DEN;
        }
    }
    state.last_epoch = current;
}

/// Load the agent's RepState decayed to the current epoch — in memory only,
/// nothing is written back (views must never write). Inside a submitted
/// transaction the stored record and the instance get their lifetimes
/// extended; that touches TTL only, never the data.
fn decayed_state(env: &Env, agent_id: &Symbol) -> RepState {
    let now = current_epoch(env);
    let key = DataKey::Rep(agent_id.clone());
    let stored: Option<RepState> = env.storage().persistent().get(&key);
    if stored.is_some() {
        ttl::extend_persistent(env, &key);
    }
    ttl::extend_instance(env);
    let mut state = stored.unwrap_or(RepState {
        sum_w: 0,
        weight: 0,
        count: 0,
        disputed: 0,
        last_epoch: now,
    });
    decay_to(&mut state, now);
    state
}

#[contract]
pub struct ReputationLedgerV3;

#[allow(deprecated)] // env.events().publish, as the other contracts: tuple topics
#[contractimpl]
impl ReputationLedgerV3 {
    pub fn __constructor(env: Env, admin: Address, scorer: Address) {
        env.storage().instance().set(&DataKey::Admin, &admin);
        env.storage().instance().set(&DataKey::Scorer, &scorer);
        ttl::extend_instance(&env);
    }

    /// Admin only. Allowing cross-calls the escrow's `version()` and requires
    /// 3, so a v1 or v2 escrow (whose `receipt` takes a 16-byte id) or a
    /// plain account is refused here with `NotAllowed`, not at the first
    /// rating. Disallowing removes the entry; re-allowing probes again.
    pub fn set_escrow_allowed(env: Env, escrow: Address, allowed: bool) -> Result<(), Error> {
        admin(&env)?.require_auth();
        let key = DataKey::Allowed(escrow.clone());
        if allowed {
            let version = escrow::EscrowClient::new(&env, &escrow).try_version();
            if !matches!(version, Ok(Ok(ESCROW_VERSION))) {
                return Err(Error::NotAllowed);
            }
            env.storage().persistent().set(&key, &true);
            ttl::extend_persistent(&env, &key);
        } else {
            env.storage().persistent().remove(&key);
        }
        ttl::extend_instance(&env);
        env.events()
            .publish((V3, symbol_short!("allow")), (escrow, allowed));
        Ok(())
    }

    pub fn escrow_allowed(env: Env, escrow: Address) -> bool {
        env.storage().persistent().has(&DataKey::Allowed(escrow))
    }

    pub fn scorer(env: Env) -> Result<Address, Error> {
        scorer(&env)
    }

    pub fn admin(env: Env) -> Result<Address, Error> {
        admin(&env)
    }

    pub fn version(_env: Env) -> u32 {
        3
    }
}

fn admin(env: &Env) -> Result<Address, Error> {
    env.storage()
        .instance()
        .get(&DataKey::Admin)
        .ok_or(Error::NotFound)
}

fn scorer(env: &Env) -> Result<Address, Error> {
    env.storage()
        .instance()
        .get(&DataKey::Scorer)
        .ok_or(Error::NotFound)
}

#[cfg(test)]
mod test;
