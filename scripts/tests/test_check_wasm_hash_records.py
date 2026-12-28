"""Tests for scripts/check_wasm_hash_records.py (OD-21d): the address book and
deployed-wasm-hashes.txt must agree on a deployed wasm's sha256, or both
leave it out."""

from __future__ import annotations

import importlib.util
import json
import sys
from pathlib import Path

import pytest

SCRIPT = Path(__file__).resolve().parent.parent / "check_wasm_hash_records.py"
_spec = importlib.util.spec_from_file_location("check_wasm_hash_records", SCRIPT)
chk = importlib.util.module_from_spec(_spec)
sys.modules["check_wasm_hash_records"] = chk
_spec.loader.exec_module(chk)

V2 = "7571ef95a4ed80831a04818b02074430c6b02dc002754e7cb455a6c0a8dd310c"
V3 = "4a67b43e1dfb8530968784360b2a60f8092662383a2c29b39daf467e2039a008"
HEADER = "# sha256 of the wasm deployed on chain\n#\n"
V2_LINE = f"{V2}  orizon_payment_escrow.wasm\n"
V3_LINE = f"{V3}  orizon_payment_escrow_v3.wasm\n"
LEDGER = "9" * 64
LEDGER_LINE = f"{LEDGER}  orizon_reputation_ledger_v3.wasm\n"
BOOK = {"network": "testnet", "payment_escrow_v2": "C" + "A" * 55}


def check(tmp_path: Path, book: dict, hashes: str, capsys) -> tuple[int, str]:
    (tmp_path / "addresses.json").write_text(json.dumps(book))
    (tmp_path / "deployed-wasm-hashes.txt").write_text(hashes)
    code = chk.main([str(tmp_path / "addresses.json"), str(tmp_path / "deployed-wasm-hashes.txt")])
    out = capsys.readouterr()
    return code, out.out + out.err


@pytest.mark.parametrize(
    ("book", "hashes"),
    [
        (BOOK, HEADER + V2_LINE),
        (BOOK | {"payment_escrow_v3_wasm_sha256": ""}, HEADER + V2_LINE),
        (BOOK | {"payment_escrow_v3_wasm_sha256": V3}, HEADER + V2_LINE + V3_LINE),
        (BOOK | {"payment_escrow_v3_wasm_sha256": V3}, HEADER + V2_LINE + f"{V3} *orizon_payment_escrow_v3.wasm\n"),
        (
            BOOK | {"payment_escrow_v3_wasm_sha256": V3, "reputation_ledger_v3_wasm_sha256": LEDGER},
            HEADER + V2_LINE + V3_LINE + LEDGER_LINE,
        ),
    ],
    ids=["neither", "empty-book-value", "both-agree", "binary-mode-line", "ledger-v3-agrees"],
)
def test_records_that_agree_pass(tmp_path, capsys, book, hashes):
    code, out = check(tmp_path, book, hashes, capsys)
    assert code == 0, out
    assert "✓" in out


@pytest.mark.parametrize(
    ("book", "hashes", "message"),
    [
        (
            BOOK | {"payment_escrow_v3_wasm_sha256": V3},
            HEADER + V2_LINE,
            "the book's payment_escrow_v3_wasm_sha256 has no orizon_payment_escrow_v3.wasm line",
        ),
        (
            BOOK,
            HEADER + V2_LINE + V3_LINE,
            "orizon_payment_escrow_v3.wasm is in deployed-wasm-hashes.txt, the book has no payment_escrow_v3_wasm_sha256",
        ),
        (
            BOOK | {"payment_escrow_v3_wasm_sha256": V2},
            HEADER + V2_LINE + V3_LINE,
            f"payment_escrow_v3_wasm_sha256 is {V2} in the book, {V3} in deployed-wasm-hashes.txt",
        ),
        (
            BOOK | {"payment_escrow_v3_wasm_sha256": V3.upper()},
            HEADER + V2_LINE + V3_LINE,
            "payment_escrow_v3_wasm_sha256 is not a lowercase sha256",
        ),
        (
            BOOK,
            HEADER + V2_LINE + V2_LINE,
            "orizon_payment_escrow.wasm is listed twice",
        ),
        (
            BOOK,
            HEADER + V2_LINE + "not a hash line\n",
            "line 4 is not '<sha256>  <file>': not a hash line",
        ),
    ],
        (
            BOOK | {"reputation_ledger_v3_wasm_sha256": LEDGER},
            HEADER + V2_LINE,
            "the book's reputation_ledger_v3_wasm_sha256 has no orizon_reputation_ledger_v3.wasm line",
        ),
        (
            BOOK,
            HEADER + V2_LINE + LEDGER_LINE,
            "orizon_reputation_ledger_v3.wasm is in deployed-wasm-hashes.txt, the book has no reputation_ledger_v3_wasm_sha256",
        ),
        (
            BOOK | {"reputation_ledger_v3_wasm_sha256": V3},
            HEADER + V2_LINE + LEDGER_LINE,
            f"reputation_ledger_v3_wasm_sha256 is {V3} in the book, {LEDGER} in deployed-wasm-hashes.txt",
        ),
    ],
    ids=[
        "book-only",
        "file-only",
        "differ",
        "uppercase",
        "duplicate",
        "malformed",
        "ledger-v3-book-only",
        "ledger-v3-file-only",
        "ledger-v3-differ",
    ],
)
def test_records_that_disagree_fail(tmp_path, capsys, book, hashes, message):
    code, out = check(tmp_path, book, hashes, capsys)
    assert code == 1
    assert message in out


def test_the_committed_records_agree(capsys):
    root = SCRIPT.parent.parent
    code = chk.main([str(root / "addresses.json"), str(root / "deployed-wasm-hashes.txt")])
    assert code == 0, capsys.readouterr()
