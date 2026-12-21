#![no_std]

//! PaymentEscrow v3: custody at `authorize`, one Hold per payout at `settle`,
//! a payer-opened dispute inside the window, arbiter `resolve`, and a
//! permissionless `release` once the window has closed.
//!
//! Ids are derived from the caller's inputs, never from a counter, so two
//! transactions simulated against the same ledger never collide on a key.

use orizon_escrow_v3_types::{HoldReceipt, HoldState};
use orizon_shared::ttl;
use soroban_sdk::{
    contract, contracterror, contractimpl, contracttype, panic_with_error, symbol_short, token,
    xdr::ToXdr, Address, Bytes, BytesN, Env, Map, Symbol, Vec,
};

/// The registry's `owner_of`, the only cross-call `settle` makes.
mod registry {
    use soroban_sdk::{contractclient, Address, Env, Symbol};
    #[allow(dead_code)]
    #[contractclient(name = "RegistryClient")]
    pub trait Registry {
        fn owner_of(env: Env, id: Symbol) -> Address;
    }
}

/// Most payouts (and so Holds) one `settle` may carry.
pub const MAX_PAYOUTS: u32 = 16;

/// Longest dispute window the constructor accepts. Keeps
/// `release_after + 1 day` well inside `ttl::EXTEND_TO` (180 days).
pub const MAX_WINDOW_SECS: u64 = 30 * 86_400;
/// Basis points in a whole hold: `refund_bps = BPS` refunds all of it.
pub const BPS: u32 = 10_000;

#[contracttype]
pub enum DataKey {
    // instance (written only by the constructor and the role setters)
    Admin,
    Token,
    Registry,
    Settler,
    Arbiter,
    Window,
    // persistent
    Auth(BytesN<32>),
    Hold(BytesN<32>),
}

/// One step's payment, in the same map shape as v2's.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Payout {
    pub agent_id: Symbol,
    pub amount: i128,
}

/// Named apart from `orizon_shared::Authorization` (v2's shape), which is in
/// every contract's spec already: two types of one name break bindings.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AuthorizationV3 {
    pub payer: Address,
    pub label: Symbol,
    pub max_amount: i128,
    /// Σ holds written at settle.
    pub spent: i128,
    pub expires_at: u64,
    /// Reclaimed by the payer.
    pub revoked: bool,
    pub settled: bool,
    /// Holds written at settle; their ids are `hold_id(auth_id, 0..holds)`.
    pub holds: u32,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Hold {
    pub auth_id: BytesN<32>,
    pub job_id: BytesN<16>,
    pub index: u32,
    pub agent_id: Symbol,
    /// `registry.owner_of(agent_id)` at settle; release and resolve pay it.
    pub owner: Address,
    pub payer: Address,
    pub amount: i128,
    pub release_after: u64,
    pub settled_at: u64,
    pub state: HoldState,
    pub refunded: i128,
}

/// CANON numbering (OD-D1). 4, 8 and 10 mean something else in v2: decode
/// by escrow version, never with one table.
#[contracterror]
#[derive(Copy, Clone, Debug, Eq, PartialEq, PartialOrd, Ord)]
#[repr(u32)]
pub enum Error {
    Unauthorized = 1,
    NotFound = 2,
    AlreadyExists = 3,
    BadAmount = 4,
    Insufficient = 5,
    Revoked = 6,
    Replay = 7,
    Expired = 8,
    Locked = 9,
    BadPayouts = 10,
    WindowClosed = 11,
    WindowOpen = 12,
    BadState = 13,
    BadBps = 14,
}

const V3: Symbol = symbol_short!("v3");

#[contract]
pub struct PaymentEscrowV3;

