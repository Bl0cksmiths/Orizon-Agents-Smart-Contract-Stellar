"""Tests for scripts/smoke_escrow_v3.sh, run against a fake stellar-cli and curl.

The fake returns 64-hex values (auth ids, hold ids) on stdout, the way the
real CLI does, so these tests also prove the transaction hash is read from
the CLI's signing log and never mistaken for a return value.
"""

from __future__ import annotations

import json

import pytest
from fake_cli import Sandbox

SCRIPT = "smoke_escrow_v3.sh"

OWNER = "GCGG6VPIV5DH45EG7ZCJMGF3UHCNYOXP4KSDRVDA7PGJYXQOVXPILUFK"
PAYER = "GBFRZU5L333ZFGBVK72ZADK7N533PGBKNNOPR2HG4LYHZ4JPKRVAYZPP"
SETTLER = "GDB4N25UYM3YNTTAWX7LSGI2P7OR62QZQXRNQWAGF5TFVENDKCTTCDHP"
SINK = "GBOT2LN27KKL7LEB7LQQ47HEL437HRAXUSIVD3N6OCAVURJKVO22EXL7"
REGISTRY = "CAPHXWU53UZUZJGV7IAE57NNMH3YYB5MTWO6YA53KKMXSFVLOITBJ3GQ"
USDC_SAC = "CBIELTK6YBZJU5UP2WWQEUCYKLPU6AUNZ2BQ4WWFEIE3USCIHMXQDAMA"
ESCROW_XLM = "C" + "D" * 55
ESCROW_USDC = "C" + "E" * 55
AUTH_ID = "a" * 64
HOLD_ID = "b" * 64
TX = "c" * 64
EXPERT = "https://stellar.expert/explorer/testnet"
PAST, FUTURE = 1_000, 4_102_444_800  # 1970, 2100

BOOK = {
    "network": "testnet",
    "agent_registry": REGISTRY,
    "payment_escrow_v3_xlm": ESCROW_XLM,
    "payment_escrow_v3_usdc": ESCROW_USDC,
    "payment_escrow_v3_settler": SETTLER,
}

NOT_FOUND = {"err": "❌ error: transaction simulation failed: HostError: Error(Contract, #2)", "code": 1}


def signed(out) -> dict:
    return {"out": json.dumps(out), "err": f"ℹ️ Signing transaction: {TX}\n✅ Transaction submitted successfully!"}


def hold(state: int = 0, release_after: int = PAST) -> dict:
    return {
        "auth_id": AUTH_ID, "job_id": "0" * 32, "index": 0, "agent_id": "s2_v3_smoke", "owner": OWNER,
        "payer": PAYER, "amount": "8000000", "release_after": release_after, "settled_at": release_after - 86400,
        "state": state, "refunded": "0",
    }  # fmt: skip


def scenario() -> dict:
    escrow_views = {
        "token": {"out": f'"{USDC_SAC}"'},
        "settler": {"out": f'"{SETTLER}"'},
        "auth_id_of": {"out": f'"{AUTH_ID}"'},
        "authorization": {"out": json.dumps({"max_amount": "10000000", "settled": False, "revoked": False})},
        "hold": {"out": json.dumps(hold())},
        "receipt": {"out": json.dumps({"hold_id": HOLD_ID, "state": 0})},
    }
    return {
        "keys": {
            "orizon-v3-agent-owner": OWNER,
            "orizon-usdc-payer": PAYER,
            "orizon-testnet-settler": SETTLER,
            "orizon-load-sink": SINK,
        },
        "sends": False,
        "views": {
            ESCROW_USDC: escrow_views,
            USDC_SAC: {"balance": {"out": '"200000000"'}},
            REGISTRY: {"owner_of": {"out": f'"{OWNER}"'}},
        },
        "invokes": {
            ESCROW_USDC: {"authorize": signed(AUTH_ID), "settle": signed([HOLD_ID]), "release": signed("8000000")},
            REGISTRY: {"register": signed(None)},
        },
        "horizon": {f"/transactions/{TX}": {"ledger": 123456, "created_at": "2027-01-15T09:00:00Z"}},
    }


