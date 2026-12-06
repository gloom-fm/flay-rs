# frozen_string_literal: true

# Compares the records of matcher_oracle.rb and flay-matcher-parity, line by
# line, as JSON objects. Prints each difference (up to LIMIT, default 20) and
# a count per section; exits 1 when any record differs.
#
#   ruby matcher_compare.rb ORACLE.jsonl OURS.jsonl

require "json"

oracle_path, ours_path = ARGV
oracle = File.readlines(oracle_path, chomp: true).map { |line| JSON.parse(line) }
ours = File.readlines(ours_path, chomp: true).map { |line| JSON.parse(line) }
limit = Integer(ENV.fetch("LIMIT", "20"))

if oracle.size != ours.size
  puts "record counts differ: oracle #{oracle.size}, ours #{ours.size}"
  exit 1
end

totals = Hash.new(0)
differences = Hash.new(0)
shown = 0
oracle.zip(ours).each_with_index do |(expected, actual), index|
  section = expected["section"]
  totals[section] += 1
  next if expected == actual

  differences[section] += 1
  next if (shown += 1) > limit

  puts "== record #{index + 1} (#{section})"
  (expected.keys | actual.keys).each do |key|
    next if expected[key] == actual[key]

    puts "  #{key}:"
    puts "    oracle: #{expected[key].inspect[0, 2000]}"
    puts "    ours:   #{actual[key].inspect[0, 2000]}"
  end
end

totals.each { |section, total| puts format("%-9s %6d records, %d different", section, total, differences[section]) }
exit(differences.empty? ? 0 : 1)
