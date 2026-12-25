# Architecture Decisions & Empirical Benchmarks

## Confirmed Decisions

| # | Topic | Decision |
| --- | --- | --- |
| 1 | Implementation stack | Single self-contained Rust binary (`arxiv2pb`, Edition 2024, MSRV 1.89, `#![forbid(unsafe_code)]`, glibc-only, `rustls` + `ring`, zero Python / Node.js / Cairo / OpenSSL). |
| 2 | Workspace boundaries | 3 crates: `arxiv2pb-core` (sans-IO conversion), `arxiv2pb-net` (SSRF-proof HTTP, arXiv, Zotero, SMTP), `arxiv2pb-cli` (thin `clap` CLI). Enforced by Cargo, Clippy (`print_stdout`/`print_stderr`/`dbg_macro` denied in libs), `cargo-deny` (`wrappers` for `ureq`/`lettre`, `all-features = true`), and `ast-grep`. |
| 3 | Input normalization | Strict `ArxivId` newtype anchored at URL/prefix start (modern `YYMM.NNNNN[vN]`, legacy `cat/YYMMNNN[vN]`, arXiv/alphaXiv/ar5iv URLs, `10.48550/arXiv.*` DOIs, `arXiv:* [cat]`). |
| 4 | Conversion pipeline | Concurrent arXiv Atom metadata + arXiv HTML → ar5iv HTML (version stripped) → original PDF fallback (`--no-pdf` to disable). |
| 5 | Composable DOM & passes | `html5ever` slim `Vec<NodeId>` `dom/` guarded by linear-time `check_html_depth` (`≤ 512`) + strict iterative `XmlBuilder` (we audited and rejected `xmlwriter 0.1.0` because it does not escape `&` in text/attributes) + declarative `passes/` pipeline (`allowlist`, `latexml_media`, `sanitize`, `sanitize_foreign`, `equations`, `structure`, `nesting`, `footnotes`, `chapters`). Zero `<script>`, `on*`, raw `style`, or untrusted schemes. |
| 6 | Equations on e-ink | Pure-Rust `mathra` (STIX Two Math) 3-tier cascade (`strict MathML` → `strict LaTeX` → `tolerant best-of-two` → readable fallback) guarded by `MAX_MATH_DEPTH = 128` (MathML + LaTeX brace/`\left`/`\begin` depth), `28em` automatic display line-breaking, exact `em` + `vertical-align` metrics, speech `alt` text, fused single-pass `rayon` + `resvg` 4-bit grayscale PNG (`50 px/em`). Optional `--math-format svg\|mathml` (`--mathml`). |
| 7 | Figures & cover | Unified `BoxDownsampler` + `png4` nibble packer + streaming row-by-row PNG decode (`1-at-a-time` into `ZipWriter`, keeping peak RSS `≤ 35 MiB`); `png::Limits` 32 MiB + SVGZ/DTD/`feTurbulence`/`feConvolveMatrix`/`<use>` DAG guards; smart grayscale (4-bit PNG for diagrams/SVGs, grayscale JPEG q=82 for photos); deterministic `1072×1448` 4-bit PNG cover (`21.8–33.0 KB`, `≤ 35 KB`) using 211 KB embedded subsetted SIL OFL 1.1 fonts (`ArxivSans` / `ArxivSerif`, covering Latin-Extended & Greek). |
| 8 | Security & limits | HTTPS-only allowlisted hosts (`policy/url.rs`), `.proxy(None)`, isolated `test-loopback` (`policy/loopback.rs`), strict `2000::/3` IPv6 + IPv4 global-IP DNS resolver (blocks DNS rebinding/private/loopback/link-local/NAT64/Teredo/6to4 IPs), monotonic same-origin redirect latch (`≤ 5` hops, `PATCH` 301–303 → `GET` & cross-origin refusal, retry only `429`), bounded 16 KiB-chunk reads (HTML `≤ 32 MiB`, figure `≤ 15 MiB`, PDF/SMTP `≤ 20 MiB`), pre-decode pixel cap (`16,000,000` px), symlink/TOCTOU-safe SMTP attachments & CLI atomic writes & `.env` loader (`≤ 64 KiB`), `SecretString` credentials, fail-closed Zotero tag parsing + iterative 412 retries (`≤ 2`), strict `ldd` allowlist, SHA-pinned GitHub Actions. |
| 9 | Readability & verification | Deterministic Layer 2 readability gates enforced in `make check`: every production file `≤ 250 LOC` (51 files, `8,597` prod LOC, max 250 LOC), every function `≤ 60 LOC` and cognitive complexity `≤ 15` (`clippy.toml`). Zero mocked unit tests: committed CC-BY 4.0 real-paper corpus (`tests/corpus/`) validated by W3C `epubcheck 5.1.0 --failonwarnings` (0 errors, 0 warnings), `proptest` invariants, real loopback TCP HTTP/SMTP tests, headless Chromium `1072×1448` visual audit + screenshot inspection, `/usr/bin/time -v` benchmarks, and 21-vector black-box adversarial E2E re-verification. |

