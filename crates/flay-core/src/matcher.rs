//! Flay's `filters` option: `Flay#filter_sexp` and the `Sexp::Matcher`
//! classes of sexp_processor 4.17.6 (`sexp_matcher.rb`) it calls
//! `satisfy?` on.
//!
//! An entry of `option[:filters]` is usually built with
//! `Sexp::Matcher.parse("(call nil :puts ___)")` ([`Filter::parse`]) or the
//! `s{ q(:call, nil, :puts, ___) }` DSL. The Ruby side hands one over as the
//! text `parity/matcher_serializer.rb` writes ([`Filter::from_serialized`]).
//!
//! `satisfy?` can raise in Ruby (a `Sexp::Klass` whose `pattern` is not a
//! class, `child` of a non-matcher, a `Sexp::Pattern` matched against an
//! invalid string); those come back as `Err` with Ruby's exception class and
//! message. Flay does not rescue them, so `Flay#process` raises.

mod parser;
mod regexp;
mod ruby_text;
mod serialized;

use crate::sexp::{value_eq, SexpId, Tree, Value};
use crate::RubyException;

pub use regexp::{CompileError, CompiledRegexp};
pub use ruby_text::to_s;

type Result<T> = std::result::Result<T, RubyException>;

/// One entry of Flay's `option[:filters]`: the object `Sexp::Matcher.parse`
/// or the DSL returned (usually a `Sexp::Matcher`), with the symbol table
/// its Symbols are interned in.
#[derive(Clone, Debug)]
pub struct Filter {
    symbols: Tree,
    object: Object,
}

/// A Ruby object held by a filter.
#[derive(Clone, Debug)]
pub enum Object {
    /// `nil`, `true`, `false`, a Symbol (interned in the filter's symbol
    /// table), String, Integer, Float, Rational, Complex, Range or Regexp.
    Value(Value),
    /// A class or module, such as `String` in `[k String]`.
    Module(Module),
    /// An instance of `Sexp::Matcher` or one of its subclasses.
    Matcher(Box<Matcher>),
}

/// A Ruby class or module: its name, and which classes of the values a
/// translated tree holds are kinds of it.
#[derive(Clone, Debug, PartialEq)]
pub struct Module {
    pub name: String,
    /// A `Class`, not just a `Module` (Ruby's error messages differ).
    pub is_class: bool,
    /// Bit `i` is set when `TREE_CLASSES[i] <= module`.
    pub tree_classes: u16,
}

/// The classes of the values in a translated tree. A [`Module`]'s
/// `tree_classes` indexes this list.
pub const TREE_CLASSES: [&str; 13] = [
    "NilClass", "TrueClass", "FalseClass", "Symbol", "String", "Integer", "Float", "Rational", "Complex", "Range",
    "Regexp", "Array", "Sexp",
];

/// An instance of `Sexp::Matcher` or a subclass, one variant per class,
/// with the attributes `satisfy?` reads.
#[derive(Clone, Debug)]
pub enum Matcher {
    /// `Sexp::Matcher` itself (`q(...)`, `(...)` in `parse`): its elements.
    Matcher(Vec<Object>),
    /// `Sexp::Wild` (`_`).
    Wild,
    /// `Sexp::Remaining` (`___`).
    Remaining,
    /// `Sexp::Any`: its `options`.
    Any(Vec<Object>),
    /// `Sexp::All`: its `options`.
    All(Vec<Object>),
    /// `Sexp::Not`: its `value`.
    Not(Object),
    /// `Sexp::Child`: its `child`.
    Child(Object),
    /// `Sexp::Atom`.
    Atom,
    /// `Sexp::Pattern`: its `pattern`, a Regexp.
    Pattern(CompiledRegexp),
    /// `Sexp::Klass`: its `pattern`, normally a class.
    Klass(Object),
    /// `Sexp::Type`: its `sexp_type`.
    Type(Object),
    /// `Sexp::Include`: its `value`.
    Include(Object),
    /// `Sexp::Sibling`: its `subject`, `sibling` and `distance`.
    Sibling { subject: Object, sibling: Object, distance: Object },
}

