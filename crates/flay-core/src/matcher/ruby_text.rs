//! Ruby's `to_s` and `inspect` for the values of a translated tree and the
//! objects of a filter, as `Sexp::Pattern#satisfy?` (`o.to_s`),
//! `Sexp.m` (`value.to_s`) and the parser's error messages (`%p`) use them.
//!
//! Strings are inspected as Ruby does with the default external encoding
//! UTF-8. Which non-ASCII characters are printable is approximated: control
//! characters, U+2028, U+2029 and noncharacters are not; unassigned code
//! points count as printable here, though Ruby escapes them.

use super::regexp::{self, escaped_character};
use super::{Matcher, Object, Result, TREE_CLASSES};
use crate::ruby_format::float_to_s;
use crate::sexp::{Encoding, Integer, RubyString, Tree, Value, UTF_8};
use crate::RubyException;

/// `value.to_s` for a value of `tree`.
pub fn to_s(tree: &Tree, value: &Value) -> Result<RubyString> {
    let ascii = |text: String| RubyString::new(text, regexp::US_ASCII);
    Ok(match value {
        Value::Nil => ascii(String::new()),
        Value::True => ascii("true".into()),
        Value::False => ascii("false".into()),
        Value::Symbol(id) => {
            let (bytes, encoding) = tree.symbol(*id);
            RubyString::new(bytes, encoding)
        }
        Value::String(string) => (**string).clone(),
        Value::Integer(_) | Value::Float(_) | Value::Rational(_) | Value::Complex(_) => ascii(number_to_s(value)),
        Value::Range(range) => {
            let (first, last, exclusive) = &**range;
            let bound = |bound: &Option<Integer>| bound.as_ref().map_or(String::new(), Integer::to_s);
            ascii(format!("{}{}{}", bound(first), if *exclusive { "..." } else { ".." }, bound(last)))
        }
        Value::Regexp(regexp) => RubyString::new(regexp::to_s(regexp, Some(b'/'))?, regexp.encoding),
        Value::Array(_) | Value::Sexp(_) => RubyString::new(inspect(tree, value)?, UTF_8),
    })
}

/// `to_s` of an Integer, Float, Rational or Complex.
fn number_to_s(value: &Value) -> String {
    match value {
        Value::Integer(integer) => integer.to_s(),
        Value::Float(float) => float_to_s(*float),
        Value::Rational(rational) => format!("{}/{}", rational.0.to_s(), rational.1.to_s()),
        Value::Complex(complex) => complex_to_s(&complex.0, &complex.1),
        _ => unreachable!("number_to_s is only called with numbers"),
    }
}

/// `Complex#to_s` (`f_format`): the real part, the imaginary part's sign
/// and absolute value, `*` when that does not end in a digit, and `i`.
fn complex_to_s(real: &Value, imaginary: &Value) -> String {
    let (positive, absolute) = match imaginary {
        Value::Float(float) => (float.is_nan() || !float.is_sign_negative(), Value::Float(float.abs())),
        Value::Integer(integer) => (!integer.negative, Value::integer(Integer::new(false, &integer.limbs))),
        Value::Rational(rational) => {
            let numerator = Integer::new(false, &rational.0.limbs);
            (!rational.0.negative, Value::Rational(Box::new((numerator, rational.1.clone()))))
        }
        other => (true, other.clone()),
    };
    let mut text = number_to_s(real);
    text.push(if positive { '+' } else { '-' });
    text.push_str(&number_to_s(&absolute));
    if !text.ends_with(|character: char| character.is_ascii_digit()) {
        text.push('*');
    }
    text.push('i');
    text
}

