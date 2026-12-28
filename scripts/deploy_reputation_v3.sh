#!/usr/bin/env bash
# Deploy ReputationLedger v3 to Stellar testnet, beside the legacy ledger, and
# allow-list the two PaymentEscrow v3 instances the address book records
# (payment_escrow_v3_xlm and payment_escrow_v3_usdc).
#
# Usage:
#   make preflight-ledger-v3 EXPECTED_SHA256=<64 hex>   # sends nothing
#   make deploy-ledger-v3    EXPECTED_SHA256=<64 hex>
#
# Environment:
#   EXPECTED_SHA256  required. The orizon_reputation_ledger_v3.wasm line of the
#                    CI `wasm` job summary for the commit being deployed. The
#                    local build, the uploaded code and the deployed instance
#                    must all equal it; the local build is checked before
#                    anything is sent.
#   PREFLIGHT=yes    run every check, then build and simulate what would be
#                    sent. Nothing is signed or sent.
#   SOURCE           stellar-cli identity that signs and pays (default: admin).
#                    Its address becomes the ledger admin, which is permanent
#                    (no set_admin), so it must equal the book's admin.
#   SCORER_ID        identity of the scorer (default: orizon-testnet-settler).
#                    Must be the platform key, the book's escrow v3 settler
#                    (OD-D6), and not the admin.
#   REDEPLOY=yes     create a new ledger although the book records one.
#
# Up to four transactions, all from SOURCE: upload (skipped when the code is
# already on chain), create (the constructor runs inside it), and one
# set_escrow_allowed per escrow. Each one's explorer link is printed the
# moment it is sent, before any check that could stop the script. The book
# gains reputation_ledger_v3 as soon as the created instance verifies, before
# the allow-list step, so a re-run resumes: it verifies the recorded ledger
# instead of creating another, and skips an escrow already allowed.

set -euo pipefail
cd "$(dirname "$0")/.."

if [ "${NETWORK:-testnet}" != "testnet" ]; then
  echo "✗ ledger v3 deploys to testnet only (NETWORK=$NETWORK)" >&2
  exit 1
fi
NETWORK="testnet"
ADDR_FILE="addresses.json"
SOURCE="${SOURCE:-admin}"
SCORER_ID="${SCORER_ID:-orizon-testnet-settler}"
PREFLIGHT="${PREFLIGHT:-no}"
PACKAGE="orizon-reputation-ledger-v3"
WASM_NAME="orizon_reputation_ledger_v3.wasm"
KEY="reputation_ledger_v3"
ESCROW_KEYS=(payment_escrow_v3_xlm payment_escrow_v3_usdc)
EXPERT="https://stellar.expert/explorer/testnet"

fail() {
  echo "✗ $*" >&2
  exit 1
}
is_account() { [[ "$1" =~ ^G[A-Z2-7]{55}$ ]]; }
is_contract() { [[ "$1" =~ ^C[A-Z2-7]{55}$ ]]; }
is_sha256() { [[ "$1" =~ ^[0-9a-f]{64}$ ]]; }

book() {
  python3 -c 'import json,sys; print(json.load(open(sys.argv[1])).get(sys.argv[2], ""))' \
    "$ADDR_FILE" "$1"
}

identity() {
  stellar keys address "$1" 2>/dev/null || fail "no stellar-cli identity '$1' on this machine"
}

# Read-only call, simulated and never submitted. The source is a public key,
# so nothing here could sign even by mistake.
view() {
  stellar contract invoke --id "$1" --network "$NETWORK" \
    --source-account "$SOURCE_ADDRESS" --send=no -- "${@:2}" | tail -n1 | tr -d '"'
}

# The hash a send signed, from the CLI's log; empty when it logged none.
tx_hash() {
  sed -n 's/.*Signing transaction: \([0-9a-f]\{64\}\).*/\1/p' "$1" | tail -n1
}

# Print what a send left behind, straight after it returns and before any
# check: the tx link, or the account link when the CLI logged no hash.
HASH_MISSING=0
sent() {
  local what="$1" log="$2" hash
  hash="$(tx_hash "$log")"
  if [ -n "$hash" ]; then
    echo "  $what tx $EXPERT/tx/$hash"
  else
    HASH_MISSING=1
    echo "  $what tx not in the CLI log, see $EXPERT/account/$SOURCE_ADDRESS"
  fi
}

