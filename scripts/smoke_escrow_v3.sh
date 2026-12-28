#!/usr/bin/env bash
# Held settle and release on a PaymentEscrow v3 instance, with team wallets
# only: the SOW's "held settle and release in testnet USDC" evidence (USDC
# instance) and the QA pass on the XLM instance.
#
# Usage:
#   scripts/smoke_escrow_v3.sh register-agent         once: s2_v3_smoke, owned by OWNER_ID
#   scripts/smoke_escrow_v3.sh authorize ASSET        PAYER_ID puts 1 unit into custody
#   scripts/smoke_escrow_v3.sh settle ASSET AUTH_ID   SETTLER_ID holds 0.8 for s2_v3_smoke; 0.2 goes back
#   scripts/smoke_escrow_v3.sh release ASSET HOLD_ID  RELEASER_ID pays the hold out once its window closed
#   scripts/smoke_escrow_v3.sh show ASSET HOLD_ID     hold() and receipt(), read only
# ASSET is xlm or usdc; the escrow is that instance's id in addresses.json.
#
# Every command prints one JSON line on stdout. A submitted one carries
# tx_hash, expert_url, ledger and created_at; the hash is the one the CLI
# logs when it signs. A check that fails after the send still prints the
# line, with the problem in "error", then exits 1: the transaction is on
# chain, so do not send it again. Exit 3 means it was sent but the CLI
# logged no hash. DRY_RUN=yes runs every check, then simulates the call
# (--send=no) and prints its line with "dry_run": true and the simulated
# return. Nothing is signed or sent then.
#
# Environment (stellar-cli identity names):
#   OWNER_ID     orizon-v3-agent-owner. Owns s2_v3_smoke; release pays it.
#   PAYER_ID     orizon-usdc-payer. Authorizes, and gets the 0.2 back.
#   SETTLER_ID   orizon-testnet-settler, the live platform key. Settle only
#                while no paid run is in flight: the backend signs with the
#                same account and the two can race on its sequence number.
#   RELEASER_ID  orizon-load-sink. Holds no role: release is permissionless.

set -euo pipefail
cd "$(dirname "$0")/.."

NETWORK="testnet"
ADDR_FILE="addresses.json"
HORIZON="https://horizon-testnet.stellar.org"
EXPERT="https://stellar.expert/explorer/testnet"
USER_AGENT="orizon-smoke-escrow-v3/1"
DRY_RUN="${DRY_RUN:-no}"
OWNER_ID="${OWNER_ID:-orizon-v3-agent-owner}"
PAYER_ID="${PAYER_ID:-orizon-usdc-payer}"
SETTLER_ID="${SETTLER_ID:-orizon-testnet-settler}"
RELEASER_ID="${RELEASER_ID:-orizon-load-sink}"

# The smoke agent. Registration is permanent: these values stay on chain.
# The price is the held payout, inside the backend's believable range.
AGENT_ID="s2_v3_smoke"
AGENT_NAME="Orizon escrow v3 smoke"
AGENT_SKILL="escrow_smoke"
AGENT_PRICE=8000000
# Both SACs have 7 decimals: 1 unit authorized, 0.8 held, 0.2 returned.
AMOUNT=10000000
PAYOUT=8000000
LABEL="s2smoke"
AUTH_TTL_SECS=3600

USAGE="usage: $0 register-agent | authorize ASSET | settle ASSET AUTH_ID | release ASSET HOLD_ID | show ASSET HOLD_ID   (ASSET: xlm|usdc)"

fail() {
  echo "✗ $*" >&2
  exit 1
}
is_hex32() { [[ "$1" =~ ^[0-9a-f]{64}$ ]]; }
is_contract() { [[ "$1" =~ ^C[A-Z2-7]{55}$ ]]; }

book() {
  python3 -c 'import json,sys; print(json.load(open(sys.argv[1])).get(sys.argv[2], ""))' \
    "$ADDR_FILE" "$1"
}

