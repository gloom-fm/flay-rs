#!/usr/bin/env bash
# Compares the Ruby source Flay's --diff report prints for every sexp
# (Ruby2Ruby, `ruby2ruby_oracle.rb`) with flay-core's port
# (`crates/flay-core/tests/ruby2ruby_parity.rs`).
#
#   parity/ruby2ruby_run.sh [FILE_OR_DIR...]     (default: parity/fixtures)
#
# Set FULL=1 to compare the full text instead of CRC32s, OUT to keep the
# records somewhere other than a temporary directory, and JOBS for the
# number of oracle processes. Exits 1 when the records differ.
set -euo pipefail

here="$(cd "$(dirname "$0")" && pwd)"
root="$(dirname "$here")"
out="${OUT:-$(mktemp -d)}"
mkdir -p "$out"

if [ "$#" -eq 0 ]; then set -- "$here/fixtures"; fi

files="$out/files.txt"
for path in "$@"; do
  path="$(realpath "$path")"
  if [ -d "$path" ]; then find "$path" -name '*.rb' -type f; else echo "$path"; fi
done | sort > "$files"

full_flag=()
if [ "${FULL:-0}" = 1 ]; then full_flag=(--full); fi

# Oracle: split across processes, concatenated in file order.
jobs="${JOBS:-$(nproc)}"
split -n "l/$jobs" -d -a 4 "$files" "$out/chunk."
for chunk in "$out"/chunk.[0-9][0-9][0-9][0-9]; do
  (cd "$here" && bundle exec ruby ruby2ruby_oracle.rb "${full_flag[@]}" --files-from="$chunk" > "$chunk.oracle") &
done
wait
cat "$out"/chunk.[0-9][0-9][0-9][0-9].oracle > "$out/oracle.txt"
rm -f "$out"/chunk.*

ruby_version="$(cd "$here" && bundle exec ruby -e 'print RUBY_VERSION')"
(cd "$root" && FLAY_RS_RUBY2RUBY_FILES="$files" FLAY_RS_RUBY2RUBY_OUT="$out/ours.txt" \
  FLAY_RS_RUBY2RUBY_FULL="${FULL:-0}" FLAY_RS_RUBY_VERSION="$ruby_version" \
  cargo test -q -p flay-core --release --test ruby2ruby_parity -- --ignored > /dev/null)

records="$(grep -vc '^# ' "$out/oracle.txt" || true)"
if cmp -s "$out/oracle.txt" "$out/ours.txt"; then
  echo "ruby2ruby: $records records, no differences"
else
  echo "ruby2ruby: differences ($out/oracle.txt vs $out/ours.txt):"
  diff "$out/oracle.txt" "$out/ours.txt" | head -40
  exit 1
fi
