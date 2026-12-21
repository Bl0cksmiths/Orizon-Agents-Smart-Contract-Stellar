#![cfg(test)]
//! PaymentEscrow v3 tests.
//!
//! No test here mocks every authorization at once, as in the v2 suite: every
//! call, set-up included, runs in enforcing mode with its exact authorization tree
//! in `env.mock_auths`, against a real Stellar Asset Contract and the real
//! AgentRegistry, and the money paths assert the recorded tree with
//! `env.auths()`.

extern crate std;

use crate::{
    hold_id, DataKey, Error, Hold, PaymentEscrowV3, PaymentEscrowV3Client, Payout, MAX_PAYOUTS,
    MAX_WINDOW_SECS,
};
use orizon_agent_registry::{AgentRegistry, AgentRegistryClient};
use orizon_escrow_v3_types::{HoldReceipt, HoldState};
use orizon_shared::ttl::{DAY_IN_LEDGERS, EXTEND_TO};
use soroban_sdk::{
    symbol_short,
    testutils::{
        storage::{Instance as _, Persistent as _},
        Address as _, AuthorizedFunction, AuthorizedInvocation, ContractEvents, EnvTestConfig,
        Events as _, IssuerFlags, Ledger as _, LedgerInfo, MockAuth, MockAuthInvoke,
    },
    token, vec, Address, BytesN, ConversionError, Env, IntoVal, InvokeError, String, Symbol, Val,
    Vec,
};

const T0: u64 = 1_000;
const EXPIRES: u64 = 2_000;
const WINDOW: u64 = 86_400;
const FUND: i128 = 100_000_000;
const MAX: i128 = 5_000_000;
const PRICE_A: i128 = 1_200_000;
const PRICE_B: i128 = 800_000;

/// What a generated `try_*` client method returns.
type TryResult<T, C = ConversionError> = Result<Result<T, C>, Result<Error, InvokeError>>;

struct F {
    env: Env,
    admin: Address,
    settler: Address,
    arbiter: Address,
    payer: Address,
    stranger: Address,
    owner_a: Address,
    owner_b: Address,
    agent_a: Symbol,
    agent_b: Symbol,
    label: Symbol,
    sac_admin: Address,
    token_id: Address,
    token: token::TokenClient<'static>,
    registry_id: Address,
    escrow_id: Address,
    escrow: PaymentEscrowV3Client<'static>,
}

fn setup() -> F {
    setup_in(Env::default())
}

/// For the large-registry budget tests: a 1,100-agent world snapshots to
/// over 5 MB, so these write no test snapshot.
fn setup_without_snapshot() -> F {
    setup_in(Env::new_with_config(EnvTestConfig {
        capture_snapshot_at_drop: false,
    }))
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
    let admin = Address::generate(&env);
    let settler = Address::generate(&env);
    let arbiter = Address::generate(&env);
    let payer = Address::generate(&env);
    let stranger = Address::generate(&env);
    let owner_a = Address::generate(&env);
    let owner_b = Address::generate(&env);

    // A real Stellar Asset Contract (XLM and Circle USDC are both SACs).
    // Circle's USDC issuer can freeze balances, so the issuer here can too.
    let sac_admin = Address::generate(&env);
    let sac = env.register_stellar_asset_contract_v2(sac_admin.clone());
    sac.issuer().set_flag(IssuerFlags::RevocableFlag);
    let token_id = sac.address();
    env.mock_auths(&[MockAuth {
        address: &sac_admin,
        invoke: &MockAuthInvoke {
            contract: &token_id,
            fn_name: "mint",
            args: (&payer, FUND).into_val(&env),
            sub_invokes: &[],
        },
    }]);
    token::StellarAssetClient::new(&env, &token_id).mint(&payer, &FUND);

    let registry_id = env.register(AgentRegistry, (admin.clone(),));
    let agent_a = symbol_short!("copy_v3");
    let agent_b = symbol_short!("code_v1");
    register_agent(&env, &registry_id, &owner_a, &agent_a);
    register_agent(&env, &registry_id, &owner_b, &agent_b);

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
    F {
        label: Symbol::new(&env, "pln_0a1b2c3d"),
        token: token::TokenClient::new(&env, &token_id),
        escrow: PaymentEscrowV3Client::new(&env, &escrow_id),
        env,
        admin,
        settler,
        arbiter,
        payer,
        stranger,
        owner_a,
        owner_b,
        agent_a,
        agent_b,
        sac_admin,
        token_id,
        registry_id,
        escrow_id,
    }
}

fn register_agent(env: &Env, registry_id: &Address, owner: &Address, id: &Symbol) {
    let name = String::from_str(env, "agent");
    let skills = vec![env, symbol_short!("skill")];
    env.mock_auths(&[MockAuth {
        address: owner,
        invoke: &MockAuthInvoke {
            contract: registry_id,
            fn_name: "register",
            args: (owner, id.clone(), name.clone(), skills.clone(), 1i128).into_val(env),
            sub_invokes: &[],
        },
    }]);
    AgentRegistryClient::new(env, registry_id).register(owner, id, &name, &skills, &1i128);
}

/// Registers `ag_0` … `ag_{n-1}`, each with a fresh owner.
fn register_agents(env: &Env, registry_id: &Address, n: u32) {
    for i in 0..n {
        let id = Symbol::new(env, &std::format!("ag_{i}"));
        register_agent(env, registry_id, &Address::generate(env), &id);
    }
}
/// 16 payouts over `ag_0` … `ag_{distinct-1}`, round-robin.
fn sixteen_payouts(env: &Env, distinct: u32) -> Vec<Payout> {
    let mut p = Vec::new(env);
    for i in 0..MAX_PAYOUTS {
        p.push_back(payout(
            &Symbol::new(env, &std::format!("ag_{}", i % distinct)),
            1_000,
        ));
    }
    p
}

fn nonce(env: &Env, n: u8) -> BytesN<16> {
    BytesN::from_array(env, &[n; 16])
}
fn job(env: &Env) -> BytesN<16> {
    BytesN::from_array(env, &[7u8; 16])
}
fn reason(env: &Env) -> BytesN<32> {
    BytesN::from_array(env, &[9u8; 32])
}
fn payout(agent_id: &Symbol, amount: i128) -> Payout {
    Payout {
        agent_id: agent_id.clone(),
        amount,
    }
}
fn set_time(env: &Env, t: u64) {
    env.ledger().with_mut(|li| li.timestamp = t);
}
/// The Hold record as stored, read without going through the contract.
fn stored_hold(f: &F, id: &BytesN<32>) -> Hold {
    f.env.as_contract(&f.escrow_id, || {
        f.env
            .storage()
            .persistent()
            .get(&DataKey::Hold(id.clone()))
            .expect("hold is stored")
    })
}
fn contract_err<T: core::fmt::Debug, C: core::fmt::Debug>(r: TryResult<T, C>) -> Error {
    match r {
        Err(Ok(e)) => e,
        other => panic!("expected a contract error, got {other:?}"),
    }
}
fn assert_host_err<T: core::fmt::Debug, C: core::fmt::Debug>(r: TryResult<T, C>) {
    assert!(matches!(r, Err(Err(_))), "expected a host error, got {r:?}");
}
/// (payer, escrow, owner_a, owner_b)
fn balances(f: &F) -> (i128, i128, i128, i128) {
    (
        f.token.balance(&f.payer),
        f.token.balance(&f.escrow_id),
        f.token.balance(&f.owner_a),
        f.token.balance(&f.owner_b),
    )
}
fn invocation(
    c: &Address,
    name: &str,
    args: Vec<Val>,
    subs: std::vec::Vec<AuthorizedInvocation>,
) -> AuthorizedInvocation {
    AuthorizedInvocation {
        function: AuthorizedFunction::Contract((c.clone(), Symbol::new(c.env(), name), args)),
        sub_invocations: subs,
    }
}