identity() {
  stellar keys address "$1" 2>/dev/null || fail "no stellar-cli identity '$1' on this machine"
}

escrow_for() {
  local id
  case "$1" in
    xlm | usdc) id="$(book "payment_escrow_v3_$1")" ;;
    *) fail "ASSET must be xlm or usdc, got '$1'" ;;
  esac
  is_contract "$id" || fail "payment_escrow_v3_$1 is not in $ADDR_FILE: deploy it first"
  echo "$id"
}

# Read-only call as VIEWER (a public key, so it cannot sign): the return's JSON.
view() {
  stellar contract invoke --id "$1" --network "$NETWORK" \
    --source-account "$VIEWER" --send=no -- "${@:2}" 2>"$TMP/view.log" | tail -n1
}
unquote() { tr -d '"'; }

field() {
  python3 -c 'import json,sys; print(json.loads(sys.argv[1])[sys.argv[2]])' "$1" "$2"
}

utc() { date -u -d "@$1" +%Y-%m-%dT%H:%M:%SZ; }

random_hex16() { od -An -N16 -tx1 /dev/urandom | tr -d ' \n'; }

# One JSON line from key=value (a string) and key:=json (a JSON value). A
# value that is not JSON is kept as text: the line is the evidence of a sent
# transaction, so it must print whatever the CLI returned.
emit() {
  python3 - "$@" <<'PY'
import json, sys
line = {}
for arg in sys.argv[1:]:
    key, value = arg.split("=", 1)
    if key.endswith(":"):
        try:
            line[key[:-1]] = json.loads(value)
        except json.JSONDecodeError:
            line[key[:-1]] = value
    else:
        line[key] = value
print(json.dumps(line))
PY
}

# Ledger and close time of a submitted transaction, once Horizon has it;
# "null unknown" when it never does, or answers without them.
tx_meta() {
  local body
  for _ in 1 2 3 4 5 6 7 8 9 10; do
    if body="$(curl -fsS --max-time 10 -A "$USER_AGENT" "$HORIZON/transactions/$1" 2>/dev/null)"; then
      python3 -c 'import json,sys; t=json.loads(sys.argv[1]); print(int(t["ledger"]), t["created_at"])' "$body" 2>/dev/null \
        || echo "null unknown"
      return
    fi
    sleep 2
  done
  echo "null unknown"
}

# submit STEP SIGNER_ID CONTRACT FN ARGS…: sends (or, with DRY_RUN, simulates)
# and sets RETURN plus TX, the line's transaction fields. A sent one's link
# goes to stderr at once, before Horizon is polled. HASH_MISSING=1 when the
# CLI logged no signed hash: the line is still printed, then exit 3. After a
# send, a failed check calls sent_but, never fail: the line must print.
HASH_MISSING=0
submit() {
  local step="$1" signer="$2" contract="$3" account hash ledger created
  shift 3
  # Looked up before the send, so nothing after it can fail on the lookup.
  account="$(identity "$signer")"
  if [ "$DRY_RUN" = "yes" ]; then
    RETURN="$(stellar contract invoke --id "$contract" --network "$NETWORK" \
      --source-account "$account" --send=no -- "$@" 2>"$TMP/$step.log" | tail -n1)" \
      || { cat "$TMP/$step.log" >&2; fail "$step did not simulate"; }
    TX=("dry_run:=true" "source=$signer")
    return
  fi
  RETURN="$(stellar contract invoke --id "$contract" --network "$NETWORK" \
    --source-account "$signer" --send=yes -- "$@" 2>"$TMP/$step.log" | tail -n1)" \
    || { cat "$TMP/$step.log" >&2; fail "$step failed (if it was submitted, see $EXPERT/account/$account)"; }
  hash="$(sed -n 's/.*Signing transaction: \([0-9a-f]\{64\}\).*/\1/p' "$TMP/$step.log" | tail -n1)"
  if [ -z "$hash" ]; then
    HASH_MISSING=1
    TX=("source=$signer" "tx_hash:=null" "expert_url=$EXPERT/account/$account")
    return
  fi
  echo "✓ $step sent: $EXPERT/tx/$hash" >&2
  read -r ledger created < <(tx_meta "$hash")
  TX=("source=$signer" "tx_hash=$hash" "expert_url=$EXPERT/tx/$hash" "ledger:=$ledger" "created_at=$created")
}

