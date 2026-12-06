#!/usr/bin/env bash
# Runs the matcher oracle (sexp_processor's Sexp::Matcher and Flay's
# filter_sexp) and flay-matcher-parity on the same inputs and compares them.
#
#   parity/matcher_run.sh [FILE...]     (default: parity/fixtures/*.rb)
#
# Set OUT to keep the records somewhere other than a temporary directory.
set -euo pipefail

here="$(cd "$(dirname "$0")" && pwd)"
root="$(dirname "$here")"
out="${OUT:-$(mktemp -d)}"
mkdir -p "$out"

files=()
for path in "$@"; do files+=("$(realpath "$path")"); done

(cd "$root" && cargo build -q -p flay-cli --bin flay-matcher-parity)

# Flay parses with the syntax of the Ruby running it, so pass the oracle's.
ruby_version="$(cd "$here" && bundle exec ruby -e 'print RUBY_VERSION')"

(cd "$here" && bundle exec ruby matcher_oracle.rb "${files[@]}" > "$out/oracle.jsonl" 2> /dev/null)
"$root/target/debug/flay-matcher-parity" --ruby-version="$ruby_version" "$out/oracle.jsonl" > "$out/ours.jsonl"
ruby "$here/matcher_compare.rb" "$out/oracle.jsonl" "$out/ours.jsonl"
