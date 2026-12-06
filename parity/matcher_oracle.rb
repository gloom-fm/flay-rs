# frozen_string_literal: true

# Oracle for Flay's `filters` option: Sexp::Matcher.parse, satisfy? and
# Flay#filter_sexp, run by the reference sexp_processor 4.17.6 and Flay 2.14.5.
# Writes JSON lines that `flay-matcher-parity` (crates/flay-cli/src/bin)
# recomputes from their inputs; `matcher_run.sh` compares the two.
#
#   bundle exec ruby matcher_oracle.rb FILE... > oracle.jsonl
#
# Records ("section" says which):
#   subjects  the Strings the regexp records match, each "ENCODING:HEX"
#   parse     "source": Sexp::Matcher.parse's input; "result": the object it
#             returns, serialized (matcher_serializer.rb), or "error"
#   regexp    "filter": a parse source or "serialized" DSL filter whose
#             satisfy? is called with each subject; "results": 1, 0 or E
#             (raised) per subject, "errors": the distinct exceptions
#   unsupported  "filter": a DSL regexp filter flay-core cannot convert;
#             "error_class": NotImplementedError
#   to_s      "path": a file; "values": to_s of every non-sexp element of its
#             tree in pre-order, "ascii:HEX" or "ENCODING:HEX"
#   filter    "path" and "filters" (each {"source"} or {"serialized"});
#             "satisfy": satisfy? of the only filter for the root and every
#             sexp below it in pre-order (1, 0 or E), "errors"; "tree": the
#             tree after Flay#filter_sexp (oracle.rb's dump format), "=" when
#             nothing changed, or "error"

$VERBOSE = nil
require "json"
require "flay"
require_relative "matcher_serializer"

# oracle.rb's tree dump format.
def escaped(string)
  text = string.bytes.map { |byte| byte.chr.match?(/\A[A-Za-z0-9_]\z/) ? byte.chr : format("\\x%02X", byte) }.join
  text += "%#{string.encoding.name}" unless string.bytes.all? { |byte| byte < 128 }
  text
end

def dump(value)
  case value
  when Sexp then "(@#{value.line}#{value.map { |element| " #{dump(element)}" }.join})"
  when nil then "nil"
  when true then "true"
  when false then "false"
  when Symbol then ":#{escaped(value.to_s)}"
  when String then "\"#{escaped(value)}"
  when Integer then value.to_s
  when Float then "f#{value}"
  when Rational then "r(#{value.numerator}/#{value.denominator})"
  when Complex then "c(#{dump(value.real)},#{dump(value.imaginary)})"
  when Range
    first = value.begin.nil? ? "nil" : value.begin.to_s
    last = value.end.nil? ? "nil" : value.end.to_s
    "rng(#{first}#{value.exclude_end? ? "..." : ".."}#{last})"
  when Regexp then "re(#{escaped(value.source)}|#{value.options})"
  when Array then "[#{value.map { |element| dump(element) }.join(" ")}]"
  else "?#{value.class}"
  end
end

def hex(string) = string.unpack1("H*")

def error_text(error) = "#{error.class}: #{error.message}"

def serialized(object)
  FlayRs::FilterSerializer.dump(object)
rescue ArgumentError => e
  "unserializable: #{e.message}"
end