impl Filter {
    /// `Sexp::Matcher.parse(source)`.
    pub fn parse(source: &str) -> Result<Filter> {
        parser::parse(source)
    }

    /// Reads a filter in the format `parity/matcher_serializer.rb` writes.
    pub fn from_serialized(text: &str) -> Result<Filter> {
        serialized::read(text)
    }

    /// The filter in the format `parity/matcher_serializer.rb` writes.
    pub fn serialize(&self) -> String {
        serialized::write(&self.symbols, &self.object)
    }

    /// `pattern.satisfy?(o)` for `o`, a value in `tree` (`Value::Sexp` for
    /// a sexp).
    pub fn satisfy(&self, tree: &Tree, o: &Value) -> Result<bool> {
        Satisfy { symbols: &self.symbols, tree }.object_satisfy(&self.object, o)
    }
}

/// `Flay#filter_sexp`: deletes, at every depth below `root`, each sexp
/// that a filter is satisfied by, checking a sexp before filtering inside
/// it:
///
/// ```ruby
/// def filter_sexp exp
///   exp.delete_if { |sexp|
///     if Sexp === sexp then
///       del = option[:filters].any? { |pattern| pattern.satisfy? sexp }
///       del or (filter_sexp(sexp); false)
///     end
///   }
/// end
/// ```
///
/// The root itself is never deleted. Call [`Tree::finish`] afterwards: the
/// masses and structural hashes change. On `Err` the tree is left as Ruby
/// leaves it when `satisfy?` raises.
pub fn filter_sexp(tree: &mut Tree, root: SexpId, filters: &[Filter]) -> Result<()> {
    /// A sexp whose elements are being filtered: the elements not yet
    /// checked and those kept so far.
    struct Frame {
        sexp: SexpId,
        unchecked: std::vec::IntoIter<Value>,
        kept: Vec<Value>,
    }
    let open = |tree: &mut Tree, sexp: SexpId| {
        let elements = std::mem::take(&mut tree.get_mut(sexp).elements);
        Frame { sexp, kept: Vec::with_capacity(elements.len()), unchecked: elements.into_iter() }
    };

    let mut stack = vec![open(tree, root)];
    while let Some(frame) = stack.last_mut() {
        let Some(element) = frame.unchecked.next() else {
            let frame = stack.pop().expect("the loop checked for a frame");
            tree.get_mut(frame.sexp).elements = frame.kept;
            continue;
        };
        let Value::Sexp(child) = element else {
            frame.kept.push(element);
            continue;
        };
        match any_satisfied(tree, child, filters) {
            Ok(true) => {}
            Ok(false) => {
                frame.kept.push(element);
                stack.push(open(tree, child));
            }
            Err(exception) => {
                // `delete_if` keeps the element being checked and the rest.
                frame.kept.push(element);
                for mut frame in stack.into_iter().rev() {
                    frame.kept.extend(frame.unchecked);
                    tree.get_mut(frame.sexp).elements = frame.kept;
                }
                return Err(exception);
            }
        }
    }
    Ok(())
}

/// `option[:filters].any? { |pattern| pattern.satisfy? sexp }`.
fn any_satisfied(tree: &Tree, sexp: SexpId, filters: &[Filter]) -> Result<bool> {
    for filter in filters {
        if filter.satisfy(tree, &Value::Sexp(sexp))? {
            return Ok(true);
        }
    }
    Ok(false)
}

/// `nil`, for `o.at i` past the end of `o`.
static NIL: Value = Value::Nil;

/// `satisfy?` and `==` between a filter's objects (with its symbol table)
/// and the values of a tree.
struct Satisfy<'a> {
    symbols: &'a Tree,
    tree: &'a Tree,
}

