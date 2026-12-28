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

    /// Scorer only: the platform's automatic rating of one paid step.
    /// Accepted while the hold is Held, Released or Resolved with something
    /// charged; a Disputed hold waits for the arbiter (`NotSettled`).
    pub fn submit_for_receipt(
        env: Env,
        caller: Address,
        escrow: Address,
        hold_id: BytesN<32>,
        rating_0_to_100: u32,
        kind: Symbol,
    ) -> Result<(), Error> {
        caller.require_auth();
        if caller != scorer(&env)? {
            return Err(Error::Unauthorized);
        }
        if rating_0_to_100 > 100 || kind != AUTO {
            return Err(Error::OutOfRange);
        }
        let r = checked_receipt(&env, &escrow, &hold_id)?;
        if r.state == HoldState::Disputed {
            return Err(Error::NotSettled);
        }
        apply_rating(&env, &escrow, &r, rating_0_to_100, AUTO)
    }

    /// The paying wallet rates its own paid step. The payer must be the
    /// receipt's, must not own the agent (OD-S32-A), and cannot rate while
    /// the hold is disputed (OD-S32-C): it rates after the arbiter resolves.
    pub fn rate(
        env: Env,
        payer: Address,
        escrow: Address,
        hold_id: BytesN<32>,
        rating_0_to_100: u32,
    ) -> Result<(), Error> {
        payer.require_auth();
        if rating_0_to_100 > 100 {
            return Err(Error::OutOfRange);
        }
        let r = checked_receipt(&env, &escrow, &hold_id)?;
        if r.payer != payer || r.payer == r.owner {
            return Err(Error::ReceiptMismatch);
        }
        if r.state == HoldState::Disputed {
            return Err(Error::NotSettled);
        }
        apply_rating(&env, &escrow, &r, rating_0_to_100, BUYER)
    }

    /// Scorer only: amends the agent's record with a dispute the arbiter
    /// upheld, i.e. the hold is Resolved with a refund (OD-S32-B). A rejected
    /// dispute (0 bps) leaves no mark. Bumps `disputed`; adds no weight.
    pub fn record_dispute(
        env: Env,
        caller: Address,
        escrow: Address,
        hold_id: BytesN<32>,
    ) -> Result<(), Error> {
        caller.require_auth();
        if caller != scorer(&env)? {
            return Err(Error::Unauthorized);
        }
        let r = checked_receipt(&env, &escrow, &hold_id)?;
        if r.state != HoldState::Resolved || r.refunded <= 0 {
            return Err(Error::ReceiptMismatch);
        }
        let seen = DataKey::Rated(escrow, r.hold_id.clone(), DISPUTE);
        if env.storage().persistent().has(&seen) {
            return Err(Error::Replay);
        }
        let mut state = decayed_state(&env, &r.agent_id);
        state.disputed += 1;
        let rep_key = DataKey::Rep(r.agent_id.clone());
        env.storage().persistent().set(&rep_key, &state);
        ttl::extend_persistent(&env, &rep_key);
        env.storage().persistent().set(&seen, &true);
        ttl::extend_persistent(&env, &seen);
        env.events().publish(
            (V3, symbol_short!("disputed"), r.agent_id),
            (r.hold_id, r.job_id, r.payer),
        );
        Ok(())
    }

    /// Admin only: hands the automatic-rating role to another key.
    pub fn set_scorer(env: Env, new_scorer: Address) -> Result<(), Error> {
        admin(&env)?.require_auth();
        let old = scorer(&env)?;
        env.storage().instance().set(&DataKey::Scorer, &new_scorer);
        ttl::extend_instance(&env);
        env.events().publish(
            (V3, symbol_short!("role")),
            (symbol_short!("scorer"), old, new_scorer),
        );
        Ok(())
    }

    // ── views: the legacy ledger's, unchanged ──────────────────────────
    /// The agent's RepState decayed to now (nothing is written).
    pub fn rep_state(env: Env, agent_id: Symbol) -> RepState {
        decayed_state(&env, &agent_id)
    }

    /// Decayed mean rating in basis points; 0 with no evidence.
    pub fn avg_bps(env: Env, agent_id: Symbol) -> u32 {
        let s = decayed_state(&env, &agent_id);
        if s.weight == 0 {
            0
        } else {
            (s.sum_w / s.weight).clamp(0, 10_000) as u32
        }
    }

    /// The mean blended with a caller-supplied prior, in basis points.
    pub fn rep_bps(env: Env, agent_id: Symbol, prior_bps: u32, prior_weight: i128) -> u32 {
        let s = decayed_state(&env, &agent_id);
        let total_weight = prior_weight + s.weight;
        if total_weight <= 0 {
            return prior_bps;
        }
        let blended = (prior_weight * (prior_bps as i128) + s.sum_w) / total_weight;
        blended.clamp(0, 10_000) as u32
    }

    /// `disputed × 10_000 / count`, clamped to 10_000: a dispute can be
    /// recorded on a step whose automatic rating never landed.
    pub fn dispute_rate_bps(env: Env, agent_id: Symbol) -> u32 {
        let s = decayed_state(&env, &agent_id);
        if s.count == 0 {
            if s.disputed == 0 {
                0
            } else {
                10_000
            }
        } else {
            ((s.disputed as u64) * 10_000 / (s.count as u64)).min(10_000) as u32
        }
    }

    /// Cumulative weight this payer has put behind the agent (never decayed).
    pub fn payer_weight(env: Env, agent_id: Symbol, payer: Address) -> i128 {
        let key = DataKey::PayerW(agent_id, payer);
        let paid: Option<i128> = env.storage().persistent().get(&key);
        if paid.is_some() {
            ttl::extend_persistent(&env, &key);
        }
        ttl::extend_instance(&env);
        paid.unwrap_or(0)
    }

    // ── views: ledger v3 ───────────────────────────────────────────────
    /// Whether this hold on this escrow has a rating (or dispute) of `kind`.
    pub fn is_rated(env: Env, escrow: Address, hold_id: BytesN<32>, rater_kind: Symbol) -> bool {
        env.storage()
            .persistent()
            .has(&DataKey::Rated(escrow, hold_id, rater_kind))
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

/// The allow-list, then the escrow's `receipt`, then the id it echoes. A
/// missing hold (an authorization never settled, or a made-up id) comes back
/// from the escrow as an error and is `NotSettled` here, not a trap.
fn checked_receipt(
    env: &Env,
    escrow: &Address,
    hold_id: &BytesN<32>,
) -> Result<HoldReceipt, Error> {
    let allowed = DataKey::Allowed(escrow.clone());
    if !env.storage().persistent().has(&allowed) {
        return Err(Error::NotAllowed);
    }
    ttl::extend_persistent(env, &allowed);
    let r = match escrow::EscrowClient::new(env, escrow).try_receipt(hold_id) {
        Ok(Ok(r)) => r,
        _ => return Err(Error::NotSettled),
    };
    if &r.hold_id != hold_id {
        return Err(Error::ReceiptMismatch);
    }
    Ok(r)
}

/// What the payer was charged on this hold: the held amount less any refund
/// `resolve` returned, clamped to MAX_WEIGHT. Nothing charged is refused.
fn charged_weight(r: &HoldReceipt) -> Result<i128, Error> {
    let charged = r.amount - r.refunded;
    if charged <= 0 {
        return Err(Error::NotSettled);
    }
    Ok(charged.min(MAX_WEIGHT))
}

#[allow(deprecated)]
fn apply_rating(
    env: &Env,
    escrow: &Address,
    r: &HoldReceipt,
    rating: u32,
    rater: Symbol,
) -> Result<(), Error> {
    let weight = charged_weight(r)?;
    let seen = DataKey::Rated(escrow.clone(), r.hold_id.clone(), rater.clone());
    if env.storage().persistent().has(&seen) {
        return Err(Error::Replay);
    }
    let mut state = decayed_state(env, &r.agent_id);
    state.sum_w += (rating as i128) * 100 * weight;
    state.weight += weight;
    state.count += 1;

    let rep_key = DataKey::Rep(r.agent_id.clone());
    env.storage().persistent().set(&rep_key, &state);
    ttl::extend_persistent(env, &rep_key);
    env.storage().persistent().set(&seen, &true);
    ttl::extend_persistent(env, &seen);
    let payer_key = DataKey::PayerW(r.agent_id.clone(), r.payer.clone());
    let paid: i128 = env.storage().persistent().get(&payer_key).unwrap_or(0);
    env.storage().persistent().set(&payer_key, &(paid + weight));
    ttl::extend_persistent(env, &payer_key);
    ttl::extend_instance(env);

    env.events().publish(
        (V3, symbol_short!("rated"), r.agent_id.clone()),
        (
            r.hold_id.clone(),
            r.job_id.clone(),
            r.payer.clone(),
            rating,
            weight,
            rater,
        ),
    );
    Ok(())
}

#[cfg(test)]
mod test;
