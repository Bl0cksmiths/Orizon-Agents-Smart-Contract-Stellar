"""Tests for scripts/deploy_reputation_v3.sh, run against a fake stellar-cli.

Every refusal must happen before anything could be signed or sent, and the
pre-flight must never name a signing identity as its source. Once something
is sent, its link must print before any later check can stop the script
(SC #12's lesson), and a re-run must resume rather than create a second
ledger or allow an escrow twice.
"""

from __future__ import annotations

import hashlib
import json

import pytest
from fake_cli import Sandbox

SCRIPT = "deploy_reputation_v3.sh"
WASM_PATH = "target/wasm32v1-none/release/orizon_reputation_ledger_v3.wasm"
WASM = b"\0asm reputation ledger v3"
SHA = hashlib.sha256(WASM).hexdigest()
EXPERT = "https://stellar.expert/explorer/testnet"

ADMIN = "GA7AI5TAJEZA27I666DSJC4MUJYBEWUYNNZWPU7R2ONA7IZQVO6R5OQV"
SCORER = "GDB4N25UYM3YNTTAWX7LSGI2P7OR62QZQXRNQWAGF5TFVENDKCTTCDHP"
OTHER = "GBOT2LN27KKL7LEB7LQQ47HEL437HRAXUSIVD3N6OCAVURJKVO22EXL7"
XLM_ESCROW = "CDLGVMX3U3VPZOWYVPVGBIRYNRETV5W7J5WVXL2BDZSNXQAAVEHHB2NY"
USDC_ESCROW = "CBU27OISDX3ESU7QZ576BOX5L7NTES4EBA34GXDI4P7NVAD5LXQJTUUX"
LEDGER = "C" + "L" * 55
UPLOAD_TX = "1" * 64
DEPLOY_TX = "2" * 64
ALLOW_XLM_TX = "3" * 64
ALLOW_USDC_TX = "4" * 64

BOOK = {
    "network": "testnet",
    "admin": ADMIN,
    "reputation_ledger": "CDCSOBEVZUPQZV5GV4D6KYHZCLNGW2KXY74RUHSZ3EZUXF34DPW422ZT",
    "payment_escrow_v2_settler": SCORER,
    "payment_escrow_v3_settler": SCORER,
    "payment_escrow_v3_admin": ADMIN,
    "payment_escrow_v3_xlm": XLM_ESCROW,
    "payment_escrow_v3_usdc": USDC_ESCROW,
}
ADDED = {
    "reputation_ledger_v3_scorer": SCORER,
    "reputation_ledger_v3_admin": ADMIN,
    "reputation_ledger_v3_wasm_sha256": SHA,
    "reputation_ledger_v3": LEDGER,
}


def allowed_key(escrow: str) -> str:
    return f"escrow_allowed --escrow {escrow}"


def allow_key(escrow: str) -> str:
    return f"set_escrow_allowed --escrow {escrow} --allowed true"


def scenario(**overrides) -> dict:
    """A ledger whose views verify, and two escrows that turn allowed once
    their set_escrow_allowed has been sent."""
    views = {
        "version": {"out": "3"},
        "admin": {"out": f'"{ADMIN}"'},
        "scorer": {"out": f'"{SCORER}"'},
    }
    invokes = {}
    for escrow, tx in ((XLM_ESCROW, ALLOW_XLM_TX), (USDC_ESCROW, ALLOW_USDC_TX)):
        views[allowed_key(escrow)] = [{"out": "false"}, {"out": "true"}]
        views[allow_key(escrow)] = {"out": ""}
        invokes[allow_key(escrow)] = {"err": f"ℹ️ Signing transaction: {tx}", "out": ""}
    base = {
        "keys": {"admin": ADMIN, "orizon-testnet-settler": SCORER},
        "wasm": WASM.hex(),
        "wasm_path": WASM_PATH,
        "code_on_chain": False,
        "sends": False,
        "views": {LEDGER: views},
        "invokes": {LEDGER: invokes},
        "upload_tx": UPLOAD_TX,
        "deploy_tx": DEPLOY_TX,
        "deploy_id": LEDGER,
    }
    return base | overrides


@pytest.fixture
def box(tmp_path):
    return Sandbox(tmp_path, SCRIPT, dict(BOOK), scenario())


def refused(result, box: Sandbox, message: str) -> None:
    assert result.returncode == 1, result.stdout + result.stderr
    assert message in result.stderr
    assert box.sent() == []
    assert box.book() == BOOK


def sending(box: Sandbox) -> None:
    box.scenario["sends"] = True


def link(tx: str) -> str:
    return f"{EXPERT}/tx/{tx}"


