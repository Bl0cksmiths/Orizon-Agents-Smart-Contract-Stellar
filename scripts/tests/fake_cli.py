"""A fake `stellar` and `curl` for testing the contract shell scripts offline.

Run as an executable, it answers from a scenario file (FAKE_CLI_SCENARIO) and
appends every call to a log (FAKE_CLI_LOG), one JSON object per line. A call
that could sign or submit (an upload or deploy without --build-only, an
invoke without --send=no) is logged with "sends": true and refused with exit
97 unless the scenario sets "sends": true, so a test can prove a refusal
happened before anything was sent.

An invoke answers from the scenario's "views" (--send=no) or "invokes" table:
first by the whole call after `--` ("escrow_allowed --escrow C…"), then by the
function name. An answer that is a list answers repeated identical calls in
order, its last entry from then on, so a view can change after a send.

Imported, it gives the tests a Sandbox: a copy of one script in a throwaway
repo root, with this fake first on PATH and HOME pointed at the sandbox, so
not even a real stellar-cli could find an identity to sign with.

Transactions built here are base64 JSON in the shape `stellar tx decode
--output json` prints, so a built transaction round-trips through
`tx simulate` and `tx decode` like the real one.
"""

from __future__ import annotations

import base64
import hashlib
import json
import os
import re
import shutil
import subprocess
import sys
from pathlib import Path

SCRIPTS = Path(__file__).resolve().parent.parent
REPO = SCRIPTS.parent
# The wasm `contract build` writes, unless the scenario names another.
WASM_PATH = "target/wasm32v1-none/release/orizon_payment_escrow_v3.wasm"
SEND_REFUSED = 97


# ── the fake executables ──────────────────────────────────────────────


def _b64(obj: dict) -> str:
    return base64.b64encode(json.dumps(obj).encode()).decode()


def _unb64(text: str) -> dict:
    return json.loads(base64.b64decode(text.strip()))


def _opt(argv: list[str], *names: str) -> str | None:
    for i, arg in enumerate(argv):
        for name in names:
            if arg == name and i + 1 < len(argv):
                return argv[i + 1]
            if arg.startswith(name + "="):
                return arg.split("=", 1)[1]
    return None


def _after_dashes(argv: list[str]) -> list[str]:
    return argv[argv.index("--") + 1 :] if "--" in argv else []


def _pairs(args: list[str]) -> list[tuple[str, str]]:
    return [(args[i][2:], args[i + 1]) for i in range(0, len(args) - 1, 2)]


def _answer(entry: dict | list | None, missing: str, seen: int = 0) -> int:
    if isinstance(entry, list):
        entry = entry[min(seen, len(entry) - 1)]
    if entry is None:
        print(f"❌ error: {missing}", file=sys.stderr)
        return 1
    if entry.get("err"):
        print(entry["err"], file=sys.stderr)
    if "out" in entry:
        print(entry["out"])
    return entry.get("code", 0)


def _sends(argv: list[str]) -> bool:
    if argv[:2] in (["contract", "upload"], ["contract", "deploy"]):
        return "--build-only" not in argv
    if argv[:2] == ["contract", "invoke"]:
        return "--send=no" not in argv
    return argv[:2] in (["tx", "send"], ["tx", "sign"])


def _wasm(sc: dict) -> bytes:
    return bytes.fromhex(sc["wasm"])


def stellar(argv: list[str], sc: dict, stdin: str, seen: int = 0) -> int:
    cmd = argv[:2]
    if cmd == ["keys", "address"]:
        return _answer({"out": sc["keys"][argv[2]]} if argv[2] in sc["keys"] else None, f"no identity {argv[2]}")
    if cmd == ["contract", "id"]:
        asset = _opt(argv, "--asset")
        return _answer({"out": sc["sac"][asset]} if asset in sc["sac"] else None, f"no SAC for {asset}")
    if cmd == ["contract", "build"]:
        wasm_path = Path(sc.get("wasm_path", WASM_PATH))
        wasm_path.parent.mkdir(parents=True, exist_ok=True)
        wasm_path.write_bytes(_wasm(sc))
        print("✅ Build Complete", file=sys.stderr)
        return 0
    if cmd == ["contract", "fetch"]:
        out = _opt(argv, "--out-file", "-o")
        if _opt(argv, "--wasm-hash") and not sc.get("code_on_chain"):
            print("❌ error: Contract Code not found", file=sys.stderr)
            return 1
        Path(out).write_bytes(bytes.fromhex(sc.get("deployed_wasm", sc["wasm"])))
        return 0
    if cmd == ["contract", "upload"]:
        if "--build-only" in argv:
            print(_b64({"tx": {"tx": {"fee": 100, "operations": [{"body": {"upload": True}}]}}}))
            return 0
        print(f"ℹ️ Signing transaction: {sc['upload_tx']}", file=sys.stderr)
        print(sc.get("upload_hash", hashlib.sha256(_wasm(sc)).hexdigest()))
        return 0
    if cmd == ["contract", "deploy"]:
        wasm = _opt(argv, "--wasm")
        code = hashlib.sha256(Path(wasm).read_bytes()).hexdigest() if wasm else _opt(argv, "--wasm-hash")
        if "--build-only" in argv:
            ctor = [
                {"u64": v} if v.isdigit() else {"address": v} for _, v in _pairs(_after_dashes(argv))
            ]
            ctor = sc.get("built_ctor", ctor)
            create = {"executable": {"wasm": code}, "constructor_args": ctor}
            op = {"body": {"invoke_host_function": {"host_function": {"create_contract_v2": create}}}}
            print(_b64({"tx": {"tx": {"fee": 100, "operations": [op]}}}))
            return 0
        print(f"ℹ️ Signing transaction: {sc['deploy_tx']}", file=sys.stderr)
        print(sc["deploy_id"])
        return 0
    if cmd == ["contract", "invoke"]:
        cid = _opt(argv, "--id")
        call = _after_dashes(argv)
        table = sc.get("views" if "--send=no" in argv else "invokes", {}).get(cid, {})
        entry = table.get(" ".join(call), table.get(call[0]))
        return _answer(entry, f"no fake for {cid} {call[0]}", seen)
    if cmd == ["tx", "simulate"]:
        tx = _unb64(stdin)
        if sc.get("simulate_fails"):
            print("❌ error: transaction simulation failed", file=sys.stderr)
            return 1
        tx["tx"]["tx"]["fee"] = sc.get("simulated_fee", 142_323_374)
        print(_b64(tx))
        return 0
    if cmd == ["tx", "decode"]:
        print(json.dumps(_unb64(stdin)))
        return 0
    print(f"❌ error: the fake has no answer for {argv}", file=sys.stderr)
    return 2