/// `value.inspect` for a value of `tree` (`Sexp#inspect` without the
/// `VERBOSE` line suffix).
pub fn inspect(tree: &Tree, value: &Value) -> Result<Vec<u8>> {
    let joined = |values: &[Value], open: &str, close: &str| -> Result<Vec<u8>> {
        let mut text = open.as_bytes().to_vec();
        for (index, value) in values.iter().enumerate() {
            if index > 0 {
                text.extend(b", ");
            }
            text.extend(inspect(tree, value)?);
        }
        text.extend(close.bytes());
        Ok(text)
    };
    Ok(match value {
        Value::Nil => b"nil".to_vec(),
        Value::Symbol(id) => {
            let (bytes, encoding) = tree.symbol(*id);
            symbol_inspect(bytes, encoding)?
        }
        Value::String(string) => string_inspect(&string.bytes, string.encoding)?,
        Value::Rational(_) | Value::Complex(_) => format!("({})", number_to_s(value)).into_bytes(),
        Value::Range(range) => {
            // `Range#inspect` leaves out a nil end, or a nil start unless the
            // end is nil too.
            let (first, last, exclusive) = &**range;
            let bound = |bound: &Option<Integer>| bound.as_ref().map_or("nil".to_string(), Integer::to_s);
            let first = if first.is_some() || last.is_none() { bound(first) } else { String::new() };
            let last = if last.is_some() || range.0.is_none() { bound(last) } else { String::new() };
            format!("{first}{}{last}", if *exclusive { "..." } else { ".." }).into_bytes()
        }
        Value::Regexp(regexp) => regexp::inspect(regexp)?,
        Value::Array(values) => joined(values, "[", "]")?,
        Value::Sexp(id) => joined(&tree.get(*id).elements, "s(", ")")?,
        other => to_s(tree, other)?.bytes,
    })
}

/// `String#inspect` (`rb_str_inspect`).
pub fn string_inspect(bytes: &[u8], encoding: Encoding) -> Result<Vec<u8>> {
    let unicode = encoding == UTF_8;
    let mut text = b"\"".to_vec();
    let mut index = 0;
    while index < bytes.len() {
        let start = index;
        let character = if bytes[index] < 0x80 {
            index += 1;
            u32::from(bytes[start])
        } else {
            match regexp::character_length(bytes, index, encoding)? {
                None => {
                    text.extend(format!("\\x{:02X}", bytes[index]).bytes());
                    index += 1;
                    continue;
                }
                Some(length) => {
                    index += length;
                    regexp::code_point(bytes, start, length, encoding)
                }
            }
        };
        let escape = match character {
            0x22 | 0x5c => None,
            0x23 if matches!(bytes.get(index), Some(b'$' | b'@' | b'{')) => None,
            0x0a => Some("\\n"),
            0x0d => Some("\\r"),
            0x09 => Some("\\t"),
            0x0c => Some("\\f"),
            0x0b => Some("\\v"),
            0x08 => Some("\\b"),
            0x07 => Some("\\a"),
            0x1b => Some("\\e"),
            _ => {
                let printable = if character < 0x80 {
                    (0x20..0x7f).contains(&character)
                } else {
                    unicode && is_printable_non_ascii(character)
                };
                if printable {
                    text.extend_from_slice(&bytes[start..index]);
                } else {
                    escaped_character(&mut text, character, unicode);
                }
                continue;
            }
        };
        match escape {
            Some(escape) => text.extend(escape.bytes()),
            None => text.extend([b'\\', character as u8]),
        }
    }
    text.push(b'"');
    Ok(text)
}

/// Whether Onigmo counts a non-ASCII code point as printable (see the
/// module documentation).
fn is_printable_non_ascii(character: u32) -> bool {
    !((0x80..=0x9f).contains(&character)
        || character == 0x2028
        || character == 0x2029
        || (0xfdd0..=0xfdef).contains(&character)
        || character & 0xfffe == 0xfffe)
}

/// `Symbol#inspect`: `:name` when the name is one Ruby writes bare,
/// `:"..."` otherwise.
pub fn symbol_inspect(bytes: &[u8], encoding: Encoding) -> Result<Vec<u8>> {
    let printable = std::str::from_utf8(bytes)
        .is_ok_and(|text| text.chars().all(|character| character >= ' ' && is_printable_char(character)));
    let bare = (encoding == UTF_8 || bytes.is_ascii()) && printable && is_symbol_name(bytes);
    let mut text = b":".to_vec();
    if bare {
        text.extend_from_slice(bytes);
    } else {
        text.extend(string_inspect(bytes, encoding)?);
    }
    Ok(text)
}

fn is_printable_char(character: char) -> bool {
    let code = u32::from(character);
    if code < 0x80 {
        (0x20..0x7f).contains(&code)
    } else {
        is_printable_non_ascii(code)
    }
}

#[derive(Clone, Copy, PartialEq)]
enum IdType {
    Local,
    Const,
    Global,
    Instance,
    Class,
    Junk,
}

/// `rb_enc_symname_type(name, len, enc, IDSET_ATTRSET_FOR_SYNTAX) != -1`:
/// whether `Symbol#inspect` writes the name without quotes.
fn is_symbol_name(name: &[u8]) -> bool {
    symbol_name_type(name).is_some()
}

