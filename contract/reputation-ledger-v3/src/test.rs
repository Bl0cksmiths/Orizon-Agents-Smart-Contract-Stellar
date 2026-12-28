#![cfg(test)]
//! ReputationLedger v3 tests.
//!
//! No test mocks every authorization at once: each call runs in enforcing
//! mode with its exact authorization tree in `env.mock_auths`, against a real
//! Stellar Asset Contract, the real AgentRegistry and a real PaymentEscrow v3,
//! so every receipt the ledger reads comes from an actual settle.

extern crate std;

use crate::{
    DataKey, Error, ReputationLedgerV3, ReputationLedgerV3Client, AUTO, BUYER, DISPUTE, MAX_WEIGHT,
};
use orizon_agent_registry::{AgentRegistry, AgentRegistryClient};
use orizon_payment_escrow_v3::{hold_id, PaymentEscrowV3, PaymentEscrowV3Client, Payout};
use orizon_reputation_ledger::{ReputationLedger, ReputationLedgerClient};
use orizon_shared::ttl;
use soroban_sdk::{
    symbol_short,
    testutils::{
        storage::Persistent as _, Address as _, AuthorizedFunction, AuthorizedInvocation,
        Events as _, Ledger as _, LedgerInfo, MockAuth, MockAuthInvoke,
    },
    token, vec, Address, BytesN, ConversionError, Env, IntoVal, InvokeError, String, Symbol, Val,
    Vec,
};

const T0: u64 = 1_000;
const WINDOW: u64 = 86_400;
const FUND: i128 = 10_000_000_000;
const MAX: i128 = 5_000_000;
const PRICE: i128 = 1_200_000;

/// What a generated `try_*` client method returns.
type TryResult<T = (), C = ConversionError> = Result<Result<T, C>, Result<Error, InvokeError>>;

struct F {
    env: Env,
    admin: Address,
    scorer: Address,
    settler: Address,
    arbiter: Address,
    payer: Address,
    stranger: Address,
    /// Registered to `owner`, a wallet apart from the payer.
    agent: Symbol,
    /// Registered to the payer itself: the self-paid case (OD-S32-A).
    own_agent: Symbol,
    token_id: Address,
    registry_id: Address,
    escrow_id: Address,
    escrow: PaymentEscrowV3Client<'static>,
    ledger_id: Address,
    ledger: ReputationLedgerV3Client<'static>,
}

/// One signer, one call, no sub-invocations.
fn signed(env: &Env, who: &Address, contract: &Address, f: &str, args: Vec<Val>) {
    env.mock_auths(&[MockAuth {
        address: who,
        invoke: &MockAuthInvoke {
            contract,
            fn_name: f,
            args,
            sub_invokes: &[],
        },
    }]);
}

fn register_agent(env: &Env, registry_id: &Address, owner: &Address, agent: &Symbol) {
    let (name, skills) = (String::from_str(env, "a"), vec![env, symbol_short!("s")]);
    signed(
        env,
        owner,
        registry_id,
        "register",
        (owner, agent.clone(), name.clone(), skills.clone(), 1i128).into_val(env),
    );
    AgentRegistryClient::new(env, registry_id).register(owner, agent, &name, &skills, &1i128);
}

fn new_escrow(f: &F) -> Address {
    f.env.register(
        PaymentEscrowV3,
        (
            f.admin.clone(),
            f.token_id.clone(),
            f.registry_id.clone(),
            f.settler.clone(),
            f.arbiter.clone(),
            WINDOW,
        ),
    )
}

fn setup() -> F {
    setup_in(Env::default())
}

/// For the wasm-budget test, which must leave the snapshot tree clean.
#[cfg(feature = "wasm-budget")]
fn setup_without_snapshot() -> F {
    setup_in(Env::new_with_config(
        soroban_sdk::testutils::EnvTestConfig {
            capture_snapshot_at_drop: false,
        },
    ))
}

