#!/usr/bin/env bash
# Deploy ONE PaymentEscrow v3 instance to Stellar testnet, beside v1 and v2.
# Run it once per asset: ASSET=xlm (native SAC), then ASSET=usdc (Circle's
# testnet USDC SAC). Both instances share one uploaded wasm, one settler, one
# arbiter, one admin and one window, and the address book records each.
#
# Usage:
#   make preflight-escrow-v3 ASSET=xlm EXPECTED_SHA256=<64 hex>   # sends nothing
#   make deploy-escrow-v3    ASSET=xlm EXPECTED_SHA256=<64 hex>
#
# Environment:
#   ASSET            required. xlm or usdc.
#   EXPECTED_SHA256  required. The orizon_payment_escrow_v3.wasm line of the CI
#                    `wasm` job summary for the commit being deployed. The local
#                    build, the uploaded code and the deployed instance must
#                    all equal it; the local build is checked before anything
#                    is sent.
#   PREFLIGHT=yes    run every check, then build the upload and deploy
#                    transactions and simulate them. Nothing is signed or sent.
#   SOURCE           stellar-cli identity that signs and pays (default: admin).
#                    Its address becomes the escrow admin, which is permanent
#                    (v3 has no set_admin), so it must equal the book's admin.
#   SETTLER_ID       identity of the settler (default: orizon-testnet-settler).
#                    Must be the live platform key, the book's v2 settler.
#   ARBITER_ID       identity of the arbiter (default: orizon-arbiter).
#                    Must be ARBITER_ADDRESS below.
#   WINDOW_SECS      dispute window in seconds (default: 86400).
#   REDEPLOY=yes     replace an instance the book already records.
#
# The constructor runs inside the deploy transaction: there is no separate
# init, so nobody can front-run one. Every check that can refuse runs before
# the upload. The book is only ever added to, never rewritten wholesale.

set -euo pipefail
cd "$(dirname "$0")/.."

if [ "${NETWORK:-testnet}" != "testnet" ]; then
  echo "✗ escrow v3 deploys to testnet only (NETWORK=$NETWORK)" >&2
  exit 1
fi
NETWORK="testnet"
ADDR_FILE="addresses.json"
SOURCE="${SOURCE:-admin}"
SETTLER_ID="${SETTLER_ID:-orizon-testnet-settler}"
ARBITER_ID="${ARBITER_ID:-orizon-arbiter}"
WINDOW_SECS="${WINDOW_SECS:-86400}"
PREFLIGHT="${PREFLIGHT:-no}"
PACKAGE="orizon-payment-escrow-v3"
WASM_NAME="orizon_payment_escrow_v3.wasm"
EXPERT="https://stellar.expert/explorer/testnet"

# OD-A4: the dispute arbiter, a team key apart from the settler and admin.
ARBITER_ADDRESS="GBBON62B6ZGBV5WFA3GGCNL3CNVJNWASQD5YSUWWUAGUBC7LBX5UVOUG"
# Circle's testnet USDC and its SAC id, derived offline from the asset and the
# testnet passphrase. The script derives it again and refuses a mismatch.
USDC_ASSET="USDC:GBBD47IF6LWK7P7MDEVSCWR7DPUWV3NY3DTQEVFL4NAT4AQH3ZLLFLA5"
EXPECTED_USDC_SAC="CBIELTK6YBZJU5UP2WWQEUCYKLPU6AUNZ2BQ4WWFEIE3USCIHMXQDAMA"
# The longest window the constructor accepts (MAX_WINDOW_SECS, 30 days).
MAX_WINDOW_SECS=2592000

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

# The explorer link of the transaction a send just signed, from the CLI's log.
tx_link() {
  local hash
  hash="$(sed -n 's/.*Signing transaction: \([0-9a-f]\{64\}\).*/\1/p' "$1" | tail -n1)"
  if [ -n "$hash" ]; then
    echo "$EXPERT/tx/$hash"
  else
    echo "not in the CLI log, see $EXPERT/account/$SOURCE_ADDRESS"
  fi
}

TMP="$(mktemp -d)"
trap 'rm -rf "$TMP"' EXIT

# ── inputs ────────────────────────────────────────────────────────────
case "${ASSET:-}" in
  xlm)
    KEY="payment_escrow_v3_xlm"
    TOKEN="$(stellar contract id asset --asset native --network "$NETWORK")"
    [ "$TOKEN" = "$(book asset_sac)" ] || fail "native SAC $TOKEN is not the book's asset_sac $(book asset_sac)"
    ;;
  usdc)
    KEY="payment_escrow_v3_usdc"
    TOKEN="$(stellar contract id asset --asset "$USDC_ASSET" --network "$NETWORK")"
    [ "$TOKEN" = "$EXPECTED_USDC_SAC" ] || fail "derived USDC SAC $TOKEN is not $EXPECTED_USDC_SAC"
    ;;
  *) fail "ASSET must be xlm or usdc" ;;
