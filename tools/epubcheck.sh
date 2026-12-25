#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
CACHE_DIR="${ROOT_DIR}/.cache/epubcheck"
VERSION="5.1.0"
ZIP_PATH="${CACHE_DIR}/epubcheck-${VERSION}.zip"
JAR_PATH="${CACHE_DIR}/epubcheck-${VERSION}/epubcheck.jar"
JAR_SHA_FILE="${JAR_PATH}.sha256"
URL="https://github.com/w3c/epubcheck/releases/download/v${VERSION}/epubcheck-${VERSION}.zip"
EXPECTED_SHA256="74a59af8602bf59b1d04266a450d9cdcb5986e36d825adc403cde0d95e88c9e8"

ensure_epubcheck() {
    mkdir -p "${CACHE_DIR}"
    exec 9>"${CACHE_DIR}/.lock"
    flock 9

    if [[ -f "${JAR_PATH}" && -f "${JAR_SHA_FILE}" ]]; then
        local cached_sha expected_jar_sha
        cached_sha="$(sha256sum "${JAR_PATH}" | awk '{print $1}')"
        expected_jar_sha="$(cat "${JAR_SHA_FILE}")"
        if [[ "${cached_sha}" == "${expected_jar_sha}" ]]; then
            return 0
        fi
        echo "Cached epubcheck.jar checksum mismatch; re-fetching..." >&2
        rm -rf "${CACHE_DIR}/epubcheck-${VERSION}" "${ZIP_PATH}"
    fi

    if [[ ! -f "${ZIP_PATH}" ]]; then
        echo "Downloading epubcheck v${VERSION}..." >&2
        local tmp_zip
        tmp_zip="$(mktemp "${CACHE_DIR}/epubcheck.XXXXXX.zip")"
        if ! curl -fsSL -o "${tmp_zip}" "${URL}"; then
            rm -f "${tmp_zip}"
            exit 1
        fi
        mv -f "${tmp_zip}" "${ZIP_PATH}"
    fi
    local actual_sha
    actual_sha="$(sha256sum "${ZIP_PATH}" | awk '{print $1}')"
    if [[ "${actual_sha}" != "${EXPECTED_SHA256}" ]]; then
        echo "SHA-256 mismatch for ${ZIP_PATH}: expected ${EXPECTED_SHA256}, got ${actual_sha}" >&2
        rm -f "${ZIP_PATH}"
        exit 1
    fi
    unzip -q -o "${ZIP_PATH}" -d "${CACHE_DIR}"
    sha256sum "${JAR_PATH}" | awk '{print $1}' > "${JAR_SHA_FILE}"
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