fn setup_in(env: Env) -> F {
    env.ledger().set(LedgerInfo {
        timestamp: T0,
        protocol_version: 25,
        sequence_number: 100,
        network_id: [0; 32],
        base_reserve: 10,
        min_temp_entry_ttl: 16,
        min_persistent_entry_ttl: 500_000,
        max_entry_ttl: 3_110_400,
    });
    let [admin, scorer, settler, arbiter, payer, stranger, owner] =
        core::array::from_fn(|_| Address::generate(&env));
    let sac_admin = Address::generate(&env);
    let token_id = env
        .register_stellar_asset_contract_v2(sac_admin.clone())
        .address();
    signed(
        &env,
        &sac_admin,
        &token_id,
        "mint",
        (&payer, FUND).into_val(&env),
    );
    token::StellarAssetClient::new(&env, &token_id).mint(&payer, &FUND);

    let registry_id = env.register(AgentRegistry, (admin.clone(),));
    let agent = symbol_short!("copy_v3");
    let own_agent = symbol_short!("self_v3");
    register_agent(&env, &registry_id, &owner, &agent);
    register_agent(&env, &registry_id, &payer, &own_agent);

    let escrow_id = env.register(
        PaymentEscrowV3,
        (
            admin.clone(),
            token_id.clone(),
            registry_id.clone(),
            settler.clone(),
            arbiter.clone(),
            WINDOW,
        ),
    );
    let ledger_id = env.register(ReputationLedgerV3, (admin.clone(), scorer.clone()));
    let f = F {
        escrow: PaymentEscrowV3Client::new(&env, &escrow_id),
        ledger: ReputationLedgerV3Client::new(&env, &ledger_id),
        env,
        admin,
        scorer,
        settler,
        arbiter,
        payer,
        stranger,
        agent,
        own_agent,
        token_id,
        registry_id,
        escrow_id,
        ledger_id,
    };
    allow(&f, &f.escrow_id, true).unwrap().unwrap();
    f
}

fn allow(f: &F, escrow: &Address, on: bool) -> TryResult {
    signed(
        &f.env,
        &f.admin,
        &f.ledger_id,
        "set_escrow_allowed",
        (escrow, on).into_val(&f.env),
    );
    f.ledger.try_set_escrow_allowed(escrow, &on)
}

fn job(env: &Env, n: u8) -> BytesN<16> {
    BytesN::from_array(env, &[n; 16])
}

/// The payer authorizes `max` under nonce `n`, and the settler settles
/// `amounts` to `agent` under job `n`; returns the hold ids.
fn held_for(
    f: &F,
    escrow: &Address,
    agent: &Symbol,
    n: u8,
    max: i128,
    amounts: &[i128],
) -> Vec<BytesN<32>> {
    let env = &f.env;
    let nonce = BytesN::from_array(env, &[n; 16]);
    let label = symbol_short!("pln");
    let exp = env.ledger().timestamp() + 3_600;
    let transfer = [MockAuthInvoke {
        contract: &f.token_id,
        fn_name: "transfer",
        args: (&f.payer, escrow, max).into_val(env),
        sub_invokes: &[],
    }];
    env.mock_auths(&[MockAuth {
        address: &f.payer,
        invoke: &MockAuthInvoke {
            contract: escrow,
            fn_name: "authorize",
            args: (&f.payer, nonce.clone(), label.clone(), max, exp).into_val(env),
            sub_invokes: &transfer,
        },
    }]);
    let c = PaymentEscrowV3Client::new(env, escrow);
    let auth = c.authorize(&f.payer, &nonce, &label, &max, &exp);
    let mut p = Vec::new(env);
    for a in amounts {
        p.push_back(Payout {
            agent_id: agent.clone(),
            amount: *a,
        });
    }
    signed(
        env,
        &f.settler,
        escrow,
        "settle",
        (&f.settler, auth.clone(), job(env, n), p.clone()).into_val(env),
    );
    c.settle(&f.settler, &auth, &job(env, n), &p)
}
fn held_on(f: &F, escrow: &Address, n: u8, max: i128, amounts: &[i128]) -> Vec<BytesN<32>> {
    held_for(f, escrow, &f.agent, n, max, amounts)
}
fn held(f: &F, n: u8) -> BytesN<32> {
    held_on(f, &f.escrow_id, n, MAX, &[PRICE]).get(0).unwrap()
}