fn symbol_name_type(name: &[u8]) -> Option<IdType> {
    let at = |index: usize| name.get(index).copied().unwrap_or(0);
    let end = name.len();
    let (mut index, id_type) = match *name.first()? {
        b'$' => {
            if is_special_global_name(&name[1..]) {
                return Some(IdType::Global);
            }
            (1, IdType::Global)
        }
        b'@' if at(1) == b'@' => (2, IdType::Class),
        b'@' => (1, IdType::Instance),
        b'<' => {
            let length = match (at(1), at(2)) {
                (b'<', _) => 2,
                (b'=', b'>') => 3,
                (b'=', _) => 2,
                _ => 1,
            };
            return (length == end).then_some(IdType::Junk);
        }
        b'>' => return (end == if matches!(at(1), b'>' | b'=') { 2 } else { 1 }).then_some(IdType::Junk),
        b'=' => {
            let length = match (at(1), at(2)) {
                (b'~', _) => 2,
                (b'=', b'=') => 3,
                (b'=', _) => 2,
                _ => return None,
            };
            return (length == end).then_some(IdType::Junk);
        }
        b'*' => return (end == if at(1) == b'*' { 2 } else { 1 }).then_some(IdType::Junk),
        b'+' | b'-' => return (end == if at(1) == b'@' { 2 } else { 1 }).then_some(IdType::Junk),
        b'|' | b'^' | b'&' | b'/' | b'%' | b'~' | b'`' => return (end == 1).then_some(IdType::Junk),
        b'[' if at(1) == b']' => return (end == if at(2) == b'=' { 3 } else { 2 }).then_some(IdType::Junk),
        b'[' => (0, IdType::Junk),
        b'!' => {
            if end == 1 {
                return Some(IdType::Junk);
            }
            return (matches!(at(1), b'=' | b'~') && end == 2).then_some(IdType::Junk);
        }
        first if first.is_ascii_uppercase() => (0, IdType::Const),
        _ => (0, IdType::Local),
    };
    let allowed_attrset = |id_type: IdType| matches!(id_type, IdType::Local | IdType::Const);
    let first = at(index);
    if index >= end || (first != b'_' && !first.is_ascii_alphabetic() && first.is_ascii()) {
        if end > 1 && name[end - 1] == b'=' {
            return symbol_name_type(&name[..end - 1]).filter(|id_type| allowed_attrset(*id_type)).map(|_| IdType::Junk);
        }
        return None;
    }
    while index < end && (name[index].is_ascii_alphanumeric() || name[index] == b'_' || !name[index].is_ascii()) {
        index += 1;
    }
    if index >= end {
        return Some(id_type);
    }
    let mut id_type = id_type;
    match name[index] {
        b'!' | b'?' => {
            if matches!(id_type, IdType::Global | IdType::Class | IdType::Instance) {
                return None;
            }
            index += 1;
            if index + 1 < end || at(index) != b'=' {
                return (index == end).then_some(IdType::Junk);
            }
            // `a?=`: an attribute writer of a junk name is not allowed.
            return None;
        }
        b'=' => {
            if !allowed_attrset(id_type) {
                return None;
            }
            id_type = IdType::Junk;
            index += 1;
        }
        _ => {}
    }
    (index == end).then_some(id_type)
}

/// `is_special_global_name`: `$~`, `$1`, `$-w` and the like.
fn is_special_global_name(name: &[u8]) -> bool {
    const PUNCTUATION: &[u8] = b"~*$?!@/\\;,.=:<>\"&`'+0";
    match name.first() {
        None => false,
        Some(first) if PUNCTUATION.contains(first) => name.len() == 1,
        Some(b'-') => match name.get(1) {
            None => false,
            Some(second) if second.is_ascii_alphanumeric() || *second == b'_' => name.len() == 2,
            Some(second) if !second.is_ascii() => std::str::from_utf8(&name[1..]).is_ok_and(|rest| rest.chars().count() == 1),
            Some(_) => name.len() == 1,
        },
        Some(_) => name.iter().all(u8::is_ascii_digit),
    }
}

/// How `NoMethodError` names the receiver in Ruby 3.3: `nil`, `true`,
/// `false`, `class String`, `module Kernel`, `an instance of Symbol`.
pub fn receiver_description(object: &Object) -> String {
    match object {
        Object::Value(Value::Nil) => "nil".to_string(),
        Object::Value(Value::True) => "true".to_string(),
        Object::Value(Value::False) => "false".to_string(),
        Object::Value(value) => format!("an instance of {}", TREE_CLASSES[super::tree_class(value)]),
        Object::Module(module) => format!("{} {}", if module.is_class { "class" } else { "module" }, module.name),
        Object::Matcher(_) => "an instance of Sexp::Matcher".to_string(),
    }
}