TMP="$(mktemp -d)"
trap 'rm -rf "$TMP"' EXIT

# ── inputs ────────────────────────────────────────────────────────────
EXPECTED_SHA256="${EXPECTED_SHA256:-}"
is_sha256 "$EXPECTED_SHA256" \
  || fail "EXPECTED_SHA256 is required: the $WASM_NAME line (64 lowercase hex) of the CI wasm job summary"

SOURCE_ADDRESS="$(identity "$SOURCE")"
ADMIN="$SOURCE_ADDRESS"
SCORER="$(identity "$SCORER_ID")"
for role in ADMIN SCORER; do
  is_account "${!role}" || fail "$role is not an account address: ${!role}"
done
[ "$ADMIN" = "$(book admin)" ] || fail "admin $ADMIN ($SOURCE) is not the book's admin $(book admin)"
[ "$SCORER" = "$(book payment_escrow_v3_settler)" ] \
  || fail "scorer $SCORER ($SCORER_ID) is not the platform key, the book's payment_escrow_v3_settler (OD-D6)"
[ "$SCORER" != "$ADMIN" ] || fail "the scorer must not be the admin"

ESCROWS=()
for k in "${ESCROW_KEYS[@]}"; do
  id="$(book "$k")"
  is_contract "$id" || fail "no $k id in $ADDR_FILE: deploy escrow v3 first"
  ESCROWS+=("$id")
done

# ── the book: an existing ledger is resumed, unless REDEPLOY=yes ───────
EXISTING="$(book "$KEY")"
if [ -n "$EXISTING" ] && [ "${REDEPLOY:-}" != "yes" ]; then
  is_contract "$EXISTING" || fail "$KEY in $ADDR_FILE is not a contract id: $EXISTING"
  LEDGER="$EXISTING"
else
  LEDGER=""
fi

ADDITIONS="$TMP/additions.json"
python3 - "$ADDITIONS" "$SCORER" "$ADMIN" "$EXPECTED_SHA256" <<'PY'
import json, sys
path, scorer, admin, sha = sys.argv[1:]
json.dump({
    "reputation_ledger_v3_scorer": scorer,
    "reputation_ledger_v3_admin": admin,
    "reputation_ledger_v3_wasm_sha256": sha,
}, open(path, "w"))
PY
if [ "${REDEPLOY:-}" != "yes" ]; then
  python3 - "$ADDR_FILE" "$ADDITIONS" <<'PY'
import json, sys
book, additions = (json.load(open(p)) for p in sys.argv[1:])
clashes = [f"{k} is {book[k]} in the book, this run would write {v}"
           for k, v in additions.items() if k in book and book[k] != v]
if clashes:
    sys.exit("✗ the recorded ledger was made with other roles or wasm (REDEPLOY=yes for a new one):\n  "
             + "\n  ".join(clashes))
PY
fi

echo "→ $KEY on $NETWORK"
echo "  admin:    $ADMIN ($SOURCE)"
echo "  scorer:   $SCORER ($SCORER_ID)"
echo "  escrows:  ${ESCROWS[*]}"
if [ -n "$LEDGER" ]; then
  echo "  ledger:   $LEDGER (recorded; resuming)"
fi

# ── the wasm: the local build must be CI's ────────────────────────────
echo "→ building $PACKAGE"
stellar contract build --package "$PACKAGE"
WASM="target/wasm32v1-none/release/$WASM_NAME"
[ -f "$WASM" ] || fail "missing $WASM"
LOCAL_SHA="$(sha256sum "$WASM" | cut -d' ' -f1)"
[ "$LOCAL_SHA" = "$EXPECTED_SHA256" ] \
  || fail "local $WASM_NAME is $LOCAL_SHA, CI's is $EXPECTED_SHA256: fix the toolchain or the commit, nothing was sent"
echo "  sha256:   $LOCAL_SHA (equals CI's)"

CTOR=(--admin "$ADMIN" --scorer "$SCORER")

