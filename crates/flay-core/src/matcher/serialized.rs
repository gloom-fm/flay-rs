//! A filter as text, in the format `parity/matcher_serializer.rb` writes
//! for any Ruby object built with `Sexp::Matcher.parse` or the `s{}` DSL:
//!
//! ```text
//! object  = "(" CLASS object* ")"      a Sexp::Matcher (CLASS without "Sexp::"):
//!                                        Matcher: its elements
//!                                        Wild, Remaining, Atom: nothing
//!                                        Any, All: options
//!                                        Not, Include: value; Child: child
//!                                        Pattern, Klass: pattern; Type: sexp_type
//!                                        Sibling: subject sibling distance
//!         | "(complex" object object ")" | "(range" object object BOOL ")"
//!         | "nil" | "true" | "false"
//!         | "i:" DECIMAL                  Integer
//!         | "f:" HEX                      Float, its 8 bytes big-endian
//!         | "rational:" DECIMAL ":" DECIMAL
//!         | "sym:" ENCODING ":" HEX       Symbol, its bytes
//!         | "str:" ENCODING ":" HEX       String
//!         | "regexp:" ENCODING ":" OPTIONS ":" HEX    Regexp: options, source
//!         | "class:" MASK ":" HEX | "module:" MASK ":" HEX
//!                                       Module: which TREE_CLASSES are kinds
//!                                       of it, its name
//! ```

use std::sync::Mutex;

use super::parser::decimal;
use super::regexp::{CompileError, CompiledRegexp, US_ASCII};
use super::{Filter, Matcher, Module, Object, Result};
use crate::sexp::{self, Encoding, Integer, RubyString, Tree, Value, ASCII_8BIT, UTF_8};
use crate::RubyException;

/// Reads a filter.
pub fn read(text: &str) -> Result<Filter> {
    let mut reader = Reader { tokens: tokens(text).into_iter(), symbols: Tree::default() };
    let object = reader.object()?;
    if reader.tokens.next().is_some() {
        return Err(format_error("text after the filter"));
    }
    Ok(Filter { symbols: reader.symbols, object })
}

fn tokens(text: &str) -> Vec<&str> {
    let mut tokens = Vec::new();
    let mut start = None;
    for (index, character) in text.char_indices() {
        let separator = character.is_whitespace() || character == '(' || character == ')';
        if separator {
            if let Some(from) = start.take() {
                tokens.push(&text[from..index]);
            }
            if character != ')' && character != '(' {
                continue;
            }
            tokens.push(&text[index..index + 1]);
        } else if start.is_none() {
            start = Some(index);
        }
    }
    if let Some(from) = start {
        tokens.push(&text[from..]);
    }
    tokens
}

fn format_error(what: &str) -> RubyException {
    RubyException { class: "ArgumentError", message: format!("flay_rs cannot read the serialized filter: {what}") }
}

struct Reader<'a> {
    tokens: std::vec::IntoIter<&'a str>,
    symbols: Tree,
}

impl<'a> Reader<'a> {
    fn next(&mut self) -> Result<&'a str> {
        self.tokens.next().ok_or_else(|| format_error("unexpected end"))
    }

    fn object(&mut self) -> Result<Object> {
        let token = self.next()?;
        if token == "(" {
            let class = self.next()?.to_string();
            let mut arguments = Vec::new();
            loop {
                match self.tokens.as_slice().first() {
                    Some(&")") => {
                        self.tokens.next();
                        break;
                    }
                    Some(_) => arguments.push(self.object()?),
                    None => return Err(format_error("unbalanced parentheses")),
                }
            }
            return compound(&class, arguments);
        }
        self.atom(token)
    }

    fn atom(&mut self, token: &'a str) -> Result<Object> {
        let value = match token {
            "nil" => Value::Nil,
            "true" => Value::True,
            "false" => Value::False,
            _ => {
                let (kind, rest) = token.split_once(':').ok_or_else(|| format_error(token))?;
                let fields: Vec<&str> = rest.splitn(if kind == "regexp" { 3 } else { 2 }, ':').collect();
                match (kind, fields.as_slice()) {
                    ("i", [digits]) => Value::integer(signed_decimal(digits)?),
                    ("f", [bits]) => {
                        let bits = u64::from_str_radix(bits, 16).map_err(|_| format_error(token))?;
                        Value::Float(f64::from_bits(bits))
                    }
                    ("rational", [numerator, denominator]) => {
                        Value::Rational(Box::new((signed_decimal(numerator)?, signed_decimal(denominator)?)))
                    }
                    ("sym", [encoding, bytes]) => self.symbols.intern(&unhex(bytes)?, static_encoding(encoding)),
                    ("str", [encoding, bytes]) => Value::string(RubyString::new(unhex(bytes)?, static_encoding(encoding))),
                    ("regexp", [encoding, options, source]) => Value::Regexp(Box::new(sexp::Regexp {
                        source: unhex(source)?,
                        options: options.parse().map_err(|_| format_error(token))?,
                        encoding: static_encoding(encoding),
                    })),
                    ("class" | "module", [mask, name]) => {
                        return Ok(Object::Module(Module {
                            name: String::from_utf8_lossy(&unhex(name)?).into_owned(),
                            is_class: kind == "class",
                            tree_classes: mask.parse().map_err(|_| format_error(token))?,
                        }));
                    }
                    _ => return Err(format_error(token)),
                }
            }
        };
        Ok(Object::Value(value))
    }
}

