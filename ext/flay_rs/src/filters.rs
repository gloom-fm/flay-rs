//! Converts the entries of Flay's `option[:filters]` (`Sexp::Matcher`s built
//! with `Sexp::Matcher.parse` or the `s{}` DSL, or whatever `parse`
//! returned) into flay-core [`Filter`]s, by writing each as the text
//! `Filter::from_serialized` reads (see
//! `crates/flay-core/src/matcher/serialized.rs`).
//!
//! Raises ArgumentError for objects flay-core cannot hold: plain Sexps,
//! Arrays, Hashes, subclasses of the core classes and of the
//! `Sexp::Matcher` classes, and Ranges with bounds other than Integers and
//! nil.

use flay_core::matcher::Filter;
use magnus::{prelude::*, value::ReprValue, Error, Float, Integer, RArray, RClass, RString, Ruby, Symbol, Value};

/// The classes of the values in a translated tree, in the order of
/// `TREE_CLASSES` in `crates/flay-core/src/matcher.rs`.
const TREE_CLASSES: [&str; 13] = [
    "NilClass", "TrueClass", "FalseClass", "Symbol", "String", "Integer", "Float", "Rational", "Complex", "Range",
    "Regexp", "Array", "Sexp",
];

/// The value classes a filter may hold (by exact class).
const VALUE_CLASSES: [&str; 11] = [
    "NilClass", "TrueClass", "FalseClass", "Integer", "Float", "Rational", "Complex", "Range", "Symbol", "String",
    "Regexp",
];

/// Each `Sexp::Matcher` class (by exact class) and the attributes its
/// `satisfy?` reads; `None` for its elements.
const MATCHER_ATTRIBUTES: [(&str, Option<&[&str]>); 13] = [
    ("Sexp::Matcher", None),
    ("Sexp::Wild", Some(&[])),
    ("Sexp::Remaining", Some(&[])),
    ("Sexp::Atom", Some(&[])),
    ("Sexp::Any", Some(&["options"])),
    ("Sexp::All", Some(&["options"])),
    ("Sexp::Not", Some(&["value"])),
    ("Sexp::Child", Some(&["child"])),
    ("Sexp::Include", Some(&["value"])),
    ("Sexp::Pattern", Some(&["pattern"])),
    ("Sexp::Klass", Some(&["pattern"])),
    ("Sexp::Type", Some(&["sexp_type"])),
    ("Sexp::Sibling", Some(&["subject", "sibling", "distance"])),
];

/// `option[:filters]` as flay-core filters.
pub fn convert(ruby: &Ruby, filters: Value) -> Result<Vec<Filter>, Error> {
    let filters: RArray = filters.funcall("to_a", ())?;
    let mut converted = Vec::with_capacity(filters.len());
    for filter in filters {
        let text = dump(ruby, filter)?;
        let filter = Filter::from_serialized(&text)
            .map_err(|exception| crate::ruby_exception(ruby, &exception))?;
        converted.push(filter);
    }
    Ok(converted)
}

/// One object as text.
fn dump(ruby: &Ruby, object: Value) -> Result<String, Error> {
    if let Some(matcher_class) = sexp_matcher_class(ruby) {
        if object.is_kind_of(matcher_class) {
            return dump_matcher(ruby, object);
        }
    }
    if object.is_kind_of(ruby.class_module()) {
        return dump_module(ruby, object);
    }
    let class_name = class_name(object)?;
    if !VALUE_CLASSES.contains(&class_name.as_str()) {
        return Err(cannot_convert(&format!("a {class_name}"), object));
    }
    Ok(match class_name.as_str() {
        "NilClass" => "nil".into(),
        "TrueClass" => "true".into(),
        "FalseClass" => "false".into(),
        "Integer" => format!("i:{}", object.funcall::<_, _, String>("to_s", ())?),
        "Float" => format!("f:{:016x}", Float::try_convert(object)?.to_f64().to_bits()),
        "Rational" => {
            let numerator: Integer = object.funcall("numerator", ())?;
            let denominator: Integer = object.funcall("denominator", ())?;
            format!("rational:{numerator}:{denominator}")
        }
        "Complex" => {
            let real = dump(ruby, object.funcall("real", ())?)?;
            let imaginary = dump(ruby, object.funcall("imaginary", ())?)?;
            format!("(complex {real} {imaginary})")
        }
        "Range" => {
            let first = dump_bound(ruby, object.funcall("begin", ())?)?;
            let last = dump_bound(ruby, object.funcall("end", ())?)?;
            let exclusive: bool = object.funcall("exclude_end?", ())?;
            format!("(range {first} {last} {exclusive})")
        }
        "Symbol" => {
            let name: RString = Symbol::try_convert(object)?.funcall("to_s", ())?;
            format!("sym:{}:{}", encoding_name(object)?, hex_bytes(name))
        }
        "String" => format!("str:{}:{}", encoding_name(object)?, hex_bytes(RString::try_convert(object)?)),
        "Regexp" => {
            let options: i64 = object.funcall("options", ())?;
            let source: RString = object.funcall("source", ())?;
            format!("regexp:{}:{options}:{}", encoding_name(object)?, hex_bytes(source))
        }
        _ => unreachable!("VALUE_CLASSES lists the classes handled"),
    })
}