fn submit_signed(
    f: &F,
    signer: &Address,
    caller: &Address,
    escrow: &Address,
    h: &BytesN<32>,
    rating: u32,
    kind: Symbol,
) -> TryResult {
    signed(
        &f.env,
        signer,
        &f.ledger_id,
        "submit_for_receipt",
        (caller, escrow, h.clone(), rating, kind.clone()).into_val(&f.env),
    );
    f.ledger
        .try_submit_for_receipt(caller, escrow, h, &rating, &kind)
}
fn submit(f: &F, h: &BytesN<32>, rating: u32) -> TryResult {
    submit_signed(f, &f.scorer, &f.scorer, &f.escrow_id, h, rating, AUTO)
}
fn rate_signed(
    f: &F,
    signer: &Address,
    payer: &Address,
    escrow: &Address,
    h: &BytesN<32>,
    rating: u32,
) -> TryResult {
    signed(
        &f.env,
        signer,
        &f.ledger_id,
        "rate",
        (payer, escrow, h.clone(), rating).into_val(&f.env),
    );
    f.ledger.try_rate(payer, escrow, h, &rating)
}
fn rate(f: &F, h: &BytesN<32>, rating: u32) -> TryResult {
    rate_signed(f, &f.payer, &f.payer, &f.escrow_id, h, rating)
}
fn record_dispute_signed(f: &F, signer: &Address, caller: &Address, h: &BytesN<32>) -> TryResult {
    signed(
        &f.env,
        signer,
        &f.ledger_id,
        "record_dispute",
        (caller, &f.escrow_id, h.clone()).into_val(&f.env),
    );
    f.ledger.try_record_dispute(caller, &f.escrow_id, h)
}
fn record_dispute(f: &F, h: &BytesN<32>) -> TryResult {
    record_dispute_signed(f, &f.scorer, &f.scorer, h)
}
fn open_dispute(f: &F, h: &BytesN<32>) {
    let reason = BytesN::from_array(&f.env, &[9; 32]);
    signed(
        &f.env,
        &f.payer,
        &f.escrow_id,
        "open_dispute",
        (&f.payer, h.clone(), reason.clone()).into_val(&f.env),
    );
    f.escrow.open_dispute(&f.payer, h, &reason);
}
fn resolve(f: &F, h: &BytesN<32>, bps: u32) {
    let note = BytesN::from_array(&f.env, &[8; 32]);
    signed(
        &f.env,
        &f.arbiter,
        &f.escrow_id,
        "resolve",
        (&f.arbiter, h.clone(), bps, note.clone()).into_val(&f.env),
    );
    f.escrow.resolve(&f.arbiter, h, &bps, &note);
}
/// A dispute the arbiter upheld with a refund of `bps`.
fn refunded(f: &F, h: &BytesN<32>, bps: u32) {
    open_dispute(f, h);
    resolve(f, h, bps);
}
fn err<T: core::fmt::Debug>(r: TryResult<T>) -> Error {
    match r {
        Err(Ok(e)) => e,
        other => panic!("expected a contract error, got {other:?}"),
    }
}
fn host_err<T: core::fmt::Debug>(r: TryResult<T>) {
    assert!(matches!(r, Err(Err(_))), "expected a host error, got {r:?}");
}

// ── allow-list ────────────────────────────────────────────────────────
#[test]
fn allow_list_is_admin_only_and_versioned() {
    let f = setup();
    let other = new_escrow(&f);
    signed(
        &f.env,
        &f.stranger,
        &f.ledger_id,
        "set_escrow_allowed",
        (&other, true).into_val(&f.env),
    );
    host_err(f.ledger.try_set_escrow_allowed(&other, &true));
    // A v2 escrow and a plain account are both refused at allow time.
    let v2 = f.env.register(
        orizon_payment_escrow::PaymentEscrow,
        (
            f.admin.clone(),
            f.token_id.clone(),
            f.registry_id.clone(),
            f.settler.clone(),
        ),
    );
    assert_eq!(err(allow(&f, &v2, true)), Error::NotAllowed);
    assert_eq!(
        err(allow(&f, &Address::generate(&f.env), true)),
        Error::NotAllowed
    );
    assert!(!f.ledger.escrow_allowed(&v2));
    allow(&f, &other, true).unwrap().unwrap();
    assert!(f.ledger.escrow_allowed(&other));
    allow(&f, &other, false).unwrap().unwrap();
    assert!(!f.ledger.escrow_allowed(&other));
}