# ── refusals, all before anything is sent ─────────────────────────────


@pytest.mark.parametrize(
    ("env", "message"),
    [
        ({"NETWORK": "mainnet"}, "ledger v3 deploys to testnet only"),
        ({"EXPECTED_SHA256": ""}, "EXPECTED_SHA256 is required"),
        ({"EXPECTED_SHA256": SHA.upper()}, "EXPECTED_SHA256 is required"),
        ({"EXPECTED_SHA256": SHA[:63]}, "EXPECTED_SHA256 is required"),
        ({"SOURCE": "nobody"}, "no stellar-cli identity 'nobody'"),
        ({"SCORER_ID": "nobody"}, "no stellar-cli identity 'nobody'"),
    ],
)
def test_bad_inputs_are_refused(box, env, message):
    refused(box.run(**({"EXPECTED_SHA256": SHA} | env)), box, message)


@pytest.mark.parametrize(
    ("identity", "address", "message"),
    [
        ("admin", OTHER, "is not the book's admin"),
        ("orizon-testnet-settler", OTHER, "is not the platform key, the book's payment_escrow_v3_settler (OD-D6)"),
        ("orizon-testnet-settler", ADMIN, "is not the platform key"),
        ("orizon-testnet-settler", "not-an-address", "SCORER is not an account address"),
    ],
)
def test_role_keys_other_than_the_ruled_ones_are_refused(box, identity, address, message):
    box.scenario["keys"][identity] = address
    refused(box.run(EXPECTED_SHA256=SHA), box, message)


def test_a_scorer_that_is_the_admin_is_refused(tmp_path):
    book = BOOK | {"payment_escrow_v3_settler": ADMIN}
    box = Sandbox(tmp_path, SCRIPT, book, scenario())
    box.scenario["keys"]["orizon-testnet-settler"] = ADMIN
    result = box.run(EXPECTED_SHA256=SHA)
    assert result.returncode == 1
    assert "the scorer must not be the admin" in result.stderr
    assert box.sent() == []


@pytest.mark.parametrize("key", ["payment_escrow_v3_xlm", "payment_escrow_v3_usdc"])
def test_a_missing_escrow_is_refused(tmp_path, key):
    book = {k: v for k, v in BOOK.items() if k != key}
    box = Sandbox(tmp_path, SCRIPT, book, scenario())
    result = box.run(EXPECTED_SHA256=SHA)
    assert result.returncode == 1
    assert f"no {key} id in addresses.json: deploy escrow v3 first" in result.stderr
    assert box.sent() == []


def test_a_wrong_ci_hash_is_refused_after_the_build(box):
    wrong = "f" * 64
    result = box.run(EXPECTED_SHA256=wrong)
    refused(result, box, f"local orizon_reputation_ledger_v3.wasm is {SHA}, CI's is {wrong}")
    assert ["contract", "build", "--package", "orizon-reputation-ledger-v3"] in [c["argv"] for c in box.calls()]


@pytest.mark.parametrize(
    ("key", "value"),
    [
        ("reputation_ledger_v3_scorer", OTHER),
        ("reputation_ledger_v3_admin", OTHER),
        ("reputation_ledger_v3_wasm_sha256", "e" * 64),
    ],
)
def test_a_recorded_ledger_with_other_roles_or_wasm_is_refused(tmp_path, key, value):
    book = BOOK | ADDED | {key: value}
    box = Sandbox(tmp_path, SCRIPT, book, scenario())
    result = box.run(EXPECTED_SHA256=SHA)
    assert result.returncode == 1
    assert "the recorded ledger was made with other roles or wasm (REDEPLOY=yes for a new one)" in result.stderr
    assert f"{key} is {value} in the book" in result.stderr
    assert box.sent() == []
    assert not any(c["argv"][:2] == ["contract", "build"] for c in box.calls())


# ── pre-flight: simulate, never send ──────────────────────────────────


def sources(box: Sandbox) -> set[str]:
    return {a[a.index("--source-account") + 1] for a in (c["argv"] for c in box.calls()) if "--source-account" in a}


def test_preflight_simulates_the_upload_and_builds_the_deploy(box):
    result = box.run(EXPECTED_SHA256=SHA, PREFLIGHT="yes")
    assert result.returncode == 0, result.stderr
    assert "upload simulated, fee 14.2323374 XLM" in result.stdout
    assert "deploy built: wasm " + SHA + ", constructor (admin, scorer)" in result.stdout
    assert "deploy not simulated: creating an instance needs the code on chain" in result.stdout
    assert "✓ pre-flight passed. Nothing was signed or sent." in result.stdout
    argvs = [c["argv"] for c in box.calls()]
    assert any(a[:2] == ["contract", "upload"] and "--build-only" in a for a in argvs)
    assert any(a[:2] == ["contract", "deploy"] and a[-4:] == ["--admin", ADMIN, "--scorer", SCORER] for a in argvs)
    assert box.sent() == []
    assert sources(box) == {ADMIN}
    assert box.book() == BOOK


