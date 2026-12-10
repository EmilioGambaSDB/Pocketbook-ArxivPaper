#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
CACHE_DIR="${ROOT_DIR}/.cache/epubcheck"
VERSION="5.1.0"
ZIP_PATH="${CACHE_DIR}/epubcheck-${VERSION}.zip"
JAR_PATH="${CACHE_DIR}/epubcheck-${VERSION}/epubcheck.jar"
URL="https://github.com/w3c/epubcheck/releases/download/v${VERSION}/epubcheck-${VERSION}.zip"
EXPECTED_SHA256="74a59af8602bf59b1d04266a450d9cdcb5986e36d825adc403cde0d95e88c9e8"

ensure_epubcheck() {
    if [[ ! -f "${JAR_PATH}" ]]; then
        mkdir -p "${CACHE_DIR}"
        if [[ ! -f "${ZIP_PATH}" ]]; then
            echo "Downloading epubcheck v${VERSION}..." >&2
            curl -fsSL -o "${ZIP_PATH}" "${URL}"
        fi
        local actual_sha
        actual_sha="$(sha256sum "${ZIP_PATH}" | awk '{print $1}')"
        if [[ "${actual_sha}" != "${EXPECTED_SHA256}" ]]; then
            echo "SHA-256 mismatch for ${ZIP_PATH}: expected ${EXPECTED_SHA256}, got ${actual_sha}" >&2
            rm -f "${ZIP_PATH}"
            exit 1
        fi
        unzip -q -o "${ZIP_PATH}" -d "${CACHE_DIR}"
    fi
}

ensure_epubcheck

if [[ "${1:-}" == "--ensure-only" ]]; then
    java -jar "${JAR_PATH}" --version
    exit 0
fi

if [[ $# -eq 0 ]]; then
    echo "Usage: $0 [--ensure-only | <file.epub> ...]" >&2
    exit 2
fi

for epub in "$@"; do
    echo "==> epubcheck: ${epub}"
    java -jar "${JAR_PATH}" --failonwarnings "${epub}"
done
