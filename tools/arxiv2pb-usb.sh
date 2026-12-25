#!/usr/bin/env bash
# Thin host-side Zenity UI for running the containerized arxiv2pb CLI on Ubuntu Desktop
# and writing EPUBs directly to a local folder or mounted PocketBook USB drive.
set -euo pipefail

IMAGE="${ARXIV2PB_IMAGE:-arxiv2pb:local}"
PDF_IMAGE="${ARXIV2PB_PDF_IMAGE:-arxiv2pb-pdf:local}"

for cmd in zenity docker; do
  if ! command -v "$cmd" >/dev/null 2>&1; then
    echo "error: required command '$cmd' not found on PATH" >&2
    exit 1
  fi
done

# 1. Choose input mode.
MODE="$(zenity --list --radiolist \
  --title="arxiv2pb" \
  --text="Choose input source:" \
  --column="" --column="Mode" \
  TRUE "arXiv / alphaXiv ID(s) or .txt list" \
  FALSE "Local .html or .pdf file" \
  --width=460 --height=220)" || exit 0

if [[ -z "${MODE:-}" ]]; then
  exit 0
fi

INPUT=""
IN_DIR=""
IN_BASE=""
IS_PDF=0
RUN_IMAGE="$IMAGE"

if [[ "$MODE" == "Local .html or .pdf file" ]]; then
  LOCAL_FILE="$(zenity --file-selection \
    --title="Select local .html / .htm / .pdf file" \
    --file-filter="HTML / PDF files (*.html *.htm *.pdf) | *.html *.htm *.pdf *.HTML *.HTM *.PDF" \
    --file-filter="All files | *")" || exit 0
  if [[ -L "$LOCAL_FILE" || ! -f "$LOCAL_FILE" ]]; then
    zenity --error --no-markup --title="arxiv2pb" \
      --text="Selected path must be a regular non-symlink file."
    exit 1
  fi
  IN_DIR="$(dirname "$LOCAL_FILE")"
  IN_BASE="$(basename "$LOCAL_FILE")"
  if [[ "${IN_BASE,,}" == *.pdf ]]; then
    IS_PDF=1
    RUN_IMAGE="$PDF_IMAGE"
  fi
else
  # Paste arXiv IDs/URLs, or leave blank and click OK to select a .txt batch file.
  INPUT="$(zenity --entry \
    --title="arxiv2pb" \
    --text="Enter arXiv ID(s) or URL(s), or leave blank to pick a .txt list:" \
    --width=540)" || exit 0

  if [[ -z "${INPUT//[[:space:]]/}" ]]; then
    FILE="$(zenity --file-selection \
      --title="Select .txt file of arXiv IDs/URLs" \
      --file-filter="Text files (*.txt) | *.txt" \
      --file-filter="All files | *")" || exit 0
    if [[ ! -f "$FILE" ]]; then
      zenity --error --no-markup --title="arxiv2pb" --text="Selected path is not a regular file."
      exit 1
    fi
    INPUT="$(tr '\r\n' '  ' < "$FILE")"
    if [[ -z "${INPUT//[[:space:]]/}" ]]; then
      zenity --error --no-markup --title="arxiv2pb" --text="Selected file is empty."
      exit 1
    fi
  fi
fi

if ! docker image inspect "$RUN_IMAGE" >/dev/null 2>&1; then
  REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
  if [[ "$IS_PDF" -eq 1 ]]; then
    BUILD_CMD="docker build --target pdf -t ${PDF_IMAGE} \"${REPO_ROOT}\""
  else
    BUILD_CMD="docker build -t ${IMAGE} \"${REPO_ROOT}\""
  fi
  zenity --error --no-markup --width=580 \
    --title="arxiv2pb" \
    --text="Docker image '${RUN_IMAGE}' not found.

Build it once with:
  ${BUILD_CMD}"
  exit 1
fi

# 2. Pick output directory (prefer removable USB mount if present).
DEFAULT_DIR="${HOME}/"
for root in "/media/${USER:-}" "/run/media/${USER:-}"; do
  if [[ -d "$root" ]]; then
    first_mount="$(find "$root" -mindepth 1 -maxdepth 1 -type d 2>/dev/null | head -n 1 || true)"
    if [[ -n "$first_mount" ]]; then
      DEFAULT_DIR="${first_mount}/"
      break
    fi
  fi
