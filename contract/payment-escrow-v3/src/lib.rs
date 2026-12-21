#![no_std]

//! PaymentEscrow v3: custody at `authorize`, one Hold per payout at `settle`,
//! a payer-opened dispute inside the window, arbiter `resolve`, and a
//! permissionless `release` once the window has closed.
//!
//! Ids are derived from the caller's inputs, never from a counter, so two
//! transactions simulated against the same ledger never collide on a key.

use soroban_sdk::{contract, contractimpl, Env};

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