@pytest.fixture
def box(tmp_path):
    return Sandbox(tmp_path, SCRIPT, dict(BOOK), scenario())


def line(result) -> dict:
    (only,) = result.stdout.splitlines()
    return json.loads(only)


def refused(result, box: Sandbox, message: str) -> None:
    assert result.returncode == 1, result.stdout + result.stderr
    assert message in result.stderr
    assert result.stdout == ""
    assert box.sent() == []


def allow_sends(box: Sandbox) -> None:
    box.scenario["sends"] = True


def sent_call(box: Sandbox) -> list[str]:
    (call,) = box.sent()
    return call


TX_FIELDS = {"tx_hash": TX, "expert_url": f"{EXPERT}/tx/{TX}", "ledger": 123456, "created_at": "2027-01-15T09:00:00Z"}


# ── arguments ─────────────────────────────────────────────────────────


@pytest.mark.parametrize(
    ("args", "message"),
    [
        ((), "usage:"),
        (("charge", "usdc"), "usage:"),
        (("register-agent", "extra"), "usage:"),
        (("authorize",), "usage:"),
        (("settle", "usdc"), "usage:"),
        (("release", "usdc", HOLD_ID, "extra"), "usage:"),
        (("authorize", "eth"), "ASSET must be xlm or usdc, got 'eth'"),
        (("settle", "usdc", "A" * 64), "AUTH_ID must be 64 lowercase hex"),
        (("release", "usdc", "b" * 63), "HOLD_ID must be 64 lowercase hex"),
        (("show", "usdc", "zz"), "HOLD_ID must be 64 lowercase hex"),
    ],
)
def test_bad_arguments_are_refused(box, args, message):
    refused(box.run(*args), box, message)


def test_an_instance_not_in_the_book_is_refused(tmp_path):
    box = Sandbox(tmp_path, SCRIPT, {k: v for k, v in BOOK.items() if k != "payment_escrow_v3_xlm"}, scenario())
    refused(box.run("authorize", "xlm"), box, "payment_escrow_v3_xlm is not in addresses.json: deploy it first")


# ── register-agent ────────────────────────────────────────────────────


def test_register_agent_registers_the_smoke_agent_once(box):
    box.scenario["views"][REGISTRY]["owner_of"] = NOT_FOUND
    allow_sends(box)
    result = box.run("register-agent")
    assert result.returncode == 0, result.stderr
    assert sent_call(box) == [
        "contract", "invoke", "--id", REGISTRY, "--network", "testnet", "--source-account", "orizon-v3-agent-owner",
        "--send=yes", "--", "register", "--owner", OWNER, "--id", "s2_v3_smoke", "--name", "Orizon escrow v3 smoke",
        "--skills", '["escrow_smoke"]', "--price", "8000000",
    ]  # fmt: skip
    assert line(result) == {
        "step": "register-agent", "agent_id": "s2_v3_smoke", "registry": REGISTRY, "owner": OWNER,
        "name": "Orizon escrow v3 smoke", "skills": ["escrow_smoke"], "price": "8000000",
        "source": "orizon-v3-agent-owner", **TX_FIELDS, "return": None,
    }  # fmt: skip


def test_register_agent_is_a_no_op_when_the_owner_already_holds_it(box):
    allow_sends(box)
    result = box.run("register-agent")
    assert result.returncode == 0, result.stderr
    assert line(result)["skipped"] == "already registered to orizon-v3-agent-owner"
    assert box.sent() == []


def test_register_agent_refuses_an_id_someone_else_registered(box):
    box.scenario["views"][REGISTRY]["owner_of"] = {"out": f'"{SINK}"'}
    refused(box.run("register-agent"), box, f"s2_v3_smoke is registered to {SINK}, not orizon-v3-agent-owner")


