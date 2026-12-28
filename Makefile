SHELL := /usr/bin/env bash

.PHONY: check build wasm-hashes test fmt clippy clean deploy-test deploy-main deploy-escrow-v2 preflight-escrow-v3 deploy-escrow-v3 preflight-ledger-v3 deploy-ledger-v3 ttl-check ttl-extend

check:
	cargo check --all

build:
	stellar contract build

# The same sha256 table CI publishes, so a deploy can be matched to a commit.
wasm-hashes:
	stellar contract build
	cd target/wasm32v1-none/release && sha256sum *.wasm

test:
	cargo test --all

fmt:
	cargo fmt --all

clippy:
	cargo clippy --all -- -D warnings

clean:
	cargo clean

deploy-test:
	bash scripts/deploy_testnet.sh

deploy-main:
	CONFIRM_MAINNET=yes NETWORK=mainnet bash scripts/deploy_testnet.sh

# Deploys ONLY PaymentEscrow v2 on testnet, against the registry and asset
# SAC already in addresses.json. SETTLER is required; SOURCE defaults to admin.
deploy-escrow-v2:
	@test -n "$(SETTLER)" || { echo "usage: make deploy-escrow-v2 SETTLER=G... [SOURCE=admin]"; exit 1; }
	SETTLER="$(SETTLER)" SOURCE="$(or $(SOURCE),admin)" bash scripts/deploy_escrow_v2.sh

# ONE PaymentEscrow v3 instance on testnet (ASSET=xlm|usdc), beside v1/v2.
# EXPECTED_SHA256 is the orizon_payment_escrow_v3.wasm line of the CI wasm
# job summary for this commit. The pre-flight checks and simulates
# everything and sends nothing; the deploy uploads once and creates the
# instance, and adds its keys to addresses.json.
preflight-escrow-v3:
	@test -n "$(ASSET)" -a -n "$(EXPECTED_SHA256)" || { echo "usage: make preflight-escrow-v3 ASSET=xlm|usdc EXPECTED_SHA256=<ci sha256> [SOURCE=admin]"; exit 1; }
	PREFLIGHT=yes ASSET="$(ASSET)" EXPECTED_SHA256="$(EXPECTED_SHA256)" SOURCE="$(or $(SOURCE),admin)" bash scripts/deploy_escrow_v3.sh

deploy-escrow-v3:
	@test -n "$(ASSET)" -a -n "$(EXPECTED_SHA256)" || { echo "usage: make deploy-escrow-v3 ASSET=xlm|usdc EXPECTED_SHA256=<ci sha256> [SOURCE=admin]"; exit 1; }
	PREFLIGHT=no ASSET="$(ASSET)" EXPECTED_SHA256="$(EXPECTED_SHA256)" SOURCE="$(or $(SOURCE),admin)" bash scripts/deploy_escrow_v3.sh

# ReputationLedger v3 on testnet, beside the legacy ledger, allow-listing
# the two escrow v3 instances in addresses.json. EXPECTED_SHA256 is the
# orizon_reputation_ledger_v3.wasm line of the CI wasm job summary for this
# commit. The scorer is the platform key (OD-D6). The pre-flight checks and
# simulates everything and sends nothing; the deploy prints each transaction
# as it sends it, records the ledger, and resumes when run again.
preflight-ledger-v3:
	@test -n "$(EXPECTED_SHA256)" || { echo "usage: make preflight-ledger-v3 EXPECTED_SHA256=<ci sha256> [SOURCE=admin]"; exit 1; }
	PREFLIGHT=yes EXPECTED_SHA256="$(EXPECTED_SHA256)" SOURCE="$(or $(SOURCE),admin)" bash scripts/deploy_reputation_v3.sh

deploy-ledger-v3:
	@test -n "$(EXPECTED_SHA256)" || { echo "usage: make deploy-ledger-v3 EXPECTED_SHA256=<ci sha256> [SOURCE=admin]"; exit 1; }
	PREFLIGHT=no EXPECTED_SHA256="$(EXPECTED_SHA256)" SOURCE="$(or $(SOURCE),admin)" bash scripts/deploy_reputation_v3.sh

# Storage lifetimes (D-083). ttl-check only reads; ttl-extend pays rent from
# SOURCE, a funded throwaway identity (no contract role needed).
ttl-check:
	python3 scripts/extend_ttl.py --quiet

ttl-extend:
	@test -n "$(SOURCE)" || { echo "usage: make ttl-extend SOURCE=ttl-keeper"; exit 1; }
	python3 scripts/extend_ttl.py --apply --source "$(SOURCE)"
