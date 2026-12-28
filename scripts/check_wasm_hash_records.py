#!/usr/bin/env python3
"""Check that the address book and deployed-wasm-hashes.txt agree (OD-21d).

A deployed wasm's sha256 is recorded twice: under a `*_wasm_sha256` key in
addresses.json, which the deploy script writes, and as a line in
deployed-wasm-hashes.txt, which CI checks the build against with
`sha256sum -c`. Each record must have the other, with the same hash, or
neither may exist yet. Run from the repo root (CI does):

    python3 scripts/check_wasm_hash_records.py [addresses.json] [deployed-wasm-hashes.txt]
"""

from __future__ import annotations

import json
import re
import sys
from pathlib import Path

# Book key → the wasm file its hash is listed under. A contract that records
# its deployed hash in the book adds its row here.
RECORDS = {
    "payment_escrow_v3_wasm_sha256": "orizon_payment_escrow_v3.wasm",
    "reputation_ledger_v3_wasm_sha256": "orizon_reputation_ledger_v3.wasm",
}

SHA256 = re.compile(r"[0-9a-f]{64}")
# The `sha256sum` line format: text mode ("  ") or binary mode (" *").
HASH_LINE = re.compile(r"([0-9a-f]{64}) [ *](\S+)")


def read_hashes(text: str, problems: list[str]) -> dict[str, str]:
    """wasm file → sha256, from the non-comment lines of the hashes file."""
    hashes: dict[str, str] = {}
    for number, line in enumerate(text.splitlines(), 1):
        if not line.strip() or line.startswith("#"):
            continue
        match = HASH_LINE.fullmatch(line)
        if not match:
            problems.append(f"line {number} is not '<sha256>  <file>': {line}")
            continue
        sha, wasm = match.groups()
        if wasm in hashes:
            problems.append(f"{wasm} is listed twice")
        hashes[wasm] = sha
    return hashes


def compare(book: dict, hashes: dict[str, str], hashes_name: str) -> list[str]:
    problems: list[str] = []
    for key, wasm in RECORDS.items():
        in_book, in_file = str(book.get(key, "")), hashes.get(wasm, "")
        if in_book and not SHA256.fullmatch(in_book):
            problems.append(f"{key} is not a lowercase sha256: {in_book}")
        elif in_book and not in_file:
            problems.append(f"the book's {key} has no {wasm} line in {hashes_name}")
        elif in_file and not in_book:
            problems.append(f"{wasm} is in {hashes_name}, the book has no {key}")
        elif in_book != in_file:
            problems.append(f"{key} is {in_book} in the book, {in_file} in {hashes_name}")
    return problems


def main(argv: list[str]) -> int:
    book_path = Path(argv[0] if argv else "addresses.json")
    hashes_path = Path(argv[1] if len(argv) > 1 else "deployed-wasm-hashes.txt")
    problems: list[str] = []
    hashes = read_hashes(hashes_path.read_text(), problems)
    problems += compare(json.loads(book_path.read_text()), hashes, hashes_path.name)
    if problems:
        for problem in problems:
            print(f"✗ {problem}", file=sys.stderr)
        return 1
    recorded = [wasm for key, wasm in RECORDS.items() if hashes.get(wasm)]
    print(f"✓ {book_path.name} and {hashes_path.name} agree ({', '.join(recorded) or 'no book-recorded hash yet'})")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