/// `object.inspect` for an object of a filter.
pub fn object_inspect(symbols: &Tree, object: &Object) -> Result<Vec<u8>> {
    match object {
        Object::Value(value) => inspect(symbols, value),
        Object::Module(module) => Ok(module.name.clone().into_bytes()),
        Object::Matcher(matcher) => matcher_inspect(symbols, matcher),
    }
}

/// `inspect` of each `Sexp::Matcher` class.
fn matcher_inspect(symbols: &Tree, matcher: &Matcher) -> Result<Vec<u8>> {
    let joined = |objects: &[Object], separator: &str| -> Result<Vec<u8>> {
        let mut text = Vec::new();
        for (index, object) in objects.iter().enumerate() {
            if index > 0 {
                text.extend(separator.bytes());
            }
            text.extend(object_inspect(symbols, object)?);
        }
        Ok(text)
    };
    let wrapped = |name: &str, inner: Vec<u8>| [name.as_bytes(), b"(", &inner, b")"].concat();
    Ok(match matcher {
        Matcher::Matcher(elements) => wrapped("q", joined(elements, ", ")?),
        Matcher::Wild => b"_".to_vec(),
        Matcher::Remaining => b"___".to_vec(),
        Matcher::Atom => b"atom".to_vec(),
        Matcher::Any(options) => joined(options, " | ")?,
        Matcher::All(options) => joined(options, " & ")?,
        Matcher::Not(value) => wrapped("not?", object_inspect(symbols, value)?),
        Matcher::Child(child) => wrapped("child", object_inspect(symbols, child)?),
        Matcher::Include(value) => wrapped("include", object_inspect(symbols, value)?),
        Matcher::Pattern(pattern) => wrapped("m", regexp::inspect(&pattern.regexp)?),
        Matcher::Klass(pattern) => wrapped("k", format_argument(symbols, pattern)?),
        Matcher::Type(sexp_type) => wrapped("t", format_argument(symbols, sexp_type)?),
        Matcher::Sibling { subject, sibling, .. } => {
            [object_inspect(symbols, subject)?, b" >> ".to_vec(), object_inspect(symbols, sibling)?].concat()
        }
    })
}

/// `"%p" % object`: an Array (every matcher is one) gives its elements as
/// the arguments, so its first element is inspected.
fn format_argument(symbols: &Tree, object: &Object) -> Result<Vec<u8>> {
    let too_few = || RubyException { class: "ArgumentError", message: "too few arguments".to_string() };
    match object {
        Object::Matcher(matcher) => match &**matcher {
            Matcher::Matcher(elements) => object_inspect(symbols, elements.first().ok_or_else(too_few)?),
            _ => Err(too_few()),
        },
        other => object_inspect(symbols, other),
    }
}

/// `object.to_s` for an object of a filter, as `Sexp.m` calls it.
/// `Sexp#to_s` is `Sexp#inspect` (`s(...)`), which builds an empty copy
/// with `self.class.new`: that raises for the classes whose `initialize`
/// takes arguments.
pub fn object_to_s(symbols: &Tree, object: &Object) -> Result<Vec<u8>> {
    let wrong_arguments = |expected: &str| RubyException {
        class: "ArgumentError",
        message: format!("wrong number of arguments (given 0, expected {expected})"),
    };
    match object {
        Object::Value(value) => Ok(to_s(symbols, value)?.bytes),
        Object::Module(module) => Ok(module.name.clone().into_bytes()),
        Object::Matcher(matcher) => match &**matcher {
            Matcher::Matcher(elements) => {
                let mut text = b"s(".to_vec();
                for (index, element) in elements.iter().enumerate() {
                    if index > 0 {
                        text.extend(b", ");
                    }
                    text.extend(object_inspect(symbols, element)?);
                }
                text.push(b')');
                Ok(text)
            }
            Matcher::Wild | Matcher::Remaining | Matcher::Atom | Matcher::Any(_) | Matcher::All(_) => Ok(b"s()".to_vec()),
            Matcher::Sibling { .. } => Err(wrong_arguments("2..3")),
            _ => Err(wrong_arguments("1")),
        },
    }
}
