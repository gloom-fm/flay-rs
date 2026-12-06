//! `Sexp::Matcher::Parser`: `Sexp::Matcher.parse`.
//!
//! The parser resolves constants (`[k String]`) with `Object.const_get` in
//! Ruby. This port knows the constants in [`constant`]; any other name
//! raises `NameError` as an undefined constant does.

use std::collections::VecDeque;

use super::regexp::{self, CompileError, CompiledRegexp, FIXEDENCODING, US_ASCII};
use super::ruby_text::{object_inspect, object_to_s, string_inspect};
use super::{Filter, Matcher, Module, Object, Result, TREE_CLASSES};
use crate::sexp::{self, Integer, RubyString, Tree, Value, UTF_8};
use crate::RubyException;

/// `Sexp::Matcher.parse(s)`: `Parser.new(s).parse`.
pub fn parse(source: &str) -> Result<Filter> {
    let mut parser = Parser { tokens: lex(source), symbols: Tree::default() };
    let object = parser.parse()?;
    Ok(Filter { symbols: parser.symbols, object })
}

/// `Parser#lex`: `s.scan %r%[()\[\]]|\"[^"]*\"|/[^/]*/|:?[\w?!=~-]+%`.
/// Text that no alternative matches is skipped.
fn lex(source: &str) -> VecDeque<&str> {
    let bytes = source.as_bytes();
    let is_word = |byte: u8| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'?' | b'!' | b'=' | b'~' | b'-');
    let mut tokens = VecDeque::new();
    let mut index = 0;
    while index < bytes.len() {
        let start = index;
        let end = match bytes[index] {
            b'(' | b')' | b'[' | b']' => Some(index + 1),
            quote @ (b'"' | b'/') => bytes[index + 1..].iter().position(|byte| *byte == quote).map(|offset| index + offset + 2),
            b':' if bytes.get(index + 1).is_some_and(|byte| is_word(*byte)) => {
                Some(index + 1 + bytes[index + 1..].iter().take_while(|byte| is_word(**byte)).count())
            }
            byte if is_word(byte) => Some(index + bytes[index..].iter().take_while(|byte| is_word(**byte)).count()),
            _ => None,
        };
        match end {
            Some(end) => {
                tokens.push_back(&source[start..end]);
                index = end;
            }
            None => index += 1,
        }
    }
    tokens
}

fn syntax_error(message: String) -> RubyException {
    RubyException { class: "SyntaxError", message }
}

fn argument_error(message: String) -> RubyException {
    RubyException { class: "ArgumentError", message }
}

struct Parser<'a> {
    tokens: VecDeque<&'a str>,
    symbols: Tree,
}

impl<'a> Parser<'a> {
    /// `result = parse_sexp until tokens.empty?`: the last object parsed,
    /// `nil` when there are no tokens.
    fn parse(&mut self) -> Result<Object> {
        let mut result = Object::Value(Value::Nil);
        while !self.tokens.is_empty() {
            result = self.parse_sexp()?;
        }
        Ok(result)
    }

