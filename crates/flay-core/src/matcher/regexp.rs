//! The parts of Ruby's `Regexp` that `Sexp::Matcher` uses: `Regexp.new`
//! (Onigmo's syntax, a subset), `String#=~`, `Regexp#to_s`,
//! `Regexp#inspect` and `Regexp.escape`.
//!
//! Matching only answers whether the regexp matches somewhere in the
//! string, which is all `Sexp::Pattern#satisfy?` uses. Without captures the
//! answer does not depend on which match Onigmo would pick, so a backtracking
//! search that never visits the same instruction at the same position twice
//! gives Onigmo's answer. Atomic groups and possessive repeats (`(?>a*)`,
//! `a*+`) commit to their first match, as in Onigmo.
//!
//! Not implemented (compiling returns [`CompileError::Unsupported`]):
//! look-behind, back-references, `\p{...}`, POSIX brackets, nested and
//! intersected character classes, `\G`, `\K`, `\R`, `\X`, `\c`, absent
//! operators, conditionals, the `a`, `d` and `u` options, and sources in
//! multibyte encodings other than UTF-8. Case-insensitive matching folds
//! ASCII letters and, in UTF-8, characters whose lower and upper case are
//! single characters; `\b` treats a non-ASCII character as a word character
//! when Rust's `char::is_alphanumeric` does.

use std::collections::{HashMap, HashSet};

use crate::sexp::{self, Encoding, RubyString};
use crate::RubyException;

/// `Regexp::IGNORECASE`.
pub const IGNORECASE: u32 = 1;
/// `Regexp::EXTENDED`.
pub const EXTENDED: u32 = 2;
/// `Regexp::MULTILINE`.
pub const MULTILINE: u32 = 4;
/// `Regexp::FIXEDENCODING`.
pub const FIXEDENCODING: u32 = 16;
/// `Regexp::NOENCODING`.
pub const NOENCODING: u32 = 32;

pub const US_ASCII: Encoding = "US-ASCII";

/// The most instructions a compiled regexp may have (`a{1000}` takes 1000).
const MAX_INSTRUCTIONS: usize = 100_000;

/// Why a regexp source does not compile.
#[derive(Clone, Debug, PartialEq)]
pub enum CompileError {
    /// Onigmo rejects the source: `Regexp.new` raises `RegexpError` with
    /// this message, followed by `: /SOURCE/`.
    Syntax(&'static str),
    /// Valid Onigmo syntax that this port does not implement.
    Unsupported(String),
}

/// A Ruby Regexp and its compiled program.
#[derive(Clone, Debug)]
pub struct CompiledRegexp {
    /// `source`, `options` (with `FIXEDENCODING` and `NOENCODING`) and
    /// `encoding`.
    pub regexp: sexp::Regexp,
    program: Program,
}

impl CompiledRegexp {
    /// `Regexp.new(source, options)` for a source in `regexp.encoding`.
    pub fn new(regexp: sexp::Regexp) -> Result<Self, CompileError> {
        let node = parse(&regexp.source, regexp.options, regexp.encoding)?;
        let program = Program::compile(&node)?;
        Ok(CompiledRegexp { regexp, program })
    }

    /// `rb_reg_fixed_encoding_p`.
    pub fn fixed_encoding(&self) -> bool {
        self.regexp.options & FIXEDENCODING != 0
    }

    /// `string =~ regexp`, as a boolean: whether the regexp matches
    /// anywhere in `string`.
    pub fn matches(&self, string: &RubyString) -> Result<bool, RubyException> {
        let encoding = self.prepare_encoding(string)?;
        let characters = decode(&string.bytes, encoding).ok_or_else(|| unsupported_encoding(encoding))?;
        let unicode = decoding(encoding) == Some(Decoding::Utf8);
        Ok(self.program.search(&characters, unicode))
    }

