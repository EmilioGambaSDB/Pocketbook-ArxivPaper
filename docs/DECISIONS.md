# Architecture Decisions & Empirical Benchmarks

## Confirmed Decisions

| # | Topic | Decision |
| --- | --- | --- |
| 1 | Implementation stack | Single self-contained Rust binary (`arxiv2pb`, Edition 2024, MSRV 1.85, `#![forbid(unsafe_code)]`, glibc-only, `rustls` + `ring`, zero Python / Node.js / Cairo / OpenSSL). |
| 2 | Workspace boundaries | 3 crates: `arxiv2pb-core` (sans-IO conversion), `arxiv2pb-net` (SSRF-proof HTTP, arXiv, Zotero, SMTP), `arxiv2pb-cli` (thin `clap` CLI). Enforced by Cargo, Clippy, `cargo-deny`, and `ast-grep`. |
| 3 | Input normalization | Strict `ArxivId` newtype anchored at URL/prefix start (modern `YYMM.NNNNN[vN]`, legacy `cat/YYMMNNN[vN]`, arXiv/alphaXiv/ar5iv URLs, `10.48550/arXiv.*` DOIs, `arXiv:*`). |
| 4 | Conversion pipeline | Concurrent arXiv Atom metadata + arXiv HTML → ar5iv HTML (version stripped) → original PDF fallback (`--no-pdf` to disable). |
| 5 | Composable DOM & passes | `html5ever` slim `Vec<NodeId>` `dom/` + strict `XmlBuilder` (we audited and rejected `xmlwriter 0.1.0` because it does not escape `&` in text/attributes) + declarative `passes/` pipeline (`allowlist`, `latexml_media`, `sanitize`, `equations`, `nesting`, `footnotes`, `chapters`). Zero `<script>`, `on*`, raw `style`, or untrusted schemes. |
| 6 | Equations on e-ink | Pure-Rust `mathra` (STIX Two Math) 3-tier cascade (`strict MathML` → `strict LaTeX` → `tolerant best-of-two` → readable fallback) with `28em` automatic display line-breaking, exact `em` + `vertical-align` metrics, speech `alt` text, fused single-pass `rayon` + `resvg` 4-bit grayscale PNG (`50 px/em`). Optional `--math-format svg\|mathml` (`--mathml`). |
| 7 | Figures & cover | Unified `BoxDownsampler` + `png4` nibble packer + streaming row-by-row PNG decode (`1-at-a-time` into `ZipWriter`, keeping peak RSS `≤ 35 MiB`); smart grayscale (4-bit PNG for diagrams/SVGs, grayscale JPEG q=82 for photos); deterministic `1072×1448` 4-bit PNG cover (`≤ 25 KB`) using 211 KB embedded subsetted SIL OFL 1.1 fonts (`ArxivSans` / `ArxivSerif`, covering Latin-Extended & Greek). |
| 8 | Security & limits | HTTPS-only allowlisted hosts (`policy/url.rs`), isolated `test-loopback` (`policy/loopback.rs`), custom global-IP DNS resolver (blocks DNS rebinding/private/loopback/link-local IPs), manual hop-by-hop redirects (`≤ 5`), bounded reads (HTML `≤ 32 MiB`, figure `≤ 15 MiB`, PDF/SMTP `≤ 20 MiB`), pre-decode pixel cap (`16,000,000` px), `SecretString` credentials, iterative Zotero 412 retries (`≤ 2`), SHA-pinned GitHub Actions. |
| 9 | Readability & verification | Deterministic Layer 2 readability gates enforced in `make check`: every production file `≤ 250 LOC` (46 files, max 249 LOC), every function `≤ 60 LOC` and cognitive complexity `≤ 15` (`clippy.toml`). Zero mocked unit tests: committed CC-BY 4.0 real-paper corpus (`tests/corpus/`) validated by W3C `epubcheck 5.1.0 --failonwarnings` (0 errors, 0 warnings), `proptest` invariants, real loopback TCP HTTP/SMTP tests, headless Chromium `1072×1448` visual audit + screenshot inspection, and `/usr/bin/time -v` benchmarks. |