// ── submit_for_receipt ────────────────────────────────────────────────
#[test]
fn automatic_rating_takes_everything_from_the_receipt() {
    let f = setup();
    let h = held(&f, 1);
    submit(&f, &h, 90).unwrap().unwrap();
    let s = f.ledger.rep_state(&f.agent);
    assert_eq!((s.sum_w, s.weight, s.count), (90 * 100 * PRICE, PRICE, 1));
    assert_eq!(f.ledger.payer_weight(&f.agent, &f.payer), PRICE);
    assert_eq!(f.ledger.avg_bps(&f.agent), 9_000);
    assert!(f.ledger.is_rated(&f.escrow_id, &h, &AUTO));
    assert!(!f.ledger.is_rated(&f.escrow_id, &h, &BUYER));
}

#[test]
fn submit_by_anyone_but_the_scorer_fails() {
    let f = setup();
    let h = held(&f, 1);
    // The stranger names itself: signed, but not the scorer.
    assert_eq!(
        err(submit_signed(
            &f,
            &f.stranger,
            &f.stranger,
            &f.escrow_id,
            &h,
            90,
            AUTO
        )),
        Error::Unauthorized
    );
    // The stranger names the scorer without the scorer's signature.
    host_err(submit_signed(
        &f,
        &f.stranger,
        &f.scorer,
        &f.escrow_id,
        &h,
        90,
        AUTO,
    ));
    assert_eq!(f.ledger.rep_state(&f.agent).count, 0);
}

#[test]
fn ratings_out_of_range_or_of_another_kind_are_refused() {
    let f = setup();
    let h = held(&f, 1);
    assert_eq!(err(submit(&f, &h, 101)), Error::OutOfRange);
    assert_eq!(
        err(submit_signed(
            &f,
            &f.scorer,
            &f.scorer,
            &f.escrow_id,
            &h,
            90,
            BUYER
        )),
        Error::OutOfRange
    );
    assert_eq!(err(rate(&f, &h, 101)), Error::OutOfRange);
    submit(&f, &h, 100).unwrap().unwrap();
    rate(&f, &h, 0).unwrap().unwrap();
}

#[test]
fn a_disputed_hold_takes_no_automatic_rating() {
    let f = setup();
    let h = held(&f, 1);
    open_dispute(&f, &h);
    assert_eq!(err(submit(&f, &h, 90)), Error::NotSettled);
    // Once the arbiter rejects the dispute, the full amount was charged.
    resolve(&f, &h, 0);
    submit(&f, &h, 90).unwrap().unwrap();
    assert_eq!(f.ledger.rep_state(&f.agent).weight, PRICE);
}

#[test]
fn weight_is_what_was_charged_after_a_refund() {
    let f = setup();
    let (h1, h2) = (held(&f, 1), held(&f, 2));
    refunded(&f, &h1, 2_500);
    submit(&f, &h1, 30).unwrap().unwrap();
    assert_eq!(f.ledger.rep_state(&f.agent).weight, PRICE - PRICE / 4);
    refunded(&f, &h2, 10_000);
    assert_eq!(err(submit(&f, &h2, 0)), Error::NotSettled); // nothing charged
    assert_eq!(err(rate(&f, &h2, 0)), Error::NotSettled);
}

#[test]
fn over_weight_receipts_are_clamped_never_caller_weighted() {
    let f = setup();
    // There is no weight argument at all: the receipt is the only source.
    let big = 3 * MAX_WEIGHT;
    let h = held_on(&f, &f.escrow_id, 1, big, &[big]).get(0).unwrap();
    submit(&f, &h, 50).unwrap().unwrap();
    let s = f.ledger.rep_state(&f.agent);
    assert_eq!((s.weight, s.sum_w), (MAX_WEIGHT, 50 * 100 * MAX_WEIGHT));
    assert_eq!(f.ledger.payer_weight(&f.agent, &f.payer), MAX_WEIGHT);
}

// ── record_dispute ────────────────────────────────────────────────────
#[test]
fn a_dispute_is_recorded_only_when_the_arbiter_refunds() {
    let f = setup();
    let (h, rejected) = (held(&f, 1), held(&f, 2));
    submit(&f, &h, 90).unwrap().unwrap();
    // Held, Disputed, and a dispute the arbiter rejected leave no mark.
    assert_eq!(err(record_dispute(&f, &h)), Error::ReceiptMismatch);
    open_dispute(&f, &h);
    assert_eq!(err(record_dispute(&f, &h)), Error::ReceiptMismatch);
    refunded(&f, &rejected, 0);
    assert_eq!(err(record_dispute(&f, &rejected)), Error::ReceiptMismatch);
    // Only the scorer records one.
    resolve(&f, &h, 5_000);
    assert_eq!(
        err(record_dispute_signed(&f, &f.stranger, &f.stranger, &h)),
        Error::Unauthorized
    );
    host_err(record_dispute_signed(&f, &f.stranger, &f.scorer, &h));

    let before = f.ledger.rep_state(&f.agent);
    record_dispute(&f, &h).unwrap().unwrap();
    let after = f.ledger.rep_state(&f.agent);
    assert_eq!(
        (after.disputed, after.weight, after.count),
        (1, before.weight, before.count)
    );
    assert_eq!(err(record_dispute(&f, &h)), Error::Replay);
    assert!(f.ledger.is_rated(&f.escrow_id, &h, &DISPUTE));
    assert_eq!(f.ledger.dispute_rate_bps(&f.agent), 10_000);
}

