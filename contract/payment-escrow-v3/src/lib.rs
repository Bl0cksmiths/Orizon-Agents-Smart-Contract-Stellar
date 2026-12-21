#![no_std]

//! PaymentEscrow v3: custody at `authorize`, one Hold per payout at `settle`,
//! a payer-opened dispute inside the window, arbiter `resolve`, and a
//! permissionless `release` once the window has closed.
//!
//! Ids are derived from the caller's inputs, never from a counter, so two
//! transactions simulated against the same ledger never collide on a key.

use orizon_escrow_v3_types::HoldState;
use soroban_sdk::{
    contract, contracterror, contractimpl, contracttype, panic_with_error, symbol_short, token,
    xdr::ToXdr, Address, Bytes, BytesN, Env, Symbol,
};

/// Longest dispute window the constructor accepts. Keeps
/// `release_after + 1 day` well inside `ttl::EXTEND_TO` (180 days).
pub const MAX_WINDOW_SECS: u64 = 30 * 86_400;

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

        token(&env).transfer(&payer, env.current_contract_address(), &max_amount);

        env.events().publish(
            (V3, symbol_short!("authd"), label),
            (auth_id.clone(), payer, max_amount, expires_at),
        );
        Ok(auth_id)
    }

    // ── Views (a simulated read extends nothing on chain) ────────────
    pub fn authorization(env: Env, auth_id: BytesN<32>) -> Result<AuthorizationV3, Error> {
        read_auth(&env, &auth_id)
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

fn read_auth(env: &Env, id: &BytesN<32>) -> Result<AuthorizationV3, Error> {
    env.storage()
        .persistent()
        .get(&DataKey::Auth(id.clone()))
        .ok_or(Error::NotFound)
}

fn write_auth(env: &Env, id: &BytesN<32>, a: &AuthorizationV3) {
    env.storage()
        .persistent()
        .set(&DataKey::Auth(id.clone()), a);
}

#[cfg(test)]
mod test;
