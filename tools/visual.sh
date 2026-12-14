#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
CHROME="$(command -v google-chrome || command -v chromium || command -v chromium-browser || true)"
if [[ -z "$CHROME" ]]; then
  echo "error: google-chrome or chromium not found on PATH" >&2
  exit 1
fi

VIS_DIR="$ROOT/.cache/visual"
SHOT_DIR="$VIS_DIR/screenshots"
EPUB_DIR="$ROOT/.cache/e2e-epubs"
mkdir -p "$VIS_DIR" "$SHOT_DIR" "$EPUB_DIR"

PAPERS=(2312.00752 2612.15457 2612.15470)

# Ensure corpus EPUBs exist (generate via release bench_convert if absent).
need_gen=0
for id in "${PAPERS[@]}"; do
  if [[ ! -f "$EPUB_DIR/${id}_png.epub" ]]; then
    need_gen=1
  fi
done

if [[ "$need_gen" -eq 1 ]]; then
  echo "==> Generating corpus PNG EPUBs via release bench_convert..."
  cargo build --release -p arxiv2pb-core --example bench_convert --manifest-path "$ROOT/Cargo.toml"
  BENCH_BIN="$ROOT/target/release/examples/bench_convert"
  for id in "${PAPERS[@]}"; do
    "$BENCH_BIN" "$ROOT/tests/corpus/$id" "$EPUB_DIR/${id}_png.epub" png
  done
fi

audit_xhtml() {
  local xhtml="$1"
  local tmp="${xhtml%.xhtml}.__audit.xhtml"
  # Inject an XML-safe CDATA audit script right before </body>.
  awk '
    /<\/body>/ {
      print "<script type=\"text/javascript\"><![CDATA["
      print "window.addEventListener(\"load\", function() {"
      print "  var imgs = Array.prototype.slice.call(document.querySelectorAll(\"img\"));"
      print "  var broken = imgs.filter(function(i){ return !i.complete || i.naturalWidth === 0; }).map(function(i){ return i.getAttribute(\"src\"); });"
      print "  var cw = document.documentElement.clientWidth;"
      print "  var sw = document.documentElement.scrollWidth;"
      print "  var ov = Math.max(0, sw - cw);"
      print "  var d = document.createElement(\"div\");"
      print "  d.setAttribute(\"id\", \"__visual_audit__\");"
      print "  d.setAttribute(\"data-imgs\", String(imgs.length));"
      print "  d.setAttribute(\"data-broken\", String(broken.length));"
      print "  d.setAttribute(\"data-broken-list\", broken.join(\",\"));"
      print "  d.setAttribute(\"data-overflow\", String(ov));"
      print "  d.setAttribute(\"data-cw\", String(cw));"
      print "  d.setAttribute(\"data-sw\", String(sw));"
      print "  document.body.appendChild(d);"
      print "});"
      print "]]></script>"
    }
    { print }
  ' "$xhtml" > "$tmp"

  local dom
  dom="$("$CHROME" \
    --headless=new \
    --disable-gpu \
    --no-sandbox \
    --disable-dev-shm-usage \
    --window-size=1072,1448 \
    --virtual-time-budget=3000 \
    --dump-dom \
    "file://$tmp" 2>/dev/null || true)"
  rm -f "$tmp"

  local line
  line="$(printf '%s\n' "$dom" | grep -o '<div id="__visual_audit__"[^>]*>' | head -n 1 || true)"
  if [[ -z "$line" ]]; then
    echo "FAIL: $xhtml -> audit marker missing (XML parse or load failure)" >&2
    return 1
  fi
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
  "$CHROME" \
    --headless=new \
    --disable-gpu \
    --no-sandbox \
    --disable-dev-shm-usage \
    --hide-scrollbars \
    --window-size=1072,1448 \
    --virtual-time-budget=3000 \
    --screenshot="$out_png" \
    "file://$xhtml" 2>/dev/null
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
  # Audit cover, front, and all content chapters (skip nav.xhtml).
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
