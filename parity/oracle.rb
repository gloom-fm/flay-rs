# frozen_string_literal: true

# Oracle runner: the reference Flay 2.14.5, writing records in the formats
# `flay-rs` writes so the two compare as text.
#
#   bundle exec ruby oracle.rb --dump FILE...
#   bundle exec ruby oracle.rb [--mass=N] [--files-from=LIST] FILE...
#
# --files-from reads more paths from a file, one per line.
#
# --dump writes one JSON line per file: {"path", "tree"} with the sexp tree
# Flay's parser builds, or {"path", "skipped"} with the exception that makes
# Flay skip the file.
#
# Without --dump, one Flay instance processes all files and runs `analyze`;
# the output is one JSON object: {"skipped": [[path, "Class: message"], ...],
# "total", "hashes": [[hash, [[type, file, line, mass], ...]], ...],
# "masses": [[hash, mass], ...], "identical": [[hash, bool], ...]}, in
# Flay's hash order.
#
# Tree text format (crates/flay-core/src/sexp.rs writes the same):
#   sexp      (@LINE element element ...)
#   nil true false
#   Symbol    :BYTES          String "BYTES
#   Integer   123             Float  f1.5 (Float#to_s)
#   Rational  r(1/3)          Complex c(REAL,IMAGINARY)
#   Range     rng(1..nil)     Regexp re(BYTES|OPTIONS)
#   Array     [element ...]
# BYTES keeps ASCII letters, digits and _, writes other bytes as \xHH, and
# appends %ENCODING when a byte is not ASCII.

$VERBOSE = nil
require "json"
require "flay"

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

# What Flay#process_rb returns for the file, or the exception that makes
# Flay#process skip it.
def parse(path)
  [Flay::NotRubyParser.new.process(File.binread(path), path), nil]
rescue StandardError => e
  [nil, "#{e.class}: #{e.message.strip}"]
end

# erb_oracle.rb requires this file for `dump`.
return unless __FILE__ == $PROGRAM_NAME

dump_mode = ARGV.delete("--dump")
mass = Flay.default_options[:mass]
paths = []
ARGV.each do |argument|
  if argument.start_with?("--mass=")
    mass = Integer(argument.delete_prefix("--mass="))
  elsif argument.start_with?("--files-from=")
    paths.concat(File.readlines(argument.delete_prefix("--files-from="), chomp: true).reject(&:empty?))
  else
    paths << argument
  end
end

if dump_mode
  paths.each do |path|
    sexp, skipped = parse(path)
    record = skipped ? { "path" => path, "skipped" => skipped } : { "path" => path, "tree" => dump(sexp) }
    puts JSON.generate(record)
  end
else
  skipped = paths.filter_map do |path|
    _, reason = parse(path)
    [path, reason] if reason
  end

  flay = Flay.new(mass: mass)
  $stderr = File.open(File::NULL, "w") # Flay warns about skipped files.
  flay.process(*paths)
  $stderr = STDERR
  flay.analyze

  puts JSON.generate(
    "skipped" => skipped,
    "total" => flay.total,
    "hashes" => flay.hashes.map { |hash, nodes| [hash, nodes.map { |n| [n.sexp_type.to_s, n.file, n.line, n.mass] }] },
    "masses" => flay.masses.to_a,
    "identical" => flay.identical.to_a,
  )
end