def test_register_agent_stops_when_the_registry_cannot_be_read(box):
    box.scenario["views"][REGISTRY]["owner_of"] = {"err": "❌ error: network unreachable", "code": 1}
    refused(box.run("register-agent"), box, "could not read owner_of(s2_v3_smoke)")


# ── authorize ─────────────────────────────────────────────────────────


def test_authorize_dry_run_simulates_as_a_public_key_and_sends_nothing(box):
    box.scenario["views"][ESCROW_USDC]["authorize"] = {"out": f'"{AUTH_ID}"'}
    result = box.run("authorize", "usdc", DRY_RUN="yes")
    assert result.returncode == 0, result.stderr
    out = line(result)
    assert out["dry_run"] is True
    assert out["auth_id"] == AUTH_ID
    assert "tx_hash" not in out
    assert box.sent() == []
    sources = {a[a.index("--source-account") + 1] for a in (c["argv"] for c in box.calls()) if "--source-account" in a}
    assert sources == {PAYER}


def test_authorize_takes_the_hash_from_the_signing_log_not_the_return(box):
    box.scenario["invokes"][ESCROW_USDC]["authorize"] = signed(AUTH_ID)
    allow_sends(box)
    result = box.run("authorize", "usdc")
    assert result.returncode == 0, result.stderr
    out = line(result)
    call = sent_call(box)
    nonce = call[call.index("--client_nonce") + 1]
    assert call[:9] == ["contract", "invoke", "--id", ESCROW_USDC, "--network", "testnet", "--source-account",
                        "orizon-usdc-payer", "--send=yes"]  # fmt: skip
    assert call[call.index("--max_amount") + 1] == "10000000"
    assert call[call.index("--label") + 1] == "s2smoke"
    assert len(nonce) == 32 and int(nonce, 16) >= 0
    assert out | TX_FIELDS == out
    assert out["return"] == AUTH_ID != out["tx_hash"]
    assert (out["step"], out["auth_id"], out["client_nonce"], out["max_amount"]) == ("authorize", AUTH_ID, nonce, "10000000")


def test_authorize_refuses_a_payer_without_the_amount(box):
    box.scenario["views"][USDC_SAC]["balance"] = {"out": '"9999999"'}
    refused(box.run("authorize", "usdc"), box, "orizon-usdc-payer holds 9999999")


def test_authorize_fails_when_the_return_is_not_the_predicted_auth_id_but_still_prints_its_line(box):
    box.scenario["invokes"][ESCROW_USDC]["authorize"] = signed("f" * 64)
    allow_sends(box)
    error = f'authorize returned "{"f" * 64}", auth_id_of() said {AUTH_ID}'
    out = sent_but(box.run("authorize", "usdc"), box, error)
    assert out | TX_FIELDS == out
    assert out["return"] == "f" * 64
    # The prediction was wrong, so the line does not state it as the id.
    assert "auth_id" not in out


# ── settle ────────────────────────────────────────────────────────────


def test_settle_holds_the_payout_and_reports_when_it_can_be_released(box):
    box.scenario["views"][ESCROW_USDC]["hold"] = {"out": json.dumps(hold(release_after=FUTURE))}
    allow_sends(box)
    result = box.run("settle", "usdc", AUTH_ID)
    assert result.returncode == 0, result.stderr
    call = sent_call(box)
    assert call[call.index("--source-account") + 1] == "orizon-testnet-settler"
    assert call[call.index("--caller") + 1] == SETTLER
    assert json.loads(call[call.index("--payouts") + 1]) == [{"agent_id": "s2_v3_smoke", "amount": "8000000"}]
    out = line(result)
    assert out | TX_FIELDS == out
    assert (out["hold_id"], out["held"], out["returned"]) == (HOLD_ID, "8000000", "2000000")
    assert (out["release_after"], out["release_after_utc"]) == (FUTURE, "2100-01-01T00:00:00Z")
    assert out["return"] == [HOLD_ID]


def test_settle_refuses_a_settler_identity_that_is_not_the_books(box):
    box.scenario["keys"]["orizon-testnet-settler"] = SINK
    refused(box.run("settle", "usdc", AUTH_ID), box, "not the book's payment_escrow_v3_settler")