// ── explicit auth trees ───────────────────────────────────────────────
/// `signer` signs `authorize` for the fixture's payer, with the nested SAC
/// transfer of `max` into custody.
fn mock_authorize(f: &F, signer: &Address, n: u8, max: i128, exp: u64) {
    let transfer = [MockAuthInvoke {
        contract: &f.token_id,
        fn_name: "transfer",
        args: (&f.payer, &f.escrow_id, max).into_val(&f.env),
        sub_invokes: &[],
    }];
    f.env.mock_auths(&[MockAuth {
        address: signer,
        invoke: &MockAuthInvoke {
            contract: &f.escrow_id,
            fn_name: "authorize",
            args: (&f.payer, nonce(&f.env, n), f.label.clone(), max, exp).into_val(&f.env),
            sub_invokes: &transfer,
        },
    }]);
}
fn try_authorize(f: &F, n: u8, max: i128, exp: u64) -> TryResult<BytesN<32>> {
    mock_authorize(f, &f.payer, n, max, exp);
    f.escrow
        .try_authorize(&f.payer, &nonce(&f.env, n), &f.label, &max, &exp)
}
fn authorize(f: &F) -> BytesN<32> {
    try_authorize(f, 1, MAX, EXPIRES).unwrap().unwrap()
}

fn try_settle_signed(
    f: &F,
    signer: &Address,
    caller: &Address,
    auth_id: &BytesN<32>,
    p: &Vec<Payout>,
) -> TryResult<Vec<BytesN<32>>> {
    f.env.mock_auths(&[MockAuth {
        address: signer,
        invoke: &MockAuthInvoke {
            contract: &f.escrow_id,
            fn_name: "settle",
            args: (caller, auth_id.clone(), job(&f.env), p.clone()).into_val(&f.env),
            sub_invokes: &[],
        },
    }]);
    f.escrow.try_settle(caller, auth_id, &job(&f.env), p)
}
fn settle(f: &F, auth_id: &BytesN<32>, p: &Vec<Payout>) -> Vec<BytesN<32>> {
    try_settle_signed(f, &f.settler, &f.settler, auth_id, p)
        .unwrap()
        .unwrap()
}
/// Authorize MAX, settle A = 1.2 and B = 0.8; returns (auth_id, hold ids).
fn held(f: &F) -> (BytesN<32>, Vec<BytesN<32>>) {
    let a = authorize(f);
    let h = settle(
        f,
        &a,
        &vec![
            &f.env,
            payout(&f.agent_a, PRICE_A),
            payout(&f.agent_b, PRICE_B),
        ],
    );
    (a, h)
}

fn try_dispute_signed(f: &F, signer: &Address, payer: &Address, h: &BytesN<32>) -> TryResult<()> {
    f.env.mock_auths(&[MockAuth {
        address: signer,
        invoke: &MockAuthInvoke {
            contract: &f.escrow_id,
            fn_name: "open_dispute",
            args: (payer, h.clone(), reason(&f.env)).into_val(&f.env),
            sub_invokes: &[],
        },
    }]);
    f.escrow.try_open_dispute(payer, h, &reason(&f.env))
}
fn dispute(f: &F, h: &BytesN<32>) {
    try_dispute_signed(f, &f.payer, &f.payer, h)
        .unwrap()
        .unwrap()
}
fn try_resolve_signed(
    f: &F,
    signer: &Address,
    arbiter: &Address,
    h: &BytesN<32>,
    bps: u32,
) -> TryResult<(i128, i128), soroban_sdk::Error> {
    f.env.mock_auths(&[MockAuth {
        address: signer,
        invoke: &MockAuthInvoke {
            contract: &f.escrow_id,
            fn_name: "resolve",
            args: (arbiter, h.clone(), bps, reason(&f.env)).into_val(&f.env),
            sub_invokes: &[],
        },
    }]);
    f.escrow.try_resolve(arbiter, h, &bps, &reason(&f.env))
}
fn resolve(f: &F, h: &BytesN<32>, bps: u32) -> (i128, i128) {
    try_resolve_signed(f, &f.arbiter, &f.arbiter, h, bps)
        .unwrap()
        .unwrap()
}
/// `release` needs no signature at all: no auth entry is mocked.
fn try_release(f: &F, h: &BytesN<32>) -> TryResult<i128, soroban_sdk::Error> {
    f.env.mock_auths(&[]);
    f.escrow.try_release(h)
}
fn try_reclaim_signed(
    f: &F,
    signer: &Address,
    payer: &Address,
    auth_id: &BytesN<32>,
) -> TryResult<i128, soroban_sdk::Error> {
    f.env.mock_auths(&[MockAuth {
        address: signer,
        invoke: &MockAuthInvoke {
            contract: &f.escrow_id,
            fn_name: "reclaim",
            args: (payer, auth_id.clone()).into_val(&f.env),
            sub_invokes: &[],
        },
    }]);
    f.escrow.try_reclaim(payer, auth_id)
}
/// `signer` signs `set_settler` or `set_arbiter` (`setter`) for `new`.
fn try_set_role_signed(f: &F, signer: &Address, setter: &str, new: &Address) -> TryResult<()> {
    f.env.mock_auths(&[MockAuth {
        address: signer,
        invoke: &MockAuthInvoke {
            contract: &f.escrow_id,
            fn_name: setter,
            args: (new,).into_val(&f.env),
            sub_invokes: &[],
        },
    }]);
    match setter {
        "set_settler" => f.escrow.try_set_settler(new),
        "set_arbiter" => f.escrow.try_set_arbiter(new),
        other => panic!("not a role setter: {other}"),
    }
}

/// A second escrow beside the fixture's, with its own window.
fn register_escrow(f: &F, window_secs: u64) -> Address {
    f.env.register(
        PaymentEscrowV3,
        (
            f.admin.clone(),
            f.token_id.clone(),
            f.registry_id.clone(),
            f.settler.clone(),
            f.arbiter.clone(),
            window_secs,
        ),
    )
}

// ── constructor ───────────────────────────────────────────────────────
#[test]
#[should_panic(expected = "Error(Contract, #4)")]
fn constructor_refuses_a_zero_window() {
    let f = setup();
    register_escrow(&f, 0);
}

#[test]
#[should_panic(expected = "Error(Contract, #4)")]
fn constructor_refuses_a_window_over_thirty_days() {
    let f = setup();
    register_escrow(&f, MAX_WINDOW_SECS + 1);
}

#[test]
fn constructor_accepts_a_thirty_day_window() {
    let f = setup();
    let id = register_escrow(&f, MAX_WINDOW_SECS);
    assert_eq!(
        PaymentEscrowV3Client::new(&f.env, &id).window_secs(),
        MAX_WINDOW_SECS
    );
}

// ── views ─────────────────────────────────────────────────────────────
#[test]
fn views_report_version_window_and_roles() {
    let f = setup();
    assert_eq!(f.escrow.version(), 3);
    assert_eq!(f.escrow.window_secs(), WINDOW);
    assert_eq!(
        (
            f.escrow.admin(),
            f.escrow.settler(),
            f.escrow.arbiter(),
            f.escrow.token()
        ),
        (
            f.admin.clone(),
            f.settler.clone(),
            f.arbiter.clone(),
            f.token_id.clone()
        )
    );
}

