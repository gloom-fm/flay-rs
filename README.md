# flay_rs

Flay 2.14.5's duplication analysis, computed in Rust from Prism's syntax
tree. For any set of Ruby files, `flay_rs` returns the same `hashes`
(structural hash to nodes, in Flay's order, with each node's type, file, line
and mass), `masses`, `identical` and `total` as Flay 2.14.5 running under the
same Ruby version, and the same report items, summary and report text, with
any of Flay's options (`fuzzy`, `liberal`, `diff`, `filters`, `only`,
`summary`, `number`, `verbose`) and with its ERB plugin.

## Credit

The code in `flay_rs` was generated from the work of Ryan Davis:
[Flay](https://github.com/seattlerb/flay) 2.14.5, the Ruby gem whose
structural hashing, mass, pruning and reports it reproduces. All credit for
the design of that analysis goes to him.

`flay_rs` ports code from these projects, whose copyright holders keep
their rights under each project's license:

| Project | Copyright | License |
| --- | --- | --- |
| [Flay](https://github.com/seattlerb/flay) | Ryan Davis, Seattle.rb | MIT |
| [sexp_processor](https://github.com/seattlerb/sexp_processor) | Ryan Davis, seattle.rb | MIT |
| [ruby2ruby](https://github.com/seattlerb/ruby2ruby) | Ryan Davis, seattle.rb | MIT |
| [Erubi](https://github.com/jeremyevans/erubi) | kuwata-lab.com; Jeremy Evans | MIT |
| [Prism](https://github.com/ruby/prism) (`Prism::Translation::RubyParser`) | Ruby developers | MIT |
| [Ruby](https://github.com/ruby/ruby) (`sort_by`'s introsort) | Yukihiro Matsumoto | BSD-2-Clause |

The full notices are in `THIRD_PARTY_NOTICES.md`.

## How it works

Flay 2.14.5 parses each file with `Prism::Translation::RubyParser` (plus two
methods Flay patches in), then hashes the structure of every sexp in the
resulting ruby_parser tree. Unlike `flog_rs`, `flay-core` builds that tree:
Flay compares whole subtrees (`identical` uses `Sexp#==`) and hashes every
node, so there is no shortcut.

- `crates/flay-core/src/translate.rs` ports the translator, method by method,
  including the line each sexp gets and the exceptions it raises.
- `crates/flay-core/src/sexp.rs` holds the tree (an arena of 16-byte values
  with interned symbols) and ports `Sexp#mass`, `Sexp#==` (Ruby's `==` for
  every value the translator produces, `1 == 1.0` included) and Flay's
  `Sexp#structural_hash`.
- `crates/flay-core/src/lib.rs` ports `Flay#process_sexp`,
  `process_fuzzy`, conservative and liberal `prune`, the identical check and
  `update_masses`.
- `crates/flay-core/src/report.rs` ports `analyze`'s report items,
  `summary`, `report` and `n_way_diff`; `ruby_sort.rs` (a copy of
  `flog-core`'s) sorts as Ruby's `sort_by` does.
- `crates/flay-core/src/ruby2ruby.rs` ports Ruby2Ruby 2.6.2, which the
  `diff` report uses to print each node as Ruby.
- `crates/flay-core/src/matcher.rs` (and `matcher/`) ports `Flay#filter_sexp`
  and sexp_processor's `Sexp::Matcher` classes, with the part of Onigmo's
  regexps that `Sexp::Pattern` needs, for the `filters` option.
- `crates/flay-core/src/erb.rs` ports Flay's `flay_erb` plugin and the Erubi
  engine it uses.
- `ext/flay_rs/src/lib.rs` defines `FlayRs::Flay` and its result structs;
  `ext/flay_rs/src/filters.rs` hands the `Sexp::Matcher` objects in
  `option[:filters]` to `flay-core`.

## Layout

```
crates/flay-core/   engine: Prism tree -> ruby_parser sexp tree -> Flay state
crates/flay-cli/    flay-rs binary: JSON output, files parsed in parallel
ext/flay_rs/        Ruby binding (Magnus, rb_sys): FlayRs::Flay, the ::Flay API RubyCritic uses
lib/flay_rs.rb      loads the extension
parity/             oracle runner, comparer, fixtures, quirks
test/               Ruby tests: FlayRs::Flay against ::Flay on every fixture
```

`attach_comments.rs`, `ruby_format.rs` and `ruby_sort.rs` are copies of the
`flog-core` modules of the same names.

## Installing

As a Ruby gem (builds the extension with Cargo, so it needs Rust 1.85 or
later):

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

If bindgen reports `'stdarg.h' file not found`, libclang cannot find its own
headers; point it at them, for example
`BINDGEN_EXTRA_CLANG_ARGS="-I/usr/lib/clang/22/include"`.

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

The first form prints one analysis as JSON; `--dump` prints each file's
translated tree. `--ruby-version` matters: `Prism.parse` uses the running
Ruby's syntax, so under Ruby 3.3 `it` in a block is a method call and under
3.4 it is a local variable. The gem passes `RUBY_VERSION` automatically.

## Parity harness

```sh
cd parity && bundle install
./run.sh                       # fixtures (default)
./run.sh path/to/code ...      # any files or directories
MASS=4 ./run.sh                # another mass threshold
```

`run.sh` runs the real Flay (`oracle.rb`, pinned to flay 2.14.5 and prism
2.1.0) and `flay-rs` on the same files. It compares every file's translated
tree as text (every sexp, line and value), then one analysis of all the files
together: skipped files, `total`, and `hashes`, `masses` and `identical` with
their order.

Verified under Ruby 3.2.10 (fixtures and its standard library, 907 files)
and Ruby 3.3.14, with no differences on the fixtures, the Ruby
3.3 standard library (997 files) and every installed gem (20,520 files, 11,532
duplicate buckets). On the gems, `flay-rs` takes 2.2s and 1.5 GB; Flay takes
111s and 2.1 GB.

The parity harness also passes under Ruby 3.4.13 (standard library, 981
files) and Ruby 4.0.10 (727 files).

`parity/api_compare.rb` runs `::Flay` and `FlayRs::Flay` through the Ruby
API with any options (`--mass`, `--fuzzy`, `--liberal`, `--diff`, `--erb`,
`--verbose`, `--filter=MATCHER`) and compares hashes, masses, identical,
total, the items, the summary, the report text (and the exception the report
raises, if any) and the warnings. On the Ruby 3.3 standard library there are
no differences with `fuzzy` 1 to 3 and `liberal` at masses 4 to 32, with
`diff` (alone and with `fuzzy`), and with sets of filters; nor on every
installed gem (20,516 files) with `fuzzy` 1 and `liberal` at mass 16 (Flay
447s, `flay_rs` 21s). Flay's Ruby2Ruby raises on some nodes, which ends the
`diff` report early, so the `diff` report was also compared one standard
library directory at a time (103 reports, 12,323 lines) and one installed gem
at a time (414 reports, 335,329 lines), with no differences. `parity/run_erb.sh`
compares ERB files: no differences on the 1,728 `.erb` files found on the
development machine. `parity/ruby2ruby_run.sh` and `parity/matcher_run.sh`
compare the Ruby2Ruby and `Sexp::Matcher` ports on their own.

`QUIRKS.md` lists translator and Flay behavior matched on purpose;
`DIVERGENCES.md` lists the deliberate differences.

## License

MIT (see `LICENSE`). `flay_rs` ports code from Flay and other projects;
their notices are in `THIRD_PARTY_NOTICES.md`.
