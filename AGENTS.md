# AGENTS.md — Pocketbook-ArxivPaper (`arxiv2pb`)

## Workspace Boundaries (enforced by Cargo, Clippy, `cargo-deny`, and `ast-grep`)
- `crates/arxiv2pb-core` — Strictly sans-IO domain logic: `ArxivId`, HTML5 arena sanitizer/transformer, `mathra` math layout, `resvg` 4-bit grayscale PNG rasterizer & cover generator, streaming EPUB 3.3 writer. Zero networking crates, zero stdout/stderr printing.
- `crates/arxiv2pb-net` — Untrusted network boundary: SSRF-proof `SafeHttpClient` (`crates/arxiv2pb-net/src/policy.rs` is the sole allowed `ureq` caller), concurrent arXiv/ar5iv/figure fetcher, Zotero API v3 inbox, TLS-enforced `lettre` SMTP.
- `crates/arxiv2pb-cli` — Thin `clap` CLI (`arxiv2pb convert|send|zotero-sync`) and `.env` reader (`#![forbid(unsafe_code)]`).

## Validation Menu (shared by humans, agents, and CI)
- `make check` — Formatting, pedantic `clippy -D warnings`, `ast-grep` boundary rules, and fast property/invariant tests.
- `make audit` — `cargo-deny` (advisories, licenses, banned crates), SHA-pinned GitHub Actions, zero-legacy check, secret scan.
- `make verify-e2e` — Real CC-BY corpus EPUB conversion (PNG/SVG/MathML) validated by W3C `epubcheck 5.1.0` (0 errors, 0 warnings) + real loopback HTTP/SMTP & CLI E2E tests.
- `make visual` — Headless Chromium `1072×1448` e-ink screenshots + broken-image / horizontal-overflow DOM audit.
- `make bench` — Stripped release binary size (`≤ 10 MiB`, glibc-only), peak RSS (`≤ 35 MiB`), and CPU/wall benchmarks.

## Rules & References
- Never mock HTTP/SMTP/DOM in unit tests; add real-corpus, `proptest`, or loopback TCP tests instead.
- Never weaken `#![forbid(unsafe_code)]`, `clippy`, `deny.toml`, `ast-grep`, or `epubcheck` gates.
- Architecture rationale and measured benchmarks: `docs/DECISIONS.md`.
