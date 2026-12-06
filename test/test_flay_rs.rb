# frozen_string_literal: true

require "minitest/autorun"
require "flay_rs"
require "tmpdir"
require "stringio"

$VERBOSE = nil
require "flay"

# Compares FlayRs::Flay with the reference Flay on the parity fixtures.
class TestFlayRs < Minitest::Test
  FIXTURES = Dir[File.expand_path("../parity/fixtures/*.rb", __dir__)].sort

  def run_flay(klass, options, paths)
    flay = klass.new(options)
    warnings = capture_io { flay.process(*paths) }.last
    items = flay.analyze
    [flay, items, warnings]
  end

  def node_fields(hashes)
    hashes.to_h { |hash, nodes| [hash, nodes.map { |node| [node.sexp_type, node.file, node.line, node.mass] }] }
  end

  def item_fields(items)
    items.map do |item|
      [item.structural_hash, item.name, item.bonus, item.mass, item.locations.map { |loc| [loc.file, loc.line, loc.fuzzy] }]
    end
  end

  def assert_same_results(paths, options = {})
    expected, expected_items, expected_warnings = run_flay(::Flay, options, paths)
    actual, actual_items, actual_warnings = run_flay(FlayRs::Flay, options, paths)

    assert_equal node_fields(expected.hashes), node_fields(actual.hashes)
    assert_equal expected.hashes.keys, actual.hashes.keys
    assert_equal expected.masses.to_a, actual.masses.to_a
    assert_equal expected.identical.to_a, actual.identical.to_a
    assert_equal expected.total, actual.total
    assert_equal item_fields(expected_items), item_fields(actual_items)
    assert_equal expected.summary, actual.summary
    assert_equal expected_warnings, actual_warnings
  end

  FIXTURES.each do |path|
    define_method("test_#{File.basename(path, ".rb")}_matches_flay") do
      assert_same_results [path], mass: 4
    end
  end

  def test_all_fixtures_together_match_flay
    assert_same_results FIXTURES
    assert_same_results FIXTURES, mass: 8
  end

  def test_report_matches_flay
    [{}, { summary: true }, { number: false, mass: 8 }].each do |options|
      expected = capture_io { ::Flay.new(options).tap { |f| f.process(*FIXTURES) }.report }.first
      actual = capture_io { FlayRs::Flay.new(options).tap { |f| f.process(*FIXTURES) }.report }.first
      assert_equal expected, actual
    end
  end

  def test_missing_file_is_skipped_with_flays_warning
    assert_same_results [*FIXTURES.first(3), "/nonexistent/file.rb"]
  end

  # RubyCritic::Flay: process, analyze, then read hashes, masses and identical.
  def test_rubycritic_usage_matches_flay
    [::Flay, FlayRs::Flay].map do |klass|
      flay = klass.new
      capture_io { flay.process(*FIXTURES) }
      flay.analyze
      flay.hashes.map do |hash, nodes|
        [flay.masses[hash], flay.identical[hash], nodes.map { |node| [node.file, node.line, node.mass] }.sort]
      end
    end.then { |expected, actual| assert_equal expected, actual }
  end

  def test_fuzzy_matches_flay
    [1, 2].each do |fuzzy|
      assert_same_results FIXTURES, mass: 8, fuzzy: fuzzy
    end
  end

  def test_liberal_matches_flay
    assert_same_results FIXTURES, liberal: true
    assert_same_results FIXTURES, mass: 8, liberal: true
    assert_same_results FIXTURES, mass: 8, liberal: true, fuzzy: 1
  end

  def test_report_options_match_flay
    [
      { fuzzy: 1, mass: 8 },
      { liberal: true, number: false },
      { only: :defn, mass: 8 },
      { only: "defn" },
      { summary: true, fuzzy: 1, mass: 8 }
    ].each do |options|
      expected = capture_io { ::Flay.new(options).tap { |f| f.process(*FIXTURES) }.report }.first
      actual = capture_io { FlayRs::Flay.new(options).tap { |f| f.process(*FIXTURES) }.report }.first
      assert_equal expected, actual, options.inspect
    end
  end

  def test_analyze_filter_matches_flay
    [:defn, :iter, "defn", false].each do |filter|
      expected, actual = [::Flay, FlayRs::Flay].map do |klass|
        flay = klass.new(mass: 8)
        capture_io { flay.process(*FIXTURES) }
        item_fields(flay.analyze(filter))
      end
      assert_equal expected, actual, filter.inspect
    end
  end

  # Extensions Flay has a process_<ext> method for, or doesn't.
  def test_other_extensions_warn_as_flay
    Dir.mktmpdir do |dir|
      source = File.read(FIXTURES.first)
      paths = %w[a.sexp b.fuzzy c.txt d e.].map { |name| File.join(dir, name).tap { |path| File.write(path, source) } }
      assert_same_results paths, mass: 4
      assert_same_results paths, mass: 4, verbose: true
    end
  end

  def test_verbose_warnings_match_flay
    assert_same_results [*FIXTURES.first(5), "/nonexistent/file.rb"], verbose: true
  end

  def test_erb_files_match_flay_with_plugins_loaded
    erb_fixtures = Dir[File.expand_path("../parity/erb_fixtures/*.erb", __dir__)].sort
    refute_empty erb_fixtures
    # Without the plugin, both parse .erb files as Ruby.
    assert_same_results erb_fixtures, mass: 4
    require "flay_erb"
    FlayRs::Flay.load_plugins
    assert_same_results erb_fixtures, mass: 4
    assert_same_results [*erb_fixtures, *FIXTURES], mass: 8, verbose: true
    assert_same_report [*erb_fixtures, *FIXTURES], mass: 8, diff: true
  end

  FILTERS = [
    Sexp::Matcher.parse("(defn :initialize ___)"),
    Sexp::Matcher.parse("[any (iter ___) (call nil :puts ___)]"),
    Sexp::Matcher.parse("(defn [m /^test_/] ___)"),
    Sexp::Matcher.parse("[child (lit 1)]"),
    Sexp::Matcher.parse("(call _ [t lvar] ___)"),
    Sexp::Matcher.parse("(class _ [not? nil] ___)"),
    Sexp::Matcher.parse("(lit [k Integer])"),
    Sexp::Matcher.parse("(lit [atom])"),
    Sexp.q(:call, Sexp._, :puts, Sexp.___),
    Sexp.q(:if, Sexp.___) >> Sexp.q(:return, Sexp.___),
    Sexp.q(:defn, Sexp.m(/\Atest_/), Sexp.___),
    Sexp::All.new(Sexp.q(:if, Sexp.___), Sexp.include(Sexp.q(:return, Sexp.___)))
  ].freeze

  def test_filters_match_flay
    FILTERS.each do |filter|
      assert_same_results FIXTURES, mass: 4, filters: [filter]
    end
    assert_same_results FIXTURES, mass: 4, filters: FILTERS
    assert_same_results FIXTURES, mass: 8, fuzzy: 1, filters: FILTERS.first(3)
  end

  def test_filter_exceptions_match_flay
    expected, actual = [::Flay, FlayRs::Flay].map do |klass|
      flay = klass.new(mass: 4)
      flay.option[:filters] = [Sexp.k(:foo)]
      error = assert_raises(TypeError) { capture_io { flay.process(*FIXTURES) } }
      [error.message, node_fields(flay.hashes)]
    end
    assert_equal expected, actual
  end

  def test_filters_flay_rs_cannot_convert_raise_argument_error
    [Sexp.new(:lit, 1), [:lit], Sexp.q(:lit, 1.5..2)].each do |filter|
      flay = FlayRs::Flay.new(filters: [filter])
      assert_raises(ArgumentError) { capture_io { flay.process(*FIXTURES) } }
    end
  end

  # Fixtures that Flay's Ruby2Ruby raises on in the diff report: hash_splat,
  # masgn_targets, rescue_empty_body and rescue_splat.
  DIFF_RAISING_FIXTURES = FIXTURES.grep(%r{/(hash_splat|masgn_targets|rescue_empty_body|rescue_splat)\.rb\z}).freeze

  def test_diff_report_matches_flay
    assert_equal 4, DIFF_RAISING_FIXTURES.size
    assert_same_report FIXTURES - DIFF_RAISING_FIXTURES, mass: 4, diff: true
    assert_same_report FIXTURES - DIFF_RAISING_FIXTURES, mass: 4, diff: true, fuzzy: 1
    DIFF_RAISING_FIXTURES.each { |path| assert_same_report [path], mass: 1, diff: true }
    assert_same_report FIXTURES, mass: 8, diff: true
    assert_same_report FIXTURES, mass: 8, diff: true, fuzzy: 1
    assert_same_report FIXTURES, mass: 8, diff: true, liberal: true, number: false
    assert_same_report FIXTURES, mass: 4, diff: true, filters: FILTERS.first(2)
  end

  # Flay labels the nodes A, B, C... with `(?A.ord + i).chr`: from the 64th
  # node a byte above 127, from the 192nd a RangeError, and with a
  # non-ASCII file name an Encoding::CompatibilityError.
  def test_diff_report_labels_past_z_match_flay
    Dir.mktmpdir do |dir|
      [70, 200].each do |copies|
        ["plain", "caf\u00e9"].each do |name|
          path = File.join(dir, "#{name}_#{copies}.rb")
          File.write(path, "x = foo(1, 2) + bar(3)\n" * copies)
          assert_same_report [path], mass: 4, diff: true
        end
      end
    end
  end

  # Compares the report text, or the exception the report raised (Flay's
  # Ruby2Ruby raises for some nodes).
  def assert_same_report(paths, options)
    expected, actual = [::Flay, FlayRs::Flay].map do |klass|
      flay = klass.new(options)
      capture_io { flay.process(*paths) }
      report = StringIO.new
      begin
        flay.report(report)
        report.string
      rescue StandardError => e
        [e.class, e.message, report.string]
      end
    end
    assert_equal expected, actual, options.inspect
  end
end