code_on_chain() {
  stellar contract fetch --wasm-hash "$EXPECTED_SHA256" --network "$NETWORK" \
    --out-file "$TMP/onchain.wasm" >/dev/null 2>&1 \
    && [ "$(sha256sum "$TMP/onchain.wasm" | cut -d' ' -f1)" = "$EXPECTED_SHA256" ]
}

# The simulated transaction's total fee (inclusion + resources), in XLM.
fee_xlm() {
  stellar tx decode --input single-base64 --output json \
    | python3 -c 'import json,sys; print(f"{json.load(sys.stdin)["tx"]["tx"]["fee"] / 1e7:.7f}")'
}

check() {
  local got
  got="$(view "$LEDGER" "$1")" || fail "$1() did not simulate on $LEDGER"
  [ "$got" = "$2" ] || fail "$1() is '$got', expected '$2' on $LEDGER"
  echo "  $1() = $got"
}

# The ledger's version, roles and code must be what this run expects.
verify_ledger() {
  local got
  check version 3
  check admin "$ADMIN"
  check scorer "$SCORER"
  stellar contract fetch --id "$LEDGER" --network "$NETWORK" --out-file "$TMP/deployed.wasm"
  got="$(sha256sum "$TMP/deployed.wasm" | cut -d' ' -f1)"
  [ "$got" = "$EXPECTED_SHA256" ] || fail "on-chain wasm of $LEDGER is $got, not $EXPECTED_SHA256"
  echo "  on-chain sha256 = $got"
}

# ── pre-flight: build and simulate, send nothing ──────────────────────
if [ "$PREFLIGHT" = "yes" ]; then
  if [ -n "$LEDGER" ]; then
    verify_ledger
    for e in "${ESCROWS[@]}"; do
      if [ "$(view "$LEDGER" escrow_allowed --escrow "$e")" = "true" ]; then
        echo "  $e is already allowed"
      else
        view "$LEDGER" set_escrow_allowed --escrow "$e" --allowed true >/dev/null \
          || fail "set_escrow_allowed($e) did not simulate"
        echo "  set_escrow_allowed($e) simulated"
      fi
    done
    echo "✓ pre-flight passed. Nothing was signed or sent."
    exit 0
  fi
  if code_on_chain; then
    echo "→ the wasm is already on chain: the upload will be skipped"
  else
    echo "→ simulating the upload"
    UPLOAD_XDR="$(stellar contract upload --source-account "$SOURCE_ADDRESS" --network "$NETWORK" \
      --wasm "$WASM" --build-only)"
    UPLOAD_SIM="$(stellar tx simulate --source-account "$SOURCE_ADDRESS" --network "$NETWORK" <<<"$UPLOAD_XDR")" \
      || fail "the upload did not simulate"
    echo "  upload simulated, fee $(fee_xlm <<<"$UPLOAD_SIM") XLM"
  fi

  # --wasm with --build-only only builds the create transaction (the CLI
  # reads the constructor's spec from the local file); it uploads nothing.
  DEPLOY_XDR="$(stellar contract deploy --source-account "$SOURCE_ADDRESS" --network "$NETWORK" \
    --wasm "$WASM" --build-only -- "${CTOR[@]}")"
  stellar tx decode --input single-base64 --output json <<<"$DEPLOY_XDR" \
    | python3 -c '
import json, sys
want_hash, *want_args = sys.argv[1:]
create = json.load(sys.stdin)["tx"]["tx"]["operations"][0]["body"]["invoke_host_function"]["host_function"]["create_contract_v2"]
got_hash = create["executable"]["wasm"]
got_args = [next(iter(a.values())) for a in create["constructor_args"]]
if got_hash != want_hash:
    sys.exit(f"✗ the deploy would create {got_hash}, not {want_hash}")
if got_args != want_args:
    sys.exit(f"✗ the deploy would pass {got_args}, not {want_args}")
' "$EXPECTED_SHA256" "$ADMIN" "$SCORER"
  echo "  deploy built: wasm $EXPECTED_SHA256, constructor (admin, scorer) as above"

  if code_on_chain; then
    DEPLOY_SIM="$(stellar tx simulate --source-account "$SOURCE_ADDRESS" --network "$NETWORK" <<<"$DEPLOY_XDR")" \
      || fail "the deploy did not simulate"
    echo "  deploy simulated, fee $(fee_xlm <<<"$DEPLOY_SIM") XLM"
  else
    echo "  deploy not simulated: creating an instance needs the code on chain, which the upload puts there"
  fi
  echo "  set_escrow_allowed not simulated: it needs the ledger, which the deploy creates; the deploy simulates each one before it sends it"
  echo "✓ pre-flight passed. Nothing was signed or sent."
  exit 0
