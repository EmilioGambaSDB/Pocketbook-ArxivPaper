#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
CHROME="$(command -v google-chrome || command -v chromium || command -v chromium-browser || true)"
if [[ -z "$CHROME" ]]; then
  echo "error: google-chrome or chromium not found on PATH" >&2
  exit 1
fi

NO_BUILD=0
if [[ "${1:-}" == "--no-build" ]]; then
  NO_BUILD=1
fi

VIS_DIR="$ROOT/.cache/visual"
SHOT_DIR="$VIS_DIR/screenshots"
EPUB_DIR="$ROOT/.cache/e2e-epubs"
mkdir -p "$VIS_DIR" "$SHOT_DIR" "$EPUB_DIR"

TMP_FILES=()
cleanup() {
  local f
  for f in "${TMP_FILES[@]:-}"; do
    [[ -n "$f" ]] && rm -f "$f"
  done
}
trap cleanup EXIT INT TERM

PAPERS=(2312.00752 2612.15457 2612.15470)

if [[ "$NO_BUILD" -eq 0 ]]; then
  echo "==> Regenerating corpus PNG EPUBs via release bench_convert..."
  cargo build --release --locked -p arxiv2pb-core --example bench_convert --manifest-path "$ROOT/Cargo.toml"
  BENCH_BIN="$ROOT/target/release/examples/bench_convert"
  for id in "${PAPERS[@]}"; do
    "$BENCH_BIN" "$ROOT/tests/corpus/$id" "$EPUB_DIR/${id}_png.epub" png
  done
else
  for id in "${PAPERS[@]}"; do
    if [[ ! -f "$EPUB_DIR/${id}_png.epub" ]]; then
      echo "error: missing $EPUB_DIR/${id}_png.epub (omit --no-build)" >&2
      exit 1
    fi
  done
fi