#[allow(deprecated)] // env.events().publish, as v2: topics stay tuple-shaped, as CANON lists them
#[contractimpl]
impl PaymentEscrowV3 {
    /// `window_secs` is the dispute window every hold gets at settle:
    /// 1 second to 30 days, else BadAmount. There is no `set_admin`.
    pub fn __constructor(
        env: Env,
        admin: Address,
        token: Address,
        registry: Address,
        settler: Address,
        arbiter: Address,
        window_secs: u64,
    ) {
        if window_secs == 0 || window_secs > MAX_WINDOW_SECS {
            panic_with_error!(&env, Error::BadAmount);
        }
        let s = env.storage().instance();
        s.set(&DataKey::Admin, &admin);
        s.set(&DataKey::Token, &token);
        s.set(&DataKey::Registry, &registry);
        s.set(&DataKey::Settler, &settler);
        s.set(&DataKey::Arbiter, &arbiter);
        s.set(&DataKey::Window, &window_secs);
        ttl::extend_instance(&env);
    }

    /// The payer moves `max_amount` into custody under one signature. The id
    /// is `sha256(payer.to_xdr() || client_nonce)`: computable off-chain
    /// before signing, and identical in simulation and execution.
    pub fn authorize(
        env: Env,
        payer: Address,
        client_nonce: BytesN<16>,
        label: Symbol,
        max_amount: i128,
        expires_at: u64,
    ) -> Result<BytesN<32>, Error> {
        payer.require_auth();
        if max_amount <= 0 {
            return Err(Error::BadAmount);
        }
        if expires_at <= env.ledger().timestamp() {
            return Err(Error::Expired);
        }
        let auth_id = auth_id(&env, &payer, &client_nonce);
        if env
            .storage()
            .persistent()
            .has(&DataKey::Auth(auth_id.clone()))
        {
            return Err(Error::AlreadyExists);
        }
        let auth = AuthorizationV3 {
            payer: payer.clone(),
            label: label.clone(),
            max_amount,
            spent: 0,
            expires_at,
            revoked: false,
            settled: false,
            holds: 0,
        };
        write_auth(&env, &auth_id, &auth);
        // TTL only: the instance stays read-only in the footprint.
        ttl::extend_instance(&env);

        token(&env).transfer(&payer, env.current_contract_address(), &max_amount);

        env.events().publish(
            (V3, symbol_short!("authd"), label),
            (auth_id.clone(), payer, max_amount, expires_at),
        );
        Ok(auth_id)
    }

    /// Settler only, once per authorization. Writes one Hold per payout
    /// (nothing is paid out yet) and returns the unspent remainder to the
    /// payer now. An empty `payouts` is a full return. Allowed after
    /// `expires_at` until the payer reclaims (v2 rule). Returns the hold ids
    /// in `payouts` order.
    pub fn settle(
        env: Env,
        caller: Address,
        auth_id: BytesN<32>,
        job_id: BytesN<16>,
        payouts: Vec<Payout>,
    ) -> Result<Vec<BytesN<32>>, Error> {
        caller.require_auth();
        if caller != role(&env, &DataKey::Settler) {
            return Err(Error::Unauthorized);
        }
        let mut auth = read_auth(&env, &auth_id)?;
        if auth.revoked {
            return Err(Error::Revoked);
        }
        if auth.settled {
            return Err(Error::Replay);
        }
        if payouts.len() > MAX_PAYOUTS {
            return Err(Error::BadPayouts);
        }
        let mut sum: i128 = 0;
        for p in payouts.iter() {
            if p.amount <= 0 {
                return Err(Error::BadAmount);
            }
            sum = sum.checked_add(p.amount).ok_or(Error::BadAmount)?;
        }
        if sum > auth.max_amount {
            return Err(Error::Insufficient);
        }
        let returned = auth.max_amount - sum;
        let now = env.ledger().timestamp();
        let release_after = now.saturating_add(window(&env));

        // Effects before interactions.
        auth.spent = sum;
        auth.settled = true;
        auth.holds = payouts.len();
        write_auth(&env, &auth_id, &auth);
        ttl::extend_instance(&env);

        let reg = registry::RegistryClient::new(&env, &role(&env, &DataKey::Registry));
        // One owner_of per distinct agent (OD-D4): each cross-call re-loads
        // the registry instance, whose `Ids` list grows with every
        // registration.
        let mut owners: Map<Symbol, Address> = Map::new(&env);
        let mut ids: Vec<BytesN<32>> = Vec::new(&env);
        for (i, p) in payouts.iter().enumerate() {
            let index = i as u32;
            let owner = match owners.get(p.agent_id.clone()) {
                Some(o) => o,
                None => {
                    // An unregistered id fails here, reverting the whole
                    // settle with the registry's NotFound (#2).
                    let o = reg.owner_of(&p.agent_id);
                    owners.set(p.agent_id.clone(), o.clone());
                    o
                }
            };
            let id = hold_id(&env, &auth_id, index);
            let hold = Hold {
                auth_id: auth_id.clone(),
                job_id: job_id.clone(),
                index,
                agent_id: p.agent_id.clone(),
                owner: owner.clone(),
                payer: auth.payer.clone(),
                amount: p.amount,
                release_after,
                settled_at: now,
                state: HoldState::Held,
                refunded: 0,
            };
            write_hold(&env, &id, &hold);
            env.events().publish(
                (V3, symbol_short!("held"), p.agent_id.clone()),
                (
                    id.clone(),
                    auth_id.clone(),
                    job_id.clone(),
                    owner,
                    auth.payer.clone(),
                    p.amount,
                    release_after,
                ),
            );
            ids.push_back(id);
        }

        if returned > 0 {
            token(&env).transfer(&env.current_contract_address(), &auth.payer, &returned);
        }
        // On every settle, even when nothing is returned.
        env.events().publish(
            (V3, symbol_short!("returned")),
            (auth_id, auth.payer, returned),
        );
        Ok(ids)
    }