def test_preflight_simulates_the_deploy_once_the_code_is_on_chain(box):
    box.scenario["code_on_chain"] = True
    result = box.run(EXPECTED_SHA256=SHA, PREFLIGHT="yes")
    assert result.returncode == 0, result.stderr
    assert "the wasm is already on chain: the upload will be skipped" in result.stdout
    assert "deploy simulated, fee 14.2323374 XLM" in result.stdout
    assert not any(c["argv"][:2] == ["contract", "upload"] for c in box.calls())
    assert box.sent() == []
    assert sources(box) == {ADMIN}


def test_preflight_refuses_a_deploy_built_with_another_scorer(box):
    box.scenario["built_ctor"] = [{"address": ADMIN}, {"address": OTHER}]
    refused(box.run(EXPECTED_SHA256=SHA, PREFLIGHT="yes"), box, "the deploy would pass")


def test_preflight_fails_when_the_upload_does_not_simulate(box):
    box.scenario["simulate_fails"] = True
    refused(box.run(EXPECTED_SHA256=SHA, PREFLIGHT="yes"), box, "the upload did not simulate")


def test_preflight_on_a_recorded_ledger_verifies_it_and_simulates_the_allows(tmp_path):
    book = BOOK | ADDED
    box = Sandbox(tmp_path, SCRIPT, book, scenario())
    box.scenario["views"][LEDGER][allowed_key(XLM_ESCROW)] = {"out": "true"}
    result = box.run(EXPECTED_SHA256=SHA, PREFLIGHT="yes")
    assert result.returncode == 0, result.stderr
    assert "on-chain sha256 = " + SHA in result.stdout
    assert f"{XLM_ESCROW} is already allowed" in result.stdout
    assert f"set_escrow_allowed({USDC_ESCROW}) simulated" in result.stdout
    assert box.sent() == []
    assert sources(box) == {ADMIN}
    assert box.book() == book


# ── the deploy ────────────────────────────────────────────────────────


def unrecorded(box: Sandbox) -> None:
    """Start from a repo whose deployed-wasm-hashes.txt has no ledger v3 line yet."""
    hashes = box.root / "deployed-wasm-hashes.txt"
    lines = hashes.read_text().splitlines(keepends=True)
    hashes.write_text("".join(line for line in lines if not line.rstrip().endswith("  orizon_reputation_ledger_v3.wasm")))


def test_the_deploy_uploads_creates_records_then_allows_both_escrows(box):
    sending(box)
    unrecorded(box)
    result = box.run(EXPECTED_SHA256=SHA)
    assert result.returncode == 0, result.stderr
    assert box.sent() == [
        ["contract", "upload", "--source-account", "admin", "--network", "testnet", "--wasm", WASM_PATH],
        ["contract", "deploy", "--source-account", "admin", "--network", "testnet", "--wasm-hash", SHA, "--",
         "--admin", ADMIN, "--scorer", SCORER],
        ["contract", "invoke", "--id", LEDGER, "--network", "testnet", "--source-account", "admin", "--send=yes",
         "--", "set_escrow_allowed", "--escrow", XLM_ESCROW, "--allowed", "true"],
        ["contract", "invoke", "--id", LEDGER, "--network", "testnet", "--source-account", "admin", "--send=yes",
         "--", "set_escrow_allowed", "--escrow", USDC_ESCROW, "--allowed", "true"],
    ]  # fmt: skip
    for what, tx in (("upload", UPLOAD_TX), ("create", DEPLOY_TX), (f"allow {XLM_ESCROW}", ALLOW_XLM_TX),
                     (f"allow {USDC_ESCROW}", ALLOW_USDC_TX)):  # fmt: skip
        assert f"{what} tx {link(tx)}" in result.stdout
    assert f"{SHA}  orizon_reputation_ledger_v3.wasm   → deployed-wasm-hashes.txt" in result.stdout
    assert list(box.book()) == [*BOOK, *ADDED]
    assert box.book() == BOOK | ADDED


def test_a_recorded_hash_needs_no_reminder(box):
    sending(box)
    unrecorded(box)
    hashes = box.root / "deployed-wasm-hashes.txt"
    hashes.write_text(hashes.read_text() + f"{SHA}  orizon_reputation_ledger_v3.wasm\n")
    result = box.run(EXPECTED_SHA256=SHA)
    assert result.returncode == 0, result.stderr
    assert "deployed-wasm-hashes.txt" not in result.stdout


