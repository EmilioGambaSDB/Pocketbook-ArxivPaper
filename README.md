# Pocketbook-ArxivPaper (`arxiv2pb`)

Read arXiv papers on a PocketBook e-reader as crisp, reflowable, e-ink-native EPUB 3.3 books instead of squinting at two-column PDFs.

`arxiv2pb` is a **single self-contained Rust binary** (`< 10 MiB`, glibc-only, zero Python, zero Node.js, zero Cairo, `#![forbid(unsafe_code)]`).

```
arXiv ID / arxiv.org link / alphaxiv.org link / Zotero tag
        │
        ▼
arXiv Atom metadata + arXiv HTML (LaTeXML) ──► ar5iv HTML ──► PDF (fallback)
        │  (concurrent HTTPS-only, host-allowlisted, SSRF-hardened)
        ▼
e-ink pipeline: allowlist HTML5 sanitizer → mathra STIX Two Math (28em line-breaking)
  → 4-bit grayscale PNG equations & smart figures → popup footnotes → 1072×1448 cover
        │
        ▼
streaming EPUB 3.3 (0 epubcheck 5.1.0 errors/warnings) ──► Send-to-PocketBook SMTP
```

## Three ways to use it

| Trigger | How |
| --- | --- |
| **CLI** | `arxiv2pb convert 1706.03762 https://www.alphaxiv.org/abs/2312.00752 --send` |
| **GitHub Action** (phone friendly) | Actions → *Send paper to PocketBook* → *Run workflow* → paste IDs or links |
| **Zotero inbox** | Tag a paper `to-pocketbook` in Zotero. The hourly *Zotero inbox to PocketBook* workflow runs a 1-second `curl` pre-check, converts and mails pending papers, and re-tags them `sent-to-pocketbook` (or `pocketbook-failed`). |

Accepted inputs: `2401.12345`, `2401.12345v2`, `hep-th/9711200`, `arxiv.org/abs|pdf|html/...`,
`alphaxiv.org/abs|overview/...`, `ar5iv` links, `10.48550/arXiv.…` DOIs, and `arXiv:…` strings.

## One-time setup

