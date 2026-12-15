.PHONY: check audit verify-e2e visual bench all

check:
	cargo fmt --all -- --check
	@echo "==> Checking production Rust file length (<= 250 LOC)..."
	@bad=0; for f in $$(find crates -path '*/src/*.rs' | sort); do n=$$(wc -l < "$$f"); if [ "$$n" -gt 250 ]; then echo "FAIL: $$f has $$n lines (> 250)"; bad=1; fi; done; exit $$bad
	cargo clippy --workspace --all-targets --all-features -- -D warnings
	ast-grep scan
	cargo test --lib --workspace
	cargo test -p arxiv2pb-core --test id_and_filename_props --test html_invariants --test raster_and_cover
	cargo test -p arxiv2pb-net --test loopback_security_and_protocols
	cargo test -p arxiv2pb-cli --test cli_e2e

audit:
	cargo deny check
	@echo "==> Checking SHA-pinned GitHub Actions..."
	@! grep -rnE 'uses:[[:space:]]+[^#[:space:]]+@(v[0-9]|main|master)' .github/workflows/
	@echo "==> Checking zero legacy Python/Node manifests or scripts..."
	@! git ls-files '*.py' '*package.json' '*package-lock.json' 'pyproject.toml' | grep -q .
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