    /// `rb_reg_prepare_enc`: the encoding the match runs in, or the
    /// exception Ruby raises for the string.
    fn prepare_encoding(&self, string: &RubyString) -> Result<Encoding, RubyException> {
        if is_broken(&string.bytes, string.encoding)? {
            return Err(RubyException {
                class: "ArgumentError",
                message: format!("invalid byte sequence in {}", string.encoding),
            });
        }
        let seven_bit = string.bytes.is_ascii();
        if self.regexp.encoding == string.encoding {
            Ok(string.encoding)
        } else if seven_bit && self.regexp.encoding == US_ASCII {
            Ok(self.regexp.encoding)
        } else if self.fixed_encoding() {
            if !seven_bit {
                return Err(RubyException {
                    class: "Encoding::CompatibilityError",
                    message: format!(
                        "incompatible encoding regexp match ({} regexp with {} string)",
                        self.regexp.encoding, string.encoding
                    ),
                });
            }
            Ok(self.regexp.encoding)
        } else {
            Ok(string.encoding)
        }
    }
}

fn unsupported_encoding(encoding: Encoding) -> RubyException {
    RubyException {
        class: "NotImplementedError",
        message: format!("flay_rs cannot read non-ASCII {encoding} text in a regexp or its match"),
    }
}

// ---------------------------------------------------------------------------
// Encodings

#[derive(Clone, Copy, Debug, PartialEq)]
enum Decoding {
    /// One character per code point.
    Utf8,
    /// One character per byte.
    Bytes,
}

/// How characters are read from text in `encoding`; `None` for multibyte
/// encodings other than UTF-8.
fn decoding(encoding: Encoding) -> Option<Decoding> {
    const SINGLE_BYTE_PREFIXES: &[&str] =
        &["ISO-8859-", "Windows-125", "IBM", "CP85", "KOI8-", "mac", "TIS-620", "Windows-874"];
    match encoding {
        "UTF-8" | "UTF8-MAC" => Some(Decoding::Utf8),
        "ASCII-8BIT" | US_ASCII => Some(Decoding::Bytes),
        _ if SINGLE_BYTE_PREFIXES.iter().any(|prefix| encoding.starts_with(prefix)) => Some(Decoding::Bytes),
        _ => None,
    }
}

/// The characters of `bytes` in `encoding`, or `None` when the text is
/// not ASCII and the encoding is a multibyte one other than UTF-8, or the
/// text is not valid UTF-8.
fn decode(bytes: &[u8], encoding: Encoding) -> Option<Vec<u32>> {
    if bytes.is_ascii() {
        return Some(bytes.iter().map(|byte| u32::from(*byte)).collect());
    }
    match decoding(encoding)? {
        Decoding::Utf8 => std::str::from_utf8(bytes).ok().map(|text| text.chars().map(u32::from).collect()),
        Decoding::Bytes => Some(bytes.iter().map(|byte| u32::from(*byte)).collect()),
    }
}

/// Whether Ruby's coderange of the text is broken: it has bytes that are
/// not characters in its encoding.
fn is_broken(bytes: &[u8], encoding: Encoding) -> Result<bool, RubyException> {
    if bytes.is_ascii() {
        return Ok(false);
    }
    match (encoding, decoding(encoding)) {
        (US_ASCII, _) => Ok(true),
        (_, Some(Decoding::Utf8)) => Ok(std::str::from_utf8(bytes).is_err()),
        (_, Some(Decoding::Bytes)) => Ok(false),
        (_, None) => Err(unsupported_encoding(encoding)),
    }
}

/// `rb_enc_precise_mbclen` for a non-ASCII byte at `bytes[at]`: the
/// length of the character starting there, or `None` for an invalid byte.
pub(crate) fn character_length(bytes: &[u8], at: usize, encoding: Encoding) -> Result<Option<usize>, RubyException> {
    match (encoding, decoding(encoding)) {
        (US_ASCII, _) => Ok(None),
        (_, Some(Decoding::Bytes)) => Ok(Some(1)),
        (_, Some(Decoding::Utf8)) => {
            let length = match bytes[at] {
                0xc2..=0xdf => 2,
                0xe0..=0xef => 3,
                0xf0..=0xf4 => 4,
                _ => return Ok(None),
            };
            let valid = bytes.get(at..at + length).is_some_and(|slice| std::str::from_utf8(slice).is_ok());
            Ok(valid.then_some(length))
        }
        (_, None) => Err(unsupported_encoding(encoding)),
    }
}

/// The code point of the valid character `bytes[at..at + length]`.
pub(crate) fn code_point(bytes: &[u8], at: usize, length: usize, encoding: Encoding) -> u32 {
    match decoding(encoding) {
        Some(Decoding::Utf8) => std::str::from_utf8(&bytes[at..at + length])
            .ok()
            .and_then(|text| text.chars().next())
            .map_or(u32::from(bytes[at]), u32::from),
        _ => u32::from(bytes[at]),
    }
}

// ---------------------------------------------------------------------------
// Text: Regexp#to_s, Regexp#inspect, Regexp.escape

/// `rb_reg_str_with_term`: `Regexp#to_s` with `term: Some(b'/')`, and the
/// text `Regexp.union` joins with `term: None`.
pub fn to_s(regexp: &sexp::Regexp, term: Option<u8>) -> Result<Vec<u8>, RubyException> {
    const EMBEDDABLE: u32 = MULTILINE | IGNORECASE | EXTENDED;
    let original_options = regexp.options & EMBEDDABLE;
    let mut options = original_options;
    let mut source: &[u8] = &regexp.source;
    // Absorbs a leading `(?opts:...)` that spans the whole source, as Ruby
    // does, after any number of leading `(?opts)`.
    while source.len() >= 4 && source.starts_with(b"(?") {
        let at = |index: usize| source.get(index).copied().unwrap_or(0);
        let mut index = 2;
        while let Some(option) = char_to_option(at(index)) {
            options |= option;
            index += 1;
        }
        if source.len() - index > 1 && at(index) == b'-' {
            index += 1;
            while let Some(option) = char_to_option(at(index)) {
                options &= !option;
                index += 1;
            }
        }
        if at(index) == b')' {
            source = &source[index + 1..];
            continue;
        }
        let compiles = at(index) == b':'
            && source.last() == Some(&b')')
            && index < source.len() - 1
            && compiles(&source[index + 1..source.len() - 1], options, regexp.encoding);
        if compiles {
            source = &source[index + 1..source.len() - 1];
        } else {
            options = original_options;
            source = &regexp.source;
        }
        break;
    }

    let mut text = b"(?".to_vec();
    text.extend(option_letters(options).bytes());
    if options & EMBEDDABLE != EMBEDDABLE {
        text.push(b'-');
        text.extend(option_letters(!options).bytes());
    }
    text.push(b':');
    expression_text(&mut text, source, regexp.encoding, None, term)?;
    text.push(b')');
    Ok(text)
}

/// Whether Onigmo compiles `source` with `options`.
fn compiles(source: &[u8], options: u32, encoding: Encoding) -> bool {
    !matches!(parse(source, options, encoding), Err(CompileError::Syntax(_)))
}

fn char_to_option(character: u8) -> Option<u32> {
    match character {
        b'i' => Some(IGNORECASE),
        b'x' => Some(EXTENDED),
        b'm' => Some(MULTILINE),
        _ => None,
    }
}

/// `option_to_str`: the letters of the options set, in the order `mix`.
fn option_letters(options: u32) -> String {
    let mut letters = String::new();
    for (option, letter) in [(MULTILINE, 'm'), (IGNORECASE, 'i'), (EXTENDED, 'x')] {
        if options & option != 0 {
            letters.push(letter);
        }
    }
    letters
}

/// `Regexp#inspect` (`rb_reg_desc`), with Ruby's default external
/// encoding UTF-8.
pub fn inspect(regexp: &sexp::Regexp) -> Result<Vec<u8>, RubyException> {
    let mut text = b"/".to_vec();
    expression_text(&mut text, &regexp.source, regexp.encoding, Some(sexp::UTF_8), Some(b'/'))?;
    text.push(b'/');
    text.extend(option_letters(regexp.options).bytes());
    if regexp.options & NOENCODING != 0 {
        text.push(b'n');
    }
    Ok(text)
}

/// `rb_reg_expr_str`: the source as `inspect` (with `result_encoding`) and
/// `to_s` (without) write it, escaping `term`, control characters and
/// invalid bytes.
fn expression_text(
    out: &mut Vec<u8>,
    source: &[u8],
    encoding: Encoding,
    result_encoding: Option<Encoding>,
    term: Option<u8>,
) -> Result<(), RubyException> {
    let is_print = |byte: u8| (0x20..0x7f).contains(&byte);
    let mut need_escape = is_broken(source, encoding)?;
    let mut index = 0;
    while !need_escape && index < source.len() {
        let byte = source[index];
        if byte >= 0x80 {
            if result_encoding == Some(encoding) {
                index += character_length(source, index, encoding)?.unwrap_or(1);
            } else {
                need_escape = true;
            }
        } else if Some(byte) != term && is_print(byte) {
            index += 1;
        } else {
            need_escape = true;
        }
    }
    if !need_escape {
        out.extend_from_slice(source);
        return Ok(());
    }

    let unicode = decoding(encoding) == Some(Decoding::Utf8);
    let mut index = 0;
    while index < source.len() {
        let byte = source[index];
        if byte == b'\\' && index + 1 < source.len() {
            let next = if source[index + 1] >= 0x80 {
                character_length(source, index + 1, encoding)?.unwrap_or(1)
            } else {
                1
            };
            let end = (index + 1 + next).min(source.len());
            out.extend_from_slice(&source[index..end]);
            index = end;
            continue;
        }
        if byte >= 0x80 {
            match character_length(source, index, encoding)? {
                None => {
                    out.extend(format!("\\x{byte:02X}").bytes());
                    index += 1;
                }
                Some(length) => {
                    if result_encoding.is_some() {
                        escaped_character(out, code_point(source, index, length, encoding), unicode);
                    } else {
                        out.extend_from_slice(&source[index..index + length]);
                    }
                    index += length;
                }
            }
            continue;
        }
        if Some(byte) == term {
            out.push(b'\\');
            out.push(byte);
        } else if is_print(byte) || matches!(byte, b'\t' | b'\n' | 0x0b | 0x0c | b'\r') {
            out.push(byte);
        } else {
            out.extend(format!("\\x{byte:02X}").bytes());
        }
        index += 1;
    }
    Ok(())
}

/// `rb_str_buf_cat_escaped_char`.
pub fn escaped_character(out: &mut Vec<u8>, character: u32, unicode: bool) {
    let text = if unicode {
        if character < 0x7f && (0x20..0x7f).contains(&character) {
            (character as u8 as char).to_string()
        } else if character < 0x10000 {
            format!("\\u{character:04X}")
        } else {
            format!("\\u{{{character:X}}}")
        }
    } else if character < 0x100 {
        format!("\\x{character:02X}")
    } else {
        format!("\\x{{{character:X}}}")
    };
    out.extend(text.bytes());
}

/// `Regexp.escape` (`rb_reg_quote`).
pub fn escape(text: &[u8]) -> Vec<u8> {
    let mut escaped = Vec::with_capacity(text.len());
    for byte in text {
        match byte {
            b'[' | b']' | b'{' | b'}' | b'(' | b')' | b'|' | b'-' | b'*' | b'.' | b'\\' | b'?' | b'+' | b'^' | b'$'
            | b'#' => escaped.extend([b'\\', *byte]),
            b' ' => escaped.extend(b"\\ "),
            b'\t' => escaped.extend(b"\\t"),
            b'\n' => escaped.extend(b"\\n"),
            b'\r' => escaped.extend(b"\\r"),
            0x0c => escaped.extend(b"\\f"),
            0x0b => escaped.extend(b"\\v"),
            other => escaped.push(*other),
        }
    }
    escaped
}

// ---------------------------------------------------------------------------
// Syntax

/// A test of one character.
#[derive(Clone, Debug)]
enum CharTest {
    Literal(u32),
    /// `.`: any character but `\n`, any character at all with `m`.
    Any { multiline: bool },
    Class { items: Vec<ClassItem>, negated: bool },
}

#[derive(Clone, Debug)]
enum ClassItem {
    Range(u32, u32),
    Shorthand(Shorthand),
}

/// `\d \w \s \h` (`kind`) and their negations. Ruby's are ASCII-only.
#[derive(Clone, Copy, Debug)]
struct Shorthand {
    kind: u8,
    negated: bool,
}

impl Shorthand {
    fn matches(self, character: u32) -> bool {
        let ascii = u8::try_from(character).ok().filter(u8::is_ascii);
        let hit = ascii.is_some_and(|byte| match self.kind {
            b'd' => byte.is_ascii_digit(),
            b'w' => byte.is_ascii_alphanumeric() || byte == b'_',
            b's' => matches!(byte, b' ' | b'\t' | b'\n' | 0x0b | 0x0c | b'\r'),
            _ => byte.is_ascii_hexdigit(),
        });
        hit != self.negated
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Assertion {
    /// `^`
    LineStart,
    /// `$`
    LineEnd,
    /// `\A`
    StringStart,
    /// `\z`
    StringEnd,
    /// `\Z`
    StringEndOrFinalNewline,
    /// `\b`
    WordBoundary,
    /// `\B`
    NotWordBoundary,
}

#[derive(Clone, Debug)]
enum Node {
    Empty,
    Char { test: CharTest, ignore_case: bool },
    Assert(Assertion),
    Concat(Vec<Node>),
    Alternate(Vec<Node>),
    Repeat { node: Box<Node>, min: u32, max: Option<u32>, greedy: bool },
    /// `(?>...)`, and possessive repeats.
    Atomic(Box<Node>),
    /// `(?=...)`, and `(?!...)` (`negated`).
    LookAhead { node: Box<Node>, negated: bool },
}

#[derive(Clone, Copy, Debug)]
struct Flags {
    ignore_case: bool,
    extended: bool,
    multiline: bool,
}

const UNMATCHED_OPEN: &str = "end pattern with unmatched parenthesis";
const UNMATCHED_CLOSE: &str = "unmatched close parenthesis";
const NO_REPEAT_TARGET: &str = "target of repeat operator is not specified";

/// Parses a regexp source in `encoding` with `options` as Onigmo does for
/// Ruby, for the constructs listed in the module documentation.
fn parse(source: &[u8], options: u32, encoding: Encoding) -> Result<Node, CompileError> {
    let pattern = decode(source, encoding).ok_or_else(|| {
        CompileError::Unsupported(format!("a regexp source in {encoding} that is not ASCII or not valid"))
    })?;
    let flags = Flags {
        ignore_case: options & IGNORECASE != 0,
        extended: options & EXTENDED != 0,
        multiline: options & MULTILINE != 0,
    };
    let mut parser = Parser { pattern, position: 0, unicode: decoding(encoding) == Some(Decoding::Utf8) };
    let node = parser.parse_alternation(flags)?;
    if parser.position < parser.pattern.len() {
        return Err(CompileError::Syntax(UNMATCHED_CLOSE));
    }
    Ok(node)
}

struct Parser {
    pattern: Vec<u32>,
    position: usize,
    unicode: bool,
}

fn unsupported<T>(what: &str) -> Result<T, CompileError> {
    Err(CompileError::Unsupported(what.to_string()))
}

impl Parser {
    fn peek(&self) -> Option<char> {
        self.peek_at(0)
    }

    fn peek_at(&self, offset: usize) -> Option<char> {
        self.pattern.get(self.position + offset).and_then(|character| char::from_u32(*character))
    }

    fn next(&mut self) -> Option<u32> {
        let character = self.pattern.get(self.position).copied();
        if character.is_some() {
            self.position += 1;
        }
        character
    }

    /// Branches separated by `|`, up to `)` or the end.
    fn parse_alternation(&mut self, flags: Flags) -> Result<Node, CompileError> {
        let mut branches = vec![self.parse_sequence(flags)?];
        while self.peek() == Some('|') {
            self.position += 1;
            branches.push(self.parse_sequence(flags)?);
        }
        Ok(if branches.len() == 1 { branches.pop().unwrap() } else { Node::Alternate(branches) })
    }

    /// Repeated atoms up to `|`, `)` or the end. An option group like
    /// `(?i)` applies to the rest of the enclosing group, alternatives
    /// included: `a(?i)b|c` is `a(?i:b|c)`.
    fn parse_sequence(&mut self, flags: Flags) -> Result<Node, CompileError> {
        let mut items = Vec::new();
        loop {
            self.skip_extended_space(flags);
            match self.peek() {
                None | Some('|') | Some(')') => break,
                _ => {}
            }
            if let Some(inner_flags) = self.option_group(flags)? {
                items.push(self.parse_alternation(inner_flags)?);
                break;
            }
            let atom = self.parse_atom(flags)?;
            items.push(self.parse_quantifiers(atom, flags)?);
        }
        Ok(match items.len() {
            0 => Node::Empty,
            1 => items.pop().unwrap(),
            _ => Node::Concat(items),
        })
    }

    /// In extended mode, skips white space and `#` comments.
    fn skip_extended_space(&mut self, flags: Flags) {
        if !flags.extended {
            return;
        }
        while let Some(character) = self.peek() {
            if matches!(character, ' ' | '\t' | '\n' | '\x0b' | '\x0c' | '\r') {
                self.position += 1;
            } else if character == '#' {
                while self.next().is_some_and(|character| character != u32::from('\n')) {}
            } else {
                break;
            }
        }
    }

    /// `(?imx-imx)` at the current position: consumes it and returns the
    /// flags it sets.
    fn option_group(&mut self, flags: Flags) -> Result<Option<Flags>, CompileError> {
        if self.peek() != Some('(') || self.peek_at(1) != Some('?') {
            return Ok(None);
        }
        let mut offset = 2;
        while matches!(self.peek_at(offset), Some('i' | 'm' | 'x' | '-')) {
            offset += 1;
        }
        if self.peek_at(offset) != Some(')') {
            return Ok(None);
        }
        let start = self.position + 2;
        self.position += offset + 1;
        Ok(Some(apply_options(flags, &self.pattern[start..start + offset - 2])?))
    }

    fn parse_atom(&mut self, flags: Flags) -> Result<Node, CompileError> {
        let character = self.next().expect("parse_sequence checked for the end");
        let literal = |character: u32| Node::Char { test: CharTest::Literal(character), ignore_case: flags.ignore_case };
        Ok(match char::from_u32(character) {
            Some('(') => self.parse_group(flags)?,
            Some('[') => Node::Char { test: self.parse_class()?, ignore_case: flags.ignore_case },
            Some('.') => Node::Char { test: CharTest::Any { multiline: flags.multiline }, ignore_case: false },
            Some('^') => Node::Assert(Assertion::LineStart),
            Some('$') => Node::Assert(Assertion::LineEnd),
            Some('\\') => self.parse_escape(flags)?,
            Some('*' | '+' | '?') => return Err(CompileError::Syntax(NO_REPEAT_TARGET)),
            Some('{') if self.interval().is_some() => return Err(CompileError::Syntax(NO_REPEAT_TARGET)),
            _ => literal(character),
        })
    }

    /// After `(`: a group up to its `)`.
    fn parse_group(&mut self, flags: Flags) -> Result<Node, CompileError> {
        let mut inner_flags = flags;
        let mut atomic = false;
        let mut look_ahead = None;
        if self.peek() == Some('?') {
            self.position += 1;
            match self.next().and_then(char::from_u32) {
                Some(':') => {}
                Some('>') => atomic = true,
                Some('=') => look_ahead = Some(false),
                Some('!') => look_ahead = Some(true),
                Some('#') => {
                    while self.next().is_some_and(|character| character != u32::from(')')) {}
                    return Ok(Node::Empty);
                }
                Some('<') if self.peek().is_some_and(|character| character.is_alphabetic() || character == '_') => {
                    self.skip_group_name('>')?;
                }
                Some('\'') => self.skip_group_name('\'')?,
                Some('<') => return unsupported("look-behind"),
                Some('i' | 'm' | 'x' | '-') => {
                    let start = self.position - 1;
                    while matches!(self.peek(), Some('i' | 'm' | 'x' | '-')) {
                        self.position += 1;
                    }
                    if self.next() != Some(u32::from(':')) {
                        return unsupported("this group option");
                    }
                    let letters = self.pattern[start..self.position - 1].to_vec();
                    inner_flags = apply_options(flags, &letters)?;
                }
                _ => return unsupported("this group"),
            }
        }
        let inner = self.parse_alternation(inner_flags)?;
        if self.next() != Some(u32::from(')')) {
            return Err(CompileError::Syntax(UNMATCHED_OPEN));
        }
        Ok(match look_ahead {
            Some(negated) => Node::LookAhead { node: Box::new(inner), negated },
            None if atomic => Node::Atomic(Box::new(inner)),
            None => inner,
        })
    }

    fn skip_group_name(&mut self, terminator: char) -> Result<(), CompileError> {
        while let Some(character) = self.next() {
            if character == u32::from(terminator) {
                return Ok(());
            }
        }
        unsupported("an unterminated group name")
    }

    /// `*`, `+`, `?` and `{n,m}` after an atom, each optionally lazy (`?`)
    /// and the first three optionally possessive (`+`).
    fn parse_quantifiers(&mut self, mut atom: Node, flags: Flags) -> Result<Node, CompileError> {
        loop {
            self.skip_extended_space(flags);
            let (min, max, interval) = match self.peek() {
                Some('*') => (0, None, None),
                Some('+') => (1, None, None),
                Some('?') => (0, Some(1), None),
                Some('{') => match self.interval() {
                    Some((min, max, length)) => (min, max, Some((length, max == Some(min)))),
                    None => return Ok(atom),
                },
                _ => return Ok(atom),
            };
            self.position += interval.map_or(1, |(length, _)| length);
            let mut greedy = true;
            let mut possessive = false;
            match (self.peek(), interval) {
                // `{n}?` is `(?:x{n})?`, not a lazy repeat.
                (Some('?'), Some((_, true))) => {}
                (Some('?'), _) => {
                    greedy = false;
                    self.position += 1;
                }
                (Some('+'), None) => {
                    possessive = true;
                    self.position += 1;
                }
                _ => {}
            }
            atom = Node::Repeat { node: Box::new(atom), min, max, greedy };
            if possessive {
                atom = Node::Atomic(Box::new(atom));
            }
        }
    }

    /// `{n}`, `{n,}`, `{,m}` or `{n,m}` at the current position: its bounds
    /// and length. Anything else starting with `{` is a literal `{`.
    fn interval(&self) -> Option<(u32, Option<u32>, usize)> {
        let mut offset = 1;
        let number = |offset: &mut usize| {
            let start = *offset;
            let mut value: u32 = 0;
            while let Some(digit) = self.peek_at(*offset).and_then(|character| character.to_digit(10)) {
                value = value.saturating_mul(10).saturating_add(digit);
                *offset += 1;
            }
            (*offset > start).then_some(value)
        };
        let min = number(&mut offset);
        let max = if self.peek_at(offset) == Some(',') {
            offset += 1;
            let max = number(&mut offset);
            if min.is_none() && max.is_none() {
                return None;
            }
            max
        } else {
            Some(min?)
        };
        (self.peek_at(offset) == Some('}')).then_some((min.unwrap_or(0), max, offset + 1))
    }

    /// After `\` outside a character class.
    fn parse_escape(&mut self, flags: Flags) -> Result<Node, CompileError> {
        let Some(character) = self.next() else {
            return Err(CompileError::Syntax("too short escape sequence"));
        };
        let assertion = match char::from_u32(character) {
            Some('A') => Some(Assertion::StringStart),
            Some('z') => Some(Assertion::StringEnd),
            Some('Z') => Some(Assertion::StringEndOrFinalNewline),
            Some('b') => Some(Assertion::WordBoundary),
            Some('B') => Some(Assertion::NotWordBoundary),
            _ => None,
        };
        if let Some(assertion) = assertion {
            return Ok(Node::Assert(assertion));
        }
        self.position -= 1;
        let test = match self.parse_escaped_character()? {
            Escaped::Character(character) => CharTest::Literal(character),
            Escaped::Shorthand(shorthand) => {
                CharTest::Class { items: vec![ClassItem::Shorthand(shorthand)], negated: false }
            }
        };
        Ok(Node::Char { test, ignore_case: flags.ignore_case })
    }

    /// The character or shorthand after `\` (inside or outside a class).
    fn parse_escaped_character(&mut self) -> Result<Escaped, CompileError> {
        let Some(character) = self.next() else {
            return Err(CompileError::Syntax("too short escape sequence"));
        };
        let Some(letter) = char::from_u32(character) else {
            return Ok(Escaped::Character(character));
        };
        let simple = match letter {
            't' => Some(0x09),
            'n' => Some(0x0a),
            'r' => Some(0x0d),
            'f' => Some(0x0c),
            'v' => Some(0x0b),
            'a' => Some(0x07),
            'e' => Some(0x1b),
            _ => None,
        };
        if let Some(simple) = simple {
            return Ok(Escaped::Character(simple));
        }
        match letter {
            'd' | 'D' | 'w' | 'W' | 's' | 'S' | 'h' | 'H' => Ok(Escaped::Shorthand(Shorthand {
                kind: letter.to_ascii_lowercase() as u8,
                negated: letter.is_ascii_uppercase(),
            })),
            'x' => {
                let value = self.hex_digits(2).ok_or_else(|| CompileError::Unsupported("\\x without digits".into()))?;
                if value >= 0x80 && self.unicode {
                    return unsupported("\\x escapes of non-ASCII bytes in UTF-8");
                }
                Ok(Escaped::Character(value))
            }
            'u' => {
                let value = if self.peek() == Some('{') {
                    self.position += 1;
                    let value = self.hex_digits(8);
                    if self.next() != Some(u32::from('}')) {
                        return unsupported("this \\u{} escape");
                    }
                    value
                } else {
                    self.hex_digits(4)
                };
                value.map(Escaped::Character).ok_or_else(|| CompileError::Unsupported("this \\u escape".into()))
            }
            '0' => {
                let mut value = 0;
                for _ in 0..2 {
                    match self.peek().and_then(|digit| digit.to_digit(8)) {
                        Some(digit) => {
                            value = value * 8 + digit;
                            self.position += 1;
                        }
                        None => break,
                    }
                }
                Ok(Escaped::Character(value))
            }
            '1'..='9' | 'k' | 'g' => unsupported("back-references and subexpression calls"),
            'p' | 'P' => unsupported("\\p{...}"),
            'G' | 'K' | 'R' | 'X' | 'c' | 'C' | 'M' | 'Q' | 'E' | 'O' | 'y' | 'Y' => {
                unsupported(&format!("\\{letter}"))
            }
            _ => Ok(Escaped::Character(character)),
        }
    }

    fn hex_digits(&mut self, max: usize) -> Option<u32> {
        let mut value = None;
        for _ in 0..max {
            match self.peek().and_then(|digit| digit.to_digit(16)) {
                Some(digit) => {
                    value = Some(value.unwrap_or(0) * 16 + digit);
                    self.position += 1;
                }
                None => break,
            }
        }
        value
    }

    /// After `[`: a character class up to its `]`.
    fn parse_class(&mut self) -> Result<CharTest, CompileError> {
        let negated = self.peek() == Some('^');
        if negated {
            self.position += 1;
        }
        let mut items = Vec::new();
        let mut first = true;
        loop {
            let Some(character) = self.next() else {
                return Err(CompileError::Syntax("premature end of char-class"));
            };
            match char::from_u32(character) {
                Some(']') if !first => break,
                Some('[') => return unsupported("nested character classes and POSIX brackets"),
                Some('&') if self.peek() == Some('&') => return unsupported("character class intersection"),
                _ => {}
            }
            first = false;
            let start = match self.class_character(character)? {
                Escaped::Character(start) => start,
                Escaped::Shorthand(shorthand) => {
                    items.push(ClassItem::Shorthand(shorthand));
                    continue;
                }
            };
            let is_range = self.peek() == Some('-') && !matches!(self.peek_at(1), None | Some(']'));
            if !is_range {
                items.push(ClassItem::Range(start, start));
                continue;
            }
            self.position += 1;
            let end = self.next().expect("is_range checked for a character");
            match self.class_character(end)? {
                Escaped::Character(end) => items.push(ClassItem::Range(start, end)),
                Escaped::Shorthand(_) => return unsupported("a range ending in a shorthand"),
            }
        }
        Ok(CharTest::Class { items, negated })
    }

    /// A character in a class, already read: `\b` is a backspace there.
    fn class_character(&mut self, character: u32) -> Result<Escaped, CompileError> {
        if character != u32::from('\\') {
            return Ok(Escaped::Character(character));
        }
        if self.peek() == Some('b') {
            self.position += 1;
            return Ok(Escaped::Character(0x08));
        }
        self.parse_escaped_character()
    }
}

enum Escaped {
    Character(u32),
    Shorthand(Shorthand),
}

/// Applies option letters like `i-mx` to `flags`.
fn apply_options(mut flags: Flags, letters: &[u32]) -> Result<Flags, CompileError> {
    let mut on = true;
    for letter in letters {
        match char::from_u32(*letter) {
            Some('-') => on = false,
            Some('i') => flags.ignore_case = on,
            Some('m') => flags.multiline = on,
            Some('x') => flags.extended = on,
            _ => return unsupported("this option"),
        }
    }
    Ok(flags)
}

// ---------------------------------------------------------------------------
// Matching

#[derive(Clone, Debug)]
enum Instruction {
    Char { test: CharTest, ignore_case: bool },
    Assert(Assertion),
    /// Try `first`, then `second`.
    Split(usize, usize),
    Jump(usize),
    /// Run the code from `body` to its `Succeed` once, keep its first end
    /// position and continue at `next`.
    Atomic { body: usize, next: usize },
    /// Continue at `next`, at the same position, when the code from `body`
    /// reaches its `Succeed` (does not, when `negated`).
    LookAhead { body: usize, next: usize, negated: bool },
    Succeed,
}

#[derive(Clone, Debug)]
struct Program {
    instructions: Vec<Instruction>,
}

impl Program {
    fn compile(node: &Node) -> Result<Program, CompileError> {
        let mut program = Program { instructions: Vec::new() };
        program.emit_node(node)?;
        program.instructions.push(Instruction::Succeed);
        Ok(program)
    }

    fn emit(&mut self, instruction: Instruction) -> Result<usize, CompileError> {
        if self.instructions.len() >= MAX_INSTRUCTIONS {
            return unsupported("a regexp this large");
        }
        self.instructions.push(instruction);
        Ok(self.instructions.len() - 1)
    }

    fn emit_node(&mut self, node: &Node) -> Result<(), CompileError> {
        match node {
            Node::Empty => {}
            Node::Char { test, ignore_case } => {
                self.emit(Instruction::Char { test: test.clone(), ignore_case: *ignore_case })?;
            }
            Node::Assert(assertion) => {
                self.emit(Instruction::Assert(*assertion))?;
            }
            Node::Concat(nodes) => {
                for node in nodes {
                    self.emit_node(node)?;
                }
            }
            Node::Alternate(branches) => {
                let mut jumps = Vec::new();
                for (index, branch) in branches.iter().enumerate() {
                    if index + 1 == branches.len() {
                        self.emit_node(branch)?;
                        break;
                    }
                    let split = self.emit(Instruction::Split(0, 0))?;
                    self.emit_node(branch)?;
                    jumps.push(self.emit(Instruction::Jump(0))?);
                    let next = self.instructions.len();
                    self.instructions[split] = Instruction::Split(split + 1, next);
                }
                let end = self.instructions.len();
                for jump in jumps {
                    self.instructions[jump] = Instruction::Jump(end);
                }
            }
            Node::Repeat { node, min, max, greedy } => {
                for _ in 0..*min {
                    self.emit_node(node)?;
                }
                let split = |body: usize, exit: usize| {
                    if *greedy {
                        Instruction::Split(body, exit)
                    } else {
                        Instruction::Split(exit, body)
                    }
                };
                match max {
                    None => {
                        let start = self.emit(Instruction::Split(0, 0))?;
                        self.emit_node(node)?;
                        self.emit(Instruction::Jump(start))?;
                        let exit = self.instructions.len();
                        self.instructions[start] = split(start + 1, exit);
                    }
                    Some(max) => {
                        let mut splits = Vec::new();
                        for _ in *min..*max {
                            splits.push(self.emit(Instruction::Split(0, 0))?);
                            self.emit_node(node)?;
                        }
                        let exit = self.instructions.len();
                        for start in splits {
                            self.instructions[start] = split(start + 1, exit);
                        }
                    }
                }
            }
            Node::Atomic(node) => {
                let start = self.emit(Instruction::Atomic { body: 0, next: 0 })?;
                self.emit_node(node)?;
                self.emit(Instruction::Succeed)?;
                let next = self.instructions.len();
                self.instructions[start] = Instruction::Atomic { body: start + 1, next };
            }
            Node::LookAhead { node, negated } => {
                let start = self.emit(Instruction::LookAhead { body: 0, next: 0, negated: *negated })?;
                self.emit_node(node)?;
                self.emit(Instruction::Succeed)?;
                let next = self.instructions.len();
                self.instructions[start] = Instruction::LookAhead { body: start + 1, next, negated: *negated };
            }
        }
        Ok(())
    }

    /// Whether the program matches starting at any position.
    fn search(&self, text: &[u32], unicode: bool) -> bool {
        let mut run = Run { program: self, text, unicode, body_ends: HashMap::new() };
        // A state that failed from one start position fails from any other.
        let mut visited = HashSet::new();
        (0..=text.len()).any(|start| run.first_end(0, start, &mut visited).is_some())
    }
}

struct Run<'a> {
    program: &'a Program,
    text: &'a [u32],
    unicode: bool,
    /// The first end position of the code of each atomic group or
    /// look-ahead, run from a position.
    body_ends: HashMap<(usize, usize), Option<usize>>,
}

impl Run<'_> {
    /// Runs from `start` at `position` in priority order and returns the
    /// position at the first `Succeed` reached, skipping states already in
    /// `visited`.
    fn first_end(&mut self, start: usize, position: usize, visited: &mut HashSet<(usize, usize)>) -> Option<usize> {
        let mut pending = vec![(start, position)];
        while let Some((mut pc, mut position)) = pending.pop() {
            while visited.insert((pc, position)) {
                match &self.program.instructions[pc] {
                    Instruction::Char { test, ignore_case } => {
                        let Some(character) = self.text.get(position) else { break };
                        if !self.char_matches(test, *ignore_case, *character) {
                            break;
                        }
                        pc += 1;
                        position += 1;
                    }
                    Instruction::Assert(assertion) => {
                        if !self.holds(*assertion, position) {
                            break;
                        }
                        pc += 1;
                    }
                    Instruction::Split(first, second) => {
                        pending.push((*second, position));
                        pc = *first;
                    }
                    Instruction::Jump(target) => pc = *target,
                    Instruction::Atomic { body, next } => {
                        let next = *next;
                        let Some(end) = self.body_end(*body, position) else { break };
                        pc = next;
                        position = end;
                    }
                    Instruction::LookAhead { body, next, negated } => {
                        let (next, negated) = (*next, *negated);
                        if self.body_end(*body, position).is_some() == negated {
                            break;
                        }
                        pc = next;
                    }
                    Instruction::Succeed => return Some(position),
                }
            }
        }
        None
    }