def curl(argv: list[str], sc: dict) -> int:
    url = argv[-1]
    path = re.sub(r"^https?://[^/]+", "", url)
    body = sc.get("horizon", {}).get(path)
    if body is None:
        print(f"curl: (22) The requested URL returned error: 404 {url}", file=sys.stderr)
        return 22
    print(json.dumps(body))
    return 0


def main() -> int:
    name, argv = sys.argv[1], sys.argv[2:]
    sc = json.loads(Path(os.environ["FAKE_CLI_SCENARIO"]).read_text())
    stdin = sys.stdin.read() if name == "stellar" and argv[:1] == ["tx"] else ""
    sends = name == "stellar" and _sends(argv)
    log_path = Path(os.environ["FAKE_CLI_LOG"])
    seen = sum(json.loads(line)["argv"] == argv for line in log_path.read_text().splitlines())
    with open(log_path, "a") as log:
        log.write(json.dumps({"tool": name, "argv": argv, "sends": sends}) + "\n")
    if sends and not sc.get("sends"):
        print(f"❌ fake: refused to send {argv}", file=sys.stderr)
        return SEND_REFUSED
    return stellar(argv, sc, stdin, seen) if name == "stellar" else curl(argv, sc)


# ── the test sandbox ──────────────────────────────────────────────────


class Sandbox:
    """One script, a book and a scenario in a throwaway repo root."""

    def __init__(self, tmp_path: Path, script: str, book: dict, scenario: dict):
        self.root = tmp_path / "repo"
        (self.root / "scripts").mkdir(parents=True)
        self.script = self.root / "scripts" / script
        shutil.copy(SCRIPTS / script, self.script)
        shutil.copy(REPO / "deployed-wasm-hashes.txt", self.root / "deployed-wasm-hashes.txt")
        self.book_path = self.root / "addresses.json"
        self.book_path.write_text(json.dumps(book, indent=2) + "\n")
        self.scenario_path = tmp_path / "scenario.json"
        self.scenario = scenario
        self.log = tmp_path / "calls.jsonl"
        self.home = tmp_path / "home"
        self.home.mkdir()
        self.bin = tmp_path / "bin"
        self.bin.mkdir()
        for tool in ("stellar", "curl"):
            wrapper = self.bin / tool
            wrapper.write_text(f'#!/bin/sh\nexec "{sys.executable}" "{Path(__file__).resolve()}" {tool} "$@"\n')
            wrapper.chmod(0o755)

    def run(self, *args: str, **env: str) -> subprocess.CompletedProcess:
        self.scenario_path.write_text(json.dumps(self.scenario))
        self.log.write_text("")
        full_env = {
            "PATH": f"{self.bin}:{os.environ['PATH']}",
            "HOME": str(self.home),
            "XDG_CONFIG_HOME": str(self.home),
            "FAKE_CLI_SCENARIO": str(self.scenario_path),
            "FAKE_CLI_LOG": str(self.log),
            **env,
        }
        return subprocess.run(
            ["bash", str(self.script), *args], env=full_env, text=True, capture_output=True, timeout=60
        )

    def calls(self) -> list[dict]:
        return [json.loads(line) for line in self.log.read_text().splitlines()]

    def sent(self) -> list[list[str]]:
        return [c["argv"] for c in self.calls() if c["sends"]]

    def book(self) -> dict:
        return json.loads(self.book_path.read_text())


if __name__ == "__main__":
    sys.exit(main())