/// A `(CLASS ...)` object.
fn compound(class: &str, arguments: Vec<Object>) -> Result<Object> {
    let count = arguments.len();
    let mut arguments = arguments.into_iter();
    let mut take = || arguments.next().ok_or_else(|| format_error(&format!("too few arguments for {class}")));
    let exact = |expected: usize| {
        if count == expected {
            Ok(())
        } else {
            Err(format_error(&format!("{count} arguments for {class}")))
        }
    };
    let matcher = match class {
        "complex" => {
            exact(2)?;
            let (Object::Value(real), Object::Value(imaginary)) = (take()?, take()?) else {
                return Err(format_error("a complex part that is not a number"));
            };
            return Ok(Object::Value(Value::Complex(Box::new((real, imaginary)))));
        }
        "range" => {
            exact(3)?;
            let bound = |object: Object| match object {
                Object::Value(Value::Nil) => Ok(None),
                Object::Value(Value::Integer(integer)) => Ok(Some(*integer)),
                _ => Err(format_error("a range bound that is not an Integer or nil")),
            };
            let (first, last) = (bound(take()?)?, bound(take()?)?);
            let exclusive = matches!(take()?, Object::Value(Value::True));
            return Ok(Object::Value(Value::Range(Box::new((first, last, exclusive)))));
        }
        "Matcher" => Matcher::Matcher(arguments.collect()),
        "Any" => Matcher::Any(arguments.collect()),
        "All" => Matcher::All(arguments.collect()),
        "Wild" | "Remaining" | "Atom" => {
            exact(0)?;
            match class {
                "Wild" => Matcher::Wild,
                "Remaining" => Matcher::Remaining,
                _ => Matcher::Atom,
            }
        }
        "Not" | "Child" | "Klass" | "Type" | "Include" | "Pattern" => {
            exact(1)?;
            let argument = take()?;
            match class {
                "Not" => Matcher::Not(argument),
                "Child" => Matcher::Child(argument),
                "Klass" => Matcher::Klass(argument),
                "Type" => Matcher::Type(argument),
                "Include" => Matcher::Include(argument),
                _ => Matcher::Pattern(pattern(argument)?),
            }
        }
        "Sibling" => {
            exact(3)?;
            Matcher::Sibling { subject: take()?, sibling: take()?, distance: take()? }
        }
        _ => return Err(format_error(&format!("unknown class {class}"))),
    };
    Ok(Object::Matcher(Box::new(matcher)))
}

/// The `pattern` of a `Sexp::Pattern`, compiled.
fn pattern(object: Object) -> Result<CompiledRegexp> {
    let Object::Value(Value::Regexp(regexp)) = object else {
        return Err(format_error("a Sexp::Pattern whose pattern is not a Regexp"));
    };
    CompiledRegexp::new(*regexp.clone()).map_err(|error| {
        let source = String::from_utf8_lossy(&regexp.source).into_owned();
        match error {
            CompileError::Syntax(message) => format_error(&format!("{message}: /{source}/")),
            CompileError::Unsupported(what) => RubyException {
                class: "NotImplementedError",
                message: format!("flay_rs does not support {what} in a Sexp::Pattern: /{source}/"),
            },
        }
    })
}

fn signed_decimal(text: &str) -> Result<Integer> {
    let (negative, digits) = match text.strip_prefix('-') {
        Some(digits) => (true, digits),
        None => (false, text),
    };
    if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(format_error(text));
    }
    let magnitude = decimal(digits);
    Ok(Integer::new(negative, &magnitude.limbs))
}