# Sexp::Matcher.parse inputs: every class and command, the lexer's skipping,
# the line anchors of the token regexps, and each error.
PARSE_SOURCES = [
  "(call nil :puts ___)", "q(:call, nil, :puts, ___)", "", "nil", ":foo", "foo", "12", "007",
  "123456789012345678901234567890", "_", "___", "(_ ___)", "()", "(())", "(a (b (c)))",
  "/a/", "/a|b/", "/^a.*b+$/", "/(a)(b)/", "/(a/", "/a)/", "/*a/", "/+/", "/a|*/", "/(*)/", "/^*/", "/a++/",
  "/a b/", "/a?/", "/[a]/", "/\\d/", "//", "/é/",
  "\"str\"", "\"\"", "\"a b\"", "\"é ü\"", "\"x\n12\ny\"", "\"a\nb\"", "\"x\n/ab/\ny\"", "\"x\nFoo\n\"", "/x\nab\n/",
  "\"tab\tx\"", "\"\u0001\"", "\" \"", "\"\#{x}\"", "\"\#$x \#@y #z\"", "\"back\\\\slash\"", "\"open",
  "String", "Integer", "Sexp", "Kernel", "Comparable", "Numeric", "Foo", "Object",
  ":a=", "a?", "a!", "a?=", "A", "_x", "9a", "~", "=~", "!", "!=", "!~", "==", "===", "-", "--", "a-b", "?a",
  "[t lit]", "[t (a)]", "[t]", "[t a b]", "[m a]", "[m a b c]", "[m]", "[m nil]", "[m 12]", "[m String]",
  "[m \"a.b\"]", "[m \"a b\n\"]", "[m \"é\"]", "[m \"é\" a]", "[m /a/]", "[m /a/ /b/]", "[m /a/ b]", "[m (a b)]",
  "[m (a nil 1 \"s\" /r/ String)]", "[m (a (b) _ ___ [t x] [m y] [k String] [any a b] [not? a])]",
  "[m ([child a] [include b] [atom] [k (a)] [t (a b)])]", "[m ([t ()])]", "[m ([k _])]", "[m ([t _])]",
  "[m _]", "[m ___]", "[m [any a]]", "[m [atom]]", "[m [t a]]", "[m [k String]]", "[m [not? a]]",
  "[m [child a]]", "[m [include a]]", "[m [m a]]", "[m (\"x\ty\" :\"q\")]", "[m (:a= a? a?= 9a == ~)]",
  "[k String]", "[k foo]", "[k]", "[atom]", "[atom x]", "[not? a]", "[- a]", "[- a b]", "[any]", "[any a (b)]",
  "[child a]", "[include a]", "[bad x]", "[]", "[(a)]", "[[t a]]", "[\"t\" a]", "(a", ")", "]", "[t a", "(a ])",
  "[t a)]", "a b c", "(a) (b)", ", ; @ { }", "(call nil :puts, ___)",
].freeze

# Random token sequences for Sexp::Matcher.parse.
FUZZ_TOKENS = [
  "(", ")", "(", ")", "[", "]", "[", "]", "nil", "12", "___", "_", "/a/", "/a|b/", "/(a/", "/*/", "/a b/",
  "\"str\"", "\"é\"", "\"x\ny\"", "String", "Foo", "Integer", ":sym", "sym?", "a-b", "!=", "t", "m", "k", "atom",
  "not?", "-", "any", "child", "include", "bad", ",", "a", "b",
].freeze

def fuzz_parse_sources
  random = Random.new(42)
  Array.new(4000) { Array.new(random.rand(1..8)) { FUZZ_TOKENS.sample(random: random) }.join(" ") }.uniq
end

# Regexp sources from the parse alphabet, for `[m /SOURCE/]`.
def fuzz_regexp_sources
  random = Random.new(7)
  alphabet = %w[a b ( ) . * + | ^ $]
  Array.new(3000) { Array.new(random.rand(1..6)) { alphabet.sample(random: random) }.join }.uniq
end

