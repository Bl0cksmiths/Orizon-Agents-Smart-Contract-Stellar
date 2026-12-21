#![no_std]
//! PaymentEscrow v3 types the ReputationLedger v3 also decodes. A crate of
//! its own, not a module of `orizon-shared`: every `#[contracttype]` in a
//! dependency lands in the dependent's wasm spec, so a shared module would
//! change the wasm (and hash) of every already-deployed contract.
//!
//! Both crates import these exact definitions, so the `receipt()` the ledger
//! cross-calls can never drift from what the escrow returns. A
//! `#[contracttype]` struct travels as an ScMap keyed by field name, and a
//! `#[repr(u32)]` enum as a plain u32, so the backend decodes them with
//! `scval.to_native` without any struct helper.

use soroban_sdk::{contracttype, Address, BytesN, Symbol};

/// Where one held payout is in its life. Integer-coded on the wire
/// (`Held = 0` … `Resolved = 3`); never renumber.
#[contracttype]
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
#[repr(u32)]
pub enum HoldState {
    /// Settled into custody; the dispute window is open or release is due.
    Held = 0,
    /// The payer opened a dispute inside the window; only the arbiter moves it.
    Disputed = 1,
    /// Paid to the owner after the window (permissionless `release`).
    Released = 2,
    /// The arbiter split it: `refunded` to the payer, the rest to the owner.
    Resolved = 3,
}

/// What ReputationLedger v3 checks a rating against: one per hold.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct HoldReceipt {
    pub hold_id: BytesN<32>,
    pub auth_id: BytesN<32>,
    pub job_id: BytesN<16>,
    pub agent_id: Symbol,
    pub owner: Address,
    pub payer: Address,
    /// Held at settle, in the asset's smallest unit (stroops).
    pub amount: i128,
    /// Returned to the payer by `resolve`; 0 unless `state == Resolved`.
    pub refunded: i128,
    pub state: HoldState,
    pub settled_at: u64,
}
