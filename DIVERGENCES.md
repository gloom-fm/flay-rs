# Deliberate differences from Flay 2.14.5

With any options, `hashes`, `masses`, `identical`, `total`, the report
items, summary and report text have no known differences. The items below are
outside the parity contract; each needs the owner's sign-off before release.

| Difference | Flay 2.14.5 | FlayRs | Status |
| --- | --- | --- | --- |
| `Flay.load_plugins` | Loads every installed `flay_*.rb` plugin and returns their names | `FlayRs::Flay.load_plugins` turns on Flay's own `flay_erb` plugin only (ported to Rust) and returns `["erb"]` | Awaiting sign-off |
| ERB files under a locale other than UTF-8 | `process_erb` reads the template with `File.read`, in `Encoding.default_external` | Reads the template as UTF-8 | Awaiting sign-off |
| Objects in `option[:filters]` | Any object with `satisfy?`; an object without it raises `NoMethodError` when the first sexp is checked | Only the `Sexp::Matcher` classes (not subclasses), holding modules and core values (nil, true, false, Integer, Float, Rational, Complex, Ranges of Integers, Symbol, String, Regexp). Any other object, a plain `Sexp` or `Array` included, raises `ArgumentError` when `process` starts, even where Flay would never call it | Awaiting sign-off |
| A `Sexp::Pattern` filter whose regexp uses look-behind, back-references, `\p{...}`, POSIX brackets, nested or intersected character classes, `\G`, `\K`, `\R`, `\X`, `\c`, absent operators, conditionals, the `a`, `d` or `u` options, or a multibyte encoding other than UTF-8 | Matched by Onigmo | `process` raises `NotImplementedError` when it starts | Awaiting sign-off |
| `diff` report: comments above `class`, `module` and `def` | Kept on the sexps from parsing | Read again from the file when the report is written; a file changed in between gives that file's new comments, a file removed in between raises `Errno::ENOENT` | Awaiting sign-off |
| `diff` report without the ruby2ruby gem | Prints `ruby2ruby is required for diff` for each node | Prints the code: Ruby2Ruby 2.6.2 is ported to Rust | Awaiting sign-off |
| Messages of `NoMethodError` raised by filters under Ruby 3.2, for a receiver other than nil, true or false | Ruby 3.2 names the receiver with `inspect`, for example `` for :a:Symbol `` | Ruby 3.3's wording, `for an instance of Symbol` | Awaiting sign-off |
| `parser: RubyParser` (`--legacy`) | Parses with the ruby_parser gem | Always parses as the default parser, `Prism::Translation::RubyParser`, does | Awaiting sign-off |
| `timeout` option | Parsing is wrapped in `Timeout.timeout(timeout)` | Accepted and ignored | Awaiting sign-off |
| Values in `Flay#hashes` | `Sexp` objects | `FlayRs::Node` structs with `sexp_type`/`first`, `file`, `line`, `mass`, `structural_hash` and `modified?`; no children | Awaiting sign-off |
| `total=`, `masses=`, `identical=` | Writers exist | Not defined; `mass_threshold=` is | Awaiting sign-off |
| A regexp literal that Prism accepts but Onigmo rejects, e.g. `/[b-a]/`, `/a{2,1}/`, `/(?<a>x)\k<b>/` | `Regexp.new` raises `RegexpError`; Flay skips the file | The file is processed. Ruby itself refuses to run such a file. | Awaiting sign-off |
| Invalid multibyte characters in a regexp in a source encoding other than UTF-8 (for example Shift_JIS) | `Regexp.new` raises; Flay skips the file | Not checked; the file is processed | Awaiting sign-off |
| `Rational == Float` inside sexps compared for `identical`, with a numerator or denominator above 2**53 | Ruby's exact `Rational#to_f` | `numerator.to_f / denominator.to_f` | Awaiting sign-off |
| Messages of exceptions other than syntax errors in the warnings for skipped files | Ruby's wording | Same exception class; the wording may differ | Awaiting sign-off |
| Ruby versions | Any | Parity verified under Ruby 3.2, 3.3, 3.4 and 4.0 | Awaiting sign-off |