// ── ids ───────────────────────────────────────────────────────────────
/// The vector `docs/escrow-v3-interface.md` publishes; the backend's Python
/// twin must produce the same bytes.
#[test]
fn auth_and_hold_ids_match_the_golden_vector() {
    let env = Env::default();
    let payer = Address::from_str(
        &env,
        "GA7AI5TAJEZA27I666DSJC4MUJYBEWUYNNZWPU7R2ONA7IZQVO6R5OQV",
    );
    let a = crate::auth_id(&env, &payer, &BytesN::from_array(&env, &[0x11; 16]));
    let hex = |b: &BytesN<32>| {
        b.to_array()
            .iter()
            .map(|x| std::format!("{x:02x}"))
            .collect::<std::string::String>()
    };
    assert_eq!(
        hex(&a),
        "69674817df02349835cafafe3a53ff863ae97c1e0a59806f640afd69d919f958"
    );
    assert_eq!(
        hex(&hold_id(&env, &a, 0)),
        "0f7b02617ee4b59856059046456fe1d2ab2826ed01e9eefa8edc52371511685f"
    );
    assert_eq!(
        hex(&hold_id(&env, &a, 15)),
        "548b68fa147a3bf8b9542fe322e8482e98815793e561791b5ccf36580fbfe795"
    );
}

// ── authorize ─────────────────────────────────────────────────────────
#[test]
fn authorize_takes_custody_under_one_payer_signature() {
    let f = setup();
    let id = authorize(&f);
    assert_eq!(
        f.env.auths(),
        std::vec![(
            f.payer.clone(),
            invocation(
                &f.escrow_id,
                "authorize",
                (&f.payer, nonce(&f.env, 1), f.label.clone(), MAX, EXPIRES).into_val(&f.env),
                std::vec![invocation(
                    &f.token_id,
                    "transfer",
                    (&f.payer, &f.escrow_id, MAX).into_val(&f.env),
                    std::vec![]
                )],
            )
        )]
    );
    assert_eq!(balances(&f), (FUND - MAX, MAX, 0, 0));
    assert_eq!(id, f.escrow.auth_id_of(&f.payer, &nonce(&f.env, 1)));
    let auth = f.escrow.authorization(&id);
    assert_eq!(
        (auth.payer, auth.max_amount, auth.spent, auth.expires_at),
        (f.payer.clone(), MAX, 0, EXPIRES)
    );
    assert!(!auth.settled && !auth.revoked);
}

#[test]
fn authorize_reusing_a_nonce_is_already_exists() {
    let f = setup();
    authorize(&f);
    assert_eq!(
        contract_err(try_authorize(&f, 1, MAX, EXPIRES)),
        Error::AlreadyExists
    );
    assert_eq!(balances(&f), (FUND - MAX, MAX, 0, 0));
    try_authorize(&f, 2, MAX, EXPIRES).unwrap().unwrap();
}

#[test]
fn authorize_writes_no_instance_entry() {
    let f = setup();
    f.env.cost_estimate().budget().reset_default();
    authorize(&f);
    // Auth + the payer's and the escrow's SAC balances + the payer's auth
    // nonce (address credentials in tests; a source-account signer has none).
    // v2's authorize writes one more: the instance, which holds its Nonce.
    assert_eq!(f.env.cost_estimate().resources().write_entries, 4);
}

#[test]
fn authorize_rejects_bad_amounts_expiry_and_foreign_signers() {
    let f = setup();
    assert_eq!(
        contract_err(try_authorize(&f, 1, 0, EXPIRES)),
        Error::BadAmount
    );
    assert_eq!(
        contract_err(try_authorize(&f, 1, -1, EXPIRES)),
        Error::BadAmount
    );
    assert_eq!(contract_err(try_authorize(&f, 1, MAX, T0)), Error::Expired);
    // Signed by someone else, naming the payer: the host refuses.
    mock_authorize(&f, &f.stranger, 1, MAX, EXPIRES);
    assert_host_err(
        f.escrow
            .try_authorize(&f.payer, &nonce(&f.env, 1), &f.label, &MAX, &EXPIRES),
    );
    assert_eq!(balances(&f), (FUND, 0, 0, 0));
}

// ── settle → holds ────────────────────────────────────────────────────
#[test]
fn settle_holds_each_payout_and_returns_only_the_remainder() {
    let f = setup();
    let (a, holds) = held(&f);
    // Ids in payout order, derived from the authorization.
    assert_eq!(
        holds,
        vec![&f.env, hold_id(&f.env, &a, 0), hold_id(&f.env, &a, 1)]
    );
    // Nothing paid out yet: both payouts sit in custody.
    assert_eq!(
        balances(&f),
        (FUND - PRICE_A - PRICE_B, PRICE_A + PRICE_B, 0, 0)
    );
    assert_eq!(
        stored_hold(&f, &holds.get(0).unwrap()),
        Hold {
            auth_id: a.clone(),
            job_id: job(&f.env),
            index: 0,
            agent_id: f.agent_a.clone(),
            owner: f.owner_a.clone(),
            payer: f.payer.clone(),
            amount: PRICE_A,
            release_after: T0 + WINDOW,
            settled_at: T0,
            state: HoldState::Held,
            refunded: 0,
        }
    );
    let h1 = stored_hold(&f, &holds.get(1).unwrap());
    assert_eq!(
        (h1.index, h1.owner, h1.amount),
        (1, f.owner_b.clone(), PRICE_B)
    );
    let auth = f.escrow.authorization(&a);
    assert!(auth.settled);
    assert_eq!((auth.spent, auth.holds), (PRICE_A + PRICE_B, 2));
}

#[test]
fn settle_signed_only_by_the_settler_no_sub_invocations() {
    let f = setup();
    let a = authorize(&f);
    settle(&f, &a, &vec![&f.env, payout(&f.agent_a, PRICE_A)]);
    assert_eq!(f.env.auths().len(), 1);
    assert_eq!(f.env.auths()[0].0, f.settler);
    assert!(f.env.auths()[0].1.sub_invocations.is_empty());
}

#[test]
fn settle_refusals() {
    let f = setup();
    let a = authorize(&f);
    let one = vec![&f.env, payout(&f.agent_a, PRICE_A)];
    // A stranger naming themselves: not the settler.
    assert_eq!(
        contract_err(try_settle_signed(&f, &f.stranger, &f.stranger, &a, &one)),
        Error::Unauthorized
    );
    // Signed by someone else, naming the settler: the host refuses.
    assert_host_err(try_settle_signed(&f, &f.stranger, &f.settler, &a, &one));
    assert_eq!(
        contract_err(try_settle_signed(
            &f,
            &f.settler,
            &f.settler,
            &a,
            &vec![&f.env, payout(&f.agent_a, 0)]
        )),
        Error::BadAmount
    );
    assert_eq!(
        contract_err(try_settle_signed(
            &f,
            &f.settler,
            &f.settler,
            &a,
            &vec![&f.env, payout(&f.agent_a, MAX + 1)]
        )),
        Error::Insufficient
    );
    // Two payouts whose sum overflows i128.
    assert_eq!(
        contract_err(try_settle_signed(
            &f,
            &f.settler,
            &f.settler,
            &a,
            &vec![&f.env, payout(&f.agent_a, i128::MAX), payout(&f.agent_b, 1)]
        )),
        Error::BadAmount
    );
    let missing = BytesN::from_array(&f.env, &[0; 32]);
    assert_eq!(
        contract_err(try_settle_signed(
            &f, &f.settler, &f.settler, &missing, &one
        )),
        Error::NotFound
    );
    assert_eq!(balances(&f), (FUND - MAX, MAX, 0, 0));
    settle(&f, &a, &one);
    assert_eq!(
        contract_err(try_settle_signed(&f, &f.settler, &f.settler, &a, &one)),
        Error::Replay
    );
}