impl Satisfy<'_> {
    /// `object.satisfy?(o)`: only matchers have `satisfy?`.
    fn object_satisfy(&self, object: &Object, o: &Value) -> Result<bool> {
        match object {
            Object::Matcher(matcher) => self.matcher_satisfy(matcher, o),
            other => Err(RubyException {
                class: "NoMethodError",
                message: format!("undefined method `satisfy?' for {}", ruby_text::receiver_description(other)),
            }),
        }
    }

    /// `satisfy?` of each `Sexp::Matcher` class.
    fn matcher_satisfy(&self, matcher: &Matcher, o: &Value) -> Result<bool> {
        match matcher {
            Matcher::Matcher(elements) => self.matcher_elements_satisfy(elements, o),
            Matcher::Wild | Matcher::Remaining => Ok(true),
            Matcher::Any(options) => {
                // `Sexp === exp && exp.satisfy?(o) || exp == o`; a matcher is
                // never `==` to a value of the tree.
                for option in options {
                    let satisfied = match option {
                        Object::Matcher(matcher) => self.matcher_satisfy(matcher, o)?,
                        _ => self.equals(option, o),
                    };
                    if satisfied {
                        return Ok(true);
                    }
                }
                Ok(false)
            }
            Matcher::All(options) => {
                for option in options {
                    if !self.satisfy_or_equal(option, o)? {
                        return Ok(false);
                    }
                }
                Ok(true)
            }
            Matcher::Not(value) => Ok(!self.satisfy_or_equal(value, o)?),
            Matcher::Child(child) => {
                if self.object_satisfy(child, o)? {
                    return Ok(true);
                }
                match (o, child) {
                    (Value::Sexp(sexp), Object::Matcher(child)) => self.search_each_any(child, *sexp),
                    _ => Ok(false),
                }
            }
            Matcher::Atom => Ok(!matches!(o, Value::Sexp(_))),
            Matcher::Pattern(pattern) => {
                // `!o.kind_of?(Sexp) && o.to_s =~ pattern`
                if matches!(o, Value::Sexp(_)) {
                    return Ok(false);
                }
                pattern.matches(&to_s(self.tree, o)?)
            }
            Matcher::Klass(pattern) => self.kind_of(o, pattern),
            Matcher::Type(sexp_type) => {
                // `o.kind_of?(Sexp) && o.sexp_type == sexp_type`
                let Value::Sexp(sexp) = o else { return Ok(false) };
                let first = self.tree.get(*sexp).elements.first().unwrap_or(&NIL);
                Ok(self.equals(sexp_type, first))
            }
            Matcher::Include(value) => {
                // `Sexp === o && o.any? { |c| Sexp === value ? value.satisfy?(c) : value == c }`
                let Value::Sexp(sexp) = o else { return Ok(false) };
                for element in &self.tree.get(*sexp).elements {
                    if self.satisfy_or_equal(value, element)? {
                        return Ok(true);
                    }
                }
                Ok(false)
            }
            Matcher::Sibling { subject, sibling, distance } => self.sibling_satisfy(subject, sibling, distance, o),
        }
    }

    /// `Sexp::Matcher#satisfy?`:
    ///
    /// ```ruby
    /// return unless o.kind_of?(Sexp) &&
    ///   (length == o.length || Matcher === last && last.greedy?)
    /// each_with_index.all? { |child, i|
    ///   sexp = o.at i
    ///   if Sexp === child then
    ///     sexp = o.sexp_body i if child.respond_to?(:greedy?) && child.greedy?
    ///     child.satisfy? sexp
    ///   else
    ///     child == sexp
    ///   end
    /// }
    /// ```
    ///
    /// Only `Sexp::Remaining` is greedy, and it is satisfied by anything.
    fn matcher_elements_satisfy(&self, elements: &[Object], o: &Value) -> Result<bool> {
        let Value::Sexp(sexp) = o else { return Ok(false) };
        let o_elements = &self.tree.get(*sexp).elements;
        let last_is_greedy = matches!(elements.last(), Some(Object::Matcher(last)) if matches!(**last, Matcher::Remaining));
        if elements.len() != o_elements.len() && !last_is_greedy {
            return Ok(false);
        }
        for (index, child) in elements.iter().enumerate() {
            let sexp = o_elements.get(index).unwrap_or(&NIL);
            let satisfied = match child {
                Object::Matcher(child) => self.matcher_satisfy(child, sexp)?,
                _ => self.equals(child, sexp),
            };
            if !satisfied {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// `exp.kind_of?(Sexp) ? exp.satisfy?(o) : exp == o`.
    fn satisfy_or_equal(&self, object: &Object, o: &Value) -> Result<bool> {
        match object {
            Object::Matcher(matcher) => self.matcher_satisfy(matcher, o),
            _ => Ok(self.equals(object, o)),
        }
    }

    /// `o.search_each(child).any?`: whether `child` is satisfied by `o` or
    /// a sexp below it, in pre-order.
    fn search_each_any(&self, child: &Matcher, sexp: SexpId) -> Result<bool> {
        let mut pending = vec![sexp];
        while let Some(sexp) = pending.pop() {
            if self.matcher_satisfy(child, &Value::Sexp(sexp))? {
                return Ok(true);
            }
            let start = pending.len();
            pending.extend(self.tree.each_sexp(sexp));
            pending[start..].reverse();
        }
        Ok(false)
    }

    /// `o.kind_of?(pattern)`.
    fn kind_of(&self, o: &Value, pattern: &Object) -> Result<bool> {
        let Object::Module(module) = pattern else {
            return Err(RubyException { class: "TypeError", message: "class or module required".to_string() });
        };
        Ok(module.tree_classes & (1 << tree_class(o)) != 0)
    }

    /// `Sexp::Sibling#satisfy?`: an element satisfying `subject` comes
    /// before one satisfying `sibling`, `distance` elements later when
    /// `distance` is given.
    fn sibling_satisfy(&self, subject: &Object, sibling: &Object, distance: &Object, o: &Value) -> Result<bool> {
        let subject_matches = self.index_matches(subject, o)?;
        if subject_matches.is_empty() {
            return Ok(false);
        }
        let sibling_matches = self.index_matches(sibling, o)?;
        if sibling_matches.is_empty() {
            return Ok(false);
        }
        let has_distance = !matches!(distance, Object::Value(Value::Nil | Value::False));
        Ok(subject_matches.iter().any(|first| {
            sibling_matches.iter().any(|second| {
                if has_distance {
                    // `i2 - i1 == distance`
                    let difference = *second as i64 - *first as i64;
                    let difference = Value::integer(crate::sexp::Integer::from_i64(difference));
                    match distance {
                        Object::Value(distance) => value_eq(self.tree, &difference, self.symbols, distance),
                        _ => false,
                    }
                } else {
                    second > first
                }
            })
        }))
    }

    /// `Sexp::Sibling#index_matches`: the indexes of the elements of `o`
    /// that `pattern` is satisfied by (or `==` to).
    fn index_matches(&self, pattern: &Object, o: &Value) -> Result<Vec<usize>> {
        let Value::Sexp(sexp) = o else { return Ok(Vec::new()) };
        let mut indexes = Vec::new();
        for (index, element) in self.tree.get(*sexp).elements.iter().enumerate() {
            if self.satisfy_or_equal(pattern, element)? {
                indexes.push(index);
            }
        }
        Ok(indexes)
    }

    /// `object == o`. A matcher (a `Sexp` subclass) or a module is never
    /// `==` to a value of a translated tree.
    fn equals(&self, object: &Object, o: &Value) -> bool {
        match object {
            Object::Value(value) => value_eq(self.symbols, value, self.tree, o),
            Object::Module(_) | Object::Matcher(_) => false,
        }
    }
}

/// The index in [`TREE_CLASSES`] of a tree value's class.
fn tree_class(value: &Value) -> usize {
    match value {
        Value::Nil => 0,
        Value::True => 1,
        Value::False => 2,
        Value::Symbol(_) => 3,
        Value::String(_) => 4,
        Value::Integer(_) => 5,
        Value::Float(_) => 6,
        Value::Rational(_) => 7,
        Value::Complex(_) => 8,
        Value::Range(_) => 9,
        Value::Regexp(_) => 10,
        Value::Array(_) => 11,
        Value::Sexp(_) => 12,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sexp::{Integer, UTF_8};

    /// `s(:block, s(:call, nil, :puts, s(:str, "x")), s(:lit, 1))`.
    fn sample() -> (Tree, SexpId) {
        let mut tree = Tree::default();
        let puts = tree.intern(b"puts", UTF_8);
        let string = Value::string(crate::sexp::RubyString::new("x", UTF_8));
        let str_sexp = tree.add(vec![Value::static_symbol("str"), string], 1, 1);
        let call = tree.add(vec![Value::static_symbol("call"), Value::Nil, puts, Value::Sexp(str_sexp)], 1, 1);
        let lit = tree.add(vec![Value::static_symbol("lit"), Value::integer(Integer::from_i64(1))], 2, 2);
        let block = tree.add(vec![Value::static_symbol("block"), Value::Sexp(call), Value::Sexp(lit)], 1, 2);
        (tree, block)
    }

    fn satisfied(source: &str) -> Vec<bool> {
        let (tree, block) = sample();
        let filter = Filter::parse(source).unwrap();
        let mut sexps = vec![block];
        tree.deep_each(block, |sexp| {
            sexps.push(sexp);
            true
        });
        sexps.iter().map(|sexp| filter.satisfy(&tree, &Value::Sexp(*sexp)).unwrap()).collect()
    }

    #[test]
    fn satisfies_like_sexp_matcher() {
        // Pre-order: block, call, str, lit.
        assert_eq!(satisfied("(call nil :puts ___)"), [false, true, false, false]);
        assert_eq!(satisfied("(call nil :puts _)"), [false, true, false, false]);
        assert_eq!(satisfied("(call nil :puts)"), [false, false, false, false]);
        assert_eq!(satisfied("[t lit]"), [false, false, false, true]);
        assert_eq!(satisfied("[any [t lit] [t str]]"), [false, false, true, true]);
        assert_eq!(satisfied("[child (str ___)]"), [true, true, true, false]);
        assert_eq!(satisfied("[include [m /^pu/]]"), [false, true, false, false]);
        assert_eq!(satisfied("(_ [k Integer])"), [false, false, false, true]);
        assert_eq!(satisfied("[not? [t block]]"), [false, true, true, true]);
    }

    #[test]
    fn filter_sexp_deletes_satisfying_sexps_below_the_root() {
        let (mut tree, block) = sample();
        let filters = [Filter::parse("(call nil :puts ___)").unwrap(), Filter::parse("[t block]").unwrap()];
        filter_sexp(&mut tree, block, &filters).unwrap();
        assert_eq!(crate::sexp::dump(&tree, &Value::Sexp(block)), "(@1 :block (@2 :lit 1))");
        tree.finish();
        tree.finish();
        assert_eq!(tree.mass(block), 2);
    }

    #[test]
    fn raises_as_ruby_does() {
        let (mut tree, block) = sample();
        let before = crate::sexp::dump(&tree, &Value::Sexp(block));
        let filters = [Filter::parse("[child foo]").unwrap()];
        let error = filter_sexp(&mut tree, block, &filters).unwrap_err();
        assert_eq!(error.class, "NoMethodError");
        assert_eq!(error.message, "undefined method `satisfy?' for an instance of Symbol");
        assert_eq!(crate::sexp::dump(&tree, &Value::Sexp(block)), before);
        let error = Filter::parse("[k foo]").unwrap().satisfy(&tree, &Value::Sexp(block)).unwrap_err();
        assert_eq!((error.class, error.message.as_str()), ("TypeError", "class or module required"));
    }
}