# Regexps built in Ruby, for `s{ m(REGEXP) }`.
DSL_REGEXPS = [
  /a/, /\Aab\z/, /ab\Z/, /^b/, /a$/, /a.b/, /a.b/m, /abc/i, /ÉT/i, /é/, /\d+/, /\D/, /\w+\?/, /\W/, /\s/, /\S/,
  /\h{2}/, /\H/, /[a-c]+/, /[^a-c]/, /[\d_]/, /[a\-z]/, /[]a]/, /a{2}/, /a{2,}/, /a{,1}b/, /a{1,2}?b/, /a{2}?/,
  /x{/, /a*?b/, /a+?/, /a??b/, /a*+a/, /(?>a+)b/, /(a|ab)(c|bcd)(d*)/, /(?:ab)+/, /(?<name>a)b/, /a(?#note)b/,
  /a(?i)b|c/, /(?i:a)b/, /(?mi-x:a.b)/, /a b # comment
  c/x, /\x41/, /\u00e9/, /\u{1F600}/, /\0/, /\t/, /\bfoo\b/, /\Bo/, /\//, /\./, /a|/, /(|a)b/, /()/, /\Z\z/,
  /\A\z/, /a(?=b)/, /a(?!b)/, /(?=a)(?!ab)/, /a/n, /é/u, /(?!)/,
].freeze

# Regexps flay-core does not implement: converting them raises
# NotImplementedError.
UNSUPPORTED_REGEXPS = [/[[:alpha:]]/, /(a)\1/, /(?<x>a)\k<x>/, /\p{Alpha}/, /(?<=a)b/, /\Gx/, /[a&&b]/].freeze

SUBJECTS = [
  "", "a", "b", "ab", "ba", "aab", "abab", "aaa", "a\n", "\na", "a\nb", "ab\n", "*", "()", "a.b", "x_y", "foo bar",
  "ABC", "Abc", "abc", "abcd", "abbcd", "123", "a1", "é", "aé", "É", "ÉT", "été", "\t", "a b\nc", "foo?", "Foo",
  "call", "a/b", "(?-mix:a)", "😀", "foo bar baz", "xx{", "\u0000", "A", "ac",
  "\xff".b, "a\xffb".b, "ab".b, "\xff".dup.force_encoding("UTF-8"), "caf\xe9".dup.force_encoding("ISO-8859-1"),
  "abc".encode("US-ASCII"),
].freeze

# Filters for the fixtures: parse sources...
PARSE_FILTERS = [
  "(call nil :puts ___)", "(call nil _ ___)", "(call _ _ ___)", "(lit _)", "(lit [k Integer])", "(lit [k Numeric])",
  "(lit [k Float])", "(lit [k Comparable])", "(lit [k Kernel])", "(str [m /a/])", "(str _)", "[t defn]", "[t if]",
  "[any [t lit] [t str]]", "[child (lvar a)]", "[child [t str]]", "[include (args)]", "[not? [t call]]",
  "[- [t block]]", "[atom]", "(_ ___)", "(___)", "_", "___", "[include nil]", "[include [m /^x/]]",
  "(lasgn _ (lit ___))", "[m call]", "(call _ [m new initialize])", "(iter ___)", "(defn _ (args ___) ___)",
  "(call nil require (str _))", "[k Sexp]", "[k String]", "(_ _ [m /^_/] ___)", "(_ [m /^a/] ___)",
  "(const [m Sexp String])", "(if _ _ nil)", "(call nil ___)", "(args)", "(block ___)", "[include [atom]]",
  "(_ [m (a)] ___)", "[child [k foo]]", "[child foo]", "[k foo]", "nil", ":lit",
].freeze

# ...and the DSL (Ruby code evaluated here; serialized for flay-core).
DSL_FILTERS = [
  "s{ q(:call, nil, :puts, ___) }", "s{ t(:lit) | t(:str) }", "s{ q(:lit, 1.0) }", "s{ q(:lit, 2r) }",
  "s{ q(:lit, 1) }", "s{ q(:lit, Complex(0, 1)) }", "s{ q(:lit, 1..2) }", "s{ q(:lit, (1..)) }",
  "s{ q(:lit, /a/) }", "s{ q(:str, 'x') }", "s{ q(:str, 'é') }", "s{ q(:lit, :sym) }",
  "s{ t(:defn) & include(t(:args)) }", "s{ all(t(:call), -include(nil)) }", "s{ child(q(:lvar, m(/^a/))) }",
  "s{ q(:call, _, m(/\\A[a-z_]+\\?\\z/), ___) }", "s{ q(_, m(/x/i), ___) }", "s{ t(:lasgn) >> t(:call) }",
  "s{ Sexp::Sibling.new(t(:lasgn), t(:lasgn), 1) }", "s{ Sexp::Sibling.new(:call, nil, 1) }",
  "s{ Sexp::Sibling.new(t(:lit), t(:lit), 2.0) }", "s{ Sexp::Sibling.new(_, _, false) }", "s{ q(:lit, k(Numeric)) }",
  "s{ q(:lit, k(Integer)) }", "s{ q(:lit, k(Range)) }", "s{ q(:lit, k(Regexp)) }", "s{ q(:lit, k(Rational)) }",
  "s{ q(:lit, k(Complex)) }", "s{ q(_, k(Comparable), ___) }", "s{ q(:str, k(String)) }", "s{ q(:lit, atom) }",
  "s{ include(:puts) }", "s{ include(nil) }", "s{ any(q(:lvar, :a), q(:lvar, :b)) }", "s{ any(:x, t(:nil)) }",
  "s{ q(:lit, m(/^\\d+$/)) }", "s{ q(:lit, m(/\\./)) }", "s{ q(:lit, m(/i\\z/)) }", "s{ q(:lit, m(%r{/})) }",
  "s{ q(:lit, m(/\\.\\./)) }", "s{ q(:lit, m(/mix/)) }", "s{ q(:str, m(/[^\\x00-\\x7f]/)) }", "s{ q(:str, m(/é/)) }",
  "s{ q(:str, m(/./)) }", "s{ q(___, m(/a/)) }", "s{ q(:dstr, ___) | q(:dsym, ___) }", "s{ m(/a/) }",
  "s{ t(:call) & -q(:call, nil, ___) }", "s{ -_ }", "s{ Sexp::Klass.new(:foo) }", "s{ child(:foo) }",
  "s{ include(m(/\\A(?:foo|bar)\\z/)) }", "s{ q(:lit, m(/\\A-?\\d/)) }", "s{ q(_, m(/(?i)CALL/), ___) }",
  "s{ q(:call, nil, m(/\\Aa/, /b\\z/), ___) }", "s{ k(Sexp) }", "s{ q(:lit, true) }", "s{ q(:str, m(/\\u00e9/)) }",
  "s{ q(:lit, m(/\\A\\(/)) }",
].freeze

def file_tree(path)
  tree = Flay::NotRubyParser.new.process(File.binread(path), path)
  tree.is_a?(Sexp) ? tree : nil
rescue StandardError
  nil
end

# A satisfy? result string and the distinct exceptions raised.
def satisfy_results(filter, values)
  errors = []
  results = values.map do |value|
    filter.satisfy?(value) ? "1" : "0"
  rescue StandardError => e
    errors << error_text(e) unless errors.include?(error_text(e))
    "E"
  end
  [results.join, errors]
end

def emit(record) = puts(JSON.generate(record))

paths = ARGV.empty? ? Dir[File.join(__dir__, "fixtures", "*.rb")].sort : ARGV

emit("section" => "subjects", "subjects" => SUBJECTS.map { |subject| "#{subject.encoding.name}:#{hex(subject)}" })

(PARSE_SOURCES + fuzz_parse_sources).uniq.each do |source|
  object = Sexp::Matcher.parse(source)
  emit("section" => "parse", "source" => source, "result" => serialized(object))
rescue StandardError, SyntaxError => e
  emit("section" => "parse", "source" => source, "error" => error_text(e))
end

regexp_filters = fuzz_regexp_sources.map { |source| ["[m /#{source}/]", nil] } +
  DSL_REGEXPS.map { |regexp| [nil, Sexp.m(regexp)] }
regexp_filters.each do |source, built|
  input = source ? { "source" => source } : { "serialized" => FlayRs::FilterSerializer.dump(built) }
  begin
    filter = source ? Sexp::Matcher.parse(source) : built
    results, errors = satisfy_results(filter, SUBJECTS)
    emit({ "section" => "regexp", "filter" => input, "results" => results, "errors" => errors })
  rescue StandardError, SyntaxError => e
    emit({ "section" => "regexp", "filter" => input, "error" => error_text(e) })
  end
end

UNSUPPORTED_REGEXPS.each do |regexp|
  input = { "serialized" => FlayRs::FilterSerializer.dump(Sexp.m(regexp)) }
  emit({ "section" => "unsupported", "filter" => input, "error_class" => "NotImplementedError" })
end

filters = PARSE_FILTERS.map { |source| [{ "source" => source }, Sexp::Matcher.parse(source)] } +
  DSL_FILTERS.map { |code| filter = eval(code); [{ "serialized" => FlayRs::FilterSerializer.dump(filter) }, filter] }
filter_lists = filters.map { |filter| [filter] } + [
  [filters[0], filters[3]], [filters[PARSE_FILTERS.size], filters[1]], [filters[13], filters[-1]],
]

paths.each do |path|
  tree = file_tree(path)
  next unless tree

  values = []
  ([tree] + tree.deep_each.to_a).each { |sexp| sexp.each { |element| values << element unless element.is_a?(Sexp) } }
  emit(
    "section" => "to_s", "path" => path,
    "values" => values.map { |value|
      text = value.to_s
      "#{text.ascii_only? ? "ascii" : text.encoding.name}:#{hex(text)}"
    },
  )

  sexps = [tree] + tree.deep_each.to_a
  original = dump(tree)
  filter_lists.each do |list|
    record = { "section" => "filter", "path" => path, "filters" => list.map(&:first) }
    if list.size == 1
      record["satisfy"], record["errors"] = satisfy_results(list[0][1], sexps)
    end
    copy = Marshal.load(Marshal.dump(tree))
    begin
      Flay.new(filters: list.map(&:last)).filter_sexp(copy)
      filtered = dump(copy)
      record["tree"] = filtered == original ? "=" : filtered
    rescue StandardError => e
      record["error"] = error_text(e)
    end
    emit(record)
  end
end
