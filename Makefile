.PHONY: check audit verify-e2e visual bench all

check:
	cargo fmt --all -- --check
	cargo clippy --workspace --all-targets --all-features -- -D warnings
	ast-grep scan
	cargo test --workspace

audit:
	cargo deny check
	@echo "==> Checking SHA-pinned GitHub Actions..."
	@! grep -rnE 'uses:[[:space:]]+[^#[:space:]]+@(v[0-9]|main|master)' .github/workflows/
	@echo "==> Scanning tracked files for secret patterns..."
	@! git grep -nE 'AKIA[0-9A-Z]{16}|-----BEGIN (RSA|EC|OPENSSH|PGP) PRIVATE KEY-----|ghp_[A-Za-z0-9]{36}'

verify-e2e:
	./tools/epubcheck.sh --ensure-only
	cargo test --release -p arxiv2pb-core --test corpus_epubcheck_e2e
	cargo test -p arxiv2pb-net --features test-loopback --test loopback_security_and_protocols
	cargo test -p arxiv2pb-cli --test cli_e2e

visual:
	./tools/visual.sh

bench:
	./tools/bench.sh

all: check audit verify-e2e visual bench
