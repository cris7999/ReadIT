#!/usr/bin/env bash
# The quality gate. CI runs exactly this; run it locally before pushing.
set -euo pipefail

cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