#[test]
fn settle_after_expiry_is_still_allowed() {
    let f = setup();
    let a = authorize(&f);
    set_time(&f.env, EXPIRES + 1);
    let holds = settle(&f, &a, &vec![&f.env, payout(&f.agent_a, PRICE_A)]);
    // The window starts at settle, not at authorize.
    assert_eq!(
        stored_hold(&f, &holds.get(0).unwrap()).release_after,
        EXPIRES + 1 + WINDOW
    );
}

#[test]
fn settle_with_no_payouts_returns_everything_and_holds_nothing() {
    let f = setup();
    let a = authorize(&f);
    assert_eq!(settle(&f, &a, &Vec::new(&f.env)).len(), 0);
    assert_eq!(balances(&f), (FUND, 0, 0, 0));
    let auth = f.escrow.authorization(&a);
    assert!(auth.settled);
    assert_eq!((auth.spent, auth.holds), (0, 0));
}

#[test]
fn settle_accepts_sixteen_payouts_and_refuses_seventeen() {
    let f = setup();
    let a = authorize(&f);
    let mut p = Vec::new(&f.env);
    for _ in 0..MAX_PAYOUTS {
        p.push_back(payout(&f.agent_a, 1_000));
    }
    let mut p17 = p.clone();
    p17.push_back(payout(&f.agent_b, 1_000));
    assert_eq!(
        contract_err(try_settle_signed(&f, &f.settler, &f.settler, &a, &p17)),
        Error::BadPayouts
    );
    f.env.cost_estimate().budget().reset_default();
    assert_eq!(settle(&f, &a, &p).len(), 16);
    let r = f.env.cost_estimate().resources();
    std::println!("settle x16: {:?}", r);
    // 16 holds + the authorization + 2 SAC balances + the settler's auth
    // nonce. No instance entry.
    assert_eq!(r.write_entries, 16 + 1 + 2 + 1);
}

#[test]
fn settle_to_an_unregistered_agent_fails_whole() {
    let f = setup();
    let a = authorize(&f);
    let bad = vec![
        &f.env,
        payout(&f.agent_a, PRICE_A),
        payout(&symbol_short!("nobody"), 1),
    ];
    // The registry's own NotFound (#2) comes back through the cross-call and
    // reverts the whole settle: nothing is held, nothing returned.
    assert_eq!(
        contract_err(try_settle_signed(&f, &f.settler, &f.settler, &a, &bad)),
        Error::NotFound
    );
    assert_eq!(balances(&f), (FUND - MAX, MAX, 0, 0));
    assert!(!f.escrow.authorization(&a).settled);
}

// ── open_dispute ──────────────────────────────────────────────────────
#[test]
fn open_dispute_by_the_payer_inside_the_window() {
    let f = setup();
    let (_, holds) = held(&f);
    let h = holds.get(0).unwrap();
    // The last second of the window.
    set_time(&f.env, T0 + WINDOW - 1);
    dispute(&f, &h);
    assert_eq!(
        f.env.auths(),
        std::vec![(
            f.payer.clone(),
            invocation(
                &f.escrow_id,
                "open_dispute",
                (&f.payer, h.clone(), reason(&f.env)).into_val(&f.env),
                std::vec![],
            )
        )]
    );
    assert_eq!(f.escrow.hold(&h).state, HoldState::Disputed);
    // Nothing moves until the arbiter resolves.
    assert_eq!(
        balances(&f),
        (FUND - PRICE_A - PRICE_B, PRICE_A + PRICE_B, 0, 0)
    );
}

#[test]
fn open_dispute_refusals() {
    let f = setup();
    let (_, holds) = held(&f);
    let h = holds.get(0).unwrap();
    // Signed by someone else, naming the payer: the host refuses.
    assert_host_err(try_dispute_signed(&f, &f.stranger, &f.payer, &h));
    // A stranger naming themselves: not the hold's payer.
    assert_eq!(
        contract_err(try_dispute_signed(&f, &f.stranger, &f.stranger, &h)),
        Error::Unauthorized
    );
    // The settler is not the payer either.
    assert_eq!(
        contract_err(try_dispute_signed(&f, &f.settler, &f.settler, &h)),
        Error::Unauthorized
    );
    let missing = BytesN::from_array(&f.env, &[0; 32]);
    assert_eq!(
        contract_err(try_dispute_signed(&f, &f.payer, &f.payer, &missing)),
        Error::NotFound
    );
    // At exactly release_after the window is closed.
    set_time(&f.env, T0 + WINDOW);
    assert_eq!(
        contract_err(try_dispute_signed(&f, &f.payer, &f.payer, &h)),
        Error::WindowClosed
    );
    assert_eq!(f.escrow.hold(&h).state, HoldState::Held);
}

#[test]
fn open_dispute_twice_is_bad_state() {
    let f = setup();
    let (_, holds) = held(&f);
    let h0 = holds.get(0).unwrap();
    dispute(&f, &h0);
    assert_eq!(
        contract_err(try_dispute_signed(&f, &f.payer, &f.payer, &h0)),
        Error::BadState
    );
}

// ── resolve ───────────────────────────────────────────────────────────
#[test]
fn resolve_splits_the_hold_and_conserves_custody() {
    let f = setup();
    let (_, holds) = held(&f);
    let h0 = holds.get(0).unwrap();
    dispute(&f, &h0);
    assert_eq!(resolve(&f, &h0, 2_500), (300_000, 900_000));
    // Signed by the arbiter alone; the transfers out are the escrow's own.
    assert_eq!(
        f.env.auths(),
        std::vec![(
            f.arbiter.clone(),
            invocation(
                &f.escrow_id,
                "resolve",
                (&f.arbiter, h0.clone(), 2_500u32, reason(&f.env)).into_val(&f.env),
                std::vec![],
            )
        )]
    );
    assert_eq!(
        balances(&f),
        (FUND - PRICE_A - PRICE_B + 300_000, PRICE_B, 900_000, 0)
    );
    let r = f.escrow.receipt(&h0);
    assert_eq!(
        (r.state, r.refunded, r.amount),
        (HoldState::Resolved, 300_000, PRICE_A)
    );
}

#[test]
fn resolve_full_refund_and_rejected_dispute() {
    let f = setup();
    let (_, holds) = held(&f);
    let (h0, h1) = (holds.get(0).unwrap(), holds.get(1).unwrap());
    dispute(&f, &h0);
    dispute(&f, &h1);
    assert_eq!(resolve(&f, &h0, 10_000), (PRICE_A, 0)); // upheld: all back
    assert_eq!(resolve(&f, &h1, 0), (0, PRICE_B)); // rejected: the operator is paid
    assert_eq!(balances(&f), (FUND - PRICE_B, 0, 0, PRICE_B));
    assert_eq!(
        (
            f.escrow.receipt(&h0).refunded,
            f.escrow.receipt(&h1).refunded
        ),
        (PRICE_A, 0)
    );
}

#[test]
fn resolve_floors_the_refund_so_the_operator_keeps_the_dust() {
    let f = setup();
    let a = authorize(&f);
    let holds = settle(&f, &a, &vec![&f.env, payout(&f.agent_a, 999)]);
    let h = holds.get(0).unwrap();
    dispute(&f, &h);
    assert_eq!(resolve(&f, &h, 5_000), (499, 500));
}