    /// The paying wallet disputes one hold, strictly before `release_after`.
    /// `reason_hash` commits to the off-chain reason; only the arbiter can
    /// move a Disputed hold, and it has no timeout (OD-D3).
    pub fn open_dispute(
        env: Env,
        payer: Address,
        hold_id: BytesN<32>,
        reason_hash: BytesN<32>,
    ) -> Result<(), Error> {
        payer.require_auth();
        let mut hold = read_hold(&env, &hold_id)?;
        if hold.payer != payer {
            return Err(Error::Unauthorized);
        }
        if hold.state != HoldState::Held {
            return Err(Error::BadState);
        }
        if env.ledger().timestamp() >= hold.release_after {
            return Err(Error::WindowClosed);
        }
        hold.state = HoldState::Disputed;
        write_hold(&env, &hold_id, &hold);
        ttl::extend_instance(&env);
        env.events().publish(
            (V3, symbol_short!("disputed"), hold.agent_id),
            (hold_id, payer, reason_hash),
        );
        Ok(())
    }

    /// Arbiter only, on a Disputed hold. `refund_bps` of the hold goes back
    /// to the payer (floored, so the operator keeps the rounding dust), the
    /// rest to the owner. `refund_bps = 0` is a rejected dispute. Returns
    /// `(refund, paid)`.
    pub fn resolve(
        env: Env,
        arbiter: Address,
        hold_id: BytesN<32>,
        refund_bps: u32,
        reason_hash: BytesN<32>,
    ) -> Result<(i128, i128), Error> {
        arbiter.require_auth();
        if arbiter != role(&env, &DataKey::Arbiter) {
            return Err(Error::Unauthorized);
        }
        if refund_bps > BPS {
            return Err(Error::BadBps);
        }
        let mut hold = read_hold(&env, &hold_id)?;
        if hold.state != HoldState::Disputed {
            return Err(Error::BadState);
        }
        let refund = hold
            .amount
            .checked_mul(refund_bps as i128)
            .ok_or(Error::BadAmount)?
            / (BPS as i128);
        let paid = hold.amount - refund;

        hold.state = HoldState::Resolved;
        hold.refunded = refund;
        write_hold(&env, &hold_id, &hold);
        ttl::extend_instance(&env);

        let t = token(&env);
        let this = env.current_contract_address();
        if refund > 0 {
            t.transfer(&this, &hold.payer, &refund);
        }
        if paid > 0 {
            t.transfer(&this, &hold.owner, &paid);
        }
        env.events().publish(
            (V3, symbol_short!("resolved"), hold.agent_id),
            (hold_id, refund, paid, reason_hash),
        );
        Ok((refund, paid))
    }