    /// [`Run::first_end`] of the code at `body` from `position`, once.
    fn body_end(&mut self, body: usize, position: usize) -> Option<usize> {
        if let Some(end) = self.body_ends.get(&(body, position)) {
            return *end;
        }
        let end = self.first_end(body, position, &mut HashSet::new());
        self.body_ends.insert((body, position), end);
        end
    }

    fn char_matches(&self, test: &CharTest, ignore_case: bool, character: u32) -> bool {
        match test {
            CharTest::Literal(literal) => {
                *literal == character || (ignore_case && self.fold(*literal) == self.fold(character))
            }
            CharTest::Any { multiline } => *multiline || character != u32::from('\n'),
            CharTest::Class { items, negated } => {
                let in_class = |character: u32| {
                    items.iter().any(|item| match item {
                        ClassItem::Range(low, high) => (*low..=*high).contains(&character),
                        ClassItem::Shorthand(shorthand) => shorthand.matches(character),
                    })
                };
                let hit = in_class(character)
                    || (ignore_case && self.case_variants(character).into_iter().any(in_class));
                hit != *negated
            }
        }
    }

    /// Simple case folding: lower case when that is one character.
    fn fold(&self, character: u32) -> u32 {
        self.case_variants(character)[0]
    }

    /// The lower and upper case of a character, each when it is one
    /// character (the character itself otherwise). Only ASCII outside UTF-8.
    fn case_variants(&self, character: u32) -> [u32; 2] {
        if character < 0x80 {
            let byte = character as u8;
            return [u32::from(byte.to_ascii_lowercase()), u32::from(byte.to_ascii_uppercase())];
        }
        let single = |mut mapped: std::iter::Peekable<std::vec::IntoIter<char>>| {
            let first = mapped.next()?;
            mapped.peek().is_none().then_some(u32::from(first))
        };
        match char::from_u32(character).filter(|_| self.unicode) {
            Some(letter) => [
                single(letter.to_lowercase().collect::<Vec<_>>().into_iter().peekable()).unwrap_or(character),
                single(letter.to_uppercase().collect::<Vec<_>>().into_iter().peekable()).unwrap_or(character),
            ],
            None => [character, character],
        }
    }