#[test]
fn resolve_refusals() {
    let f = setup();
    let (_, holds) = held(&f);
    let h0 = holds.get(0).unwrap();
    // Not disputed.
    assert_eq!(
        contract_err(try_resolve_signed(&f, &f.arbiter, &f.arbiter, &h0, 5_000)),
        Error::BadState
    );
    dispute(&f, &h0);
    // The settler is not the arbiter.
    assert_eq!(
        contract_err(try_resolve_signed(&f, &f.settler, &f.settler, &h0, 5_000)),
        Error::Unauthorized
    );
    // Signed by someone else, naming the arbiter: the host refuses.
    assert_host_err(try_resolve_signed(&f, &f.stranger, &f.arbiter, &h0, 5_000));
    assert_eq!(
        contract_err(try_resolve_signed(&f, &f.arbiter, &f.arbiter, &h0, 10_001)),
        Error::BadBps
    );
    let missing = BytesN::from_array(&f.env, &[0; 32]);
    assert_eq!(
        contract_err(try_resolve_signed(
            &f, &f.arbiter, &f.arbiter, &missing, 5_000
        )),
        Error::NotFound
    );
    assert_eq!(f.escrow.hold(&h0).state, HoldState::Disputed);
    resolve(&f, &h0, 5_000);
    // Twice.
    assert_eq!(
        contract_err(try_resolve_signed(&f, &f.arbiter, &f.arbiter, &h0, 5_000)),
        Error::BadState
    );
}

#[test]
fn the_old_arbiter_is_refused_after_rotation() {
    let f = setup();
    let (_, holds) = held(&f);
    let h0 = holds.get(0).unwrap();
    dispute(&f, &h0);
    let new = Address::generate(&f.env);
    try_set_role_signed(&f, &f.admin, "set_arbiter", &new)
        .unwrap()
        .unwrap();
    assert_eq!(
        contract_err(try_resolve_signed(&f, &f.arbiter, &f.arbiter, &h0, 5_000)),
        Error::Unauthorized
    );
    assert_eq!(
        try_resolve_signed(&f, &new, &new, &h0, 5_000)
            .unwrap()
            .unwrap(),
        (PRICE_A / 2, PRICE_A / 2)
    );
}

#[test]
fn a_disputed_hold_cannot_be_released_even_long_after_the_window() {
    let f = setup();
    let (_, holds) = held(&f);
    let h0 = holds.get(0).unwrap();
    dispute(&f, &h0);
    set_time(&f.env, T0 + 30 * WINDOW);
    assert_eq!(contract_err(try_release(&f, &h0)), Error::BadState);
    assert_eq!(f.escrow.hold(&h0).state, HoldState::Disputed);
    // The arbiter can still resolve it.
    assert_eq!(resolve(&f, &h0, 0), (0, PRICE_A));
}

// ── release ───────────────────────────────────────────────────────────
#[test]
fn release_is_permissionless_after_the_window() {
    let f = setup();
    let (_, holds) = held(&f);
    let h0 = holds.get(0).unwrap();
    assert_eq!(contract_err(try_release(&f, &h0)), Error::WindowOpen);
    set_time(&f.env, T0 + WINDOW - 1);
    assert_eq!(contract_err(try_release(&f, &h0)), Error::WindowOpen);
    set_time(&f.env, T0 + WINDOW);
    assert_eq!(try_release(&f, &h0).unwrap().unwrap(), PRICE_A);
    assert!(f.env.auths().is_empty()); // nobody signed
    assert_eq!(
        balances(&f),
        (FUND - PRICE_A - PRICE_B, PRICE_B, PRICE_A, 0)
    );
    assert_eq!(f.escrow.receipt(&h0).state, HoldState::Released);
    // Twice.
    assert_eq!(contract_err(try_release(&f, &h0)), Error::BadState);
}

#[test]
fn release_of_an_unknown_hold_is_not_found() {
    let f = setup();
    let missing = BytesN::from_array(&f.env, &[0; 32]);
    assert_eq!(contract_err(try_release(&f, &missing)), Error::NotFound);
}

#[test]
fn a_released_hold_can_be_neither_disputed_nor_resolved() {
    let f = setup();
    let (_, holds) = held(&f);
    let h0 = holds.get(0).unwrap();
    set_time(&f.env, T0 + WINDOW);
    try_release(&f, &h0).unwrap().unwrap();
    assert_eq!(
        contract_err(try_dispute_signed(&f, &f.payer, &f.payer, &h0)),
        Error::BadState
    );
    assert_eq!(
        contract_err(try_resolve_signed(&f, &f.arbiter, &f.arbiter, &h0, 10_000)),
        Error::BadState
    );
}

// ── issuer freezes (Circle's USDC issuer is auth-revocable) ───────────
/// The SAC admin (the issuer) freezes or unfreezes `who`'s balance.
fn set_authorized(f: &F, who: &Address, authorized: bool) {
    f.env.mock_auths(&[MockAuth {
        address: &f.sac_admin,
        invoke: &MockAuthInvoke {
            contract: &f.token_id,
            fn_name: "set_authorized",
            args: (who, authorized).into_val(&f.env),
            sub_invokes: &[],
        },
    }]);
    token::StellarAssetClient::new(&f.env, &f.token_id).set_authorized(who, &authorized);
}

/// The SAC's `BalanceDeauthorizedError`. It comes back through the escrow's
/// transfer as `Error(Contract, #11)`, the same number as v3's own
/// WindowClosed, which neither `release` nor `resolve` ever returns.
const SAC_BALANCE_DEAUTHORIZED: u32 = 11;

fn assert_frozen<T: core::fmt::Debug, C: core::fmt::Debug>(r: TryResult<T, C>) {
    assert_eq!(contract_err(r) as u32, SAC_BALANCE_DEAUTHORIZED);
}

#[test]
fn release_reverts_whole_when_the_issuer_freezes_the_escrow() {
    let f = setup();
    let (_, holds) = held(&f);
    let h0 = holds.get(0).unwrap();
    set_authorized(&f, &f.escrow_id, false);
    set_time(&f.env, T0 + WINDOW);
    assert_frozen(try_release(&f, &h0));
    assert_eq!(f.escrow.hold(&h0).state, HoldState::Held);
    // Nothing is lost: once unfrozen, the same release goes through.
    set_authorized(&f, &f.escrow_id, true);
    assert_eq!(try_release(&f, &h0).unwrap().unwrap(), PRICE_A);
}

#[test]
fn resolve_reverts_whole_when_the_issuer_freezes_the_escrow() {
    let f = setup();
    let (_, holds) = held(&f);
    let h0 = holds.get(0).unwrap();
    dispute(&f, &h0);
    set_authorized(&f, &f.escrow_id, false);
    assert_frozen(try_resolve_signed(&f, &f.arbiter, &f.arbiter, &h0, 10_000));
    let h = f.escrow.hold(&h0);
    assert_eq!((h.state, h.refunded), (HoldState::Disputed, 0));
}

#[test]
fn release_reverts_while_the_owner_is_frozen_then_succeeds() {
    let f = setup();
    let (_, holds) = held(&f);
    let h0 = holds.get(0).unwrap();
    set_authorized(&f, &f.owner_a, false);
    set_time(&f.env, T0 + WINDOW);
    assert_frozen(try_release(&f, &h0));
    assert_eq!(f.escrow.hold(&h0).state, HoldState::Held);
    set_authorized(&f, &f.owner_a, true);
    assert_eq!(try_release(&f, &h0).unwrap().unwrap(), PRICE_A);
    assert_eq!(balances(&f).2, PRICE_A);
}