    /// Anyone, once `now >= release_after`, on an undisputed hold: pays the
    /// owner recorded at settle. No signature, so the sweeper needs no role.
    /// Returns the amount paid.
    pub fn release(env: Env, hold_id: BytesN<32>) -> Result<i128, Error> {
        let mut hold = read_hold(&env, &hold_id)?;
        if hold.state != HoldState::Held {
            return Err(Error::BadState);
        }
        if env.ledger().timestamp() < hold.release_after {
            return Err(Error::WindowOpen);
        }
        hold.state = HoldState::Released;
        write_hold(&env, &hold_id, &hold);
        ttl::extend_instance(&env);

        token(&env).transfer(&env.current_contract_address(), &hold.owner, &hold.amount);
        env.events().publish(
            (V3, symbol_short!("released"), hold.agent_id),
            (hold_id, hold.owner, hold.amount),
        );
        Ok(hold.amount)
    }

    /// v2 semantics: the payer takes the whole custody back from an
    /// authorization that was never settled, once `now > expires_at`.
    /// Whichever of `settle` and `reclaim` lands first wins.
    pub fn reclaim(env: Env, payer: Address, auth_id: BytesN<32>) -> Result<i128, Error> {
        payer.require_auth();
        let mut auth = read_auth(&env, &auth_id)?;
        if auth.payer != payer {
            return Err(Error::Unauthorized);
        }
        if auth.settled {
            return Err(Error::Replay);
        }
        if auth.revoked {
            return Err(Error::Revoked);
        }
        if env.ledger().timestamp() <= auth.expires_at {
            return Err(Error::Locked);
        }
        auth.revoked = true;
        write_auth(&env, &auth_id, &auth);
        ttl::extend_instance(&env);

        token(&env).transfer(&env.current_contract_address(), &payer, &auth.max_amount);
        env.events().publish(
            (V3, symbol_short!("reclaimd")),
            (auth_id, payer, auth.max_amount),
        );
        Ok(auth.max_amount)
    }

    /// Admin only. The settler can be rotated without a redeploy.
    pub fn set_settler(env: Env, new_settler: Address) -> Result<(), Error> {
        set_role(
            &env,
            DataKey::Settler,
            symbol_short!("settler"),
            new_settler,
        )
    }

    /// Admin only. A rotated arbiter can no longer resolve.
    pub fn set_arbiter(env: Env, new_arbiter: Address) -> Result<(), Error> {
        set_role(
            &env,
            DataKey::Arbiter,
            symbol_short!("arbiter"),
            new_arbiter,
        )
    }

    // ── Views (a simulated read extends nothing on chain) ────────────
    pub fn authorization(env: Env, auth_id: BytesN<32>) -> Result<AuthorizationV3, Error> {
        read_auth(&env, &auth_id)
    }

    pub fn hold(env: Env, hold_id: BytesN<32>) -> Result<Hold, Error> {
        read_hold(&env, &hold_id)
    }

    /// Derived from `auth.holds`; no index is stored.
    pub fn holds_of(env: Env, auth_id: BytesN<32>) -> Result<Vec<BytesN<32>>, Error> {
        let auth = read_auth(&env, &auth_id)?;
        let mut ids = Vec::new(&env);
        for i in 0..auth.holds {
            ids.push_back(hold_id(&env, &auth_id, i));
        }
        Ok(ids)
    }

    /// What ReputationLedger v3 cross-calls to check a rating.
    pub fn receipt(env: Env, hold_id: BytesN<32>) -> Result<HoldReceipt, Error> {
        let h = read_hold(&env, &hold_id)?;
        Ok(HoldReceipt {
            hold_id,
            auth_id: h.auth_id,
            job_id: h.job_id,
            agent_id: h.agent_id,
            owner: h.owner,
            payer: h.payer,
            amount: h.amount,
            refunded: h.refunded,
            state: h.state,
            settled_at: h.settled_at,
        })
    }

