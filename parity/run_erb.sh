#!/usr/bin/env bash
# Runs erb_oracle.rb and `flay-rs --erb-dump` on the same ERB files and
# compares the records: the Ruby Flay::Erubi generates (or its exception)
# and the translated tree (or the reason Flay skips the file).
#
#   parity/run_erb.sh [FILE_OR_DIR...]     (default: parity/erb_fixtures)
#
# Directories are searched for *.erb files. Set OUT to keep the records
# somewhere other than a temporary directory, and JOBS for the number of
# oracle processes.
set -euo pipefail

here="$(cd "$(dirname "$0")" && pwd)"
root="$(dirname "$here")"
out="${OUT:-$(mktemp -d)}"
mkdir -p "$out"

if [ "$#" -eq 0 ]; then set -- "$here/erb_fixtures"; fi

files="$out/erb_files.txt"
for path in "$@"; do
  path="$(realpath "$path")"
  if [ -d "$path" ]; then find "$path" -name '*.erb' -type f; else echo "$path"; fi
done | sort > "$files"

(cd "$root" && cargo build --release -q -p flay-cli)

# Flay parses with the syntax of the Ruby running it, so pass the oracle's.
ruby_version="$(cd "$here" && bundle exec ruby -e 'print RUBY_VERSION')"

jobs="${JOBS:-$(nproc)}"
split -n "l/$jobs" "$files" "$out/erb_chunk."
for chunk in "$out"/erb_chunk.*; do
  (cd "$here" && bundle exec ruby erb_oracle.rb --files-from="$chunk" > "$chunk.oracle.jsonl") &
done
wait
cat "$out"/erb_chunk.*.oracle.jsonl > "$out/erb_oracle.jsonl"
rm -f "$out"/erb_chunk.*
"$root/target/release/flay-rs" --erb-dump --ruby-version="$ruby_version" --files-from="$files" > "$out/erb_ours.jsonl"

echo "== erb ($(wc -l < "$files") files)"
cd "$here" && bundle exec ruby erb_oracle.rb --compare "$out/erb_oracle.jsonl" "$out/erb_ours.jsonl"
