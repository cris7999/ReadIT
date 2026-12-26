#!/usr/bin/env bash
# How long the window takes to show a page of real files: when it opens one,
# when it goes to the next page, when it goes to one far away and when it goes
# through a long file without a rest; and, with some of them, when the zoom
# grows and when the page moves with that zoom. It is the whole window but for
# the screen: neither the graphics card nor the start of the program count.
# The variable CORPUS says where the files are.
set -euo pipefail
cd "$(dirname "$0")/.."

export CORPUS="${CORPUS:-$HOME/readit-corpus/pdf.js/test/pdfs}"
times=$(mktemp)
trap 'rm -f "$times"' EXIT
cargo test --quiet --release -p readit-app -- --ignored --exact --nocapture \
  viewer::tests::times_of_real_files >"$times"

printf '%-6s %6s %8s %8s %8s %8s\n' ms times half '95 %' '99 %' most
for kind in open next far hurry zoom move; do
  grep "^$kind" "$times" | sort -t$'\t' -k2 -g | awk -F'\t' -v kind="$kind" '
    { time[NR] = $2 }
    function part(p) { i = int(NR * p + 0.999); return time[i < 1 ? 1 : i] }
    END {
      printf "%-6s %6d %8.1f %8.1f %8.1f %8.1f\n",
        kind, NR, part(0.5), part(0.95), part(0.99), time[NR]
    }'
done
for kind in open next far hurry zoom move; do
  printf '\nSlowest, %s:\n' "$kind"
  grep "^$kind" "$times" | sort -t$'\t' -k2 -gr | head -n 6 | awk -F'\t' '{ printf "%8.1f  %s\n", $2, $3 }'
done