/// A partial refund pays the owner too, so a frozen owner blocks the
/// payer's refund as well: the hold stays Disputed.
#[test]
fn resolve_partial_reverts_while_the_owner_is_frozen() {
    let f = setup();
    let (_, holds) = held(&f);
    let h0 = holds.get(0).unwrap();
    dispute(&f, &h0);
    set_authorized(&f, &f.owner_a, false);
    assert_frozen(try_resolve_signed(&f, &f.arbiter, &f.arbiter, &h0, 2_500));
    let h = f.escrow.hold(&h0);
    assert_eq!((h.state, h.refunded), (HoldState::Disputed, 0));
    assert_eq!(balances(&f).0, FUND - PRICE_A - PRICE_B);
}

/// The arbiter's escape hatch: a full refund makes no owner transfer, so it
/// works while the owner is frozen (OD-D3).
#[test]
fn resolve_full_refund_works_while_the_owner_is_frozen() {
    let f = setup();
    let (_, holds) = held(&f);
    let h0 = holds.get(0).unwrap();
    dispute(&f, &h0);
    set_authorized(&f, &f.owner_a, false);
    assert_eq!(resolve(&f, &h0, 10_000), (PRICE_A, 0));
    assert_eq!(f.escrow.hold(&h0).state, HoldState::Resolved);
    assert_eq!(balances(&f), (FUND - PRICE_B, PRICE_B, 0, 0));
}

// ── invariants ────────────────────────────────────────────────────────
/// Every way custody can leave: resolve (split), release, an empty settle's
/// full return and a reclaim. Once all are done the escrow holds nothing and
/// every unit is back with the payer or an owner.
#[test]
fn custody_is_conserved_across_every_path() {
    let f = setup();
    let (a, holds) = held(&f);
    let (h0, h1) = (holds.get(0).unwrap(), holds.get(1).unwrap());
    let empty = try_authorize(&f, 2, MAX, EXPIRES).unwrap().unwrap();
    settle(&f, &empty, &Vec::new(&f.env));
    let reclaimed = try_authorize(&f, 3, MAX, EXPIRES).unwrap().unwrap();

    dispute(&f, &h0);
    let (refund, paid) = resolve(&f, &h0, 3_333);
    assert_eq!(refund + paid, PRICE_A);
    set_time(&f.env, T0 + WINDOW);
    try_release(&f, &h1).unwrap().unwrap();
    try_reclaim_signed(&f, &f.payer, &f.payer, &reclaimed)
        .unwrap()
        .unwrap();

    let (p, e, oa, ob) = balances(&f);
    assert_eq!(e, 0);
    assert_eq!(p + oa + ob, FUND);
    assert_eq!((oa, ob), (paid, PRICE_B));
    let auth = f.escrow.authorization(&a);
    let mut held_total = 0;
    for h in f.escrow.holds_of(&a).iter() {
        let r = f.escrow.receipt(&h);
        assert!(r.refunded <= r.amount);
        held_total += r.amount;
    }
    // At settle: Σ holds + returned = max.
    assert_eq!(held_total, auth.spent);
    assert_eq!(held_total + (MAX - auth.spent), auth.max_amount);
}

// ── reclaim and roles ─────────────────────────────────────────────────
#[test]
fn reclaim_keeps_v2_semantics() {
    let f = setup();
    let a = authorize(&f);
    assert_eq!(
        contract_err(try_reclaim_signed(&f, &f.payer, &f.payer, &a)),
        Error::Locked
    );
    // Still locked at exactly expires_at.
    set_time(&f.env, EXPIRES);
    assert_eq!(
        contract_err(try_reclaim_signed(&f, &f.payer, &f.payer, &a)),
        Error::Locked
    );
    set_time(&f.env, EXPIRES + 1);
    assert_eq!(
        try_reclaim_signed(&f, &f.payer, &f.payer, &a)
            .unwrap()
            .unwrap(),
        MAX
    );
    assert_eq!(f.env.auths()[0].0, f.payer);
    assert_eq!(balances(&f), (FUND, 0, 0, 0));
    assert!(f.escrow.authorization(&a).revoked);
    // Reclaimed and settled are exclusive: the settle that comes late loses.
    assert_eq!(
        contract_err(try_settle_signed(
            &f,
            &f.settler,
            &f.settler,
            &a,
            &Vec::new(&f.env)
        )),
        Error::Revoked
    );
}

#[test]
fn reclaim_refusals() {
    let f = setup();
    let a = authorize(&f);
    set_time(&f.env, EXPIRES + 1);
    // Signed by someone else, naming the payer: the host refuses.
    assert_host_err(try_reclaim_signed(&f, &f.stranger, &f.payer, &a));
    // A stranger naming themselves: not the authorization's payer.
    assert_eq!(
        contract_err(try_reclaim_signed(&f, &f.stranger, &f.stranger, &a)),
        Error::Unauthorized
    );
    let missing = BytesN::from_array(&f.env, &[0; 32]);
    assert_eq!(
        contract_err(try_reclaim_signed(&f, &f.payer, &f.payer, &missing)),
        Error::NotFound
    );
    try_reclaim_signed(&f, &f.payer, &f.payer, &a)
        .unwrap()
        .unwrap();
    // Twice.
    assert_eq!(
        contract_err(try_reclaim_signed(&f, &f.payer, &f.payer, &a)),
        Error::Revoked
    );
    // After a settle that landed first.
    let b = try_authorize(&f, 2, MAX, EXPIRES + 10).unwrap().unwrap();
    settle(&f, &b, &vec![&f.env, payout(&f.agent_a, PRICE_A)]);
    set_time(&f.env, EXPIRES + 11);
    assert_eq!(
        contract_err(try_reclaim_signed(&f, &f.payer, &f.payer, &b)),
        Error::Replay
    );
    assert_eq!(balances(&f), (FUND - PRICE_A, PRICE_A, 0, 0));
}

#[test]
fn role_setters_need_the_admin() {
    let f = setup();
    let new = Address::generate(&f.env);
    for setter in ["set_settler", "set_arbiter"] {
        assert_host_err(try_set_role_signed(&f, &f.stranger, setter, &new));
        assert_host_err(try_set_role_signed(&f, &f.settler, setter, &new));
    }
    assert_eq!(
        (f.escrow.settler(), f.escrow.arbiter()),
        (f.settler.clone(), f.arbiter.clone())
    );
    try_set_role_signed(&f, &f.admin, "set_settler", &new)
        .unwrap()
        .unwrap();
    try_set_role_signed(&f, &f.admin, "set_arbiter", &new)
        .unwrap()
        .unwrap();
    assert_eq!((f.escrow.settler(), f.escrow.arbiter()), (new.clone(), new));
}

#[test]
fn the_old_settler_is_refused_after_rotation() {
    let f = setup();
    let a = authorize(&f);
    let new = Address::generate(&f.env);
    try_set_role_signed(&f, &f.admin, "set_settler", &new)
        .unwrap()
        .unwrap();
    let one = vec![&f.env, payout(&f.agent_a, PRICE_A)];
    assert_eq!(
        contract_err(try_settle_signed(&f, &f.settler, &f.settler, &a, &one)),
        Error::Unauthorized
    );
    assert_eq!(
        try_settle_signed(&f, &new, &new, &a, &one)
            .unwrap()
            .unwrap()
            .len(),
        1
    );
}

