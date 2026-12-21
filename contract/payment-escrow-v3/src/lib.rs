#![no_std]

//! PaymentEscrow v3: custody at `authorize`, one Hold per payout at `settle`,
//! a payer-opened dispute inside the window, arbiter `resolve`, and a
//! permissionless `release` once the window has closed.
//!
//! Ids are derived from the caller's inputs, never from a counter, so two
//! transactions simulated against the same ledger never collide on a key.

use orizon_escrow_v3_types::HoldState;
use soroban_sdk::{
    contract, contracterror, contractimpl, contracttype, Address, BytesN, Env, Symbol,
};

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

#[contract]
pub struct PaymentEscrowV3;

#[contractimpl]
impl PaymentEscrowV3 {
    pub fn version(_env: Env) -> u32 {
        3
    }
}

#[cfg(test)]
mod test;