esac

EXPECTED_SHA256="${EXPECTED_SHA256:-}"
is_sha256 "$EXPECTED_SHA256" \
  || fail "EXPECTED_SHA256 is required: the $WASM_NAME line (64 lowercase hex) of the CI wasm job summary"

SOURCE_ADDRESS="$(identity "$SOURCE")"
ADMIN="$SOURCE_ADDRESS"
SETTLER="$(identity "$SETTLER_ID")"
ARBITER="$(identity "$ARBITER_ID")"
REGISTRY="$(book agent_registry)"

is_contract "$REGISTRY" || fail "no agent_registry id in $ADDR_FILE"
for role in ADMIN SETTLER ARBITER; do
  is_account "${!role}" || fail "$role is not an account address: ${!role}"
done
[ "$ADMIN" = "$(book admin)" ] || fail "admin $ADMIN ($SOURCE) is not the book's admin $(book admin)"
[ "$SETTLER" = "$(book payment_escrow_v2_settler)" ] \
  || fail "settler $SETTLER ($SETTLER_ID) is not the live platform key, the book's payment_escrow_v2_settler"
[ "$ARBITER" = "$ARBITER_ADDRESS" ] || fail "arbiter $ARBITER ($ARBITER_ID) is not $ARBITER_ADDRESS (OD-A4)"
[ "$ARBITER" != "$SETTLER" ] || fail "the arbiter must not be the settler"
[ "$ARBITER" != "$ADMIN" ] || fail "the arbiter must not be the admin"
[ "$SETTLER" != "$ADMIN" ] || fail "the settler must not be the admin"
[[ "$WINDOW_SECS" =~ ^[1-9][0-9]*$ ]] && [ "$WINDOW_SECS" -le "$MAX_WINDOW_SECS" ] \
  || fail "WINDOW_SECS must be 1 to $MAX_WINDOW_SECS, got '$WINDOW_SECS'"

# ── the book: what this run would add must agree with what it holds ───
[ -z "$(book "$KEY")" ] || [ "${REDEPLOY:-}" = "yes" ] \
  || fail "$KEY is already in $ADDR_FILE ($(book "$KEY")); REDEPLOY=yes to replace it"

ADDITIONS="$TMP/additions.json"
python3 - "$ADDITIONS" "$ASSET" "$SETTLER" "$ARBITER" "$ADMIN" "$WINDOW_SECS" \
  "$EXPECTED_SHA256" "$USDC_ASSET" "$TOKEN" <<'PY'
import json, sys
path, asset, settler, arbiter, admin, window, sha, usdc_asset, token = sys.argv[1:]
keys = {
    "payment_escrow_v3_settler": settler,
    "payment_escrow_v3_arbiter": arbiter,
    "payment_escrow_v3_admin": admin,
    "payment_escrow_v3_window_secs": window,
    "payment_escrow_v3_wasm_sha256": sha,
}
if asset == "usdc":
    keys |= {"usdc_asset": usdc_asset, "usdc_sac": token}
json.dump(keys, open(path, "w"))
PY
python3 - "$ADDR_FILE" "$ADDITIONS" <<'PY'
import json, sys
book, additions = (json.load(open(p)) for p in sys.argv[1:])
clashes = [f"{k} is {book[k]} in the book, this run would write {v}"
           for k, v in additions.items() if k in book and book[k] != v]
if clashes:
    sys.exit("✗ both instances must share their roles, window, wasm and asset:\n  " + "\n  ".join(clashes))
PY

if [ "$ASSET" = "usdc" ]; then
  # The SAC must exist here (it does, unless testnet was reset).
  NAME="$(view "$TOKEN" name)" || fail "USDC SAC $TOKEN did not answer name()"
  [ "$NAME" = "$USDC_ASSET" ] || fail "$TOKEN name() is '$NAME', expected $USDC_ASSET"
fi

echo "→ $KEY on $NETWORK"
echo "  token:    $TOKEN"
echo "  admin:    $ADMIN ($SOURCE)"
echo "  settler:  $SETTLER ($SETTLER_ID)"
echo "  arbiter:  $ARBITER ($ARBITER_ID)"
echo "  registry: $REGISTRY"
echo "  window:   $WINDOW_SECS s"

# ── the wasm: the local build must be CI's ────────────────────────────
echo "→ building $PACKAGE"
stellar contract build --package "$PACKAGE"
WASM="target/wasm32v1-none/release/$WASM_NAME"
[ -f "$WASM" ] || fail "missing $WASM"
LOCAL_SHA="$(sha256sum "$WASM" | cut -d' ' -f1)"
[ "$LOCAL_SHA" = "$EXPECTED_SHA256" ] \
  || fail "local $WASM_NAME is $LOCAL_SHA, CI's is $EXPECTED_SHA256: fix the toolchain or the commit, nothing was sent"