    /// `next_token`.
    fn next_token(&mut self) -> Result<&'a str> {
        self.tokens.pop_front().ok_or_else(|| syntax_error("unbalanced input".to_string()))
    }

    /// `parse_sexp`. The `when` regexps use `^` and `$`, so they match any
    /// line of a token (`"..."` and `/.../` tokens can span lines).
    fn parse_sexp(&mut self) -> Result<Object> {
        let token = self.next_token()?;
        let lines = || token.split('\n');
        match token {
            "(" => return self.parse_list(),
            "[" => return self.parse_cmd(),
            "nil" => return Ok(Object::Value(Value::Nil)),
            _ => {}
        }
        // when /^\d+$/ then token.to_i
        if lines().any(|line| !line.is_empty() && line.bytes().all(|byte| byte.is_ascii_digit())) {
            let integer = if token.bytes().all(|byte| byte.is_ascii_digit()) { decimal(token) } else { Integer::from_i64(0) };
            return Ok(Object::Value(Value::integer(integer)));
        }
        match token {
            "___" => return Ok(matcher(Matcher::Remaining)),
            "_" => return Ok(matcher(Matcher::Wild)),
            _ => {}
        }
        // when %r%^/(.*)/$%
        if let Some(source) = lines().find_map(|line| enclosed(line, '/')) {
            return self.regexp_literal(source);
        }
        // when /^"(.*)"$/ then $1
        if let Some(text) = lines().find_map(|line| enclosed(line, '"')) {
            return Ok(Object::Value(Value::string(RubyString::new(text, UTF_8))));
        }
        // when /^([A-Z]\w*)$/ then Object.const_get $1
        let is_constant_name = |line: &str| {
            line.starts_with(|first: char| first.is_ascii_uppercase())
                && line.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
        };
        if let Some(name) = lines().find(|line| is_constant_name(line)) {
            return constant(name).map(Object::Module);
        }
        // when /^:?([\w?!=~-]+)$/ then $1.to_sym
        let is_name = |text: &str| {
            !text.is_empty()
                && text.bytes().all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'?' | b'!' | b'=' | b'~' | b'-'))
        };
        let name = lines().find_map(|line| match line.strip_prefix(':') {
            Some(rest) if is_name(rest) => Some(rest),
            _ => is_name(line).then_some(line),
        });
        if let Some(name) = name {
            return Ok(Object::Value(self.symbols.intern(name.as_bytes(), US_ASCII)));
        }
        let inspected = string_inspect(token.as_bytes(), UTF_8)?;
        Err(syntax_error(format!("unhandled token: {}", String::from_utf8_lossy(&inspected))))
    }

    /// A `/.../` token: only `[\w()|.*+^$]` may appear in it, then
    /// `Regexp.new re`.
    fn regexp_literal(&mut self, source: &str) -> Result<Object> {
        let allowed = |byte: u8| byte.is_ascii_alphanumeric() || b"_()|.*+^$".contains(&byte);
        if source.is_empty() || !source.bytes().all(allowed) {
            let inspected = string_inspect(source.as_bytes(), UTF_8)?;
            return Err(syntax_error(format!("Not allowed: /{}/", String::from_utf8_lossy(&inspected))));
        }
        let regexp = sexp::Regexp { source: source.as_bytes().to_vec(), options: 0, encoding: US_ASCII };
        compile(regexp.clone())?;
        Ok(Object::Value(Value::Regexp(Box::new(regexp))))
    }

    /// `parse_list`: objects up to `)`, as a `Sexp::Matcher`.
    fn parse_list(&mut self) -> Result<Object> {
        let elements = self.parse_until(")")?;
        Ok(matcher(Matcher::Matcher(elements)))
    }

    /// Objects up to `close`, then `next_token` (which raises at the end).
    fn parse_until(&mut self, close: &str) -> Result<Vec<Object>> {
        let mut objects = Vec::new();
        while self.tokens.front().is_some_and(|token| *token != close) {
            objects.push(self.parse_sexp()?);
        }
        self.next_token()?;
        Ok(objects)
    }

    /// `parse_cmd`: `[cmd args...]` calls `Sexp.cmd(*args)` for a command
    /// in `ALLOWED`.
    fn parse_cmd(&mut self) -> Result<Object> {
        let mut args = self.parse_until("]")?;
        let cmd = if args.is_empty() { Object::Value(Value::Nil) } else { args.remove(0) };
        let name = match &cmd {
            Object::Value(Value::Symbol(id)) => self.symbols.symbol(*id).0,
            _ => b"",
        };
        let one = |args: Vec<Object>| -> Result<Object> {
            let given = args.len();
            let mut args = args.into_iter();
            match (args.next(), args.next()) {
                (Some(arg), None) => Ok(arg),
                _ => Err(argument_error(format!("wrong number of arguments (given {given}, expected 1)"))),
            }
        };
        Ok(matcher(match name {
            b"t" => Matcher::Type(one(args)?),
            b"m" => self.m(&args)?,
            b"k" => Matcher::Klass(one(args)?),
            b"atom" if args.is_empty() => Matcher::Atom,
            b"atom" => return Err(argument_error(format!("wrong number of arguments (given {}, expected 0)", args.len()))),
            b"not?" | b"-" => Matcher::Not(one(args)?),
            b"any" => Matcher::Any(args),
            b"child" => Matcher::Child(one(args)?),
            b"include" => Matcher::Include(one(args)?),
            _ => {
                let inspected = object_inspect(&self.symbols, &cmd)?;
                return Err(syntax_error(format!("bad cmd: {}", String::from_utf8_lossy(&inspected))));
            }
        }))
    }

    /// `Sexp.m(*values)`: a Regexp as is, anything else as
    /// `Regexp.new "\\A%s\\Z" % Regexp.escape(value.to_s)`, all joined with
    /// `Regexp.union`, in a `Sexp::Pattern`.
    fn m(&self, values: &[Object]) -> Result<Matcher> {
        let mut regexps = Vec::new();
        for value in values {
            let regexp = match value {
                Object::Value(Value::Regexp(regexp)) => (**regexp).clone(),
                other => {
                    let text = object_to_s(&self.symbols, other)?;
                    new_regexp([b"\\A".as_slice(), &regexp::escape(&text), b"\\Z"].concat())
                }
            };
            regexps.push(regexp);
        }
        let union = match regexps.len() {
            0 => new_regexp(b"(?!)".to_vec()),
            1 => regexps.pop().unwrap(),
            _ => {
                let mut parts = Vec::new();
                for regexp in &regexps {
                    parts.push(regexp::to_s(regexp, None)?);
                }
                new_regexp(parts.join(b"|".as_slice()))
            }
        };
        Ok(Matcher::Pattern(compile(union)?))
    }
}