// ── rate ──────────────────────────────────────────────────────────────
#[test]
fn the_payer_signs_its_own_rating_and_nothing_else() {
    let f = setup();
    let h = held(&f, 1);
    rate(&f, &h, 80).unwrap().unwrap();
    assert_eq!(
        f.env.auths(),
        std::vec![(
            f.payer.clone(),
            AuthorizedInvocation {
                function: AuthorizedFunction::Contract((
                    f.ledger_id.clone(),
                    Symbol::new(&f.env, "rate"),
                    (&f.payer, &f.escrow_id, h.clone(), 80u32).into_val(&f.env)
                )),
                sub_invocations: std::vec![],
            }
        )]
    );
    let s = f.ledger.rep_state(&f.agent);
    assert_eq!((s.sum_w, s.weight, s.count), (80 * 100 * PRICE, PRICE, 1));
    assert!(f.ledger.is_rated(&f.escrow_id, &h, &BUYER));
}

#[test]
fn a_forged_payer_is_refused() {
    let f = setup();
    let h = held(&f, 1);
    // The stranger signs as itself: not the receipt's payer.
    assert_eq!(
        err(rate_signed(
            &f,
            &f.stranger,
            &f.stranger,
            &f.escrow_id,
            &h,
            100
        )),
        Error::ReceiptMismatch
    );
    // The stranger names the payer without the payer's signature.
    host_err(rate_signed(
        &f,
        &f.stranger,
        &f.payer,
        &f.escrow_id,
        &h,
        100,
    ));
    assert_eq!(f.ledger.rep_state(&f.agent).count, 0);
}

#[test]
fn a_self_paid_rating_is_refused() {
    let f = setup();
    // The payer owns this agent and paid for its step: no buyer rating.
    let h = held_for(&f, &f.escrow_id, &f.own_agent, 1, MAX, &[PRICE])
        .get(0)
        .unwrap();
    assert_eq!(err(rate(&f, &h, 100)), Error::ReceiptMismatch);
    assert_eq!(f.ledger.rep_state(&f.own_agent).count, 0);
    assert_eq!(f.ledger.payer_weight(&f.own_agent, &f.payer), 0);
}

#[test]
fn a_buyer_cannot_rate_a_disputed_hold() {
    let f = setup();
    let h = held(&f, 1);
    open_dispute(&f, &h);
    assert_eq!(err(rate(&f, &h, 10)), Error::NotSettled);
    // After the arbiter's resolve, the buyer rates what it was charged.
    resolve(&f, &h, 5_000);
    rate(&f, &h, 10).unwrap().unwrap();
    assert_eq!(f.ledger.rep_state(&f.agent).weight, PRICE / 2);
}

// ── replay ────────────────────────────────────────────────────────────
#[test]
fn replayed_and_duplicate_ratings_are_refused() {
    let f = setup();
    // One agent paid twice in one settle: two holds, one job id.
    let holds = held_on(&f, &f.escrow_id, 1, MAX, &[PRICE, PRICE]);
    let (h0, h1) = (holds.get(0).unwrap(), holds.get(1).unwrap());
    submit(&f, &h0, 90).unwrap().unwrap();
    assert_eq!(err(submit(&f, &h0, 90)), Error::Replay);
    submit(&f, &h1, 90).unwrap().unwrap(); // R-04: each paid step is its own slot
    rate(&f, &h0, 40).unwrap().unwrap(); // the buyer's slot is apart from auto
    assert_eq!(err(rate(&f, &h0, 40)), Error::Replay);
    rate(&f, &h1, 40).unwrap().unwrap();
    assert_eq!(f.ledger.rep_state(&f.agent).count, 4);
    assert_eq!(f.ledger.payer_weight(&f.agent, &f.payer), 4 * PRICE);
}