# finish FIELD…: prints the line, then ends the run non-zero if the hash is
# missing (exit 3) or a check after the send failed (ERROR set: exit 1).
ERROR=""
finish() {
  emit "$@" ${ERROR:+"error=$ERROR"}
  if [ "$HASH_MISSING" = 1 ]; then
    echo "✗ submitted, but the CLI logged no transaction hash: take it from expert_url" >&2
  fi
  if [ -n "$ERROR" ]; then
    echo "✗ sent, but $ERROR" >&2
    exit 1
  fi
  if [ "$HASH_MISSING" = 1 ]; then
    exit 3
  fi
}

# sent_but ERROR FIELD…: a check after the send failed. The transaction is on
# chain all the same, so its line still prints, carrying ERROR, before the
# exit. In a dry run nothing was sent: a plain failure.
sent_but() {
  if [ "$DRY_RUN" = "yes" ]; then
    fail "$1"
  fi
  ERROR="$1"
  shift
  finish "$@"
}

TMP="$(mktemp -d)"
trap 'rm -rf "$TMP"' EXIT

COMMAND="${1:-}"
case "$COMMAND" in
  register-agent)
    [ "$#" -eq 1 ] || fail "$USAGE"
    OWNER="$(identity "$OWNER_ID")"
    VIEWER="$OWNER"
    REGISTRY="$(book agent_registry)"
    is_contract "$REGISTRY" || fail "no agent_registry id in $ADDR_FILE"
    if CURRENT="$(view "$REGISTRY" owner_of --id "$AGENT_ID" | unquote)"; then
      [ "$CURRENT" = "$OWNER" ] || fail "$AGENT_ID is registered to $CURRENT, not $OWNER_ID ($OWNER)"
      emit step=register-agent "agent_id=$AGENT_ID" "registry=$REGISTRY" "owner=$OWNER" \
        "skipped=already registered to $OWNER_ID"
      exit 0
    fi
    grep -q 'Error(Contract, #2)' "$TMP/view.log" \
      || { cat "$TMP/view.log" >&2; fail "could not read owner_of($AGENT_ID)"; }
    submit register-agent "$OWNER_ID" "$REGISTRY" register --owner "$OWNER" --id "$AGENT_ID" \
      --name "$AGENT_NAME" --skills "[\"$AGENT_SKILL\"]" --price "$AGENT_PRICE"
    finish step=register-agent "agent_id=$AGENT_ID" "registry=$REGISTRY" "owner=$OWNER" \
      "name=$AGENT_NAME" "skills:=[\"$AGENT_SKILL\"]" "price=$AGENT_PRICE" "${TX[@]}" "return:=$RETURN"
    ;;

  authorize)
    [ "$#" -eq 2 ] || fail "$USAGE"
    ASSET="$2"
    ESCROW="$(escrow_for "$ASSET")"
    PAYER="$(identity "$PAYER_ID")"
    VIEWER="$PAYER"
    TOKEN="$(view "$ESCROW" token | unquote)" || fail "$ESCROW did not answer token()"
    BALANCE="$(view "$TOKEN" balance --id "$PAYER" | unquote)" || fail "$TOKEN did not answer balance()"
    [ "$BALANCE" -ge "$AMOUNT" ] || fail "$PAYER_ID holds $BALANCE of $TOKEN, needs $AMOUNT"
    NONCE="$(random_hex16)"
    EXPIRES_AT="$(($(date +%s) + AUTH_TTL_SECS))"
    AUTH_ID="$(view "$ESCROW" auth_id_of --payer "$PAYER" --client_nonce "$NONCE" | unquote)" \
      || fail "$ESCROW did not answer auth_id_of()"
    submit authorize "$PAYER_ID" "$ESCROW" authorize --payer "$PAYER" --client_nonce "$NONCE" \
      --label "$LABEL" --max_amount "$AMOUNT" --expires_at "$EXPIRES_AT"
    SENT=("asset=$ASSET" "escrow=$ESCROW" "payer=$PAYER" "token=$TOKEN" "client_nonce=$NONCE"
      "max_amount=$AMOUNT" "expires_at:=$EXPIRES_AT" "${TX[@]}" "return:=$RETURN")
    [ "$(unquote <<<"$RETURN")" = "$AUTH_ID" ] \
      || sent_but "authorize returned $RETURN, auth_id_of() said $AUTH_ID" step=authorize "${SENT[@]}"
    finish step=authorize "auth_id=$AUTH_ID" "${SENT[@]}"
    ;;

  settle)
    [ "$#" -eq 3 ] || fail "$USAGE"
    ASSET="$2"
    AUTH_ID="$3"
    is_hex32 "$AUTH_ID" || fail "AUTH_ID must be 64 lowercase hex, got '$AUTH_ID'"
    ESCROW="$(escrow_for "$ASSET")"
    SETTLER="$(identity "$SETTLER_ID")"
    VIEWER="$SETTLER"
    [ "$SETTLER" = "$(book payment_escrow_v3_settler)" ] \
      || fail "$SETTLER_ID is $SETTLER, not the book's payment_escrow_v3_settler $(book payment_escrow_v3_settler)"
    ONCHAIN_SETTLER="$(view "$ESCROW" settler | unquote)" || fail "$ESCROW did not answer settler()"
    [ "$ONCHAIN_SETTLER" = "$SETTLER" ] || fail "$ESCROW's settler() is $ONCHAIN_SETTLER, not $SETTLER"
    AUTH="$(view "$ESCROW" authorization --auth_id "$AUTH_ID")" || fail "no authorization $AUTH_ID on $ESCROW"
    python3 -c '
