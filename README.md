# Orizon Agents — Smart Contracts (Stellar / Soroban)

Four Rust contracts that put the Orizon Agents stack on-chain:

## 🚀 Live deployment

| layer | live URL | source |
| --- | --- | --- |
| 🔗 **Soroban contracts** (this repo, Stellar mainnet + testnet) | 4 contracts deployed — [see addresses ↓](#current-testnet-deployment) | this repo |
| 🌐 **Frontend** (Vercel) | **https://orizon-agents-fe-stellar.vercel.app** | [Frontend repo](https://github.com/ALGOREX-PH/Orizon-Agents-FE-Stellar) |
| ⚙️ **Backend** (Render) | **https://orizon-agents-be-stellar.onrender.com** | [Backend repo](https://github.com/ALGOREX-PH/Orizon-Agents-BE-Stellar) |

**▸ See the contracts in action:** [open the dApp](https://orizon-agents-fe-stellar.vercel.app/app/orchestrator) → connect [Freighter](https://freighter.app) on **Test Net** → type `code a calculator web app` → **Authorize & Execute**. The trace ends with two real testnet transactions calling `PaymentEscrow.charge` and `AttestationRegistry.seal`, both linked to `stellar.expert`.

### Current testnet deployment

| contract | id |
| --- | --- |
| `AgentRegistry`        | [`CAPHXWU5…J3GQ`](https://stellar.expert/explorer/testnet/contract/CAPHXWU53UZUZJGV7IAE57NNMH3YYB5MTWO6YA53KKMXSFVLOITBJ3GQ) |
| `PaymentEscrow` (x402) | [`CBJPTMAP…525PI`](https://stellar.expert/explorer/testnet/contract/CBJPTMAPMGODGZCZ2IMEQSRUX3WGUXNMKDTNN2KMJ3NFGYZ5OJ5525PI) |
| `PaymentEscrow` v2     | [`CCNO5TEN…5VC4`](https://stellar.expert/explorer/testnet/contract/CCNO5TENCK3EK532I3OZLZ63323FEEULPAKJ74CUP3JZK3XQINRQ5VC4) |
| `PaymentEscrow` v3 XLM  | [`CDLGVMX3…B2NY`](https://stellar.expert/explorer/testnet/contract/CDLGVMX3U3VPZOWYVPVGBIRYNRETV5W7J5WVXL2BDZSNXQAAVEHHB2NY) |
| `PaymentEscrow` v3 USDC | [`CBU27OIS…TUUX`](https://stellar.expert/explorer/testnet/contract/CBU27OISDX3ESU7QZ576BOX5L7NTES4EBA34GXDI4P7NVAD5LXQJTUUX) |
| `AttestationRegistry`  | [`CBYUZKOE…HEGK`](https://stellar.expert/explorer/testnet/contract/CBYUZKOET43UXTBXZUJIBBJW5ODGD2J2AZVVXCR3QONGOCAHOXQQHEGK) |
| `ReputationLedger` (legacy v2, history, read-only once v3 takes the writes) | [`CDCSOBEV…22ZT`](https://stellar.expert/explorer/testnet/contract/CDCSOBEVZUPQZV5GV4D6KYHZCLNGW2KXY74RUHSZ3EZUXF34DPW422ZT) |
| `ReputationLedger` v3   | not yet deployed (`make deploy-ledger-v3`, S2-32) |
| Asset SAC (XLM)        | [`CDLZFC3S…CYSC`](https://stellar.expert/explorer/testnet/contract/CDLZFC3SYJYDZT7K67VZ75HPJVIEUVNIXF47ZG2FB2RMQQVU2HHGCYSC) |
| USDC SAC (Circle)      | [`CBIELTK6…DAMA`](https://stellar.expert/explorer/testnet/contract/CBIELTK6YBZJU5UP2WWQEUCYKLPU6AUNZ2BQ4WWFEIE3USCIHMXQDAMA), the escrow v3 USDC instance's token; recorded as `usdc_sac` with its deploy |

Admin: `GA7AI5TAJEZA27I666DSJC4MUJYBEWUYNNZWPU7R2ONA7IZQVO6R5OQV`

### Current mainnet deployment

| contract | id |
| --- | --- |
| `AgentRegistry`        | [`CBTJ3BXT…LTD4`](https://stellar.expert/explorer/public/contract/CBTJ3BXTMTA2PQLRTSAZHEWQRTBMNHYCOKY5WOIYAH36LT4HTN63LTD4) |
| `PaymentEscrow` (x402) | [`CBJCQBA4…5CNF`](https://stellar.expert/explorer/public/contract/CBJCQBA47Q3EQ7HC46GAWJPVM7KMD5KAEI5KG4FPYJFKR3NYB4QR5CNF) |
| `AttestationRegistry`  | [`CBLV6QGF…AAK4`](https://stellar.expert/explorer/public/contract/CBLV6QGFCMXBXHT62JZ7YH22NXW7MVBGV6TGOGX3OHY46GQGPYCTAAK4) |
| `ReputationLedger`     | [`CDFWQJY7…AXSX`](https://stellar.expert/explorer/public/contract/CDFWQJY72GPH7PEQVFGBDZESZNVRF6LQLVWU42CFMWPGRME5RWN5AXSX) |
| Asset SAC (XLM)        | [`CAS3J7GY…OWMA`](https://stellar.expert/explorer/public/contract/CAS3J7GYLGXMF6TDJBBYYSE3HQ6BBSMLNUQ34T6TZMYMW2EVH34XOWMA) |

Admin: `GA7AI5TAJEZA27I666DSJC4MUJYBEWUYNNZWPU7R2ONA7IZQVO6R5OQV`

---


| crate | purpose |
| --- | --- |
| `agent-registry` | ERC-8004-style identity, skills, price catalog |
| `reputation-ledger` | decayed, value-weighted rating evidence per agent (v2; legacy history, read-only once v3 takes the writes) |
| `reputation-ledger-v3` | ReputationLedger v3: every rating checked against an allow-listed escrow v3 receipt (agent, job, payer, weight from the receipt), payer-signed `rate`, refunded disputes. Interface and the legacy history path: [`docs/reputation-v3.md`](docs/reputation-v3.md) |
| `payment-escrow` | x402-style USDC escrow (v2): custody at authorize, per-operator payouts at settle, payer reclaim |
| `payment-escrow-v3` | escrow v3: custody at authorize, one hold per payout at settle, payer dispute inside a 24 h window, arbiter resolve, permissionless release after it. Deployed on testnet 24 Dec 2026 (S2-21). Interface: [`docs/escrow-v3-interface.md`](docs/escrow-v3-interface.md) |
| `escrow-v3-types` | `HoldState` and `HoldReceipt`, shared by escrow v3 and ReputationLedger v3 (not a contract) |
| `attestation-registry` | write-once workflow receipts (job_id → proof record) |

Target: **Stellar mainnet** (production) + **testnet**, Protocol 22+. Payments settle in **USDC** via the Stellar Asset Contract (SEP-41).

### ReputationLedger v2 (legacy: history, read-only)

The scorer-asserted ledger the backend writes today. Once ReputationLedger v3 takes the writes, it stays deployed as the history source and readers add its state to v3's ([`docs/reputation-v3.md`](docs/reputation-v3.md)).

Decayed, value-weighted, dispute-aware evidence store (Jøsang beta-reputation with a forgetting factor; ERC-8004 convention of raw evidence on-chain, complex aggregation off-chain):

- `submit(caller, agent_id, job_id, rating_0_to_100, weight, payer, kind)` — scorer-only. `weight` is the job's USDC value in stroops, capped at 100 USDC per rating; the `(agent, job)` replay guard lives in **persistent** storage (v1 kept it in temporary storage, which expires). `kind = "dispute"` also bumps the lifetime dispute counter.
- Evidence decays by λ = 0.925 per weekly epoch (≈ 9-week half-life), applied lazily; after 96 idle epochs it is fully forgotten. Lifetime `count` / `disputed` never decay.
- Views (all decay-to-now, read-only): `rep_state`, `avg_bps` (weighted mean, basis points), `rep_bps(prior_bps, prior_weight)` (Bayesian-smoothed toward a caller-supplied prior), `dispute_rate_bps`, `payer_weight` (cumulative per-payer stake for off-chain Sybil analysis).

### ReputationLedger v3

A new deployment beside the legacy ledger, which stays readable. Every write cross-calls an allow-listed PaymentEscrow v3 for the hold's `HoldReceipt` and takes the agent, job, payer and weight from it; nothing about the job is caller-supplied. See [`docs/reputation-v3.md`](docs/reputation-v3.md).

- `submit_for_receipt(caller, escrow, hold_id, rating, "auto")`: scorer-only automatic rating; refused while the hold is disputed.
- `rate(payer, escrow, hold_id, rating)`: the receipt's payer signs its own rating; refused for another payer, for an operator paying its own agent, and while the hold is disputed.
- `record_dispute(caller, escrow, hold_id)`: scorer-only, only for a dispute the arbiter refunded.
- Weight is `amount − refunded`, capped at 12 units (`MAX_WEIGHT`); one rating per hold and kind (`(escrow, hold_id, kind)` replay key); the admin allow-lists escrows, each probed for `version() == 3`.
- The decay math and the views are the legacy ledger's, so readers merge the two by adding their `RepState` fields.

`scripts/deploy_reputation_v3.sh` follows the escrow v3 deploy's checks: `EXPECTED_SHA256` from the CI wasm job, admin = the book's admin, scorer = the platform key, upload once, create by hash, verify by simulation and the on-chain sha256. It prints each transaction's link the moment it is sent, records the ledger in `addresses.json` before allow-listing the two escrows, and resumes when run again.

```bash
make preflight-ledger-v3 EXPECTED_SHA256=<ci sha256>   # sends nothing
make deploy-ledger-v3    EXPECTED_SHA256=<ci sha256>   # upload, create, allow XLM and USDC escrows
```

### PaymentEscrow v2

Frozen interface: [`docs/escrow-v2-interface.md`](docs/escrow-v2-interface.md). v1 (`CBJPTMAP…25PI`) can never settle on-chain: its `charge` moved funds out of the payer's balance under only the settler's signature, its settler was fixed at construction, and it paid the authorization's label rather than each step's operator. v2 fixes all three:

- `authorize(payer, agent_id, max_amount, expires_at)` — signature unchanged from v1. Moves `max_amount` from the payer into the contract's **custody** in the same invocation, so the payer's one auth entry covers the root call and its nested SAC `transfer`. `agent_id` is now only a label: the plan id being paid for (`pln_` + 8 hex). Rejects `max_amount <= 0` (BadAmount) and `expires_at <= now` (Expired).
- `settle(caller, auth_id, job_id, payouts)` — settler only. Up to 16 `Payout { agent_id, amount }`, each `> 0`, summing to at most `max_amount`. Pays each `owner_of(agent_id)` from custody with a receipt and a v1-shaped `charged` event (topic = the agent actually paid), returns the remainder to the payer, marks the authorization `settled`. An empty list is a full release. State is written before any transfer. **Not refused after `expires_at`**, so a long run still pays the operators it used; it is refused only for an unknown (NotFound), reclaimed (Revoked) or already-settled (Replay) authorization. A payout to an agent the registry does not hold reverts the whole settle with a host error.
- `reclaim(payer, auth_id)` — the payer takes the full `max_amount` back from an unsettled authorization, only once `now > expires_at` (Locked before then). After expiry, whichever of `settle` and `reclaim` lands first wins: the other gets Replay or Revoked.
- `set_settler(new_settler)` — admin only; the settler can be rotated without a redeploy.
- Views: `authorization`, `receipt`, `settler`, `admin`, `version` (= 2). `charge` and `revoke` are gone.
- Storage: the instance is kept at 30 days' TTL; every Auth and Receipt entry is extended to 30 days on each write and read, and an open authorization additionally for its whole window, so it cannot be archived before it is settled or reclaimed, including by a settle that lands after expiry.

The tests run every money path under an explicit authorization tree (`env.mock_auths`, asserted with `env.auths()`), never `mock_all_auths*`, against a real Stellar Asset Contract and the real AgentRegistry.

Deploy v2 alone on testnet, beside the existing contracts (reuses the registry and asset SAC in `addresses.json`, records `payment_escrow_v2` there, keeps v1's id as history):

```bash
make deploy-escrow-v2 SETTLER=G...        # SOURCE=admin by default; the source's address becomes the escrow admin
```

### PaymentEscrow v3 on testnet

Two instances of one wasm: `payment_escrow_v3_xlm` on the native SAC and `payment_escrow_v3_usdc` on Circle's testnet USDC SAC, both beside v1 and v2. Interface: [`docs/escrow-v3-interface.md`](docs/escrow-v3-interface.md).

`scripts/deploy_escrow_v3.sh` deploys one instance per run. `EXPECTED_SHA256` is the `orizon_payment_escrow_v3.wasm` line of the CI `wasm` job summary for the commit being deployed. Before anything is sent, the script checks:

- the token: the native SAC must be the book's `asset_sac`; the USDC SAC is derived again and must be `CBIELTK6…DAMA`, answering `name()` with Circle's asset;
- the role keys: admin is `SOURCE`'s address and must be the book's `admin` (v3 has no `set_admin`, so it is permanent), settler is `orizon-testnet-settler` (the live platform key, the book's v2 settler), arbiter is `orizon-arbiter`, and all three differ;
- the window (1 s to 30 days, default 86,400), and that a second instance shares the first's roles, window, wasm hash and asset keys in the book;
- that the local build's sha256 equals `EXPECTED_SHA256`.

It then uploads the wasm once (skipped when the code is already on chain), creates the instance with `deploy --wasm-hash` (the constructor runs inside that transaction, so there is no separate init), verifies `version`, `window_secs`, `admin`, `settler`, `arbiter` and `token` by simulation and the on-chain wasm's sha256, and only then adds the keys to `addresses.json`. `make preflight-escrow-v3` runs the same checks, then simulates the upload (and the create, once the code is on chain) and sends nothing.

```bash
make preflight-escrow-v3 ASSET=xlm EXPECTED_SHA256=<ci sha256>
make deploy-escrow-v3    ASSET=xlm EXPECTED_SHA256=<ci sha256>
make deploy-escrow-v3    ASSET=usdc EXPECTED_SHA256=<ci sha256>
```

After the deploys, add `<sha256>  orizon_payment_escrow_v3.wasm` to `deployed-wasm-hashes.txt`. CI then fails any change to the v3 bytes, and `scripts/check_wasm_hash_records.py` fails CI if that line and the book's `payment_escrow_v3_wasm_sha256` disagree. Never run `make deploy-test` once v2 or v3 is recorded: `deploy_testnet.sh` rewrites `addresses.json` and would drop their keys.

`scripts/smoke_escrow_v3.sh` runs a held settle and release with team wallets only. Each submit prints one JSON line with the transaction hash, its Stellar Expert link and its ledger, and names the link on stderr as soon as it is sent. If a check after the send fails, the line still prints with the problem in `error` and the script exits 1: the transaction is on chain, so do not send it again. `DRY_RUN=yes` simulates instead and sends nothing.

```bash
scripts/smoke_escrow_v3.sh register-agent              # once: s2_v3_smoke, owned by orizon-v3-agent-owner
scripts/smoke_escrow_v3.sh authorize usdc              # orizon-usdc-payer puts 1 USDC into custody → auth_id
scripts/smoke_escrow_v3.sh settle usdc <auth_id>       # orizon-testnet-settler holds 0.8 for 24 h; 0.2 goes back → hold_id
scripts/smoke_escrow_v3.sh release usdc <hold_id>      # orizon-load-sink, once the window closed (refused before)
scripts/smoke_escrow_v3.sh show usdc <hold_id>         # hold() and receipt(), read only
```

## One-time setup

```bash
rustup target add wasm32-unknown-unknown

# Easiest install: pre-built binary from GitHub releases
mkdir -p ~/.local/bin
curl -L https://github.com/stellar/stellar-cli/releases/download/v26.0.0/stellar-cli-26.0.0-x86_64-unknown-linux-gnu.tar.gz \
  | tar xz -C ~/.local/bin/
chmod +x ~/.local/bin/stellar
stellar --version                       # → stellar 26.x.x

# Identity (v26: no --global flag — identities are global by default)
stellar keys generate admin --network testnet --fund
stellar keys address admin              # your deployer G-address
```

> ⚠️ Don't `apt install seqan-apps`. Ubuntu's seqan-apps package ships
> an unrelated `stellar` binary that will shadow this one. If you've
> installed it, remove with `sudo apt remove --purge seqan-apps`.

## Common commands

```bash
make check         # cargo check --all
make test          # cargo test --all
make build         # stellar contract build → target/wasm32v1-none/release/*.wasm
make deploy-test   # deploys all four to testnet; writes addresses.json
make deploy-main   # deploys all four to mainnet (CONFIRM_MAINNET=yes guard); writes addresses.mainnet.json
make deploy-escrow-v2 SETTLER=G...  # deploys only PaymentEscrow v2 to testnet; adds payment_escrow_v2 to addresses.json
make preflight-escrow-v3 ASSET=xlm EXPECTED_SHA256=<ci sha256>  # checks and simulates one escrow v3 deploy; sends nothing
make deploy-escrow-v3 ASSET=xlm EXPECTED_SHA256=<ci sha256>     # deploys one escrow v3 instance (ASSET=xlm|usdc); adds its keys to addresses.json
make preflight-ledger-v3 EXPECTED_SHA256=<ci sha256>  # checks and simulates the ledger v3 deploy; sends nothing
make deploy-ledger-v3 EXPECTED_SHA256=<ci sha256>     # deploys ledger v3, records it, allow-lists both escrow v3 instances
scripts/smoke_escrow_v3.sh authorize usdc   # held settle and release smoke: register-agent, authorize, settle, release, show (DRY_RUN=yes simulates)
```

Per-network address books (`addresses.json` for testnet, `addresses.mainnet.json` for mainnet) are committed on purpose, not gitignored. They are the record of what is deployed, so a redeploy that changes a contract id shows up as a diff (see `.gitignore`).

## CI

`.github/workflows/ci.yml` runs on every pull request to `main` and every push to it, in three jobs:

- **fmt · clippy · test**: `cargo fmt --check`, `cargo clippy --locked` with warnings as errors, and `cargo test --locked --all`. The job then fails if the tests rewrote anything under `contract/*/test_snapshots`, or wrote a snapshot nobody committed: a changed snapshot is a behaviour change and is committed with the code that caused it.
- **wasm build + sha256**: `stellar contract build` on stellar-cli 26.0.0. The sha256 of every wasm goes to the job summary and a 90-day artifact. Then `sha256sum -c` against `deployed-wasm-hashes.txt` checks that the build still produces the exact escrow v2 and v3 bytes deployed on testnet. Last, the wasm budget tests (`cargo test --features wasm-budget`) run a 16-payout escrow v3 settle and the ledger v3 `submit_for_receipt` and `rate` on the wasm just built and check them against testnet's per-transaction limits.
- **keeper tests · address books**: the offline pytest for `scripts/` (the TTL keeper, and the escrow v3 deploy, ledger v3 deploy and smoke scripts run against a fake stellar-cli that refuses to send), a check that both address books declare their network and hold only well-formed `C…`/`G…` strkeys, and a check that every deployed hash the book records is the same line in `deployed-wasm-hashes.txt`.

The build is pinned so its hashes can be re-derived. `rust-toolchain.toml` names Rust 1.95.0 exactly, the workflow pins stellar-cli 26.0.0 (keep it equal to your local `stellar --version`), and `Cargo.lock` is committed. `make wasm-hashes` prints the same table on your machine. Never run a bare `cargo update` here. A dependency moves only in its own PR, which shows the new wasm hashes and why they changed.

## Storage lifetime (TTL)

Soroban archives a contract's instance, its wasm and each persistent entry once its TTL runs out, and a read of an archived entry fails until it is restored. The registries and the ledger extend what they touch (defect D-083):

- `AgentRegistry`, `ReputationLedger`, `AttestationRegistry`: every write and every read extends the instance (which carries the wasm) and the records involved to 180 days. That's the network maximum today, and the contracts clamp to whatever the live maximum is. An entry is only re-extended once it has less than 179 days left, so rent is paid at most about once a day per entry. Helpers: `orizon_shared::ttl`.
- `PaymentEscrow` v2: 30 days, see above.

Only a call inside a **submitted** transaction extends anything. The backend and the site read by simulation, which changes nothing on chain, and the contracts deployed before this change don't extend at all. Keep everything alive with the keeper script:

```bash
make ttl-check                     # read-only: every contract in addresses.json, before live-until, and the commands it would run
make ttl-extend SOURCE=ttl-keeper  # extends the instance, wasm and persistent entries that have < 150 days left, to ~173 days
python3 scripts/extend_ttl.py --help   # --restore-archived, --keys-file, --network mainnet --rpc-url …, thresholds
```

It finds each contract's persistent entries through the stellar.expert contract-data index and reads every live-until from Soroban RPC. `--keys-file` adds keys by hand, and `--no-discover` skips the index. Extending needs no contract role: any funded account can pay, so use a throwaway identity (`stellar keys generate ttl-keeper --network testnet --fund`). It's idempotent, and a run straight after another does nothing. Archived entries are reported and left alone unless `--restore-archived` is passed.

Run it on a schedule well inside the 150-day renew window, e.g. weekly from any machine that holds the identity:

```cron
# crontab -e   (Mondays 03:00 UTC)
0 3 * * 1  cd /path/to/Orizon-Agents-Smart-Contract-Stellar && python3 scripts/extend_ttl.py --apply --source ttl-keeper --quiet >> ~/orizon-ttl.log 2>&1
```

A systemd timer, or any scheduler with the identity in its stellar-cli keystore, works the same way. The repo deliberately ships no workflow for it.

The script itself needs only the standard library. Its tests use pytest and fake every RPC read and stellar-cli call, so they never touch a network or send a transaction:

```bash
python3 -m pip install pytest    # once, in any venv
python3 -m pytest scripts/tests
```

## Job lifecycle (on-chain)

```
authorize(payer, agent_id, max, expires)  → auth_id       ← PaymentEscrow (payer → custody)
settle(caller, auth_id, job_id, payouts)  → receipt_ids   ← PaymentEscrow (custody → each operator, rest → payer)
seal(caller, job_id, orchestrator,        → ()           ← AttestationRegistry
     intent_hash, agents, receipts, total_spent)
submit(caller, agent_id, job_id, rating,  → ()           ← ReputationLedger
       weight, payer, kind)
```

The backend (FastAPI + Agno) orchestrates the intent, calls these contracts in order, and streams the SSE trace to the frontend.

## Layout

```
contract/
  shared/                 # #[contracttype] structs shared across contracts
  agent-registry/
  reputation-ledger/      # legacy (v2): history, read-only once v3 takes the writes
  reputation-ledger-v3/   # ratings bound to escrow v3 receipts
  payment-escrow/
  payment-escrow-v3/      # held settlement, disputes, permissionless release
  escrow-v3-types/        # HoldState, HoldReceipt (escrow v3 + ledger v3)
  attestation-registry/
scripts/
  deploy_testnet.sh       # deploys everything, outputs addresses.json
  deploy_escrow_v2.sh     # PaymentEscrow v2 alone, beside the rest
  deploy_escrow_v3.sh     # one PaymentEscrow v3 instance per asset (pre-flight with PREFLIGHT=yes)
  deploy_reputation_v3.sh # ReputationLedger v3 and its escrow allow-list (pre-flight with PREFLIGHT=yes)
  smoke_escrow_v3.sh      # held settle and release on escrow v3, JSON lines out
  check_wasm_hash_records.py  # book and deployed-wasm-hashes.txt agree (CI)
  fund_accounts.sh        # friendbot for local test accounts
  extend_ttl.py           # storage-lifetime keeper (dry run by default)
  tests/                  # pytest for the scripts (offline, all I/O faked)
```

MVP contracts are **not upgradable**. Re-deploy on logic changes.