#[test]
fn the_same_hold_id_on_two_escrows_is_two_slots() {
    let f = setup();
    // A hold id derives from the payer, its nonce and the index, not the
    // escrow: one nonce reused on two escrows gives the same id on both.
    let other = new_escrow(&f);
    allow(&f, &other, true).unwrap().unwrap();
    let h = held(&f, 1);
    let same = held_on(&f, &other, 1, MAX, &[PRICE]).get(0).unwrap();
    assert_eq!(h, same);
    submit(&f, &h, 90).unwrap().unwrap();
    submit_signed(&f, &f.scorer, &f.scorer, &other, &same, 90, AUTO)
        .unwrap()
        .unwrap();
    assert!(f.ledger.is_rated(&f.escrow_id, &h, &AUTO));
    assert!(f.ledger.is_rated(&other, &h, &AUTO));
    assert_eq!(f.ledger.rep_state(&f.agent).count, 2);
}

// ── unsettled holds and unlisted escrows ──────────────────────────────
#[test]
fn unsettled_or_unknown_hold_is_not_settled() {
    let f = setup();
    // An authorization that was never settled has no hold at index 0.
    let env = &f.env;
    let nonce = BytesN::from_array(env, &[5; 16]);
    let label = symbol_short!("pln");
    let exp = T0 + 3_600;
    let transfer = [MockAuthInvoke {
        contract: &f.token_id,
        fn_name: "transfer",
        args: (&f.payer, &f.escrow_id, MAX).into_val(env),
        sub_invokes: &[],
    }];
    env.mock_auths(&[MockAuth {
        address: &f.payer,
        invoke: &MockAuthInvoke {
            contract: &f.escrow_id,
            fn_name: "authorize",
            args: (&f.payer, nonce.clone(), label.clone(), MAX, exp).into_val(env),
            sub_invokes: &transfer,
        },
    }]);
    let auth = f.escrow.authorize(&f.payer, &nonce, &label, &MAX, &exp);
    let unsettled = hold_id(env, &auth, 0);
    assert_eq!(err(submit(&f, &unsettled, 90)), Error::NotSettled);
    assert_eq!(err(rate(&f, &unsettled, 90)), Error::NotSettled);
    let made_up = BytesN::from_array(env, &[0; 32]);
    assert_eq!(err(submit(&f, &made_up, 90)), Error::NotSettled);
    assert_eq!(err(rate(&f, &made_up, 90)), Error::NotSettled);
    assert_eq!(err(record_dispute(&f, &made_up)), Error::NotSettled);
}

#[test]
fn escrow_not_on_the_allow_list_is_refused() {
    let f = setup();
    let other = new_escrow(&f);
    let h = held_on(&f, &other, 1, MAX, &[PRICE]).get(0).unwrap();
    assert_eq!(
        err(submit_signed(
            &f, &f.scorer, &f.scorer, &other, &h, 90, AUTO
        )),
        Error::NotAllowed
    );
    assert_eq!(
        err(rate_signed(&f, &f.payer, &f.payer, &other, &h, 90)),
        Error::NotAllowed
    );
    // Disallowing stops new ratings on an escrow that was allowed.
    let h0 = held(&f, 2);
    allow(&f, &f.escrow_id, false).unwrap().unwrap();
    assert_eq!(err(submit(&f, &h0, 90)), Error::NotAllowed);
    assert_eq!(err(rate(&f, &h0, 90)), Error::NotAllowed);
    assert_eq!(err(record_dispute(&f, &h0)), Error::NotAllowed);
}

// ── roles ─────────────────────────────────────────────────────────────
#[test]
fn set_scorer_is_admin_only_and_moves_the_role() {
    let f = setup();
    assert_eq!(
        (f.ledger.admin(), f.ledger.scorer()),
        (f.admin.clone(), f.scorer.clone())
    );
    assert_eq!(f.ledger.version(), 3);
    let next = Address::generate(&f.env);
    signed(
        &f.env,
        &f.stranger,
        &f.ledger_id,
        "set_scorer",
        (&next,).into_val(&f.env),
    );
    host_err(f.ledger.try_set_scorer(&next));
    signed(
        &f.env,
        &f.admin,
        &f.ledger_id,
        "set_scorer",
        (&next,).into_val(&f.env),
    );
    f.ledger.set_scorer(&next);
    assert_eq!(f.ledger.scorer(), next);
    // The old scorer is now just another caller.
    let h = held(&f, 1);
    assert_eq!(err(submit(&f, &h, 90)), Error::Unauthorized);
    // A role that is not stored reads as NotFound, never a trap.
    f.env.as_contract(&f.ledger_id, || {
        f.env.storage().instance().remove(&DataKey::Scorer)
    });
    assert_eq!(err(f.ledger.try_scorer()), Error::NotFound);
}