fi

# ── upload once, then create the instance from the uploaded hash ──────
if [ -n "$LEDGER" ]; then
  echo "→ verifying the recorded ledger"
  verify_ledger
else
  if code_on_chain; then
    echo "→ the wasm is already on chain, upload skipped"
  else
    echo "→ uploading $WASM_NAME"
    UPLOADED="$(stellar contract upload --source-account "$SOURCE" --network "$NETWORK" \
      --wasm "$WASM" 2>"$TMP/upload.log" | tail -n1)" \
      || { sent upload "$TMP/upload.log"; cat "$TMP/upload.log" >&2; fail "upload failed"; }
    sent upload "$TMP/upload.log"
    [ "$UPLOADED" = "$EXPECTED_SHA256" ] || fail "the upload returned code hash $UPLOADED, not $EXPECTED_SHA256"
  fi

  echo "→ creating the ledger (the constructor runs in this transaction)"
  ID="$(stellar contract deploy --source-account "$SOURCE" --network "$NETWORK" \
    --wasm-hash "$EXPECTED_SHA256" -- "${CTOR[@]}" 2>"$TMP/deploy.log" | tail -n1)" \
    || { sent create "$TMP/deploy.log"; cat "$TMP/deploy.log" >&2; fail "deploy failed"; }
  sent create "$TMP/deploy.log"
  # A dropped submission prints an error, not an id: the transaction may
  # still land, so check the source account before re-running.
  is_contract "$ID" || fail "deploy did not return a contract id: '$ID' (check $EXPERT/account/$SOURCE_ADDRESS)"
  echo "  $KEY = $ID"
  LEDGER="$ID"
  verify_ledger

  python3 - "$ADDR_FILE" "$ADDITIONS" "$KEY" "$LEDGER" <<'PY'
import json, sys
path, additions_path, key, cid = sys.argv[1:]
book = json.load(open(path))
book.update(json.load(open(additions_path)))
book[key] = cid
with open(path, "w") as f:
    json.dump(book, f, indent=2)
    f.write("\n")
PY
  echo "  $ADDR_FILE gained $KEY and its scorer, admin and wasm keys"
fi

# ── allow-list each escrow, resumable ─────────────────────────────────
for e in "${ESCROWS[@]}"; do
  if [ "$(view "$LEDGER" escrow_allowed --escrow "$e")" = "true" ]; then
    echo "→ $e is already allowed, skipped"
    continue
  fi
  echo "→ allowing $e"
  view "$LEDGER" set_escrow_allowed --escrow "$e" --allowed true >/dev/null \
    || fail "set_escrow_allowed($e) did not simulate, nothing was sent for it"
  stellar contract invoke --id "$LEDGER" --network "$NETWORK" --source-account "$SOURCE" --send=yes \
    -- set_escrow_allowed --escrow "$e" --allowed true >/dev/null 2>"$TMP/allow.log" \
    || { sent "allow $e" "$TMP/allow.log"; cat "$TMP/allow.log" >&2; fail "set_escrow_allowed($e) failed"; }
  sent "allow $e" "$TMP/allow.log"
  [ "$(view "$LEDGER" escrow_allowed --escrow "$e")" = "true" ] \
    || fail "escrow_allowed($e) is not true after its transaction"
  echo "  escrow_allowed($e) = true"
done

echo
echo "✓ $KEY = $LEDGER  $EXPERT/contract/$LEDGER"
echo "  allowed: ${ESCROWS[*]}"
if ! grep -q "  $WASM_NAME\$" deployed-wasm-hashes.txt; then
  echo "  Record the hash for CI's reproducibility check:"
  echo "    $EXPECTED_SHA256  $WASM_NAME   → deployed-wasm-hashes.txt"
fi
if [ "$HASH_MISSING" = 1 ]; then
  echo "✗ a transaction was sent but the CLI logged no hash: take it from the account link above" >&2
  exit 3
fi
