# AGENTS.md — Pocketbook-ArxivPaper (`arxiv2pb`)

## Workspace Boundaries (enforced by Cargo, Clippy, `cargo-deny`, and `ast-grep`)
- `crates/arxiv2pb-core` — Strictly sans-IO domain logic: `ArxivId`, slim `Vec<NodeId>` HTML5 `dom/` + composable declarative `passes/`, `mathra` math layout, `resvg` 4-bit grayscale PNG rasterizer & cover generator (`raster/`), streaming EPUB 3.3 writer (`epub/`). Zero networking crates, zero stdout/stderr printing.
- `crates/arxiv2pb-net` — Untrusted network boundary: SSRF-proof `SafeHttpClient` (`crates/arxiv2pb-net/src/policy/` is the sole allowed `ureq` caller, with `test-loopback` isolated in `policy/loopback.rs`), concurrent arXiv/ar5iv/figure fetcher (`arxiv/`), Zotero API v3 inbox (`zotero/`), TLS-enforced `lettre` SMTP (`mail.rs`).
- `crates/arxiv2pb-cli` — Thin `clap` CLI (`cli.rs`, `commands.rs`, `output.rs`, `zotero_cmd.rs`, `dotenv.rs`, `envfile.rs`, `main.rs`; `#![forbid(unsafe_code)]`).

## Validation Menu (shared by humans, agents, and CI)
- `make check` — Formatting, production file length (`≤ 250` LOC/file), pedantic `clippy -D warnings` with `clippy.toml` (`≤ 60` LOC/fn, `≤ 15` cognitive complexity), `ast-grep` boundary rules, and fast property/invariant tests.
- `make audit` — `cargo-deny` (advisories, licenses, banned crates), SHA-pinned GitHub Actions, zero-legacy check, secret scan.
- `make verify-e2e` — Real CC-BY corpus EPUB conversion (PNG/SVG/MathML) validated by W3C `epubcheck 5.1.0` (0 errors, 0 warnings) + real loopback HTTP/SMTP & CLI E2E tests.
- `make visual` — Headless Chromium `1072×1448` e-ink screenshots + broken-image / horizontal-overflow DOM audit.
- `make bench` — Stripped release binary size (`≤ 10 MiB`, glibc-only), peak RSS (`≤ 35 MiB`), and CPU/wall benchmarks.

## Rules & References
- Never mock HTTP/SMTP/DOM in unit tests; add real-corpus, `proptest`, or loopback TCP tests instead.
- Never weaken `#![forbid(unsafe_code)]`, `clippy.toml`, `clippy`, `deny.toml`, `ast-grep`, `≤ 250 LOC` file gate, or `epubcheck` gates.
- Architecture rationale and measured benchmarks: `docs/DECISIONS.md`.