// ── hold views ────────────────────────────────────────────────────────
#[test]
fn hold_holds_of_and_receipt_report_what_settle_stored() {
    let f = setup();
    let a = authorize(&f);
    // Unsettled: an authorization with no holds yet.
    assert_eq!(f.escrow.holds_of(&a), Vec::new(&f.env));
    let holds = settle(
        &f,
        &a,
        &vec![
            &f.env,
            payout(&f.agent_a, PRICE_A),
            payout(&f.agent_b, PRICE_B),
        ],
    );
    assert_eq!(f.escrow.holds_of(&a), holds);
    for id in holds.iter() {
        let h = stored_hold(&f, &id);
        assert_eq!(f.escrow.hold(&id), h);
        assert_eq!(
            f.escrow.receipt(&id),
            HoldReceipt {
                hold_id: id.clone(),
                auth_id: a.clone(),
                job_id: job(&f.env),
                agent_id: h.agent_id,
                owner: h.owner,
                payer: f.payer.clone(),
                amount: h.amount,
                refunded: 0,
                state: HoldState::Held,
                settled_at: T0,
            }
        );
    }
}

#[test]
fn views_of_unknown_ids_are_not_found() {
    let f = setup();
    let missing = BytesN::from_array(&f.env, &[0; 32]);
    assert_eq!(
        f.escrow.try_authorization(&missing).err().unwrap().unwrap(),
        Error::NotFound
    );
    assert_eq!(
        f.escrow.try_hold(&missing).err().unwrap().unwrap(),
        Error::NotFound
    );
    assert_eq!(
        f.escrow.try_holds_of(&missing).err().unwrap().unwrap(),
        Error::NotFound
    );
    assert_eq!(
        f.escrow.try_receipt(&missing).err().unwrap().unwrap(),
        Error::NotFound
    );
}

// ── TTL ───────────────────────────────────────────────────────────────
#[test]
fn ttl_keeps_holds_live_through_the_window_plus_a_day() {
    let f = setup();
    let (a, holds) = held(&f);
    let extend_to = f.env.storage().max_ttl().min(EXTEND_TO);
    let (hold_ttl, auth_ttl, instance_ttl) = f.env.as_contract(&f.escrow_id, || {
        let s = f.env.storage();
        (
            s.persistent()
                .get_ttl(&DataKey::Hold(holds.get(0).unwrap())),
            s.persistent().get_ttl(&DataKey::Auth(a.clone())),
            s.instance().get_ttl(),
        )
    });
    // Ledgers close every 5 s.
    let window_ledgers = (WINDOW / 5) as u32;
    assert!(hold_ttl >= window_ledgers + DAY_IN_LEDGERS);
    assert_eq!(
        (hold_ttl, auth_ttl, instance_ttl),
        (extend_to, extend_to, extend_to)
    );
}

// ── budget with a registry past testnet's size in 2026-12 ────────────
/// Native code is not metered like wasm, so this is a regression guard on
/// the host-side work (cross-calls, storage); the wasm-budget tests measure
/// the built contracts against the network's limits.
#[test]
fn settle_of_sixteen_with_a_1100_agent_registry_fits() {
    let f = setup_without_snapshot();
    register_agents(&f.env, &f.registry_id, 1_100);

    let a = authorize(&f);
    f.env.cost_estimate().budget().reset_unlimited();
    settle(&f, &a, &sixteen_payouts(&f.env, 16));
    let r16 = f.env.cost_estimate().resources();
    std::println!("settle x16 over 16 agents, 1,100-agent registry: {r16:?}");
    assert!(
        r16.instructions < 60_000_000,
        "instructions {}",
        r16.instructions
    );

    // The usual plan: at most 6 steps, so at most 6 distinct agents.
    let b = try_authorize(&f, 2, MAX, EXPIRES).unwrap().unwrap();
    f.env.cost_estimate().budget().reset_unlimited();
    settle(&f, &b, &sixteen_payouts(&f.env, 6));
    let r6 = f.env.cost_estimate().resources();
    std::println!("settle x16 over 6 agents, 1,100-agent registry: {r6:?}");
    assert!(
        r6.instructions < 35_000_000,
        "instructions {}",
        r6.instructions
    );
}

// ── event shapes (frozen for the S2-12 ingester) ──────────────────────
/// The escrow's events from the last invocation, compared whole, as v2's
/// `settle_events_keep_charged_v1_shaped` does.
fn escrow_events(f: &F) -> ContractEvents {
    f.env.events().all().filter_by_contract(&f.escrow_id)
}
fn ev(f: &F, topics: Vec<Val>, data: Val) -> (Address, Vec<Val>, Val) {
    (f.escrow_id.clone(), topics, data)
}

#[test]
fn reclaim_emits_reclaimd() {
    let f = setup();
    let a = authorize(&f);
    set_time(&f.env, EXPIRES + 1);
    try_reclaim_signed(&f, &f.payer, &f.payer, &a)
        .unwrap()
        .unwrap();
    assert_eq!(
        escrow_events(&f),
        vec![
            &f.env,
            ev(
                &f,
                (symbol_short!("v3"), symbol_short!("reclaimd")).into_val(&f.env),
                (a, f.payer.clone(), MAX).into_val(&f.env),
            ),
        ]
    );
}

#[test]
fn role_setters_emit_role_with_the_old_and_new_address() {
    let f = setup();
    let new = Address::generate(&f.env);
    let v3 = symbol_short!("v3");
    try_set_role_signed(&f, &f.admin, "set_settler", &new)
        .unwrap()
        .unwrap();
    assert_eq!(
        escrow_events(&f),
        vec![
            &f.env,
            ev(
                &f,
                (v3.clone(), symbol_short!("role")).into_val(&f.env),
                (symbol_short!("settler"), f.settler.clone(), new.clone()).into_val(&f.env),
            ),
        ]
    );
    try_set_role_signed(&f, &f.admin, "set_arbiter", &new)
        .unwrap()
        .unwrap();
    assert_eq!(
        escrow_events(&f),
        vec![
            &f.env,
            ev(
                &f,
                (v3, symbol_short!("role")).into_val(&f.env),
                (symbol_short!("arbiter"), f.arbiter.clone(), new).into_val(&f.env),
            ),
        ]
    );
}

#[test]
fn authorize_emits_authd_with_the_label_as_topic() {
    let f = setup();
    let a = authorize(&f);
    assert_eq!(
        escrow_events(&f),
        vec![
            &f.env,
            ev(
                &f,
                (symbol_short!("v3"), symbol_short!("authd"), f.label.clone()).into_val(&f.env),
                (a, f.payer.clone(), MAX, EXPIRES).into_val(&f.env),
            ),
        ]
    );
}

#[test]
fn settle_emits_held_per_payout_then_returned() {
    let f = setup();
    let a = authorize(&f);
    let holds = settle(&f, &a, &vec![&f.env, payout(&f.agent_a, PRICE_A)]);
    let v3 = symbol_short!("v3");
    assert_eq!(
        escrow_events(&f),
        vec![
            &f.env,
            ev(
                &f,
                (v3.clone(), symbol_short!("held"), f.agent_a.clone()).into_val(&f.env),
                (
                    holds.get(0).unwrap(),
                    a.clone(),
                    job(&f.env),
                    f.owner_a.clone(),
                    f.payer.clone(),
                    PRICE_A,
                    T0 + WINDOW
                )
                    .into_val(&f.env),
            ),
            ev(
                &f,
                (v3, symbol_short!("returned")).into_val(&f.env),
                (a, f.payer.clone(), MAX - PRICE_A).into_val(&f.env),
            ),
        ]
    );
}