audit_xhtml() {
  local xhtml="$1"
  local tmp="${xhtml%.xhtml}.__audit.xhtml"
  local errlog="${xhtml%.xhtml}.__chrome.err"
  TMP_FILES+=("$tmp" "$errlog")

  # Inject an XML-safe CDATA audit script before the first </body>.
  awk '
    !done && /<\/body>/ {
      script = "<script type=\"text/javascript\"><![CDATA[\n" \
        "window.addEventListener(\"load\", function() {\n" \
        "  var imgs = Array.prototype.slice.call(document.querySelectorAll(\"img\"));\n" \
        "  var broken = imgs.filter(function(i){ return !i.complete || i.naturalWidth === 0; }).map(function(i){ return i.getAttribute(\"src\"); });\n" \
        "  var cw = document.documentElement.clientWidth;\n" \
        "  var sw = document.documentElement.scrollWidth;\n" \
        "  var ov = Math.max(0, sw - cw);\n" \
        "  var d = document.createElement(\"div\");\n" \
        "  d.setAttribute(\"id\", \"__visual_audit__\");\n" \
        "  d.setAttribute(\"data-imgs\", String(imgs.length));\n" \
        "  d.setAttribute(\"data-broken\", String(broken.length));\n" \
        "  d.setAttribute(\"data-broken-list\", broken.join(\",\"));\n" \
        "  d.setAttribute(\"data-overflow\", String(ov));\n" \
        "  d.setAttribute(\"data-cw\", String(cw));\n" \
        "  d.setAttribute(\"data-sw\", String(sw));\n" \
        "  document.body.appendChild(d);\n" \
        "});\n" \
        "]]></script>"
      sub(/<\/body>/, script "</body>")
      done = 1
    }
    { print }
  ' "$xhtml" > "$tmp"

  local dom
  dom="$("$CHROME" \
    --headless=new \
    --disable-gpu \
    --no-sandbox \
    --disable-dev-shm-usage \
    --hide-scrollbars \
    --window-size=1072,1448 \
    --virtual-time-budget=3000 \
    --dump-dom \
    "file://$tmp" 2>"$errlog" || true)"
  rm -f "$tmp"

  local line
  line="$(printf '%s\n' "$dom" | grep -o '<div id="__visual_audit__"[^>]*>' | head -n 1 || true)"
  if [[ -z "$line" ]]; then
    echo "FAIL: $xhtml -> audit marker missing (XML parse or load failure)" >&2
    cat "$errlog" >&2 || true
    rm -f "$errlog"
    return 1
  fi
  rm -f "$errlog"
  local imgs broken overflow broken_list
  imgs="$(printf '%s' "$line" | sed -n 's/.*data-imgs="\([^"]*\)".*/\1/p')"
  broken="$(printf '%s' "$line" | sed -n 's/.*data-broken="\([^"]*\)".*/\1/p')"
  overflow="$(printf '%s' "$line" | sed -n 's/.*data-overflow="\([^"]*\)".*/\1/p')"
  broken_list="$(printf '%s' "$line" | sed -n 's/.*data-broken-list="\([^"]*\)".*/\1/p')"

  if [[ "${broken:-1}" -ne 0 ]]; then
    echo "FAIL: $xhtml -> $broken broken <img>(s): $broken_list" >&2
    return 1
  fi
  if [[ "${overflow:-999}" -gt 2 ]]; then
    echo "FAIL: $xhtml -> horizontal overflow ${overflow}px (> 2px) at 1072px width" >&2
    return 1
  fi
  printf "  OK  %-42s imgs=%-4s broken=0 overflow=%spx\n" "${xhtml#"$VIS_DIR/"}" "$imgs" "$overflow"
}

take_shot() {
  local xhtml="$1"
  local out_png="$2"
  local errlog="${out_png%.png}.__chrome.err"
  TMP_FILES+=("$errlog")
  if ! "$CHROME" \
    --headless=new \
    --disable-gpu \
    --no-sandbox \
    --disable-dev-shm-usage \
    --hide-scrollbars \
    --window-size=1072,1448 \
    --virtual-time-budget=3000 \
    --screenshot="$out_png" \
    "file://$xhtml" 2>"$errlog"; then
    cat "$errlog" >&2 || true
    rm -f "$errlog"
    return 1
  fi
  rm -f "$errlog"
  if [[ ! -s "$out_png" ]]; then
    echo "FAIL: screenshot missing or empty: $out_png" >&2
    return 1
  fi
  echo "  SHOT $(basename "$out_png") ($(stat -c '%s' "$out_png") bytes)"
}

failures=0
for id in "${PAPERS[@]}"; do
  epub="$EPUB_DIR/${id}_png.epub"
  dest="$VIS_DIR/$id"
  rm -rf "$dest"
  mkdir -p "$dest"
  unzip -q "$epub" -d "$dest"

  echo "==> Visual DOM audit: $id (1072x1448 PocketBook viewport)"
  for xhtml in "$dest/EPUB/cover.xhtml" "$dest/EPUB/front.xhtml" "$dest"/EPUB/ch*.xhtml; do
    [[ -f "$xhtml" ]] || continue
    if ! audit_xhtml "$xhtml"; then
      failures=$((failures + 1))
    fi
  done
done

echo "==> Capturing 1072x1448 e-ink screenshots..."
take_shot "$VIS_DIR/2312.00752/EPUB/cover.xhtml" "$SHOT_DIR/2312.00752_cover.png"
take_shot "$VIS_DIR/2312.00752/EPUB/front.xhtml" "$SHOT_DIR/2312.00752_front.png"
take_shot "$VIS_DIR/2312.00752/EPUB/ch03.xhtml"  "$SHOT_DIR/2312.00752_ch03_math.png"
take_shot "$VIS_DIR/2312.00752/EPUB/ch04.xhtml"  "$SHOT_DIR/2312.00752_ch04_figs.png"
take_shot "$VIS_DIR/2612.15457/EPUB/cover.xhtml" "$SHOT_DIR/2612.15457_cover.png"
take_shot "$VIS_DIR/2612.15457/EPUB/ch02.xhtml"  "$SHOT_DIR/2612.15457_ch02_math.png"
take_shot "$VIS_DIR/2612.15457/EPUB/ch05.xhtml"  "$SHOT_DIR/2612.15457_ch05_eqs.png"
take_shot "$VIS_DIR/2612.15470/EPUB/cover.xhtml" "$SHOT_DIR/2612.15470_cover.png"
take_shot "$VIS_DIR/2612.15470/EPUB/front.xhtml" "$SHOT_DIR/2612.15470_front.png"
take_shot "$VIS_DIR/2612.15470/EPUB/ch04.xhtml"  "$SHOT_DIR/2612.15470_ch04_figs.png"

if [[ "$failures" -ne 0 ]]; then
  echo "Visual audit FAILED with $failures chapter failure(s)." >&2
  exit 1
fi
echo "Visual audit PASSED: 0 broken images, 0 horizontal overflows across all corpus chapters."
