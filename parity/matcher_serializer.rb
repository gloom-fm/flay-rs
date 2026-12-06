# frozen_string_literal: true

# Writes an entry of Flay's option[:filters] (a Sexp::Matcher built with
# Sexp::Matcher.parse or the s{} DSL, or whatever parse returned) as the text
# flay-core's Filter::from_serialized reads. The format is described in
# crates/flay-core/src/matcher/serialized.rs.
#
#   FlayRs::FilterSerializer.dump(Sexp::Matcher.parse("(call nil :puts ___)"))
#   # => "(Matcher sym:US-ASCII:63616c6c nil sym:US-ASCII:70757473 (Remaining))"
#
# Raises ArgumentError for objects flay-core cannot hold: plain Sexps, Arrays,
# Hashes, subclasses of the core classes and of the Sexp::Matcher classes, and
# Ranges with bounds other than Integers and nil.

require "sexp_processor"

module FlayRs
  module FilterSerializer
    # The classes of the values in a translated tree, in the order of
    # TREE_CLASSES in crates/flay-core/src/matcher.rs.
    TREE_CLASSES = [
      NilClass, TrueClass, FalseClass, Symbol, String, Integer, Float, Rational, Complex, Range, Regexp, Array, Sexp,
    ].freeze

    # Each Sexp::Matcher class and the attributes its satisfy? reads (nil:
    # its elements). Sexp::Klass is a Sexp::Pattern, so classes are looked up
    # exactly.
    MATCHER_ATTRIBUTES = {
      Sexp::Matcher => nil,
      Sexp::Wild => [],
      Sexp::Remaining => [],
      Sexp::Atom => [],
      Sexp::Any => [:options],
      Sexp::All => [:options],
      Sexp::Not => [:value],
      Sexp::Child => [:child],
      Sexp::Include => [:value],
      Sexp::Pattern => [:pattern],
      Sexp::Klass => [:pattern],
      Sexp::Type => [:sexp_type],
      Sexp::Sibling => %i[subject sibling distance],
    }.freeze

    VALUE_CLASSES = [NilClass, TrueClass, FalseClass, Integer, Float, Rational, Complex, Range, Symbol, String, Regexp].freeze

    def self.dump(object)
      return dump_matcher(object) if object.is_a?(Sexp::Matcher)
      return dump_module(object) if object.is_a?(Module)
      unless VALUE_CLASSES.include?(object.class)
        raise ArgumentError, "flay_rs cannot convert a #{object.class} in a filter: #{object.inspect}"
      end

      case object
      when nil, true, false then object.inspect
      when Integer then "i:#{object}"
      when Float then "f:#{[object].pack("G").unpack1("H*")}"
      when Rational then "rational:#{object.numerator}:#{object.denominator}"
      when Complex then "(complex #{dump(object.real)} #{dump(object.imaginary)})"
      when Range then "(range #{dump_bound(object.begin)} #{dump_bound(object.end)} #{object.exclude_end?})"
      when Symbol then "sym:#{object.encoding.name}:#{object.to_s.unpack1("H*")}"
      when String then "str:#{object.encoding.name}:#{object.unpack1("H*")}"
      when Regexp then "regexp:#{object.encoding.name}:#{object.options}:#{object.source.unpack1("H*")}"
      end
    end

    def self.dump_matcher(matcher)
      unless MATCHER_ATTRIBUTES.key?(matcher.class)
        raise ArgumentError, "flay_rs cannot convert a #{matcher.class} in a filter: #{matcher.inspect}"
      end

      attributes = MATCHER_ATTRIBUTES[matcher.class]
      objects =
        if attributes.nil?
          matcher.each.to_a
        else
          attributes.flat_map { |name| name == :options ? matcher.options : [matcher.public_send(name)] }
        end
      class_name = matcher.class.name.delete_prefix("Sexp::")
      "(#{[class_name, *objects.map { |object| dump(object) }].join(" ")})"
    end

    def self.dump_module(mod)
      kind = mod.is_a?(Class) ? "class" : "module"
      tree_classes = TREE_CLASSES.each_with_index.sum { |klass, index| klass <= mod ? 1 << index : 0 }
      "#{kind}:#{tree_classes}:#{(mod.name || mod.inspect).unpack1("H*")}"
    end

    def self.dump_bound(bound)
      return dump(bound) if bound.nil? || bound.instance_of?(Integer)

      raise ArgumentError, "flay_rs cannot convert a Range bound #{bound.inspect} in a filter"
    end
  end
end