done

OUT_DIR="$(zenity --file-selection --directory \
  --title="Select output folder (or PocketBook USB folder)" \
  --filename="$DEFAULT_DIR")" || exit 0

# 3. Optional conversion flags.
if [[ "$MODE" == "Local .html or .pdf file" ]]; then
  if [[ "$IS_PDF" -eq 1 ]]; then
    OPTS="$(zenity --list --checklist \
      --title="arxiv2pb options" \
      --text="Choose optional conversion settings:" \
      --column="" --column="Flag" --column="Effect" \
      FALSE "--online" "Upgrade to arXiv HTML if page 1 has arXiv ID" \
      FALSE "--mathml" "Native MathML instead of 4-bit PNG" \
      FALSE "--color-figures" "Keep figures in full color" \
      --separator=" " --width=540 --height=250)" || exit 0
  else
    OPTS="$(zenity --list --checklist \
      --title="arxiv2pb options" \
      --text="Choose optional conversion settings:" \
      --column="" --column="Flag" --column="Effect" \
      FALSE "--offline" "Do not download missing remote images" \
      FALSE "--mathml" "Native MathML instead of 4-bit PNG" \
      FALSE "--color-figures" "Keep figures in full color" \
      --separator=" " --width=520 --height=250)" || exit 0
  fi
else
  OPTS="$(zenity --list --checklist \
    --title="arxiv2pb options" \
    --text="Choose optional conversion settings:" \
    --column="" --column="Flag" --column="Effect" \
    FALSE "--mathml" "Native MathML instead of 4-bit PNG" \
    FALSE "--color-figures" "Keep figures in full color" \
    FALSE "--no-pdf" "Fail instead of falling back to PDF" \
    --separator=" " --width=480 --height=250)" || exit 0
fi

FLAG_ARGS=()
if [[ -n "${OPTS:-}" ]]; then
  read -r -a FLAG_ARGS <<< "$OPTS"
fi

# 4. Run container read-only with host UID/GID ownership and show status.
LOG_FILE="$(mktemp)"
RC_FILE="$(mktemp)"
trap 'rm -f "$LOG_FILE" "$RC_FILE"' EXIT

DOCKER_ARGS=(
  run --rm
  --user "$(id -u):$(id -g)"
  --read-only
  -v "${OUT_DIR}:/out"
)
if [[ "$MODE" == "Local .html or .pdf file" ]]; then
  DOCKER_ARGS+=(-v "${IN_DIR}:/in:ro" "$RUN_IMAGE" convert-file "${FLAG_ARGS[@]}" -o /out -- "/in/${IN_BASE}")
else
  DOCKER_ARGS+=("$IMAGE" convert "${FLAG_ARGS[@]}" -o /out -- "$INPUT")
fi

(
  rc=0
  docker "${DOCKER_ARGS[@]}" >"$LOG_FILE" 2>&1 || rc=$?
  printf '%s' "$rc" > "$RC_FILE"
) &
WORK_PID=$!

(
  while kill -0 "$WORK_PID" 2>/dev/null; do
    echo "# Converting paper(s)..."
    sleep 0.4
  done
) | zenity --progress --pulsate --auto-close --no-cancel --title="arxiv2pb" --text="Converting paper(s)..." --width=360 || true

wait "$WORK_PID" || true
RC="$(cat "$RC_FILE" 2>/dev/null || echo 1)"

if [[ "$RC" -eq 0 ]]; then
  sync
  SUMMARY="$(tail -n 20 "$LOG_FILE")"
  zenity --info --no-markup --width=540 \
    --title="arxiv2pb — Done" \
    --text="Saved to: ${OUT_DIR}

${SUMMARY}

Safe to eject USB drive once copy completes."
else
  ERR="$(tail -n 30 "$LOG_FILE")"
  zenity --error --no-markup --width=580 \
    --title="arxiv2pb — Failed (exit ${RC})" \
    --text="${ERR}"
  exit "$RC"
fi
