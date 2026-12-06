# frozen_string_literal: true

# Compares oracle records with flay-rs records.
#
#   ruby compare.rb --dump ORACLE.jsonl OURS.jsonl    trees, file by file
#   ruby compare.rb ORACLE.json OURS.json             one analysis each
#
# Trees are compared as text; a difference shows the text around the first
# differing character. Skipped files must be skipped by both, with the same
# exception class (and the same message for syntax errors). Exits 1 when
# anything differs.

require "json"

SHOW = ENV.fetch("SHOW", "5").to_i

def skip_class(reason)
  reason&.split(":", 2)&.first
end

# Syntax error messages come from Prism and must match; other exception
# messages are Ruby's wording and only the class is compared.
def same_skip?(expected, actual)
  return expected == actual if skip_class(expected) == "RubyParser::SyntaxError"

  skip_class(expected) == skip_class(actual)
end

def context(text, index)
  start = [index - 60, 0].max
  text[start, 140]
end

def compare_dumps(oracle_path, ours_path)
  load = ->(path) { File.readlines(path, chomp: true).reject(&:empty?).to_h { |l| r = JSON.parse(l); [r["path"], r] } }
  oracle = load.(oracle_path)
  ours = load.(ours_path)
  differences = Hash.new { |h, k| h[k] = [] }

  oracle.each do |path, expected|
    actual = ours[path]
    if actual.nil?
      differences["missing record"] << [path]
    elsif expected["skipped"] || actual["skipped"]
      unless same_skip?(expected["skipped"], actual["skipped"])
        differences["skipped"] << [path, expected["skipped"] || "(translated)", actual["skipped"] || "(translated)"]
      end
    elsif expected["tree"] != actual["tree"]
      a = expected["tree"]
      b = actual["tree"]
      index = (0...[a.size, b.size].min).find { |i| a[i] != b[i] } || [a.size, b.size].min
      # Group by the sexp type the difference is in.
      opening = a.rindex("(@", index)
      group = opening ? a[opening..][/\A\(@\d+ :(\w+)/, 1] : "top"
      differences["tree: #{group}"] << [path, context(a, index), context(b, index)]
    end
  end
  report(differences, oracle.size)
end

def compare_analyses(oracle_path, ours_path)
  oracle = JSON.parse(File.read(oracle_path))
  ours = JSON.parse(File.read(ours_path))
  differences = Hash.new { |h, k| h[k] = [] }

  oracle_skipped = oracle["skipped"].to_h
  ours_skipped = ours["skipped"].to_h
  (oracle_skipped.keys | ours_skipped.keys).each do |path|
    unless same_skip?(oracle_skipped[path], ours_skipped[path])
      differences["skipped"] << [path, oracle_skipped[path].inspect, ours_skipped[path].inspect]
    end
  end

  %w[total masses identical].each do |field|
    differences[field] << ["", oracle[field].to_s[0, 300], ours[field].to_s[0, 300]] if oracle[field] != ours[field]
  end

  oracle_hashes = oracle["hashes"]
  ours_hashes = ours["hashes"]
  if oracle_hashes.map(&:first) != ours_hashes.map(&:first)
    missing = oracle_hashes.map(&:first) - ours_hashes.map(&:first)
    extra = ours_hashes.map(&:first) - oracle_hashes.map(&:first)
    differences["hash keys"] << ["", "missing #{missing.size}: #{missing.first(5)}", "extra #{extra.size}: #{extra.first(5)}"]
  end
  ours_by_hash = ours_hashes.to_h
  oracle_hashes.each do |hash, nodes|
    actual = ours_by_hash[hash] or next
    differences["nodes"] << [hash.to_s, nodes.first(3).inspect, actual.first(3).inspect] if nodes != actual
  end
  report(differences, oracle_hashes.size)
end

def report(differences, count)
  if differences.empty?
    puts "OK: #{count} records match"
    exit 0
  end

  total = differences.values.sum(&:size)
  puts "#{total} differences in #{differences.size} groups"
  differences.sort_by { |_, items| -items.size }.each do |group, items|
    puts "\n== #{group} (#{items.size})"
    items.first(SHOW).each do |path, expected, actual|
      puts "  #{path}"
      puts "    oracle: #{expected}" if expected
      puts "    ours:   #{actual}" if actual
    end
  end
  exit 1
end

if ARGV.delete("--dump")
  compare_dumps(*ARGV)
else
  compare_analyses(*ARGV)
end
