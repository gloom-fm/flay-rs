# frozen_string_literal: true

# Ruby2Ruby oracle: the Ruby source Flay 2.14.5's --diff report prints for a
# sexp (`Flay#sexp_to_rb`: `Ruby2Ruby.new.process(sexp.deep_clone)`, with one
# Ruby2Ruby instance reused for the whole report), for every sexp of every
# file's translated tree. `flay-rs --ruby2ruby` writes the same records.
#
#   bundle exec ruby ruby2ruby_oracle.rb [--full] [--files-from=LIST] FILE...
#
# Per file, a line `# PATH`, then either `skipped` (Flay skips the file) or
# one line per sexp, in pre-order from the root (index 0):
#
#   INDEX TYPE ok CRC32 BYTESIZE ENCODING[ TEXT]
#   INDEX TYPE raise CLASS: MESSAGE
#
# CRC32 is Zlib.crc32 of the output (hex); ENCODING is the output's encoding
# name when it has a non-ASCII byte, `-` otherwise (an ASCII-only string's
# encoding never shows in Flay's report). TEXT (with --full) and MESSAGE
# keep the bytes 0x20..0x7E except `\` and write every other byte as \xHH.

$VERBOSE = nil
require "flay"
require "ruby2ruby"
require "zlib"

def escaped(string)
  string.b.gsub(/[^\x20-\x5B\x5D-\x7E]/n) { |byte| format("\\x%02X", byte.ord) }
end

def each_sexp_in_preorder(root)
  stack = [root]
  until stack.empty?
    sexp = stack.pop
    yield sexp
    sexp.reverse_each { |element| stack << element if Sexp === element }
  end
end

full = ARGV.delete("--full")
paths = []
ARGV.each do |argument|
  if argument.start_with?("--files-from=")
    paths.concat(File.readlines(argument.delete_prefix("--files-from="), chomp: true).reject(&:empty?))
  else
    paths << argument
  end
end

# Flay#sexp_to_rb keeps one instance for the whole report.
r2r = Ruby2Ruby.new

paths.each do |path|
  puts "# #{path}"
  begin
    root = Flay::NotRubyParser.new.process(File.binread(path), path)
  rescue StandardError
    puts "skipped"
    next
  end
  next puts("skipped") unless Sexp === root

  index = 0
  each_sexp_in_preorder(root) do |sexp|
    record =
      begin
        text = r2r.process(sexp.deep_clone)
        encoding = text.ascii_only? ? "-" : text.encoding.name
        line = format("ok %08x %d %s", Zlib.crc32(text), text.bytesize, encoding)
        line += " #{escaped(text)}" if full
        line
      rescue Exception => e # rubocop:disable Lint/RescueException -- SystemStackError too
        "raise #{e.class}: #{escaped(e.message)}"
      end
    puts "#{index} #{escaped(sexp.sexp_type.to_s)} #{record}"
    index += 1
  end
end
