# flay-rs

> [!WARNING]
> This is a vibe coded, pseudo port of the [Flay](https://github.com/seattlerb/flay) Ruby gem. Use at your own risk. When things go right, credit goes to the authors this code is based on. When things go wrong, blame goes to you for installing it.

## Credit

The code in `flay-rs` was generated from Ryan Davis's work on [Flay](https://github.com/seattlerb/flay). All credit for the design of the analysis this is based on goes to him.

See `THIRD_PARTY_NOTICES.md`, for all notices.

## Layout

```
crates/flay-core/   engine: Prism tree -> ruby_parser sexp tree -> Flay state
crates/flay-cli/    flay-rs binary: JSON output, files parsed in parallel
ext/flay_rs/        Ruby binding (Magnus, rb_sys): FlayRs::Flay, the ::Flay API RubyCritic uses
lib/flay_rs.rb      loads the extension
parity/             oracle runner, comparer, fixtures, quirks
test/               Ruby tests: FlayRs::Flay against ::Flay on every fixture
```

## Installing

The Ruby gem builds the extension with Cargo, so you will need Rust 1.85 or later.

As a Ruby gem:

```sh
gem install flay_rs
```

As a Rust library or the `flay-rs` binary:

```sh
cargo add flay-core
cargo install flay-cli
```

## Building

Rust 1.85 or later (magnus 0.9 requires it) and Ruby 3.1 or later.

```sh
bundle install
bundle exec rake compile     # builds lib/flay_rs/flay_rs.so
bundle exec rake test        # compares with the real flay gem
cargo test && cargo clippy --all-targets
cargo build --release -p flay-cli
```

If `bindgen` reports `'stdarg.h' file not found`, `libclang` cannot find its own headers. You'll need to point it at them, for example (use the path of your installed clang):

```bash
export BINDGEN_EXTRA_CLANG_ARGS="-I/usr/lib/clang/22/include"
```

Ruby 3.2's headers also need `-include stdbool.h` there with clang 22.

## Ruby API

```ruby
require "flay_rs"

FlayRs::Flay.load_plugins          # ["erb"]: process .erb files, as Flay.run does
flay = FlayRs::Flay.new(mass: 16)   # Flay.default_options, merged: fuzzy:, liberal:, diff:, filters:...
flay.process(*paths)                # parse in parallel, process in order
items = flay.analyze                # prune, identical, masses; sorted items
flay.hashes        # { structural_hash => [FlayRs::Node, ...] }
flay.masses        # { structural_hash => mass }
flay.identical     # { structural_hash => true/false }
flay.total
flay.summary       # { file => score }
flay.report        # Flay's report text, to $stdout or the IO given

FlayRs::Flay::DEFAULT_IGNORE        # ".flayignore"
FlayRs::FLAY_COMPAT                 # "2.14.5"
```

`FlayRs::Node` has the fields Flay's results read from a sexp: `sexp_type`
(also `first`), `file`, `line`, `mass`, `structural_hash` and `modified`
(also `modified?`, true for the nodes the `fuzzy` option made).

## CLI

```sh
flay-rs [--mass=N] [--ruby-version=V] [--files-from=LIST] PATHS...
flay-rs --dump [--ruby-version=V] [--files-from=LIST] PATHS...
```

`--dump` prints each file's translated tree instead of the analysis.

## Parity harness

```sh
cd parity && bundle install
./run.sh                       # fixtures (default)
./run.sh path/to/code ...      # any files or directories
MASS=4 ./run.sh                # another mass threshold
```

`run.sh` runs both the original Flay gem (`oracle.rb`) and `flay-rs` on the same files, then `compare.rb` diffs every file's translated tree and one analysis of all the files together.

On parity:
- `parity/api_compare.rb` compares `::Flay` and `FlayRs::Flay` through the Ruby API, with any options
- `parity/run_erb.sh` compares ERB files
- `parity/ruby2ruby_run.sh` and `parity/matcher_run.sh` compare the Ruby2Ruby and `Sexp::Matcher` ports on their own
- `parity/QUIRKS.md` lists behavior from Flay we're intentionally matching
- `DIVERGENCES.md` lists intentional differences

## License

MIT (see `LICENSE`). `flay-rs` ports code from Flay and other projects. Their notices are in `THIRD_PARTY_NOTICES.md`.
