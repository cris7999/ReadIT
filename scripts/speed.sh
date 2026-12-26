#!/usr/bin/env bash
# Compares the speed of the files here with another version, the last commit
# unless told: `scripts/speed.sh main~3`. It fails if something takes much
# longer. Both run in this machine and by turns, since times from another
# machine or moment say little.
set -euo pipefail
cd "$(dirname "$0")/.."

base=$(git rev-parse "${1:-HEAD}")
example=crates/readit-render/examples/speed.rs
work=$(mktemp -d)
trap 'git worktree remove --force "$work/base"; rm -rf "$work"' EXIT
git worktree add --quiet --detach "$work/base" "$base"
build_base() {
  cargo build --quiet --release -p readit-render --example speed \
    --manifest-path "$work/base/Cargo.toml" --target-dir target/speed
}

# Both measure the same, though the other version measured something else;
# unless this example uses what it does not have.
mkdir -p "$(dirname "$work/base/$example")"
cp "$example" "$work/base/$example"

cargo build --quiet --release -p readit-render --example speed
if ! build_base 2>/dev/null \
  && ! { git -C "$work/base" checkout --quiet -- "$example" && build_base; }; then
  echo "The version $base cannot be measured: nothing to compare."
  exit 0
fi
for _ in 1 2 3; do
  target/speed/release/examples/speed >>"$work/before"
  target/release/examples/speed >>"$work/now"
done

# Half more, and more than half a millisecond, is not chance.
awk '
  FNR == 1 { file++ }
  !((file, $1) in best) || $2 < best[file, $1] { best[file, $1] = $2 }
  file == 1 && !seen[$1]++ { names[++count] = $1 }
  END {
    printf "%-16s %9s %9s\n", "ms", "before", "now"
    for (i = 1; i <= count; i++) {
      before = best[1, names[i]]; now = best[2, names[i]]
      slow = now > before * 1.5 && now > before + 0.5
      failed += slow
      printf "%-16s %9.2f %9.2f%s\n", names[i], before, now, slow ? "  SLOWER" : ""
    }
    exit failed > 0
  }' "$work/before" "$work/now"