def test_settle_refuses_when_the_escrow_names_another_settler(box):
    box.scenario["views"][ESCROW_USDC]["settler"] = {"out": f'"{SINK}"'}
    refused(box.run("settle", "usdc", AUTH_ID), box, f"settler() is {SINK}")


@pytest.mark.parametrize(
    ("auth", "message"),
    [
        ({"max_amount": "10000000", "settled": True, "revoked": False}, "already settled or reclaimed"),
        ({"max_amount": "10000000", "settled": False, "revoked": True}, "already settled or reclaimed"),
        ({"max_amount": "7999999", "settled": False, "revoked": False}, "holds 7999999, less than the 8000000"),
    ],
)
def test_settle_refuses_an_authorization_it_cannot_settle(box, auth, message):
    box.scenario["views"][ESCROW_USDC]["authorization"] = {"out": json.dumps(auth)}
    refused(box.run("settle", "usdc", AUTH_ID), box, message)


def test_settle_refuses_when_the_agent_is_not_the_owners(box):
    box.scenario["views"][REGISTRY]["owner_of"] = {"out": f'"{SINK}"'}
    refused(box.run("settle", "usdc", AUTH_ID), box, f"s2_v3_smoke is registered to {SINK}")


def test_settle_refuses_an_unregistered_agent(box):
    box.scenario["views"][REGISTRY]["owner_of"] = NOT_FOUND
    refused(box.run("settle", "usdc", AUTH_ID), box, "run register-agent first")


# ── release and show ──────────────────────────────────────────────────


def test_release_before_the_window_closes_submits_nothing(box):
    box.scenario["views"][ESCROW_USDC]["hold"] = {"out": json.dumps(hold(release_after=FUTURE))}
    allow_sends(box)
    refused(box.run("release", "usdc", HOLD_ID), box, "the window is open until 2100-01-01T00:00:00Z")


@pytest.mark.parametrize("state", [1, 2, 3])
def test_release_refuses_a_hold_that_is_not_held(box, state):
    box.scenario["views"][ESCROW_USDC]["hold"] = {"out": json.dumps(hold(state=state))}
    allow_sends(box)
    refused(box.run("release", "usdc", HOLD_ID), box, f"is in state {state}, not Held (0)")


def test_release_pays_the_owner_signed_by_a_key_with_no_role(box):
    allow_sends(box)
    result = box.run("release", "usdc", HOLD_ID)
    assert result.returncode == 0, result.stderr
    call = sent_call(box)
    assert call[call.index("--source-account") + 1] == "orizon-load-sink"
    assert call[call.index("--") + 1 :] == ["release", "--hold_id", HOLD_ID]
    out = line(result)
    assert out | TX_FIELDS == out
    assert (out["owner"], out["amount"], out["return"]) == (OWNER, "8000000", "8000000")


def test_a_release_horizon_answers_without_a_ledger_still_prints_its_line(box):
    box.scenario["horizon"] = {f"/transactions/{TX}": {"status": "pending"}}
    allow_sends(box)
    result = box.run("release", "usdc", HOLD_ID)
    assert result.returncode == 0, result.stderr
    out = line(result)
    assert (out["tx_hash"], out["ledger"], out["created_at"]) == (TX, None, "unknown")

def test_a_sent_transaction_names_its_link_on_stderr(box):
    """Should anything stop the run while Horizon is polled, the hash is already on the terminal."""
    allow_sends(box)
    result = box.run("release", "usdc", HOLD_ID)
    assert result.returncode == 0, result.stderr
    assert result.stderr == f"✓ release sent: {EXPERT}/tx/{TX}\n"

def test_show_reads_the_hold_and_receipt(box):
    result = box.run("show", "usdc", HOLD_ID)
    assert result.returncode == 0, result.stderr
    out = line(result)
    assert (out["state"], out["hold"]["owner"], out["receipt"]["hold_id"]) == ("Held", OWNER, HOLD_ID)
    assert box.sent() == []