// ── parity with the legacy ledger ─────────────────────────────────────
#[test]
fn decay_matches_the_legacy_ledger_exactly() {
    let f = setup();
    let legacy_id = f
        .env
        .register(ReputationLedger, (f.admin.clone(), f.scorer.clone()));
    let legacy = ReputationLedgerClient::new(&f.env, &legacy_id);
    let schedule: [(u64, u32); 4] = [(0, 90), (1, 40), (3, 75), (10, 100)];
    for (i, (epoch, rating)) in schedule.iter().enumerate() {
        f.env
            .ledger()
            .with_mut(|li| li.timestamp = T0 + epoch * 604_800);
        let n = (i + 1) as u8;
        let h = held(&f, n);
        submit(&f, &h, *rating).unwrap().unwrap();
        signed(
            &f.env,
            &f.scorer,
            &legacy_id,
            "submit",
            (
                &f.scorer,
                f.agent.clone(),
                job(&f.env, n),
                *rating,
                PRICE,
                &f.payer,
                symbol_short!("rating"),
            )
                .into_val(&f.env),
        );
        legacy.submit(
            &f.scorer,
            &f.agent,
            &job(&f.env, n),
            rating,
            &PRICE,
            &f.payer,
            &symbol_short!("rating"),
        );
    }
    f.env
        .ledger()
        .with_mut(|li| li.timestamp = T0 + 20 * 604_800);
    let (a, b) = (f.ledger.rep_state(&f.agent), legacy.rep_state(&f.agent));
    assert_eq!(
        (a.sum_w, a.weight, a.count, a.disputed, a.last_epoch),
        (b.sum_w, b.weight, b.count, b.disputed, b.last_epoch)
    );
    assert_eq!(f.ledger.avg_bps(&f.agent), legacy.avg_bps(&f.agent));
    assert_eq!(
        f.ledger.rep_bps(&f.agent, &5_000, &PRICE),
        legacy.rep_bps(&f.agent, &5_000, &PRICE)
    );
    assert_eq!(
        f.ledger.payer_weight(&f.agent, &f.payer),
        legacy.payer_weight(&f.agent, &f.payer)
    );
}

// ── TTL ───────────────────────────────────────────────────────────────
#[test]
fn ttl_rating_records_extend_to_the_shared_maximum() {
    let f = setup();
    let h = held(&f, 1);
    submit(&f, &h, 90).unwrap().unwrap();
    let want = f.env.storage().max_ttl().min(ttl::EXTEND_TO);
    for key in [
        DataKey::Rep(f.agent.clone()),
        DataKey::Rated(f.escrow_id.clone(), h.clone(), AUTO),
        DataKey::PayerW(f.agent.clone(), f.payer.clone()),
        DataKey::Allowed(f.escrow_id.clone()),
    ] {
        let got = f
            .env
            .as_contract(&f.ledger_id, || f.env.storage().persistent().get_ttl(&key));
        assert_eq!(got, want);
    }
}

// ── event shapes (frozen for the S2-12 ingester) ──────────────────────
#[test]
fn rated_and_disputed_event_shapes() {
    let f = setup();
    let h = held(&f, 1);
    let v3 = symbol_short!("v3");
    submit(&f, &h, 90).unwrap().unwrap();
    assert_eq!(
        f.env.events().all().filter_by_contract(&f.ledger_id),
        vec![
            &f.env,
            (
                f.ledger_id.clone(),
                (v3.clone(), symbol_short!("rated"), f.agent.clone()).into_val(&f.env),
                (
                    h.clone(),
                    job(&f.env, 1),
                    f.payer.clone(),
                    90u32,
                    PRICE,
                    AUTO
                )
                    .into_val(&f.env),
            ),
        ]
    );
    refunded(&f, &h, 10_000);
    record_dispute(&f, &h).unwrap().unwrap();
    assert_eq!(
        f.env.events().all().filter_by_contract(&f.ledger_id),
        vec![
            &f.env,
            (
                f.ledger_id.clone(),
                (v3, symbol_short!("disputed"), f.agent.clone()).into_val(&f.env),
                (h, job(&f.env, 1), f.payer.clone()).into_val(&f.env),
            ),
        ]
    );
}