def test_each_allow_is_simulated_before_it_is_sent(box):
    sending(box)
    assert box.run(EXPECTED_SHA256=SHA).returncode == 0
    argvs = [c["argv"] for c in box.calls()]
    for escrow in (XLM_ESCROW, USDC_ESCROW):
        call = ["set_escrow_allowed", "--escrow", escrow, "--allowed", "true"]
        simulated = next(i for i, a in enumerate(argvs) if a[-5:] == call and "--send=no" in a)
        sent = next(i for i, a in enumerate(argvs) if a[-5:] == call and "--send=yes" in a)
        assert simulated < sent
        assert argvs[simulated][argvs[simulated].index("--source-account") + 1] == ADMIN


def test_the_book_stays_valid_json_with_a_trailing_newline(box):
    sending(box)
    assert box.run(EXPECTED_SHA256=SHA).returncode == 0
    text = box.book_path.read_text()
    assert text.endswith("}\n")
    assert json.loads(text)["network"] == "testnet"


def test_code_already_on_chain_is_not_uploaded_again(box):
    sending(box)
    box.scenario["code_on_chain"] = True
    result = box.run(EXPECTED_SHA256=SHA)
    assert result.returncode == 0, result.stderr
    assert "the wasm is already on chain, upload skipped" in result.stdout
    assert [a[:2] for a in box.sent()] == [["contract", "deploy"], ["contract", "invoke"], ["contract", "invoke"]]


# ── a failure after a send still leaves its hash (SC #12) ─────────────


def test_an_upload_returning_another_hash_prints_its_tx_then_stops(box):
    sending(box)
    box.scenario["upload_hash"] = "d" * 64
    result = box.run(EXPECTED_SHA256=SHA)
    assert result.returncode == 1
    assert f"upload tx {link(UPLOAD_TX)}" in result.stdout
    assert f"the upload returned code hash {'d' * 64}, not {SHA}" in result.stderr
    assert [a[:2] for a in box.sent()] == [["contract", "upload"]]
    assert box.book() == BOOK


def test_a_deploy_that_prints_no_contract_id_prints_its_tx_and_writes_nothing(box):
    sending(box)
    box.scenario["deploy_id"] = "error: tx timed out"
    result = box.run(EXPECTED_SHA256=SHA)
    assert result.returncode == 1
    assert f"create tx {link(DEPLOY_TX)}" in result.stdout
    assert "deploy did not return a contract id: 'error: tx timed out'" in result.stderr
    assert box.book() == BOOK


@pytest.mark.parametrize(
    ("view", "out", "message"),
    [
        ("version", "2", f"version() is '2', expected '3' on {LEDGER}"),
        ("admin", f'"{OTHER}"', f"admin() is '{OTHER}', expected '{ADMIN}'"),
        ("scorer", f'"{ADMIN}"', f"scorer() is '{ADMIN}', expected '{SCORER}'"),
    ],
)
def test_a_ledger_that_fails_verification_prints_its_id_and_is_not_recorded(box, view, out, message):
    sending(box)
    box.scenario["views"][LEDGER][view] = {"out": out}
    result = box.run(EXPECTED_SHA256=SHA)
    assert result.returncode == 1
    assert f"create tx {link(DEPLOY_TX)}" in result.stdout
    assert f"reputation_ledger_v3 = {LEDGER}" in result.stdout
    assert message in result.stderr
    assert box.book() == BOOK
    assert not any("set_escrow_allowed" in a for a in box.sent())


def test_a_ledger_running_other_code_is_not_recorded(box):
    sending(box)
    box.scenario["deployed_wasm"] = b"other".hex()
    result = box.run(EXPECTED_SHA256=SHA)
    assert result.returncode == 1
    assert f"on-chain wasm of {LEDGER} is {hashlib.sha256(b'other').hexdigest()}, not {SHA}" in result.stderr
    assert box.book() == BOOK


def test_an_allow_that_does_not_take_prints_its_tx_and_keeps_the_ledger(box):
    sending(box)
    box.scenario["views"][LEDGER][allowed_key(XLM_ESCROW)] = {"out": "false"}
    result = box.run(EXPECTED_SHA256=SHA)
    assert result.returncode == 1
    assert f"allow {XLM_ESCROW} tx {link(ALLOW_XLM_TX)}" in result.stdout
    assert f"escrow_allowed({XLM_ESCROW}) is not true after its transaction" in result.stderr
    # The ledger was recorded before the allow-list, so a re-run resumes.
    assert box.book() == BOOK | ADDED
    assert not any(USDC_ESCROW in a for a in box.sent())


