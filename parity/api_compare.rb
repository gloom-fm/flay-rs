# frozen_string_literal: true

# Compares FlayRs::Flay with ::Flay through their Ruby API, with any options,
# on any files: hashes (with each node's type, file, line, mass and
# modified?), masses, identical, total, the analyze items, the summary, the
# report text (and the exception the report raised, if any) and the warnings.
#
#   bundle exec ruby parity/api_compare.rb [--mass=N] [--fuzzy=N] [--liberal]
#     [--diff] [--erb] [--verbose] [--filter=MATCHER]... FILE_OR_DIR...
#
# Each --filter is parsed with Sexp::Matcher.parse and added to
# option[:filters].
#
# Run from flay-rs/ (its Gemfile has flay, ruby2ruby and the compiled
# extension). Directories are searched for *.rb (and *.erb with --erb).
# Exits 1 when anything differs.

$LOAD_PATH.unshift File.expand_path("../lib", __dir__)
require "flay_rs"
require "stringio"
$VERBOSE = nil
require "flay"

options = { mass: 16 }
erb = false
paths = []
ARGV.each do |argument|
  case argument
  when /\A--mass=(\d+)\z/ then options[:mass] = Regexp.last_match(1).to_i
  when /\A--fuzzy=(\d+)\z/ then options[:fuzzy] = Regexp.last_match(1).to_i
  when "--liberal" then options[:liberal] = true
  when "--diff" then options[:diff] = true
  when "--verbose" then options[:verbose] = true
  when "--erb" then erb = true
  when /\A--filter=(.+)\z/m then (options[:filters] ||= []) << Sexp::Matcher.parse(Regexp.last_match(1))
  else paths << argument
  end
end

if erb
  require "flay_erb"
  FlayRs::Flay.load_plugins
end

pattern = erb ? "**/*.{rb,erb}" : "**/*.rb"
files = paths.flat_map { |path| File.directory?(path) ? Dir[File.join(path, pattern)].sort : [path] }

def capture_stderr
  old = $stderr
  $stderr = StringIO.new
  yield
  $stderr.string
ensure
  $stderr = old
end

def run(klass, options, files)
  flay = klass.new(options)
  warnings = capture_stderr { flay.process(*files) }
  items = flay.analyze
  hashes = flay.hashes.to_a.map do |hash, nodes|
    [hash, nodes.map { |node| [node.first, node.file, node.line, node.mass, node.modified? ? true : false] }]
  end
  report = StringIO.new
  report_flay = klass.new(options)
  capture_stderr { report_flay.process(*files) }
  report_exception =
    begin
      report_flay.report(report)
      nil
    rescue StandardError => e
      [e.class, e.message]
    end
  {
    warnings: warnings,
    hashes: hashes,
    masses: flay.masses.to_a,
    identical: flay.identical.to_a,
    total: flay.total,
    items: items.map { |i| [i.structural_hash, i.name, i.bonus, i.mass, i.locations.map { |l| [l.file, l.line, l.fuzzy] }] },
    summary: flay.summary.to_a,
    report: report.string,
    report_exception: report_exception
  }
end

started = Time.now
expected = run(::Flay, options, files)
flay_seconds = Time.now - started
started = Time.now
actual = run(FlayRs::Flay, options, files)
flay_rs_seconds = Time.now - started

differences = expected.keys.reject { |key| expected[key] == actual[key] }
puts format("%d files, options %p: %d buckets, total %d; flay %.1fs, flay_rs %.1fs",
            files.size, options, expected[:hashes].size, expected[:total], flay_seconds, flay_rs_seconds)
if differences.empty?
  puts "OK: no differences"
else
  differences.each do |key|
    puts "DIFFERENT: #{key}"
    if expected[key].is_a?(Array)
      first = expected[key].zip(actual[key]).index { |a, b| a != b } || [expected[key].size, actual[key].size].min
      puts "  first difference at #{first} (sizes #{expected[key].size} / #{actual[key].size})"
      puts "  flay:    #{expected[key][first].inspect[0, 600]}"
      puts "  flay_rs: #{actual[key][first].inspect[0, 600]}"
    else
      puts "  flay:    #{expected[key].to_s[0, 600]}", "  flay_rs: #{actual[key].to_s[0, 600]}"
    end
  end
  exit 1
end