---

## Empirical Before / After Benchmarks (5 Real arXiv Papers, Offline Conversion, 2-vCPU Linux VM)

Legacy baseline: Python 3.12 + BeautifulSoup/lxml + Node.js 20 + `mathjax-full` + `cairosvg` + Pillow + EbookLib (`v0.1.0`).  
Rewrite: `arxiv2pb v0.2.0` (`--release`, `MALLOC_ARENA_MAX=2`, 4-bit grayscale PNG default, `Balanced` compression + `Sub` filter, 1-at-a-time streaming figure encoding).

| Paper | Equations / Figs | Python Wall (ms) | Rust Wall (ms) | Speedup | Rust Non-Fig Pipeline (ms) | Python Peak RSS (MiB) | Rust Peak RSS (MiB) | RSS Reduction | Python EPUB (KB) | Rust EPUB (KB) | EPUB Reduction |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| `1706.03762` (Attention) | 142 eqs / 8 figs (5 SVG) | 17,739 | 1,318 | **13.5×** | 115 | 165.1 | 20.0 | **8.3×** | 979 | 494 | **2.0×** |
| `2312.00752` (Mamba) | 558 eqs / 16 SVG figs | 17,048 | 1,154 | **14.8×** | 258 | 107.5 | 32.3 | **3.3×** | 2,364 | 923 | **2.6×** |
| `2401.04088` (Mixtral) | 52 eqs / 11 figs (6192px PNG) | 8,253 | 811 | **10.2×** | 55 | 201.1 | 23.8 | **8.4×** | 1,386 | 583 | **2.4×** |
| `1207.0580` (Dropout) | 72 eqs / 10 PNG figs | 4,250 | 208 | **20.4×** | 59 | 68.2 | 14.1 | **4.8×** | 1,049 | 456 | **2.3×** |
| `2612.15457` (Quantum Vacuum) | 1,064 eqs / 14 figs (13 SVG) | 20,239 | 913 | **22.2×** | 469 | 112.8 | 24.7 | **4.6×** | 2,495 | 1,387 | **1.8×** |

### Additional Measurements & Notes
- **Runtime / CI install footprint:** **9.73 MiB** (`10,204,664` bytes) single stripped binary (`glibc`-only allowlist: `linux-vdso.so.1`, `libgcc_s.so.1`, `libm.so.6`, `libc.so.6`, `ld-linux-x86-64.so.2`) vs **~110–350 MB** Python venv + `node_modules` + Node.js + Python + `libcairo2` (**~11×–36× smaller**).
- **Modularity & maintainability:** 51 focused production files (`8,597` prod LOC, max file `250` LOC; 0 functions `> 60` LOC; 0 functions with cognitive complexity `> 15`).
- **Math render accuracy:** **1,751 / 1,751 (100.0%)** clean equations across the 3 committed corpus papers (`2312.00752`: 558, `2612.15457`: 1,064, `2612.15470`: 129; `0` fallbacks).
- **W3C `epubcheck 5.1.0`:** **0 errors, 0 warnings** across all 9 corpus EPUBs (3 CC-BY 4.0 papers × `png` / `svg` / `mathml`). In `--mathml` mode, EPUB sizes are **338–512 KiB** (`2612.15470`: 338.2 KiB, `2312.00752`: 470.7 KiB, `2612.15457`: 512.1 KiB).
- **Performance breakdown & honest note on the 250 ms goal:** Typical raster-figure papers (`1207.0580`: **208 ms** end-to-end) and the non-figure HTML + math + cover + ZIP pipeline (`55–115 ms` on 52–142 eq papers; `258–263 ms` on 558-eq Mamba; `82 ms` on corpus `2612.15470`) beat the `< 250 ms` typical / `< 400 ms` heavy-median budgets decisively. On papers containing 5–16 author-supplied matplotlib/`pdf2svg` SVGs with 80–682 `<clipPath>` alpha masks per figure (`1706.03762`, `2312.00752`, `2401.04088`), CPU rasterization inside `resvg`/`tiny-skia` accounts for `752–1,199 ms` while keeping peak RSS strictly `≤ 32.3 MiB`.
- **Known documented trade-offs:** `FigureColor::Color` / interlaced PNG / GIF / WebP decode limits (`max_alloc = 64 MiB`) and `resvg` `<clipPath>`/`<mask>` secondary pixmaps can exceed 35 MiB RSS on worst-case 16 MP inputs; `deduplicate_ids` assumes inline non-math `<svg>` elements have already been rasterized; `nav.xhtml` is in `<spine>` (valid EPUB 3.3); bundled OFL fonts map `monospace` to proportional `ArxivSans` to keep the binary `< 10 MiB`; `cargo-deny` `multiple-versions = "warn"` emits transitive duplicate-crate warnings (`png`, `base64`, `syn`, `windows-sys`).