#[test]
fn allow_and_role_event_shapes() {
    let f = setup();
    let v3 = symbol_short!("v3");
    allow(&f, &f.escrow_id, false).unwrap().unwrap();
    assert_eq!(
        f.env.events().all().filter_by_contract(&f.ledger_id),
        vec![
            &f.env,
            (
                f.ledger_id.clone(),
                (v3.clone(), symbol_short!("allow")).into_val(&f.env),
                (f.escrow_id.clone(), false).into_val(&f.env),
            ),
        ]
    );
    let next = Address::generate(&f.env);
    signed(
        &f.env,
        &f.admin,
        &f.ledger_id,
        "set_scorer",
        (&next,).into_val(&f.env),
    );
    f.ledger.set_scorer(&next);
    assert_eq!(
        f.env.events().all().filter_by_contract(&f.ledger_id),
        vec![
            &f.env,
            (
                f.ledger_id.clone(),
                (v3, symbol_short!("role")).into_val(&f.env),
                (symbol_short!("scorer"), f.scorer.clone(), next).into_val(&f.env),
            ),
        ]
    );
}

// ── submit and rate, measured on the built wasm ───────────────────────
// `stellar contract build` first, then `cargo test --features wasm-budget`:
// `contractimport!` reads the wasm at compile time, so a clean checkout
// still compiles without the feature.
#[cfg(feature = "wasm-budget")]
mod wasm_ledger {
    soroban_sdk::contractimport!(
        file = "../../target/wasm32v1-none/release/orizon_reputation_ledger_v3.wasm"
    );
}

/// Far under testnet's per-transaction limits on protocol 30 (400 M
/// instructions, 40 MiB memory); a regression past these is a design change.
#[cfg(feature = "wasm-budget")]
const WRITE_INSTRUCTIONS: i64 = 10_000_000;
#[cfg(feature = "wasm-budget")]
const WRITE_MEM_BYTES: i64 = 10 * 1024 * 1024;

#[cfg(feature = "wasm-budget")]
#[test]
fn wasm_submit_and_rate_cost() {
    let f = setup_without_snapshot();
    let lid = f
        .env
        .register(wasm_ledger::WASM, (f.admin.clone(), f.scorer.clone()));
    let l = wasm_ledger::Client::new(&f.env, &lid);
    signed(
        &f.env,
        &f.admin,
        &lid,
        "set_escrow_allowed",
        (&f.escrow_id, true).into_val(&f.env),
    );
    l.set_escrow_allowed(&f.escrow_id, &true);
    let h = held(&f, 1);

    signed(
        &f.env,
        &f.scorer,
        &lid,
        "submit_for_receipt",
        (&f.scorer, &f.escrow_id, h.clone(), 90u32, AUTO).into_val(&f.env),
    );
    f.env.cost_estimate().budget().reset_unlimited();
    l.submit_for_receipt(&f.scorer, &f.escrow_id, &h, &90, &AUTO);
    let submit = f.env.cost_estimate().resources();

    signed(
        &f.env,
        &f.payer,
        &lid,
        "rate",
        (&f.payer, &f.escrow_id, h.clone(), 80u32).into_val(&f.env),
    );
    f.env.cost_estimate().budget().reset_unlimited();
    l.rate(&f.payer, &f.escrow_id, &h, &80);
    let rate = f.env.cost_estimate().resources();

    for (name, r) in [("submit_for_receipt", submit), ("rate", rate)] {
        std::println!(
            "wasm {name}: instructions={} mem_bytes={} write_entries={} read_entries={}",
            r.instructions,
            r.mem_bytes,
            r.write_entries,
            r.memory_read_entries
        );
        assert!(
            r.instructions < WRITE_INSTRUCTIONS,
            "{name} instructions {}",
            r.instructions
        );
        assert!(
            r.mem_bytes < WRITE_MEM_BYTES,
            "{name} mem_bytes {}",
            r.mem_bytes
        );
    }
    assert_eq!(l.rep_state(&f.agent).count, 2);
}
