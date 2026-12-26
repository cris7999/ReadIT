#!/usr/bin/env bash
# Compares the files here with another version, the last commit unless told,
# with real files and with pages made to be slow: `scripts/measure.sh main`.
# It fails if a pixel or a letter changes. docs/M6.md tells where the files
# come from; the variable CORPUS says where they are. With QUICK=1 it runs them
# once and leaves out the slow pages: enough to see if something changes, but
# not to tell small differences of time.
set -euo pipefail
cd "$(dirname "$0")/.."

corpus="${CORPUS:-$HOME/readit-corpus/pdf.js/test/pdfs}"
base=$(git rev-parse "${1:-HEAD}")
examples=crates/readit-render/examples
work=$(mktemp -d)
trap 'git worktree remove --force "$work/base"; rm -rf "$work"' EXIT
git worktree add --quiet --detach "$work/base" "$base"
build_base() {
  cargo build --quiet --release -p readit-render --example corpus --example traps \
    --manifest-path "$work/base/Cargo.toml" --target-dir target/speed
}

cargo build --quiet --release -p readit-render --example corpus --example traps
# Both measure the same, though the other version measured something else;
# unless these examples use what it does not have.
mkdir -p "$work/base/$examples"
cp "$examples"/*.rs "$work/base/$examples/"
if ! build_base 2>/dev/null; then
  git -C "$work/base" checkout --quiet -- "$examples"
  build_base
fi

rounds=3
if [ -n "${QUICK:-}" ]; then rounds=1; fi
# By turns, and one at a time: they use every core.
for _ in $(seq "$rounds"); do
  target/speed/release/examples/corpus "$corpus" >>"$work/before"
  target/release/examples/corpus "$corpus" >>"$work/now"
done

if [ -z "${QUICK:-}" ]; then
  # No more than 6 GB: without a limit, one of them could leave the machine
  # without memory.
  traps() {
    ulimit -v 6000000
    for name in $("$1/traps"); do
      timeout 60 "$1/traps" "$name" 2>/dev/null || echo "$name failed failed failed"
    done
  }
  for _ in 1 2; do
    (traps target/speed/release/examples) >>"$work/traps-before"
    (traps target/release/examples) >>"$work/traps-now"
  done
fi

# The best time of each page, and their sum.
awk '
  FNR == 1 { file++ }
  { page = $1 " " $2; pages[page] }
  { if ((file, page) in hash && hash[file, page] != $3) unsteady[page]; hash[file, page] = $3 }
  { for (i = 4; i <= 6; i++) if (!((file, page, i) in best) || $i < best[file, page, i]) best[file, page, i] = $i }
  END {
    for (page in pages) {
      count++
      for (i = 4; i <= 6; i++) for (f = 1; f <= 2; f++) sum[f, i] += best[f, page, i]
      if (page in unsteady) { print "UNSTEADY " page; failed++ }
      else if (hash[1, page] != hash[2, page]) { print "CHANGED " page; failed++ }
    }
    split("- - - read draw text", names)
    printf "%-16s %9s %9s %8s\n", count " pages, ms", "before", "now", "change"
    for (i = 4; i <= 6; i++) {
      printf "%-16s %9.0f %9.0f %+7.1f%%\n", names[i], sum[1, i], sum[2, i], (sum[2, i] / sum[1, i] - 1) * 100
    }
    if (failed) print failed " pages are not the same"
    exit failed > 0
  }' "$work/before" "$work/now" && same=true || same=false

if [ -n "${QUICK:-}" ]; then $same; exit; fi
awk '
  FNR == 1 { file++ }
  !($1 in seen) { seen[$1]; names[++count] = $1 }
  { for (i = 2; i <= 4; i++) if (!((file, $1, i) in best) || $i < best[file, $1, i]) best[file, $1, i] = $i }
  END {
    printf "\n%-16s %17s %17s %17s\n", "traps", "read, ms", "draw, ms", "memory, MB"
    for (n = 1; n <= count; n++) {
      printf "%-16s", names[n]
      for (i = 2; i <= 4; i++) printf " %17s", best[1, names[n], i] " > " best[2, names[n], i]
      print ""
    }
  }' "$work/traps-before" "$work/traps-now"
$same