1. **Send-to-PocketBook**: on the device or in [PocketBook Cloud](https://cloud.pocketbook.digital), enable
   Send-to-PocketBook and note your `…@pbsync.com` address. Add the address you send *from* to the allowed
   senders list (the first mail from a new sender must be confirmed).
2. **SMTP account** to send from (with Gmail/Outlook use an *app password*; port `465` uses SMTPS, all
   other ports require STARTTLS).
3. **GitHub secrets** (Settings → Secrets and variables → Actions → *New repository secret*):
   `POCKETBOOK_EMAIL`, `SMTP_HOST`, `SMTP_USERNAME`, `SMTP_PASSWORD` (optional: `SMTP_PORT` defaults to `587`, `SMTP_FROM` defaults to `SMTP_USERNAME`).
4. **Zotero (optional)**: at <https://www.zotero.org/settings/keys> copy your *userID* and create a key with
   library read + **write** access. Add secrets `ZOTERO_USER_ID` and `ZOTERO_API_KEY`. Tag names can be
   overridden with repository variables `ZOTERO_INBOX_TAG`, `ZOTERO_DONE_TAG`, `ZOTERO_FAILED_TAG`;
   `ZOTERO_COLLECTION` uses a collection key instead of a tag; `ZOTERO_GROUP_ID` targets a group library.

See [`.env.example`](.env.example) for every setting.

## Local install & usage

Download a prebuilt Linux binary from [GitHub Releases](https://github.com/EmilioGambaSDB/Pocketbook-ArxivPaper/releases), or build from source with Rust ≥ 1.92 (required by `arxiv2pb-pdf`'s `unpdf` dependencies; `arxiv2pb` itself builds on Rust ≥ 1.89):

```bash
cargo install --path crates/arxiv2pb-cli --locked
cargo install --path crates/arxiv2pb-pdf --locked # optional companion for local PDFs
cp .env.example .env                             # fill in credentials
arxiv2pb convert 1706.03762                      # writes out/Vaswani 2017 - Attention Is All You Need.epub
arxiv2pb convert 1706.03762 --send               # ...and mails it to PocketBook
arxiv2pb convert-file paper.html                 # saved LaTeXML or generic <article> HTML (downloads missing https images)
arxiv2pb convert-file paper.html --offline       # strictly offline local HTML conversion
arxiv2pb convert-file paper.pdf                  # delegates to sibling arxiv2pb-pdf (offline extraction)
arxiv2pb convert-file paper.pdf --online         # upgrades to arXiv/ar5iv HTML if page 1 has an explicit arXiv ID
arxiv2pb send out/*.epub                         # mail existing EPUB/PDF files
arxiv2pb zotero-sync --dry-run                   # list what the Zotero inbox would send
arxiv2pb zotero-sync --no-send                   # convert and re-tag without e-mailing
arxiv2pb zotero-sync --check-only                # print pending inbox count
```

### Conversion options

| Flag | Default | Description |
| --- | --- | --- |
| `-o, --output <DIR>` | `out` | Output directory |
| `--math-format <png\|svg\|mathml>` | `png` | 4-bit e-ink PNG (`png`), inline-linked SVG (`svg`), or native MathML (`mathml`) |
| `--mathml` | `false` | Shorthand for `--math-format mathml` |
| `--eq-max-width <EM>` | `28` | Automatic display-equation line-breaking width in `em` (`8..=200`) |
| `--max-figure-width <PX>` | `1400` | Maximum figure width in pixels (`100..=8192`) |
| `--color-figures` | `false` | Keep figures in full colour instead of smart e-ink grayscale |
| `--no-pdf` | `false` | Fail instead of falling back to the original PDF when HTML is unavailable |
| `--offline` | `false` | (`convert-file`) Do not download missing remote `https://` images in local HTML |
| `--online` | `false` | (`convert-file`) Upgrade local PDFs to arXiv/ar5iv HTML when page 1 has an explicit `arXiv:` ID |
| `--strict-latexml` | `false` | (`convert-file`) Require `.ltx_document` instead of falling back to `<article>`/`<main>`/`<body>` |
| `--title` / `--author` / `--published` | auto | (`convert-file`, single file) Override extracted metadata |
| `-v, --verbose` | `false` | Debug logging on `stderr` |

## Docker & Ubuntu USB workflow (`zenity`)

Build the lean distroless container (arXiv + local `.html`), and optionally the combined `--target pdf` image (adds `arxiv2pb-pdf` for local `.pdf` files):

```bash
docker build -t arxiv2pb:local .
docker build --target pdf -t arxiv2pb-pdf:local .   # optional, for local .pdf files
```

Run headless against a local folder (or directly against a mounted PocketBook USB path):

```bash
mkdir -p out
docker run --rm --user "$(id -u):$(id -g)" --read-only \
  -v "$PWD/out:/out" arxiv2pb:local convert -o /out 1706.03762 2312.00752
docker run --rm --user "$(id -u):$(id -g)" --read-only \
  -v "$PWD/papers:/in:ro" -v "$PWD/out:/out" arxiv2pb-pdf:local convert-file -o /out /in/paper.pdf
```

For a thin native Ubuntu Desktop UI (arXiv IDs/`.txt` lists, or local `.html`/`.pdf` files; choose an output or USB folder; toggle options):

```bash
sudo apt install zenity   # if not already installed
./tools/arxiv2pb-usb.sh
```

To add an app-grid launcher:

```bash
mkdir -p ~/.local/share/applications
sed "s|@REPO_ROOT@|$PWD|g" tools/arxiv2pb-usb.desktop.in \
  > ~/.local/share/applications/arxiv2pb-usb.desktop
```

## Development & verification

All checks share a single `Makefile` menu run identically by developers and CI:

```bash
make check        # fmt, pedantic clippy -D warnings, ast-grep boundaries, property/invariant tests
make audit        # cargo-deny CVEs/licenses/bans, SHA-pinned Actions, secret scan
make verify-e2e   # real CC-BY corpus EPUBs validated by W3C epubcheck 5.1.0 + loopback HTTP/SMTP + CLI E2E
make visual       # headless Chromium 1072x1448 e-ink screenshots + broken-image/overflow audit
make bench        # stripped binary size (<=10 MiB), glibc-only check, peak RSS (<=35 MiB), CPU/wall timings
```

Architecture decisions, security boundaries, and before/after benchmarks are documented in [docs/DECISIONS.md](docs/DECISIONS.md).
