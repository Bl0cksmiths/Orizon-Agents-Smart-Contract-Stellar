"""Tests for scripts/deploy_escrow_v3.sh, run against a fake stellar-cli.

Every refusal must happen before anything could be signed or sent: each one
asserts the fake logged no upload, deploy or invoke that sends. The
pre-flight must also never name a signing identity as its source.
"""

from __future__ import annotations

import hashlib
import json

import pytest
from fake_cli import Sandbox

SCRIPT = "deploy_escrow_v3.sh"
WASM = b"\0asm escrow v3"
SHA = hashlib.sha256(WASM).hexdigest()

ADMIN = "GA7AI5TAJEZA27I666DSJC4MUJYBEWUYNNZWPU7R2ONA7IZQVO6R5OQV"
SETTLER = "GDB4N25UYM3YNTTAWX7LSGI2P7OR62QZQXRNQWAGF5TFVENDKCTTCDHP"
ARBITER = "GBBON62B6ZGBV5WFA3GGCNL3CNVJNWASQD5YSUWWUAGUBC7LBX5UVOUG"
OTHER = "GBOT2LN27KKL7LEB7LQQ47HEL437HRAXUSIVD3N6OCAVURJKVO22EXL7"
NATIVE_SAC = "CDLZFC3SYJYDZT7K67VZ75HPJVIEUVNIXF47ZG2FB2RMQQVU2HHGCYSC"
USDC_ASSET = "USDC:GBBD47IF6LWK7P7MDEVSCWR7DPUWV3NY3DTQEVFL4NAT4AQH3ZLLFLA5"
USDC_SAC = "CBIELTK6YBZJU5UP2WWQEUCYKLPU6AUNZ2BQ4WWFEIE3USCIHMXQDAMA"
REGISTRY = "CAPHXWU53UZUZJGV7IAE57NNMH3YYB5MTWO6YA53KKMXSFVLOITBJ3GQ"
NEW_ID = "C" + "B" * 55
UPLOAD_TX = "1" * 64
DEPLOY_TX = "2" * 64

BOOK = {
    "network": "testnet",
    "admin": ADMIN,
    "asset": "native",
    "asset_sac": NATIVE_SAC,
    "agent_registry": REGISTRY,
    "reputation_ledger": "CDCSOBEVZUPQZV5GV4D6KYHZCLNGW2KXY74RUHSZ3EZUXF34DPW422ZT",
    "payment_escrow": "CBJPTMAPMGODGZCZ2IMEQSRUX3WGUXNMKDTNN2KMJ3NFGYZ5OJ5525PI",
    "attestation_registry": "CBYUZKOET43UXTBXZUJIBBJW5ODGD2J2AZVVXCR3QONGOCAHOXQQHEGK",
    "payment_escrow_v2": "CCNO5TENCK3EK532I3OZLZ63323FEEULPAKJ74CUP3JZK3XQINRQ5VC4",
    "payment_escrow_v2_settler": SETTLER,
    "payment_escrow_v2_admin": ADMIN,
}

SHARED = {
    "payment_escrow_v3_settler": SETTLER,
    "payment_escrow_v3_arbiter": ARBITER,
    "payment_escrow_v3_admin": ADMIN,
    "payment_escrow_v3_window_secs": "86400",
    "payment_escrow_v3_wasm_sha256": SHA,
}


def views_of(token: str) -> dict:
    return {
        "version": {"out": "3"},
        "window_secs": {"out": "86400"},
        "admin": {"out": f'"{ADMIN}"'},
        "settler": {"out": f'"{SETTLER}"'},
        "arbiter": {"out": f'"{ARBITER}"'},
        "token": {"out": f'"{token}"'},
    }


