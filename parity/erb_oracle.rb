# frozen_string_literal: true

# ERB oracle: what Flay 2.14.5's plugin flay_erb.rb makes of each ERB file,
# in the format `flay-rs --erb-dump` writes.
#
#   bundle exec ruby erb_oracle.rb [--files-from=LIST] FILE...
#   bundle exec ruby erb_oracle.rb --compare ORACLE.jsonl OURS.jsonl
#
# Writes one JSON line per file:
#   {"path", "src"}        Flay::Erubi.new(File.read(path)).src
#   {"path", "src_error"}  or the exception it raises, "Class: message"
# plus
#   "tree"                 the tree Flay#process_erb returns (oracle.rb's
#                          tree text format)
#   "skipped"              or the exception that makes Flay#process skip
#                          the file, "Class: message"
#
# --compare compares two such files record by record, every field exactly,
# and exits 1 when anything differs.

$VERBOSE = nil
require "json"
require "flay"
require "flay_erb"
require_relative "oracle" # dump

def erb_source(path)
  { "src" => Flay::Erubi.new(File.read(path)).src }
rescue StandardError => e
  { "src_error" => "#{e.class}: #{e.message.strip}" }
end

def process_erb(path)
  { "tree" => dump(Flay.new.process_erb(path)) }
rescue StandardError => e
  { "skipped" => "#{e.class}: #{e.message.strip}" }
end

def compare(oracle_path, ours_path)
  load = ->(path) { File.readlines(path, chomp: true).reject(&:empty?).to_h { |l| r = JSON.parse(l); [r["path"], r] } }
  oracle = load.(oracle_path)
  ours = load.(ours_path)
  differences = 0
  oracle.each do |path, expected|
    actual = ours[path] || {}
    (expected.keys | actual.keys).each do |field|
      next if expected[field] == actual[field]

      differences += 1
      a = expected[field].to_s
      b = actual[field].to_s
      index = (0...[a.size, b.size].min).find { |i| a[i] != b[i] } || [a.size, b.size].min
      start = [index - 60, 0].max
      puts "#{path}: #{field}"
      puts "  oracle: #{a[start, 140].inspect}"
      puts "  ours:   #{b[start, 140].inspect}"
    end
  end
  (ours.keys - oracle.keys).each do |path|
    differences += 1
    puts "#{path}: only in ours"
  end
  if differences.zero?
    puts "OK: #{oracle.size} records match"
  else
    puts "#{differences} differences"
    exit 1
  end
end

if ARGV.delete("--compare")
  compare(*ARGV)
  exit
end

paths = []
ARGV.each do |argument|
  if argument.start_with?("--files-from=")
    paths.concat(File.readlines(argument.delete_prefix("--files-from="), chomp: true).reject(&:empty?))
  else
    paths << argument
  end
end

paths.each do |path|
  puts JSON.generate({ "path" => path }.merge(erb_source(path), process_erb(path)))
end