    fn holds(&self, assertion: Assertion, position: usize) -> bool {
        let newline = u32::from('\n');
        let length = self.text.len();
        match assertion {
            // Onigmo's `^` does not match at the end after a final newline.
            Assertion::LineStart => position == 0 || (self.text[position - 1] == newline && position < length),
            Assertion::LineEnd => position == length || self.text[position] == newline,
            Assertion::StringStart => position == 0,
            Assertion::StringEnd => position == length,
            Assertion::StringEndOrFinalNewline => {
                position == length || (position + 1 == length && self.text[position] == newline)
            }
            Assertion::WordBoundary | Assertion::NotWordBoundary => {
                let before = position > 0 && self.is_word(self.text[position - 1]);
                let after = position < length && self.is_word(self.text[position]);
                (before != after) == (assertion == Assertion::WordBoundary)
            }
        }
    }

    fn is_word(&self, character: u32) -> bool {
        if character < 0x80 {
            let byte = character as u8;
            return byte.is_ascii_alphanumeric() || byte == b'_';
        }
        self.unicode && char::from_u32(character).is_some_and(char::is_alphanumeric)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn compiled(source: &str, options: u32) -> CompiledRegexp {
        let encoding = if source.is_ascii() { US_ASCII } else { sexp::UTF_8 };
        let options = if source.is_ascii() { options } else { options | FIXEDENCODING };
        CompiledRegexp::new(sexp::Regexp { source: source.as_bytes().to_vec(), options, encoding }).unwrap()
    }

    fn matches(source: &str, text: &str) -> bool {
        compiled(source, 0).matches(&RubyString::new(text, sexp::UTF_8)).unwrap()
    }

    #[test]
    fn matches_like_onigmo() {
        assert!(matches("a(?i)b|c", "aB"));
        assert!(!matches("a(?i)b|c", "c"));
        assert!(!matches("a*+a", "aaa"));
        assert!(matches("(a|aa)++b", "aab"));
        assert!(matches("a$+", "a\n"));
        assert!(!matches("a$+", "ab"));
        assert!(matches("\\Aab\\Z", "ab\n"));
        assert!(!matches("\\Aab\\z", "ab\n"));
        assert!(matches("^b", "a\nb"));
        assert!(matches("x{2,3}y", "xxy"));
        assert!(!matches("[^a-c]", "abc"));
        assert!(matches("é", "café"));
    }

    #[test]
    fn reports_onigmo_syntax_errors() {
        let error = |source: &str| parse(source.as_bytes(), 0, US_ASCII).unwrap_err();
        assert_eq!(error("*a"), CompileError::Syntax(NO_REPEAT_TARGET));
        assert_eq!(error("a|+"), CompileError::Syntax(NO_REPEAT_TARGET));
        assert_eq!(error("(a"), CompileError::Syntax(UNMATCHED_OPEN));
        assert_eq!(error("a)"), CompileError::Syntax(UNMATCHED_CLOSE));
    }

    #[test]
    fn to_s_absorbs_a_spanning_option_group() {
        let regexp = |source: &str| sexp::Regexp { source: source.as_bytes().to_vec(), options: 0, encoding: US_ASCII };
        let text = |source: &str| String::from_utf8(to_s(&regexp(source), Some(b'/')).unwrap()).unwrap();
        assert_eq!(text("(?i)abc"), "(?i-mx:abc)");
        assert_eq!(text("(?i:a)|(?i:b)"), "(?-mix:(?i:a)|(?i:b))");
        assert_eq!(text("a/b"), "(?-mix:a\\/b)");
    }
}