echo "  sha256:   $LOCAL_SHA (equals CI's)"

CTOR=(--admin "$ADMIN" --token "$TOKEN" --registry "$REGISTRY"
  --settler "$SETTLER" --arbiter "$ARBITER" --window_secs "$WINDOW_SECS")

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

# ── pre-flight: build and simulate, send nothing ──────────────────────
if [ "$PREFLIGHT" = "yes" ]; then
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
' "$EXPECTED_SHA256" "$ADMIN" "$TOKEN" "$REGISTRY" "$SETTLER" "$ARBITER" "$WINDOW_SECS"
  echo "  deploy built: wasm $EXPECTED_SHA256, constructor (admin, token, registry, settler, arbiter, window) as above"

  if code_on_chain; then
    DEPLOY_SIM="$(stellar tx simulate --source-account "$SOURCE_ADDRESS" --network "$NETWORK" <<<"$DEPLOY_XDR")" \
      || fail "the deploy did not simulate"
    echo "  deploy simulated, fee $(fee_xlm <<<"$DEPLOY_SIM") XLM"
  else
    echo "  deploy not simulated: creating an instance needs the code on chain, which the upload puts there"
  fi
  echo "✓ pre-flight passed. Nothing was signed or sent."
  exit 0
fi

# ── upload once, then create the instance from the uploaded hash ──────
if code_on_chain; then
  echo "→ the wasm is already on chain, upload skipped"
else
  echo "→ uploading $WASM_NAME"
  UPLOADED="$(stellar contract upload --source-account "$SOURCE" --network "$NETWORK" \
    --wasm "$WASM" 2>"$TMP/upload.log" | tail -n1)" \
    || { cat "$TMP/upload.log" >&2; fail "upload failed"; }
  [ "$UPLOADED" = "$EXPECTED_SHA256" ] || fail "the upload returned code hash $UPLOADED, not $EXPECTED_SHA256"
  echo "  uploaded, tx $(tx_link "$TMP/upload.log")"
fi

echo "→ creating the instance (the constructor runs in this transaction)"
ID="$(stellar contract deploy --source-account "$SOURCE" --network "$NETWORK" \
  --wasm-hash "$EXPECTED_SHA256" -- "${CTOR[@]}" 2>"$TMP/deploy.log" | tail -n1)" \
  || { cat "$TMP/deploy.log" >&2; fail "deploy failed"; }
# A dropped submission prints an error, not an id. Write nothing then: the
# transaction may still land, so check the source account before re-running.
is_contract "$ID" || fail "deploy did not return a contract id: '$ID' (check $EXPERT/account/$SOURCE_ADDRESS)"
echo "  $KEY = $ID, tx $(tx_link "$TMP/deploy.log")"

# ── verify by simulation, then record ─────────────────────────────────
check() {
  local got
  got="$(view "$ID" "$1")" || fail "$1() did not simulate on $ID (instance $ID is not recorded)"
  [ "$got" = "$2" ] || fail "$1() is '$got', expected '$2' (instance $ID is not recorded)"
  echo "  $1() = $got"
}
check version 3
check window_secs "$WINDOW_SECS"
check admin "$ADMIN"
check settler "$SETTLER"
check arbiter "$ARBITER"
check token "$TOKEN"
stellar contract fetch --id "$ID" --network "$NETWORK" --out-file "$TMP/deployed.wasm"
DEPLOYED_SHA="$(sha256sum "$TMP/deployed.wasm" | cut -d' ' -f1)"
[ "$DEPLOYED_SHA" = "$EXPECTED_SHA256" ] \
  || fail "on-chain wasm is $DEPLOYED_SHA, not $EXPECTED_SHA256 (instance $ID is not recorded)"
echo "  on-chain sha256 = $DEPLOYED_SHA"

python3 - "$ADDR_FILE" "$ADDITIONS" "$KEY" "$ID" <<'PY'
import json, sys
path, additions_path, key, cid = sys.argv[1:]
book = json.load(open(path))
book.update(json.load(open(additions_path)))
book[key] = cid
with open(path, "w") as f:
    json.dump(book, f, indent=2)
    f.write("\n")
PY

echo
echo "✓ $KEY = $ID  $EXPERT/contract/$ID"
echo "  $ADDR_FILE gained $KEY and the shared escrow v3 keys; nothing else changed."
if ! grep -q "  $WASM_NAME\$" deployed-wasm-hashes.txt; then
  echo "  Record the hash for CI's reproducibility check, once for both instances:"
  echo "    $EXPECTED_SHA256  $WASM_NAME   → deployed-wasm-hashes.txt"
fi
