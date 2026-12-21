#![cfg(test)]
//! PaymentEscrow v3 tests.
//!
//! No test here uses `mock_all_auths*`, as in the v2 suite: every call,
//! set-up included, runs in enforcing mode with its exact authorization tree
//! in `env.mock_auths`, against a real Stellar Asset Contract and the real
//! AgentRegistry, and the money paths assert the recorded tree with
//! `env.auths()`.

extern crate std;

use crate::{hold_id, Error, PaymentEscrowV3, PaymentEscrowV3Client, MAX_WINDOW_SECS};
use orizon_agent_registry::{AgentRegistry, AgentRegistryClient};
use soroban_sdk::{
    symbol_short,
    testutils::{
        Address as _, AuthorizedFunction, AuthorizedInvocation, ContractEvents, Events as _,
        IssuerFlags, Ledger as _, LedgerInfo, MockAuth, MockAuthInvoke,
    },
    token, vec, Address, BytesN, ConversionError, Env, IntoVal, InvokeError, String, Symbol, Val,
    Vec,
};

const T0: u64 = 1_000;
const EXPIRES: u64 = 2_000;
const WINDOW: u64 = 86_400;
const FUND: i128 = 100_000_000;
const MAX: i128 = 5_000_000;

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
    let env = Env::default();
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

fn nonce(env: &Env, n: u8) -> BytesN<16> {
    BytesN::from_array(env, &[n; 16])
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