import json, sys
auth, payout = json.loads(sys.argv[1]), int(sys.argv[2])
held = int(auth["max_amount"])
if auth["settled"] or auth["revoked"]:
    sys.exit("✗ the authorization is already settled or reclaimed")
if held < payout:
    sys.exit(f"✗ the authorization holds {held}, less than the {payout} payout")
' "$AUTH" "$PAYOUT"
    OWNER="$(identity "$OWNER_ID")"
    REGISTERED="$(view "$(book agent_registry)" owner_of --id "$AGENT_ID" | unquote)" \
      || fail "$AGENT_ID is not registered: run register-agent first"
    [ "$REGISTERED" = "$OWNER" ] || fail "$AGENT_ID is registered to $REGISTERED, not $OWNER_ID ($OWNER)"
    RETURNED="$(python3 -c 'import json,sys; print(int(json.loads(sys.argv[1])["max_amount"]) - int(sys.argv[2]))' "$AUTH" "$PAYOUT")"
    JOB_ID="$(random_hex16)"
    submit settle "$SETTLER_ID" "$ESCROW" settle --caller "$SETTLER" --auth_id "$AUTH_ID" \
      --job_id "$JOB_ID" --payouts "[{\"agent_id\":\"$AGENT_ID\",\"amount\":\"$PAYOUT\"}]"
    SENT=("asset=$ASSET" "escrow=$ESCROW" "auth_id=$AUTH_ID" "job_id=$JOB_ID" "agent_id=$AGENT_ID"
      "owner=$OWNER" "held=$PAYOUT" "returned=$RETURNED" "${TX[@]}" "return:=$RETURN")
    HOLD_ID="$(python3 -c 'import json,sys; (h,) = json.loads(sys.argv[1]); print(h)' "$RETURN")" \
      || sent_but "settle returned $RETURN, expected one hold id" step=settle "${SENT[@]}"
    RELEASE=()
    if [ "$DRY_RUN" != "yes" ]; then
      HOLD="$(view "$ESCROW" hold --hold_id "$HOLD_ID")" || {
        cat "$TMP/view.log" >&2
        sent_but "hold $HOLD_ID did not read back" step=settle "hold_id=$HOLD_ID" "${SENT[@]}"
      }
      RELEASE_AFTER="$(field "$HOLD" release_after)" && RELEASE_AFTER_UTC="$(utc "$RELEASE_AFTER")" \
        || sent_but "hold $HOLD_ID read back without a release time: $HOLD" step=settle "hold_id=$HOLD_ID" "${SENT[@]}"
      RELEASE=("release_after:=$RELEASE_AFTER" "release_after_utc=$RELEASE_AFTER_UTC")
    fi
    finish step=settle "hold_id=$HOLD_ID" "${SENT[@]}" "${RELEASE[@]}"
    ;;

  release)
    [ "$#" -eq 3 ] || fail "$USAGE"
    ASSET="$2"
    HOLD_ID="$3"
    is_hex32 "$HOLD_ID" || fail "HOLD_ID must be 64 lowercase hex, got '$HOLD_ID'"
    ESCROW="$(escrow_for "$ASSET")"
    VIEWER="$(identity "$RELEASER_ID")"
    HOLD="$(view "$ESCROW" hold --hold_id "$HOLD_ID")" || fail "no hold $HOLD_ID on $ESCROW"
    # HoldState travels as a u32: Held = 0. Anything else is already final or disputed.
    [ "$(field "$HOLD" state)" = "0" ] || fail "hold $HOLD_ID is in state $(field "$HOLD" state), not Held (0)"
    RELEASE_AFTER="$(field "$HOLD" release_after)"
    NOW="$(date +%s)"
    [ "$NOW" -ge "$RELEASE_AFTER" ] \
      || fail "the window is open until $(utc "$RELEASE_AFTER") ($((RELEASE_AFTER - NOW)) s left); nothing was submitted"
    submit release "$RELEASER_ID" "$ESCROW" release --hold_id "$HOLD_ID"
    finish step=release "asset=$ASSET" "escrow=$ESCROW" "hold_id=$HOLD_ID" \
      "owner=$(field "$HOLD" owner)" "amount=$(field "$HOLD" amount)" \
      "release_after:=$RELEASE_AFTER" "${TX[@]}" "return:=$RETURN"
    ;;

  show)
    [ "$#" -eq 3 ] || fail "$USAGE"
    ASSET="$2"
    HOLD_ID="$3"
    is_hex32 "$HOLD_ID" || fail "HOLD_ID must be 64 lowercase hex, got '$HOLD_ID'"
    ESCROW="$(escrow_for "$ASSET")"
    VIEWER="$(identity "$RELEASER_ID")"
    HOLD="$(view "$ESCROW" hold --hold_id "$HOLD_ID")" || fail "no hold $HOLD_ID on $ESCROW"
    RECEIPT="$(view "$ESCROW" receipt --hold_id "$HOLD_ID")" || fail "no receipt for $HOLD_ID on $ESCROW"
    STATE="$(field "$HOLD" state)"
    STATE_NAME="$(python3 -c 'import sys; print(["Held", "Disputed", "Released", "Resolved"][int(sys.argv[1])])' "$STATE")"
    emit step=show "asset=$ASSET" "escrow=$ESCROW" "hold_id=$HOLD_ID" "state=$STATE_NAME" \
      "release_after_utc=$(utc "$(field "$HOLD" release_after)")" "hold:=$HOLD" "receipt:=$RECEIPT"
    ;;

  *) fail "$USAGE" ;;
esac