def test_a_send_without_a_logged_hash_still_prints_its_line_then_exits_3(box):
    box.scenario["invokes"][ESCROW_USDC]["release"] = {"out": '"8000000"', "err": "✅ Transaction submitted"}
    allow_sends(box)
    result = box.run("release", "usdc", HOLD_ID)
    assert result.returncode == 3
    out = line(result)
    assert out["tx_hash"] is None
    assert out["expert_url"] == f"{EXPERT}/account/{SINK}"
    assert "the CLI logged no transaction hash" in result.stderr


# ── a check after a send ──────────────────────────────────────────────


def sent_but(result, box: Sandbox, error: str) -> dict:
    """The transaction is on chain, so its line prints even though a later check failed."""
    assert result.returncode == 1, result.stdout + result.stderr
    assert len(box.sent()) == 1
    assert f"✗ sent, but {error}" in result.stderr
    out = line(result)
    assert out["error"] == error
    return out


def test_a_settle_whose_hold_cannot_be_read_back_still_prints_its_line(box):
    del box.scenario["views"][ESCROW_USDC]["hold"]
    allow_sends(box)
    out = sent_but(box.run("settle", "usdc", AUTH_ID), box, f"hold {HOLD_ID} did not read back")
    assert out | TX_FIELDS == out
    assert (out["hold_id"], out["return"]) == (HOLD_ID, [HOLD_ID])
    assert "release_after" not in out


@pytest.mark.parametrize("hold_ids", [[], [HOLD_ID, "d" * 64]])
def test_a_settle_that_returns_other_than_one_hold_id_still_prints_its_line(box, hold_ids):
    box.scenario["invokes"][ESCROW_USDC]["settle"] = signed(hold_ids)
    allow_sends(box)
    out = sent_but(box.run("settle", "usdc", AUTH_ID), box, f"settle returned {json.dumps(hold_ids)}, expected one hold id")
    assert out | TX_FIELDS == out
    assert out["return"] == hold_ids
    assert "hold_id" not in out


def test_a_dry_run_settle_with_an_unexpected_return_prints_nothing(box):
    box.scenario["views"][ESCROW_USDC]["settle"] = {"out": "[]"}
    refused(box.run("settle", "usdc", AUTH_ID, DRY_RUN="yes"), box, "settle returned [], expected one hold id")


@pytest.mark.parametrize("read_back", ['{"state": 0}', '{"state": 0, "release_after": "soon"}'])
def test_a_settle_whose_hold_reads_back_without_a_release_time_still_prints_its_line(box, read_back):
    box.scenario["views"][ESCROW_USDC]["hold"] = {"out": read_back}
    allow_sends(box)
    error = f"hold {HOLD_ID} read back without a release time: {read_back}"
    out = sent_but(box.run("settle", "usdc", AUTH_ID), box, error)
    assert out | TX_FIELDS == out
    assert out["hold_id"] == HOLD_ID
    assert "release_after" not in out


def test_a_dry_run_authorize_with_an_unexpected_return_prints_nothing(box):
    box.scenario["views"][ESCROW_USDC]["authorize"] = {"out": f'"{"f" * 64}"'}
    refused(box.run("authorize", "usdc", DRY_RUN="yes"), box, f"auth_id_of() said {AUTH_ID}")


def test_a_failed_check_after_a_send_without_a_logged_hash_exits_1_naming_both(box):
    box.scenario["invokes"][ESCROW_USDC]["authorize"] = {"out": f'"{"f" * 64}"', "err": "✅ Transaction submitted"}
    allow_sends(box)
    result = box.run("authorize", "usdc")
    out = sent_but(result, box, f'authorize returned "{"f" * 64}", auth_id_of() said {AUTH_ID}')
    assert (out["tx_hash"], out["expert_url"]) == (None, f"{EXPERT}/account/{PAYER}")
    assert "the CLI logged no transaction hash" in result.stderr
