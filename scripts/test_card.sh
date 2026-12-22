#!/usr/bin/env bash
# Tests the signing with a smart card, with a simulated one: SoftHSM.
# Usage: test_card.sh [libsofthsm2.so [softhsm2-util]]
set -euo pipefail
cd "$(dirname "$0")/.."
library="$(realpath "${1:-/usr/lib/softhsm/libsofthsm2.so}")"
util="${2:-softhsm2-util}"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
mkdir "$work/tokens"
printf 'directories.tokendir = %s\nobjectstore.backend = file\n' "$work/tokens" >"$work/softhsm2.conf"
export SOFTHSM2_CONF="$work/softhsm2.conf" READIT_PKCS11="$library"
"$util" --module "$library" --init-token --free --label Pruebas --so-pin 5678 --pin 1234
cargo test -p readit-sign -- --ignored
