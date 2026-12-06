#!/usr/bin/env bash
# Runs the oracle and flay-rs on the same files and compares the results.
#
#   parity/run.sh [FILE_OR_DIR...]     (default: parity/fixtures)
#
# First the translated tree of every file (one record per file), then one
# Flay analysis of all the files together. Set MASS for another mass
# threshold (default 16), OUT to keep the records somewhere other than a
# temporary directory, and JOBS for the number of oracle processes.
set -euo pipefail

here="$(cd "$(dirname "$0")" && pwd)"
root="$(dirname "$here")"
out="${OUT:-$(mktemp -d)}"
mass="${MASS:-16}"
mkdir -p "$out"

if [ "$#" -eq 0 ]; then set -- "$here/fixtures"; fi

files="$out/files.txt"
for path in "$@"; do
  path="$(realpath "$path")"
  if [ -d "$path" ]; then find "$path" -name '*.rb' -type f; else echo "$path"; fi
done | sort > "$files"

(cd "$root" && cargo build --release -q -p flay-cli)

# Flay parses with the syntax of the Ruby running it, so pass the oracle's.
ruby_version="$(cd "$here" && bundle exec ruby -e 'print RUBY_VERSION')"

# Trees: split across processes.
jobs="${JOBS:-$(nproc)}"
split -n "l/$jobs" "$files" "$out/chunk."
for chunk in "$out"/chunk.*; do
  (cd "$here" && xargs -d '\n' -a "$chunk" bundle exec ruby oracle.rb --dump > "$chunk.oracle.jsonl") &
done
wait
cat "$out"/chunk.*.oracle.jsonl > "$out/oracle_trees.jsonl"
rm -f "$out"/chunk.*
xargs -d '\n' -a "$files" "$root/target/release/flay-rs" --dump --ruby-version="$ruby_version" > "$out/ours_trees.jsonl"

echo "== trees"
trees=0
ruby "$here/compare.rb" --dump "$out/oracle_trees.jsonl" "$out/ours_trees.jsonl" || trees=$?

# One analysis of all the files, as one Flay instance.
(cd "$here" && bundle exec ruby oracle.rb --mass="$mass" --files-from="$files" > "$out/oracle_analysis.json")
"$root/target/release/flay-rs" --mass="$mass" --ruby-version="$ruby_version" --files-from="$files" > "$out/ours_analysis.json"

echo "== analysis (mass $mass)"
analysis=0
ruby "$here/compare.rb" "$out/oracle_analysis.json" "$out/ours_analysis.json" || analysis=$?

exit $(( trees || analysis ))
