#!/usr/bin/env bash
set -euo pipefail

export LC_ALL=C
export MALLOC_ARENA_MAX=2

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
OUT_DIR="$ROOT/.cache/bench-out"
mkdir -p "$OUT_DIR"

MAX_BIN_BYTES=$((10 * 1024 * 1024))
MAX_RSS_KB=35840
MAX_CORPUS_WALL_MS=2000
MAX_TYPICAL_NONFIG_MS=250
MAX_MEDIAN_NONFIG_MS=400

echo "==> Building release binary and offline benchmark runner..."
cargo build --release --locked --bin arxiv2pb --manifest-path "$ROOT/Cargo.toml"
cargo build --release --locked -p arxiv2pb-core --example bench_convert --manifest-path "$ROOT/Cargo.toml"

BIN="$ROOT/target/release/arxiv2pb"
BENCH="$ROOT/target/release/examples/bench_convert"

bin_bytes="$(stat -c '%s' "$BIN")"
bin_mib="$(awk -v b="$bin_bytes" 'BEGIN { printf "%.2f", b / 1048576.0 }')"
echo "==> Release binary: $BIN ($bin_bytes bytes / ${bin_mib} MiB; limit <= 10.00 MiB)"
if [[ "$bin_bytes" -gt "$MAX_BIN_BYTES" ]]; then
  echo "FAIL: stripped release binary exceeds 10 MiB ($bin_bytes > $MAX_BIN_BYTES)" >&2
  exit 1
fi

echo "==> Checking dynamic library linkage (glibc-only allowlist)..."
ldd_out="$(ldd "$BIN")"
printf '%s\n' "$ldd_out"
if printf '%s\n' "$ldd_out" | grep -q 'not found'; then
  echo "FAIL: unresolved shared library dependency in $BIN" >&2
  exit 1
fi
unexpected="$(printf '%s\n' "$ldd_out" | awk '{print $1}' | grep -vE '^(linux-vdso\.so\.1|libgcc_s\.so\.1|libm\.so\.6|libc\.so\.6|/lib64/ld-linux-x86-64\.so\.2|ld-linux-x86-64\.so\.2)$' || true)"
if [[ -n "$unexpected" ]]; then
  echo "FAIL: unexpected shared library dependency in $BIN: $unexpected" >&2
  exit 1
fi

TIME_BIN="$(command -v /usr/bin/time || true)"
if [[ -z "$TIME_BIN" ]]; then
  echo "error: /usr/bin/time is required for RSS/CPU benchmarking" >&2
  exit 1
fi

echo "==> Benchmarking committed CC-BY corpus (gate: RSS <= 35 MiB, wall < 2000 ms, typical non-figure < 250 ms, heavy median < 400 ms)..."
nonfig_times=()
typical_nonfig_ms=0
failures=0

require_int() {
  local label="$1" name="$2" val="$3"
  if ! [[ "$val" =~ ^[0-9]+$ ]]; then
    echo "FAIL: $label missing/invalid integer $name='$val'" >&2
    exit 1
  fi
}