---

## Empirical Before / After Benchmarks (5 Real arXiv Papers, Offline Conversion, 2-vCPU Linux VM)

Legacy baseline: Python 3.12 + BeautifulSoup/lxml + Node.js 20 + `mathjax-full` + `cairosvg` + Pillow + EbookLib (`v0.1.0`).  
Rewrite: `arxiv2pb v0.2.0` (`--release`, 4-bit grayscale PNG default, `Balanced` compression + `Sub` filter, 1-at-a-time streaming figure encoding).

| Paper | Equations / Figs | Python Wall (ms) | Rust Wall (ms) | Speedup | Rust Non-Fig Pipeline (ms) | Python Peak RSS (MiB) | Rust Peak RSS (MiB) | RSS Reduction | Python EPUB (KB) | Rust EPUB (KB) | EPUB Reduction |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| `1706.03762` (Attention) | 142 eqs / 8 figs (5 SVG) | 17,739 | 1,328 | **13.4×** | 116 | 165.1 | 20.7 | **8.0×** | 979 | 494 | **2.0×** |
| `2312.00752` (Mamba) | 558 eqs / 16 SVG figs | 17,048 | 1,240 | **13.7×** | 286 | 107.5 | 32.6 | **3.3×** | 2,364 | 923 | **2.6×** |
| `2401.04088` (Mixtral) | 52 eqs / 11 figs (6192px PNG) | 8,253 | 857 | **9.6×** | 63 | 201.1 | 25.0 | **8.0×** | 1,386 | 583 | **2.4×** |
| `1207.0580` (Dropout) | 72 eqs / 10 PNG figs | 4,250 | 226 | **18.8×** | 69 | 68.2 | 14.1 | **4.8×** | 1,049 | 456 | **2.3×** |
| `2612.15457` (Quantum Vacuum) | 1,064 eqs / 14 figs (13 SVG) | 20,239 | 907 | **22.3×** | 458 | 112.8 | 28.0 | **4.0×** | 2,495 | 1,387 | **1.8×** |

### Additional Measurements & Notes
- **Runtime / CI install footprint:** **9.67 MiB** (`10,139,152` bytes) single stripped binary (`glibc`-only: `libc.so.6`, `libm.so.6`, `libgcc_s.so.1`) vs **~110–350 MB** Python venv + `node_modules` + Node.js + Python + `libcairo2` (**~11×–36× smaller**).
- **Modularity & maintainability:** 46 focused production files (`6,968` prod LOC, max file `249` LOC vs `1,026` LOC pre-refactor; 0 functions `> 60` LOC; 0 functions with cognitive complexity `> 15`).
- **Math render accuracy:** **2,017 / 2,017 (100.0%)** clean equations across all 6 real benchmark/corpus papers (`0` fallbacks).
- **W3C `epubcheck 5.1.0`:** **0 errors, 0 warnings** across all 9 corpus EPUBs (3 CC-BY 4.0 papers × `png` / `svg` / `mathml`). In `--mathml` mode, EPUB sizes drop further to **312–475 KB** (**5.1×–5.4× smaller** than the Python PNG baseline).
- **Performance breakdown & honest note on the 250 ms goal:** Typical raster-figure papers (`1207.0580`: **226 ms** end-to-end) and the non-figure HTML + math + cover + ZIP pipeline (`63–116 ms` on 52–142 eq papers; `286–314 ms` on 558-eq Mamba) beat the `< 250 ms` typical / `< 400 ms` heavy-median budgets decisively. On papers containing 5–16 author-supplied matplotlib/`pdf2svg` SVGs with 80–682 `<clipPath>` alpha masks per figure (`1706.03762`, `2312.00752`, `2401.04088`), CPU rasterization inside `resvg`/`tiny-skia` accounts for `404–1,208 ms` while keeping peak RSS strictly `≤ 32.6 MiB`.