fn unhex(text: &str) -> Result<Vec<u8>> {
    if text.len() % 2 != 0 {
        return Err(format_error(text));
    }
    (0..text.len())
        .step_by(2)
        .map(|index| u8::from_str_radix(&text[index..index + 2], 16).map_err(|_| format_error(text)))
        .collect()
}

/// An encoding name as an [`Encoding`]: the ones the crate names, or the
/// name kept for the rest of the process.
fn static_encoding(name: &str) -> Encoding {
    static NAMES: Mutex<Vec<&'static str>> = Mutex::new(Vec::new());
    for known in [UTF_8, ASCII_8BIT, US_ASCII] {
        if known == name {
            return known;
        }
    }
    let mut names = NAMES.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    if let Some(known) = names.iter().find(|known| **known == name) {
        return known;
    }
    let leaked: &'static str = Box::leak(name.to_string().into_boxed_str());
    names.push(leaked);
    leaked
}

/// Writes a filter's object.
pub fn write(symbols: &Tree, object: &Object) -> String {
    let mut text = String::new();
    write_object(&mut text, symbols, object);
    text
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn write_object(out: &mut String, symbols: &Tree, object: &Object) {
    match object {
        Object::Value(value) => write_value(out, symbols, value),
        Object::Module(module) => {
            let kind = if module.is_class { "class" } else { "module" };
            out.push_str(&format!("{kind}:{}:{}", module.tree_classes, hex(module.name.as_bytes())));
        }
        Object::Matcher(matcher) => {
            let list = |out: &mut String, class: &str, objects: &[&Object]| {
                out.push('(');
                out.push_str(class);
                for object in objects {
                    out.push(' ');
                    write_object(out, symbols, object);
                }
                out.push(')');
            };
            match &**matcher {
                Matcher::Matcher(elements) => list(out, "Matcher", &elements.iter().collect::<Vec<_>>()),
                Matcher::Wild => list(out, "Wild", &[]),
                Matcher::Remaining => list(out, "Remaining", &[]),
                Matcher::Atom => list(out, "Atom", &[]),
                Matcher::Any(options) => list(out, "Any", &options.iter().collect::<Vec<_>>()),
                Matcher::All(options) => list(out, "All", &options.iter().collect::<Vec<_>>()),
                Matcher::Not(value) => list(out, "Not", &[value]),
                Matcher::Child(child) => list(out, "Child", &[child]),
                Matcher::Include(value) => list(out, "Include", &[value]),
                Matcher::Klass(pattern) => list(out, "Klass", &[pattern]),
                Matcher::Type(sexp_type) => list(out, "Type", &[sexp_type]),
                Matcher::Pattern(pattern) => {
                    out.push_str("(Pattern ");
                    write_value(out, symbols, &Value::Regexp(Box::new(pattern.regexp.clone())));
                    out.push(')');
                }
                Matcher::Sibling { subject, sibling, distance } => list(out, "Sibling", &[subject, sibling, distance]),
            }
        }
    }
}

fn write_value(out: &mut String, symbols: &Tree, value: &Value) {
    let text = match value {
        Value::Nil => "nil".to_string(),
        Value::True => "true".to_string(),
        Value::False => "false".to_string(),
        Value::Integer(integer) => format!("i:{}", integer.to_s()),
        Value::Float(float) => format!("f:{:016x}", float.to_bits()),
        Value::Rational(rational) => format!("rational:{}:{}", rational.0.to_s(), rational.1.to_s()),
        Value::Symbol(id) => {
            // Ruby gives an ASCII-only Symbol the encoding US-ASCII.
            let (bytes, encoding) = symbols.symbol(*id);
            format!("sym:{}:{}", if bytes.is_ascii() { US_ASCII } else { encoding }, hex(bytes))
        }
        Value::String(string) => format!("str:{}:{}", string.encoding, hex(&string.bytes)),
        Value::Regexp(regexp) => format!("regexp:{}:{}:{}", regexp.encoding, regexp.options, hex(&regexp.source)),
        Value::Complex(complex) => {
            out.push_str("(complex ");
            write_value(out, symbols, &complex.0);
            out.push(' ');
            write_value(out, symbols, &complex.1);
            out.push(')');
            return;
        }
        Value::Range(range) => {
            let bound = |bound: &Option<Integer>| bound.as_ref().map_or("nil".to_string(), |integer| format!("i:{}", integer.to_s()));
            format!("(range {} {} {})", bound(&range.0), bound(&range.1), range.2)
        }
        Value::Array(_) | Value::Sexp(_) => unreachable!("filters hold no Arrays or plain sexps"),
    };
    out.push_str(&text);
}