/// `Sexp::Matcher`, when sexp_processor is loaded.
fn sexp_matcher_class(ruby: &Ruby) -> Option<RClass> {
    let sexp: RClass = ruby.class_object().const_get("Sexp").ok()?;
    sexp.const_get("Matcher").ok()
}

/// A matcher: its class name without `Sexp::`, then the objects its
/// `satisfy?` reads.
fn dump_matcher(ruby: &Ruby, matcher: Value) -> Result<String, Error> {
    let class_name = class_name(matcher)?;
    let Some((_, attributes)) = MATCHER_ATTRIBUTES.iter().find(|(name, _)| *name == class_name) else {
        return Err(cannot_convert(&format!("a {class_name}"), matcher));
    };
    let mut objects: Vec<Value> = Vec::new();
    match attributes {
        // `each.to_a`: `Sexp#to_a` also converts the elements.
        None => objects.extend(matcher.funcall::<_, _, Value>("each", ())?.funcall::<_, _, RArray>("to_a", ())?),
        Some(attributes) => {
            for attribute in *attributes {
                let value: Value = matcher.funcall(*attribute, ())?;
                if *attribute == "options" {
                    objects.extend(RArray::try_convert(value)?);
                } else {
                    objects.push(value);
                }
            }
        }
    }
    let mut parts = vec![class_name.trim_start_matches("Sexp::").to_string()];
    for object in objects {
        parts.push(dump(ruby, object)?);
    }
    Ok(format!("({})", parts.join(" ")))
}

/// A class or module: whether it is a class, which tree classes are it or
/// inherit from it (`klass <= mod`), and its name.
fn dump_module(ruby: &Ruby, module: Value) -> Result<String, Error> {
    let kind = if module.is_kind_of(ruby.class_class()) { "class" } else { "module" };
    let mut tree_classes = 0u32;
    for (index, name) in TREE_CLASSES.iter().enumerate() {
        // `Sexp` is the only one that may be missing; a matcher needs it.
        let class: Value = ruby.class_object().const_get(*name)?;
        if class.funcall::<_, _, Value>("<=", (module,))?.to_bool() {
            tree_classes |= 1 << index;
        }
    }
    let name: Value = module.funcall("name", ())?;
    let name: RString = if name.is_nil() { module.funcall("inspect", ())? } else { RString::try_convert(name)? };
    Ok(format!("{kind}:{tree_classes}:{}", hex_bytes(name)))
}

/// A Range bound: nil or an Integer.
fn dump_bound(ruby: &Ruby, bound: Value) -> Result<String, Error> {
    if bound.is_nil() || class_name(bound)? == "Integer" {
        return dump(ruby, bound);
    }
    let inspect: String = bound.funcall("inspect", ())?;
    Err(Error::new(Ruby::get_with(bound).exception_arg_error(), format!("flay_rs cannot convert a Range bound {inspect} in a filter")))
}

fn class_name(object: Value) -> Result<String, Error> {
    object.class().funcall("to_s", ())
}

fn encoding_name(object: Value) -> Result<String, Error> {
    object.funcall::<_, _, Value>("encoding", ())?.funcall("name", ())
}

fn hex_bytes(string: RString) -> String {
    // SAFETY: the bytes are copied before any Ruby code runs.
    unsafe { string.as_slice() }.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn cannot_convert(what: &str, object: Value) -> Error {
    let inspect: String = object.funcall("inspect", ()).unwrap_or_default();
    Error::new(Ruby::get_with(object).exception_arg_error(), format!("flay_rs cannot convert {what} in a filter: {inspect}"))
}