    /// The id `authorize` would give `(payer, client_nonce)`.
    pub fn auth_id_of(env: Env, payer: Address, client_nonce: BytesN<16>) -> BytesN<32> {
        auth_id(&env, &payer, &client_nonce)
    }

    pub fn version(_env: Env) -> u32 {
        3
    }
    pub fn window_secs(env: Env) -> u64 {
        window(&env)
    }
    pub fn admin(env: Env) -> Address {
        role(&env, &DataKey::Admin)
    }
    pub fn settler(env: Env) -> Address {
        role(&env, &DataKey::Settler)
    }
    pub fn arbiter(env: Env) -> Address {
        role(&env, &DataKey::Arbiter)
    }
    pub fn token(env: Env) -> Address {
        role(&env, &DataKey::Token)
    }
}

// ── ids ──────────────────────────────────────────────────────────────
/// `sha256(ScVal::Address(payer) XDR || client_nonce)`. The XDR is the
/// ScVal-wrapped address: 44 bytes for a G-address.
pub fn auth_id(env: &Env, payer: &Address, client_nonce: &BytesN<16>) -> BytesN<32> {
    let mut pre: Bytes = payer.clone().to_xdr(env);
    pre.append(&Bytes::from(client_nonce.clone()));
    env.crypto().sha256(&pre).to_bytes()
}

/// `sha256(auth_id || index as u32 big-endian)`.
pub fn hold_id(env: &Env, auth_id: &BytesN<32>, index: u32) -> BytesN<32> {
    let mut pre = Bytes::from(auth_id.clone());
    pre.extend_from_array(&index.to_be_bytes());
    env.crypto().sha256(&pre).to_bytes()
}

// ── storage ──────────────────────────────────────────────────────────
fn role(env: &Env, key: &DataKey) -> Address {
    env.storage().instance().get(key).expect("role must be set")
}

fn window(env: &Env) -> u64 {
    env.storage()
        .instance()
        .get(&DataKey::Window)
        .expect("window must be set")
}

fn token(env: &Env) -> token::TokenClient<'_> {
    token::TokenClient::new(env, &role(env, &DataKey::Token))
}

/// The only instance write outside the constructor.
#[allow(deprecated)]
fn set_role(env: &Env, key: DataKey, name: Symbol, new: Address) -> Result<(), Error> {
    role(env, &DataKey::Admin).require_auth();
    let old = role(env, &key);
    env.storage().instance().set(&key, &new);
    ttl::extend_instance(env);
    env.events()
        .publish((V3, symbol_short!("role")), (name, old, new));
    Ok(())
}

fn read_auth(env: &Env, id: &BytesN<32>) -> Result<AuthorizationV3, Error> {
    let key = DataKey::Auth(id.clone());
    let a = env
        .storage()
        .persistent()
        .get(&key)
        .ok_or(Error::NotFound)?;
    ttl::extend_persistent(env, &key);
    Ok(a)
}

fn write_auth(env: &Env, id: &BytesN<32>, a: &AuthorizationV3) {
    let key = DataKey::Auth(id.clone());
    env.storage().persistent().set(&key, a);
    ttl::extend_persistent(env, &key);
}

fn read_hold(env: &Env, id: &BytesN<32>) -> Result<Hold, Error> {
    let key = DataKey::Hold(id.clone());
    let h = env
        .storage()
        .persistent()
        .get(&key)
        .ok_or(Error::NotFound)?;
    ttl::extend_persistent(env, &key);
    Ok(h)
}

fn write_hold(env: &Env, id: &BytesN<32>, h: &Hold) {
    let key = DataKey::Hold(id.clone());
    env.storage().persistent().set(&key, h);
    ttl::extend_persistent(env, &key);
}

#[cfg(test)]
mod test;