fn matcher(matcher: Matcher) -> Object {
    Object::Matcher(Box::new(matcher))
}

/// The text between `quote` characters that start and end `line`.
fn enclosed(line: &str, quote: char) -> Option<&str> {
    (line.len() >= 2).then_some(())?;
    line.strip_prefix(quote)?.strip_suffix(quote)
}

/// `Regexp.new(source)` for a source built from UTF-8 text: US-ASCII
/// when the source is ASCII, UTF-8 with a fixed encoding otherwise.
fn new_regexp(source: Vec<u8>) -> sexp::Regexp {
    if source.is_ascii() {
        sexp::Regexp { source, options: 0, encoding: US_ASCII }
    } else {
        sexp::Regexp { source, options: FIXEDENCODING, encoding: UTF_8 }
    }
}

/// Compiles a regexp, raising `RegexpError` as `Regexp.new` does.
fn compile(regexp: sexp::Regexp) -> Result<CompiledRegexp> {
    let source = regexp::inspect(&regexp)?;
    CompiledRegexp::new(regexp).map_err(|error| match error {
        CompileError::Syntax(message) => RubyException {
            class: "RegexpError",
            message: format!("{message}: {}", String::from_utf8_lossy(&source)),
        },
        CompileError::Unsupported(what) => RubyException {
            class: "NotImplementedError",
            message: format!("flay_rs does not support {what} in {}", String::from_utf8_lossy(&source)),
        },
    })
}

/// An Integer from ASCII decimal digits.
pub fn decimal(digits: &str) -> Integer {
    let mut limbs: Vec<u32> = Vec::new();
    for digit in digits.bytes() {
        let mut carry = u64::from(digit - b'0');
        for limb in &mut limbs {
            let wide = u64::from(*limb) * 10 + carry;
            *limb = wide as u32;
            carry = wide >> 32;
        }
        if carry > 0 {
            limbs.push(carry as u32);
        }
    }
    Integer::new(false, &limbs)
}