def scenario(**overrides) -> dict:
    base = {
        "keys": {"admin": ADMIN, "orizon-testnet-settler": SETTLER, "orizon-arbiter": ARBITER},
        "sac": {"native": NATIVE_SAC, USDC_ASSET: USDC_SAC},
        "wasm": WASM.hex(),
        "code_on_chain": False,
        "sends": False,
        "views": {USDC_SAC: {"name": {"out": f'"{USDC_ASSET}"'}}, NEW_ID: views_of(NATIVE_SAC)},
        "upload_tx": UPLOAD_TX,
        "deploy_tx": DEPLOY_TX,
        "deploy_id": NEW_ID,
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


# ── refusals, all before anything is sent ─────────────────────────────


@pytest.mark.parametrize(
    ("env", "message"),
    [
        ({"NETWORK": "mainnet"}, "escrow v3 deploys to testnet only"),
        ({}, "ASSET must be xlm or usdc"),
        ({"ASSET": "eth"}, "ASSET must be xlm or usdc"),
        ({"ASSET": "xlm", "EXPECTED_SHA256": ""}, "EXPECTED_SHA256 is required"),
        ({"ASSET": "xlm", "EXPECTED_SHA256": SHA.upper()}, "EXPECTED_SHA256 is required"),
        ({"ASSET": "xlm", "EXPECTED_SHA256": SHA[:63]}, "EXPECTED_SHA256 is required"),
        ({"ASSET": "xlm", "WINDOW_SECS": "0"}, "WINDOW_SECS must be 1 to 2592000"),
        ({"ASSET": "xlm", "WINDOW_SECS": "2592001"}, "WINDOW_SECS must be 1 to 2592000"),
        ({"ASSET": "xlm", "WINDOW_SECS": "1d"}, "WINDOW_SECS must be 1 to 2592000"),
        ({"ASSET": "xlm", "SOURCE": "nobody"}, "no stellar-cli identity 'nobody'"),
    ],
)
def test_bad_inputs_are_refused(box, env, message):
    refused(box.run(**({"EXPECTED_SHA256": SHA} | env)), box, message)


def test_a_wrong_ci_hash_is_refused_after_the_build(box):
    wrong = "f" * 64
    result = box.run(ASSET="xlm", EXPECTED_SHA256=wrong)
    refused(result, box, f"local orizon_payment_escrow_v3.wasm is {SHA}, CI's is {wrong}")
    assert ["contract", "build", "--package", "orizon-payment-escrow-v3"] in [c["argv"] for c in box.calls()]


def test_a_native_sac_that_is_not_the_books_is_refused(box):
    box.scenario["sac"]["native"] = USDC_SAC
    refused(box.run(ASSET="xlm", EXPECTED_SHA256=SHA), box, "is not the book's asset_sac")


def test_a_tampered_usdc_sac_is_refused(box):
    box.scenario["sac"][USDC_ASSET] = NATIVE_SAC
    refused(box.run(ASSET="usdc", EXPECTED_SHA256=SHA), box, f"derived USDC SAC {NATIVE_SAC} is not {USDC_SAC}")


def test_a_usdc_sac_with_another_name_is_refused(box):
    box.scenario["views"][USDC_SAC]["name"] = {"out": '"native"'}
    refused(box.run(ASSET="usdc", EXPECTED_SHA256=SHA), box, f"name() is 'native', expected {USDC_ASSET}")


@pytest.mark.parametrize(
    ("identity", "address", "message"),
    [
        ("admin", OTHER, "is not the book's admin"),
        ("orizon-testnet-settler", OTHER, "is not the live platform key"),
        ("orizon-arbiter", OTHER, f"is not {ARBITER} (OD-A4)"),
        ("orizon-arbiter", "not-an-address", "ARBITER is not an account address"),
    ],
)
def test_role_keys_other_than_the_ruled_ones_are_refused(box, identity, address, message):
    box.scenario["keys"][identity] = address
    refused(box.run(ASSET="xlm", EXPECTED_SHA256=SHA), box, message)


def test_an_instance_already_in_the_book_needs_redeploy(tmp_path):
    book = BOOK | SHARED | {"payment_escrow_v3_xlm": NEW_ID}
    box = Sandbox(tmp_path, SCRIPT, book, scenario())
    result = box.run(ASSET="xlm", EXPECTED_SHA256=SHA)
    assert result.returncode == 1
    assert f"payment_escrow_v3_xlm is already in addresses.json ({NEW_ID}); REDEPLOY=yes" in result.stderr
    assert box.sent() == []


@pytest.mark.parametrize(
    ("key", "value"),
    [
        ("payment_escrow_v3_settler", OTHER),
        ("payment_escrow_v3_arbiter", OTHER),
        ("payment_escrow_v3_window_secs", "3600"),
        ("payment_escrow_v3_wasm_sha256", "e" * 64),
        ("usdc_sac", NATIVE_SAC),
    ],
)
def test_the_second_instance_must_share_the_firsts_keys(tmp_path, key, value):
    book = BOOK | SHARED | {"payment_escrow_v3_xlm": NEW_ID, key: value}
    box = Sandbox(tmp_path, SCRIPT, book, scenario())
    result = box.run(ASSET="usdc", EXPECTED_SHA256=SHA)
    assert result.returncode == 1
    assert "both instances must share their roles, window, wasm and asset" in result.stderr
    assert f"{key} is {value} in the book" in result.stderr
    assert box.sent() == []
    assert not any(c["argv"][:2] == ["contract", "build"] for c in box.calls())


# ── pre-flight: simulate, never send ──────────────────────────────────


def sources(box: Sandbox) -> set[str]:
    return {a[a.index("--source-account") + 1] for a in (c["argv"] for c in box.calls()) if "--source-account" in a}


def test_preflight_simulates_the_upload_and_builds_the_deploy(box):
    result = box.run(ASSET="xlm", EXPECTED_SHA256=SHA, PREFLIGHT="yes")
    assert result.returncode == 0, result.stderr
    assert "upload simulated, fee 14.2323374 XLM" in result.stdout
    assert "deploy not simulated: creating an instance needs the code on chain" in result.stdout
    assert "✓ pre-flight passed. Nothing was signed or sent." in result.stdout
    argvs = [c["argv"] for c in box.calls()]
    assert any(a[:2] == ["contract", "upload"] and "--build-only" in a for a in argvs)
    assert any(a[:2] == ["contract", "deploy"] and "--build-only" in a for a in argvs)
    assert box.sent() == []
    assert sources(box) == {ADMIN}
    assert box.book() == BOOK


def test_preflight_simulates_the_deploy_once_the_code_is_on_chain(box):
    box.scenario["code_on_chain"] = True
    result = box.run(ASSET="usdc", EXPECTED_SHA256=SHA, PREFLIGHT="yes")
    assert result.returncode == 0, result.stderr
    assert "the wasm is already on chain: the upload will be skipped" in result.stdout
    assert "deploy simulated, fee 14.2323374 XLM" in result.stdout
    assert not any(c["argv"][:2] == ["contract", "upload"] for c in box.calls())
    assert box.sent() == []
    assert sources(box) == {ADMIN}


def test_preflight_refuses_a_deploy_built_with_other_constructor_args(box):
    box.scenario["built_ctor"] = [{"address": a} for a in (ADMIN, NATIVE_SAC, REGISTRY, SETTLER, OTHER)] + [
        {"u64": "86400"}
    ]
    refused(box.run(ASSET="xlm", EXPECTED_SHA256=SHA, PREFLIGHT="yes"), box, "the deploy would pass")


def test_preflight_fails_when_the_upload_does_not_simulate(box):
    box.scenario["simulate_fails"] = True
    refused(box.run(ASSET="xlm", EXPECTED_SHA256=SHA, PREFLIGHT="yes"), box, "the upload did not simulate")


# ── the deploy ────────────────────────────────────────────────────────


def sending(box: Sandbox) -> None:
    box.scenario["sends"] = True


def unrecorded(box: Sandbox) -> None:
    """Start from a repo whose deployed-wasm-hashes.txt has no escrow v3 line yet."""
    hashes = box.root / "deployed-wasm-hashes.txt"
    lines = hashes.read_text().splitlines(keepends=True)
    hashes.write_text("".join(line for line in lines if not line.rstrip().endswith("  orizon_payment_escrow_v3.wasm")))


def test_the_xlm_deploy_uploads_once_creates_verifies_and_adds_keys(box):
    sending(box)
    unrecorded(box)
    result = box.run(ASSET="xlm", EXPECTED_SHA256=SHA)
    assert result.returncode == 0, result.stderr
    assert box.sent() == [
        ["contract", "upload", "--source-account", "admin", "--network", "testnet",
         "--wasm", "target/wasm32v1-none/release/orizon_payment_escrow_v3.wasm"],
        ["contract", "deploy", "--source-account", "admin", "--network", "testnet", "--wasm-hash", SHA, "--",
         "--admin", ADMIN, "--token", NATIVE_SAC, "--registry", REGISTRY, "--settler", SETTLER,
         "--arbiter", ARBITER, "--window_secs", "86400"],
    ]  # fmt: skip
    assert f"tx https://stellar.expert/explorer/testnet/tx/{UPLOAD_TX}" in result.stdout
    assert f"tx https://stellar.expert/explorer/testnet/tx/{DEPLOY_TX}" in result.stdout
    assert f"{SHA}  orizon_payment_escrow_v3.wasm   → deployed-wasm-hashes.txt" in result.stdout
    book = box.book()
    assert list(book) == [*BOOK, *SHARED, "payment_escrow_v3_xlm"]
    assert book == BOOK | SHARED | {"payment_escrow_v3_xlm": NEW_ID}


def test_a_recorded_hash_needs_no_reminder(box):
    sending(box)
    unrecorded(box)
    hashes = box.root / "deployed-wasm-hashes.txt"
    hashes.write_text(hashes.read_text() + f"{SHA}  orizon_payment_escrow_v3.wasm\n")
    result = box.run(ASSET="xlm", EXPECTED_SHA256=SHA)
    assert result.returncode == 0, result.stderr
    assert "deployed-wasm-hashes.txt" not in result.stdout


def test_the_usdc_deploy_reuses_the_code_and_adds_the_usdc_keys(tmp_path):
    xlm_id = "C" + "D" * 55
    book = BOOK | SHARED | {"payment_escrow_v3_xlm": xlm_id}
    box = Sandbox(tmp_path, SCRIPT, book, scenario(code_on_chain=True, sends=True))
    box.scenario["views"][NEW_ID] = views_of(USDC_SAC)
    result = box.run(ASSET="usdc", EXPECTED_SHA256=SHA)
    assert result.returncode == 0, result.stderr
    assert "the wasm is already on chain, upload skipped" in result.stdout
    assert [a[:2] for a in box.sent()] == [["contract", "deploy"]]
    assert box.book() == book | {"usdc_asset": USDC_ASSET, "usdc_sac": USDC_SAC, "payment_escrow_v3_usdc": NEW_ID}


def test_an_upload_returning_another_hash_stops_before_the_deploy(box):
    sending(box)
    box.scenario["upload_hash"] = "d" * 64
    result = box.run(ASSET="xlm", EXPECTED_SHA256=SHA)
    assert result.returncode == 1
    assert f"the upload returned code hash {'d' * 64}, not {SHA}" in result.stderr
    assert [a[:2] for a in box.sent()] == [["contract", "upload"]]
    assert box.book() == BOOK


@pytest.mark.parametrize(
    ("view", "out", "message"),
    [
        ("version", "2", "version() is '2', expected '3'"),
        ("window_secs", "3600", "window_secs() is '3600', expected '86400'"),
        ("arbiter", f'"{SETTLER}"', f"arbiter() is '{SETTLER}', expected '{ARBITER}'"),
        ("token", f'"{USDC_SAC}"', f"token() is '{USDC_SAC}', expected '{NATIVE_SAC}'"),
    ],
)
def test_an_instance_that_fails_verification_is_not_recorded(box, view, out, message):
    sending(box)
    box.scenario["views"][NEW_ID][view] = {"out": out}
    result = box.run(ASSET="xlm", EXPECTED_SHA256=SHA)
    assert result.returncode == 1
    assert message in result.stderr
    assert box.book() == BOOK


def test_an_instance_running_other_code_is_not_recorded(box):
    sending(box)
    box.scenario["deployed_wasm"] = b"other".hex()
    result = box.run(ASSET="xlm", EXPECTED_SHA256=SHA)
    assert result.returncode == 1
    assert f"on-chain wasm is {hashlib.sha256(b'other').hexdigest()}, not {SHA}" in result.stderr
    assert box.book() == BOOK


def test_a_deploy_that_prints_no_contract_id_writes_nothing(box):
    sending(box)
    box.scenario["deploy_id"] = "error: tx timed out"
    result = box.run(ASSET="xlm", EXPECTED_SHA256=SHA)
    assert result.returncode == 1
    assert "deploy did not return a contract id: 'error: tx timed out'" in result.stderr
    assert box.book() == BOOK


def test_the_book_stays_valid_json_with_a_trailing_newline(box):
    sending(box)
    assert box.run(ASSET="xlm", EXPECTED_SHA256=SHA).returncode == 0
    text = box.book_path.read_text()
    assert text.endswith("}\n")
    assert json.loads(text)["network"] == "testnet"