run_one() {
  local dir="$1"
  local label="$2"
  local enforce="$3"
  local out_epub="$OUT_DIR/${label}.epub"
  local log="$OUT_DIR/${label}.time.log"

  if ! "$TIME_BIN" -v "$BENCH" "$dir" "$out_epub" png >"$log" 2>&1; then
    echo "FAIL: $label exited non-zero:" >&2
    cat "$log" >&2
    exit 1
  fi

  local line
  line="$(grep '^id=' "$log" | head -n 1 || true)"
  if [[ -z "$line" ]]; then
    echo "FAIL: $label missing benchmark summary line:" >&2
    cat "$log" >&2
    exit 1
  fi
  local rss_kb user_s sys_s wall_ms parse_ms cover_ms fig_ms math_ms write_ms epub_bytes math_failed
  rss_kb="$(awk -F': ' '/Maximum resident set size/ { print $2 }' "$log" | tr -d ' ')"
  user_s="$(awk -F': ' '/User time/ { print $2 }' "$log" | tr -d ' ')"
  sys_s="$(awk -F': ' '/System time/ { print $2 }' "$log" | tr -d ' ')"
  wall_ms="$(printf '%s\n' "$line" | sed -n 's/.*wall_ms=\([0-9.]*\).*/\1/p')"
  parse_ms="$(printf '%s\n' "$line" | sed -n 's/.*parse_ms=\([0-9]*\).*/\1/p')"
  cover_ms="$(printf '%s\n' "$line" | sed -n 's/.*cover_ms=\([0-9]*\).*/\1/p')"
  fig_ms="$(printf '%s\n' "$line" | sed -n 's/.*figures_ms=\([0-9]*\).*/\1/p')"
  math_ms="$(printf '%s\n' "$line" | sed -n 's/.*math_ms=\([0-9]*\).*/\1/p')"
  write_ms="$(printf '%s\n' "$line" | sed -n 's/.*write_ms=\([0-9]*\).*/\1/p')"
  epub_bytes="$(printf '%s\n' "$line" | sed -n 's/.*epub_bytes=\([0-9]*\).*/\1/p')"
  math_failed="$(printf '%s\n' "$line" | sed -n 's/.*math_failed=\([0-9]*\).*/\1/p')"

  require_int "$label" rss_kb "$rss_kb"
  require_int "$label" parse_ms "$parse_ms"
  require_int "$label" cover_ms "$cover_ms"
  require_int "$label" figures_ms "$fig_ms"
  require_int "$label" math_ms "$math_ms"
  require_int "$label" write_ms "$write_ms"
  require_int "$label" epub_bytes "$epub_bytes"
  require_int "$label" math_failed "$math_failed"
  if ! [[ "$wall_ms" =~ ^[0-9]+(\.[0-9]+)?$ ]]; then
    echo "FAIL: $label invalid wall_ms='$wall_ms'" >&2
    exit 1
  fi

  local nonfig_ms=$((parse_ms + cover_ms + math_ms + write_ms))
  local rss_mib cpu_ms epub_kb wall_int
  rss_mib="$(awk -v k="$rss_kb" 'BEGIN { printf "%.1f", k / 1024.0 }')"
  cpu_ms="$(awk -v u="$user_s" -v s="$sys_s" 'BEGIN { printf "%.0f", (u + s) * 1000.0 }')"
  epub_kb="$(awk -v b="$epub_bytes" 'BEGIN { printf "%.0f", b / 1024.0 }')"
  wall_int="${wall_ms%%.*}"

  printf "  %-18s wall=%6.1fms (nonfig=%3dms, figs=%4dms) cpu=%4sms rss=%5s MiB epub=%4s KB math_failed=%s\n" \
    "$label" "$wall_ms" "$nonfig_ms" "$fig_ms" "$cpu_ms" "$rss_mib" "$epub_kb" "$math_failed"

  if [[ "$enforce" = "1" ]]; then
    nonfig_times+=("$nonfig_ms")
    if [[ "$label" = "corpus_2612.15470" ]]; then
      typical_nonfig_ms="$nonfig_ms"
    fi
    if [[ "$rss_kb" -gt "$MAX_RSS_KB" ]]; then
      echo "FAIL: $label peak RSS ${rss_mib} MiB exceeds 35.0 MiB budget" >&2
      failures=$((failures + 1))
    fi
    if [[ "$wall_int" -ge "$MAX_CORPUS_WALL_MS" ]]; then
      echo "FAIL: $label wall time ${wall_ms} ms exceeds ${MAX_CORPUS_WALL_MS} ms gate" >&2
      failures=$((failures + 1))
    fi
    if [[ "$math_failed" -ne 0 ]]; then
      echo "FAIL: $label had $math_failed failed equations" >&2
      failures=$((failures + 1))
    fi
  fi
}

for id in 2312.00752 2612.15457 2612.15470; do
  run_one "$ROOT/tests/corpus/$id" "corpus_$id" 1
done

median_nonfig="$(printf '%s\n' "${nonfig_times[@]}" | sort -n | sed -n '2p')"
echo "==> Typical corpus paper (2612.15470, 129 eqs) non-figure pipeline: ${typical_nonfig_ms} ms (budget < ${MAX_TYPICAL_NONFIG_MS} ms)"
echo "==> Heavy-math corpus median (558/1064 eqs) non-figure pipeline: ${median_nonfig} ms (budget < ${MAX_MEDIAN_NONFIG_MS} ms)"
if [[ "$typical_nonfig_ms" -ge "$MAX_TYPICAL_NONFIG_MS" ]]; then
  echo "FAIL: typical corpus non-figure time ${typical_nonfig_ms} ms >= ${MAX_TYPICAL_NONFIG_MS} ms" >&2
  failures=$((failures + 1))
fi
if [[ "$median_nonfig" -ge "$MAX_MEDIAN_NONFIG_MS" ]]; then
  echo "FAIL: corpus median non-figure time ${median_nonfig} ms >= ${MAX_MEDIAN_NONFIG_MS} ms" >&2
  failures=$((failures + 1))
fi

if [[ -d "$ROOT/.cache/bench-papers" ]]; then
  echo "==> Local 5-paper baseline comparison (.cache/bench-papers/):"
  for id in 1706.03762 2312.00752 2401.04088 1207.0580 2612.15457; do
    if [[ -d "$ROOT/.cache/bench-papers/$id" ]]; then
      run_one "$ROOT/.cache/bench-papers/$id" "baseline_$id" 0
    fi
  done
fi

if [[ "$failures" -ne 0 ]]; then
  echo "Benchmark gate FAILED ($failures violation(s))." >&2
  exit 1
fi
echo "Benchmark gate PASSED."