/// `Object.const_get(name)` for the constants this port knows: the classes
/// of tree values, their ancestors, and some other core classes and
/// modules (which no tree value is a kind of).
fn constant(name: &str) -> Result<Module> {
    let bit = |class: &str| 1u16 << TREE_CLASSES.iter().position(|candidate| *candidate == class).unwrap();
    let bits = |classes: &[&str]| classes.iter().fold(0, |mask, class| mask | bit(class));
    let all = (1u16 << TREE_CLASSES.len()) - 1;
    let (is_class, tree_classes) = match name {
        "BasicObject" | "Object" => (true, all),
        "Kernel" => (false, all),
        "Comparable" => (false, bits(&["Symbol", "String", "Integer", "Float", "Rational", "Complex"])),
        "Enumerable" => (false, bits(&["Range", "Array", "Sexp"])),
        "Numeric" => (true, bits(&["Integer", "Float", "Rational", "Complex"])),
        "Array" => (true, bits(&["Array", "Sexp"])),
        _ if TREE_CLASSES.contains(&name) => (true, bit(name)),
        "Hash" | "Struct" | "Proc" | "Method" | "Class" | "Module" | "Exception" | "StandardError" | "Time"
        | "IO" | "File" | "Dir" | "Encoding" | "Thread" | "Random" | "Data" => (true, 0),
        "Math" | "Process" | "GC" | "ObjectSpace" | "Signal" | "Marshal" | "Errno" => (false, 0),
        _ => {
            return Err(RubyException { class: "NameError", message: format!("uninitialized constant {name}") });
        }
    };
    Ok(Module { name: name.to_string(), is_class, tree_classes })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn error(source: &str) -> (String, String) {
        let error = parse(source).unwrap_err();
        (error.class.to_string(), error.message)
    }

    #[test]
    fn lexes_like_string_scan() {
        assert_eq!(Vec::from(lex("q(:call, nil, ___)")), ["q", "(", ":call", "nil", "___", ")"]);
        assert_eq!(Vec::from(lex("\"a b\" /x/ \"open")), ["\"a b\"", "/x/", "open"]);
    }

    #[test]
    fn raises_as_ruby_does() {
        let pair = |class: &str, message: &str| (class.to_string(), message.to_string());
        assert_eq!(error("(a"), pair("SyntaxError", "unbalanced input"));
        assert_eq!(error(")"), pair("SyntaxError", "unhandled token: \")\""));
        assert_eq!(error("[bad x]"), pair("SyntaxError", "bad cmd: :bad"));
        assert_eq!(error("[]"), pair("SyntaxError", "bad cmd: nil"));
        assert_eq!(error("/a b/"), pair("SyntaxError", "Not allowed: /\"a b\"/"));
        assert_eq!(error("/(a/"), pair("RegexpError", "end pattern with unmatched parenthesis: /(a/"));
        assert_eq!(error("[t a b]"), pair("ArgumentError", "wrong number of arguments (given 2, expected 1)"));
        assert_eq!(error("[m [t a]]"), pair("ArgumentError", "wrong number of arguments (given 0, expected 1)"));
        assert_eq!(error("Foo"), pair("NameError", "uninitialized constant Foo"));
    }

    #[test]
    fn builds_the_regexps_sexp_m_builds() {
        let serialized = |source: &str| parse(source).unwrap().serialize();
        assert_eq!(serialized("[m a]"), format!("(Pattern regexp:US-ASCII:0:{})", hex(b"\\Aa\\Z")));
        assert_eq!(serialized("[m (a b)]"), format!("(Pattern regexp:US-ASCII:0:{})", hex(b"\\As\\(:a,\\ :b\\)\\Z")));
        let union = b"(?-mix:\\Aa\\Z)|(?-mix:\\Ab\\Z)";
        assert_eq!(serialized("[m a b]"), format!("(Pattern regexp:US-ASCII:0:{})", hex(union)));
        assert_eq!(serialized("\"x\n12\ny\""), "i:0");
    }

    fn hex(bytes: &[u8]) -> String {
        bytes.iter().map(|byte| format!("{byte:02x}")).collect()
    }
}