def test_an_allow_that_fails_prints_what_it_sent(box):
    sending(box)
    box.scenario["invokes"][LEDGER][allow_key(XLM_ESCROW)] = {
        "err": f"ℹ️ Signing transaction: {ALLOW_XLM_TX}\n❌ error: transaction submission failed",
        "code": 1,
    }
    result = box.run(EXPECTED_SHA256=SHA)
    assert result.returncode == 1
    assert f"allow {XLM_ESCROW} tx {link(ALLOW_XLM_TX)}" in result.stdout
    assert f"set_escrow_allowed({XLM_ESCROW}) failed" in result.stderr
    assert box.book() == BOOK | ADDED


def test_an_allow_that_does_not_simulate_sends_nothing_for_it(box):
    sending(box)
    box.scenario["views"][LEDGER][allow_key(XLM_ESCROW)] = {"err": "❌ error: HostError: Error(Contract, #20)", "code": 1}
    result = box.run(EXPECTED_SHA256=SHA)
    assert result.returncode == 1
    assert f"set_escrow_allowed({XLM_ESCROW}) did not simulate, nothing was sent for it" in result.stderr
    assert not any("set_escrow_allowed" in a for a in box.sent())
    assert box.book() == BOOK | ADDED


def test_a_send_with_no_logged_hash_points_at_the_account_and_exits_3(box):
    sending(box)
    box.scenario["invokes"][LEDGER][allow_key(USDC_ESCROW)] = {"out": ""}
    result = box.run(EXPECTED_SHA256=SHA)
    assert result.returncode == 3
    assert f"allow {USDC_ESCROW} tx not in the CLI log, see {EXPERT}/account/{ADMIN}" in result.stdout
    assert "the CLI logged no hash" in result.stderr
    assert box.book() == BOOK | ADDED


# ── a re-run resumes ──────────────────────────────────────────────────


def test_a_rerun_verifies_the_recorded_ledger_and_allows_only_what_is_left(tmp_path):
    book = BOOK | ADDED
    box = Sandbox(tmp_path, SCRIPT, book, scenario(sends=True))
    box.scenario["views"][LEDGER][allowed_key(XLM_ESCROW)] = {"out": "true"}
    result = box.run(EXPECTED_SHA256=SHA)
    assert result.returncode == 0, result.stderr
    assert "resuming" in result.stdout
    assert f"{XLM_ESCROW} is already allowed, skipped" in result.stdout
    assert box.sent() == [
        ["contract", "invoke", "--id", LEDGER, "--network", "testnet", "--source-account", "admin", "--send=yes",
         "--", "set_escrow_allowed", "--escrow", USDC_ESCROW, "--allowed", "true"],
    ]  # fmt: skip
    assert box.book() == book


def test_a_rerun_with_everything_done_sends_nothing(tmp_path):
    book = BOOK | ADDED
    box = Sandbox(tmp_path, SCRIPT, book, scenario(sends=True))
    for escrow in (XLM_ESCROW, USDC_ESCROW):
        box.scenario["views"][LEDGER][allowed_key(escrow)] = {"out": "true"}
    result = box.run(EXPECTED_SHA256=SHA)
    assert result.returncode == 0, result.stderr
    assert box.sent() == []
    assert box.book() == book


def test_a_rerun_refuses_a_recorded_ledger_that_does_not_verify(tmp_path):
    book = BOOK | ADDED
    box = Sandbox(tmp_path, SCRIPT, book, scenario(sends=True))
    box.scenario["views"][LEDGER]["scorer"] = {"out": f'"{OTHER}"'}
    result = box.run(EXPECTED_SHA256=SHA)
    assert result.returncode == 1
    assert f"scorer() is '{OTHER}', expected '{SCORER}'" in result.stderr
    assert box.sent() == []


def test_redeploy_creates_a_new_ledger_beside_the_recorded_one(tmp_path):
    old = "C" + "O" * 55
    book = BOOK | ADDED | {"reputation_ledger_v3": old}
    box = Sandbox(tmp_path, SCRIPT, book, scenario(sends=True, code_on_chain=True))
    result = box.run(EXPECTED_SHA256=SHA, REDEPLOY="yes")
    assert result.returncode == 0, result.stderr
    assert [a[:2] for a in box.sent()] == [["contract", "deploy"], ["contract", "invoke"], ["contract", "invoke"]]
    assert box.book()["reputation_ledger_v3"] == LEDGER