#[test]
fn settle_emits_returned_even_when_nothing_is_returned() {
    let f = setup();
    let a = authorize(&f);
    let holds = settle(&f, &a, &vec![&f.env, payout(&f.agent_a, MAX)]);
    let v3 = symbol_short!("v3");
    assert_eq!(
        escrow_events(&f),
        vec![
            &f.env,
            ev(
                &f,
                (v3.clone(), symbol_short!("held"), f.agent_a.clone()).into_val(&f.env),
                (
                    holds.get(0).unwrap(),
                    a.clone(),
                    job(&f.env),
                    f.owner_a.clone(),
                    f.payer.clone(),
                    MAX,
                    T0 + WINDOW
                )
                    .into_val(&f.env),
            ),
            ev(
                &f,
                (v3, symbol_short!("returned")).into_val(&f.env),
                (a, f.payer.clone(), 0i128).into_val(&f.env),
            ),
        ]
    );
}

#[test]
fn dispute_resolve_and_release_event_shapes() {
    let f = setup();
    let (_, holds) = held(&f);
    let (h0, h1) = (holds.get(0).unwrap(), holds.get(1).unwrap());
    let v3 = symbol_short!("v3");
    dispute(&f, &h0);
    assert_eq!(
        escrow_events(&f),
        vec![
            &f.env,
            ev(
                &f,
                (v3.clone(), symbol_short!("disputed"), f.agent_a.clone()).into_val(&f.env),
                (h0.clone(), f.payer.clone(), reason(&f.env)).into_val(&f.env)
            )
        ]
    );
    resolve(&f, &h0, 5_000);
    assert_eq!(
        escrow_events(&f),
        vec![
            &f.env,
            ev(
                &f,
                (v3.clone(), symbol_short!("resolved"), f.agent_a.clone()).into_val(&f.env),
                (h0, PRICE_A / 2, PRICE_A / 2, reason(&f.env)).into_val(&f.env)
            )
        ]
    );
    set_time(&f.env, T0 + WINDOW);
    try_release(&f, &h1).unwrap().unwrap();
    assert_eq!(
        escrow_events(&f),
        vec![
            &f.env,
            ev(
                &f,
                (v3, symbol_short!("released"), f.agent_b.clone()).into_val(&f.env),
                (h1, f.owner_b.clone(), PRICE_B).into_val(&f.env)
            )
        ]
    );
}

// ── the same settle, measured on the built wasm of both contracts ─────
// `stellar contract build` first, then `cargo test --features wasm-budget`:
// `contractimport!` reads the wasm at compile time, so a clean checkout
// still compiles without the feature.
#[cfg(feature = "wasm-budget")]
mod wasm_escrow {
    soroban_sdk::contractimport!(
        file = "../../target/wasm32v1-none/release/orizon_payment_escrow_v3.wasm"
    );
}
#[cfg(feature = "wasm-budget")]
mod wasm_registry {
    soroban_sdk::contractimport!(
        file = "../../target/wasm32v1-none/release/orizon_agent_registry.wasm"
    );
}

/// Testnet's per-transaction limits on 2026-12-21 (protocol 30), read with
/// `stellar network settings`. Memory is the one a settle can reach.
#[cfg(feature = "wasm-budget")]
const NETWORK_INSTRUCTIONS: i64 = 400_000_000;
#[cfg(feature = "wasm-budget")]
const NETWORK_MEM_BYTES: i64 = 41_943_040;
/// The 1,100-agent regression guard's tighter memory bound.
#[cfg(feature = "wasm-budget")]
const GUARD_MEM_BYTES: i64 = 30 * 1024 * 1024;

/// A 1,100-agent registry, 16 payouts over 6 agents (a 6-step plan): the
/// regression guard.
#[cfg(feature = "wasm-budget")]
#[test]
fn wasm_settle_of_sixteen_with_a_1100_agent_registry() {
    wasm_settle(1_100, 6, GUARD_MEM_BYTES);
}

/// The registry's size on testnet today (1,740 ids), 6 distinct payees,
/// against the network's own memory limit.
#[cfg(feature = "wasm-budget")]
#[test]
fn wasm_settle_of_sixteen_with_a_1740_agent_registry() {
    wasm_settle(1_740, 6, NETWORK_MEM_BYTES);
}

/// Sixteen distinct payees over a small registry. (The test host keeps every
/// registered entry in memory, which inflates large-registry runs.)
#[cfg(feature = "wasm-budget")]
#[test]
fn wasm_settle_of_sixteen_distinct_payees() {
    wasm_settle(20, 16, GUARD_MEM_BYTES);
}

#[cfg(feature = "wasm-budget")]
fn wasm_settle(agents: u32, distinct: u32, mem_limit: i64) {
    let f = setup_without_snapshot();
    let registry_id = f.env.register(wasm_registry::WASM, (f.admin.clone(),));
    register_agents(&f.env, &registry_id, agents);
    let escrow_id = f.env.register(
        wasm_escrow::WASM,
        (
            f.admin.clone(),
            f.token_id.clone(),
            registry_id.clone(),
            f.settler.clone(),
            f.arbiter.clone(),
            WINDOW,
        ),
    );
    let escrow = wasm_escrow::Client::new(&f.env, &escrow_id);

    let transfer = [MockAuthInvoke {
        contract: &f.token_id,
        fn_name: "transfer",
        args: (&f.payer, &escrow_id, MAX).into_val(&f.env),
        sub_invokes: &[],
    }];
    f.env.mock_auths(&[MockAuth {
        address: &f.payer,
        invoke: &MockAuthInvoke {
            contract: &escrow_id,
            fn_name: "authorize",
            args: (&f.payer, nonce(&f.env, 1), f.label.clone(), MAX, EXPIRES).into_val(&f.env),
            sub_invokes: &transfer,
        },
    }]);
    let a = escrow.authorize(&f.payer, &nonce(&f.env, 1), &f.label, &MAX, &EXPIRES);

    let mut p: Vec<wasm_escrow::Payout> = Vec::new(&f.env);
    for q in sixteen_payouts(&f.env, distinct).iter() {
        p.push_back(wasm_escrow::Payout {
            agent_id: q.agent_id,
            amount: q.amount,
        });
    }
    f.env.mock_auths(&[MockAuth {
        address: &f.settler,
        invoke: &MockAuthInvoke {
            contract: &escrow_id,
            fn_name: "settle",
            args: (&f.settler, a.clone(), job(&f.env), p.clone()).into_val(&f.env),
            sub_invokes: &[],
        },
    }]);
    f.env.cost_estimate().budget().reset_unlimited();
    let holds = escrow.settle(&f.settler, &a, &job(&f.env), &p);
    let r = f.env.cost_estimate().resources();
    std::println!(
        "wasm settle x16 over {distinct:>2} agents, {agents:>5}-agent registry: \
         instructions={} mem_bytes={} write_entries={} write_bytes={} events={}",
        r.instructions,
        r.mem_bytes,
        r.write_entries,
        r.write_bytes,
        r.contract_events_size_bytes
    );
    assert_eq!(holds.len(), MAX_PAYOUTS);
    assert!(
        r.instructions < NETWORK_INSTRUCTIONS,
        "instructions {}",
        r.instructions
    );
    assert!(
        r.mem_bytes < mem_limit,
        "mem_bytes {} >= {mem_limit}",
        r.mem_bytes
    );
}
