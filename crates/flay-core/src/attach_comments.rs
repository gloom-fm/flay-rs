//! The exceptions `Prism::Translation::RubyParser`'s `attach_comments` raises.
//!
//! For every `class`, `module` and `def`, the translator (prism 2.1.0,
//! `translation/ruby_parser.rb`) collects the comments before the keyword:
//!
//! ```ruby
//! leading.reverse_each do |comment|
//!   gap = source_string[comment.location.end_offset...boundary]
//!   break if gap.match?(/\S/)
//!   result.unshift(comment)
//!   boundary = comment.location.start_offset
//! end
//! sexp.comments = source_string[result.first.location.start_offset...node_start].gsub(...)
//! ```
//!
//! The offsets are byte offsets but `String#[]` counts characters, so in a
//! source with multibyte characters a comment can end past the string's
//! character length. The slice is then `nil` and `match?` raises
//! `NoMethodError`. A slice holding an invalid byte sequence makes `match?`
//! or `gsub` raise `ArgumentError`. Flay then skips the whole file.
//!
//! `source_string` is `Prism.parse(source).source.source`: the bytes in the
//! encoding Prism detected from a magic comment (UTF-8 without one), except
//! that a binary source that is valid UTF-8 becomes UTF-8.

use std::ffi::{c_char, CStr};

use ruby_prism::{ParseResult, Visit};
use ruby_prism_sys::{pm_arena_free, pm_arena_new, pm_parse, pm_parser_free, pm_parser_new, pm_parser_t};

use crate::sexp::{Encoding, RubyString};
use crate::RubyException;

extern "C" {
    // Exported by prism (include/prism/parser.h) but not bound by ruby-prism-sys.
    fn pm_parser_encoding_name(parser: *const pm_parser_t) -> *const c_char;
    fn pm_parser_encoding_char_width(parser: *const pm_parser_t, start: *const u8, remaining: isize) -> usize;
}

/// The exception the translator raises while attaching comments to `source`,
/// if any. Sources of ASCII characters only never raise.
pub fn attach_comments_exception(source: &[u8], parse_result: &ParseResult<'_>) -> Option<RubyException> {
    if source.is_ascii() {
        return None;
    }
    let source_string = SourceString::new(source);
    let comments: Vec<(usize, usize)> = parse_result
        .comments()
        .map(|comment| {
            let location = comment.location();
            (location.start() as usize, location.end() as usize)
        })
        .collect();
    let mut visitor = CommentAttacher { source, source_string: &source_string, comments: &comments, exception: None };
    visitor.visit(&parse_result.node());
    visitor.exception
}

/// `source_string` as Ruby sees it: where each character starts, and which
/// characters are invalid byte sequences in its encoding.
struct SourceString {
    encoding_name: Encoding,
    /// Byte offset of each character, then the source length.
    char_starts: Vec<usize>,
    /// For each character index, how many invalid characters come before it.
    invalid_before: Vec<usize>,
}

impl SourceString {
    fn new(source: &[u8]) -> Self {
        let detected = DetectedEncoding::new(source);
        let detected_name = detected.name();
        let valid_utf8 = std::str::from_utf8(source).is_ok();
        let encoding_name = if detected_name == "ASCII-8BIT" && valid_utf8 { "UTF-8" } else { detected_name };

        let mut char_starts = Vec::with_capacity(source.len() + 1);
        let mut invalid_before = Vec::with_capacity(source.len() + 1);
        let mut invalid = 0;
        let mut offset = 0;
        while offset < source.len() {
            let width = if encoding_name == "UTF-8" {
                utf8_char_width(&source[offset..])
            } else {
                detected.char_width(&source[offset..])
            };
            char_starts.push(offset);
            invalid_before.push(invalid);
            // Ruby counts each byte of an invalid sequence as one character.
            if width == 0 {
                invalid += 1;
                offset += 1;
            } else {
                offset += width;
            }
        }
        char_starts.push(source.len());
        invalid_before.push(invalid);
        SourceString { encoding_name, char_starts, invalid_before }
    }

    fn char_length(&self) -> usize {
        self.char_starts.len() - 1
    }

    /// `source_string[start...finish]` with character indexes: `None` when
    /// `start` is past the end (Ruby's `nil`), otherwise the byte range.
    fn slice(&self, start: usize, finish: usize) -> Option<(usize, usize)> {
        if start > self.char_length() {
            return None;
        }
        let finish = finish.clamp(start, self.char_length());
        Some((start, finish))
    }

    fn has_invalid_byte_sequence(&self, (start, finish): (usize, usize)) -> bool {
        self.invalid_before[finish] > self.invalid_before[start]
    }

    /// `/\S/` in Ruby matches anything but space, tab, newline, vertical tab,
    /// form feed and carriage return.
    fn has_non_whitespace(&self, source: &[u8], (start, finish): (usize, usize)) -> bool {
        source[self.char_starts[start]..self.char_starts[finish]]
            .iter()
            .any(|byte| !matches!(byte, b' ' | b'\t' | b'\n' | 0x0b | 0x0c | b'\r'))
    }

    fn invalid_byte_sequence(&self) -> RubyException {
        RubyException { class: "ArgumentError", message: format!("invalid byte sequence in {}", self.encoding_name) }
    }
}

/// The width of the UTF-8 character at the start of `bytes`, or 0 when it is
/// an invalid byte sequence.
fn utf8_char_width(bytes: &[u8]) -> usize {
    let width = match bytes[0] {
        0x00..=0x7f => return 1,
        0xc2..=0xdf => 2,
        0xe0..=0xef => 3,
        0xf0..=0xf4 => 4,
        _ => return 0,
    };
    match bytes.get(..width) {
        Some(candidate) if std::str::from_utf8(candidate).is_ok() => width,
        _ => 0,
    }
}

/// The encoding Prism detects for a source. A magic comment only counts on
/// the first line, or on the second after a shebang, so parsing those two
/// lines is enough.
struct DetectedEncoding {
    arena: *mut ruby_prism_sys::pm_arena_t,
    parser: *mut pm_parser_t,
    _prefix: Vec<u8>,
}

impl DetectedEncoding {
    fn new(source: &[u8]) -> Self {
        let prefix_length = source
            .iter()
            .enumerate()
            .filter(|(_, byte)| **byte == b'\n')
            .nth(1)
            .map_or(source.len(), |(index, _)| index + 1);
        let prefix = source[..prefix_length].to_vec();
        // SAFETY: the parser reads `prefix`, which lives as long as the
        // parser; both are freed in `drop`.
        unsafe {
            let arena = pm_arena_new();
            let parser = pm_parser_new(arena, prefix.as_ptr(), prefix.len(), std::ptr::null());
            pm_parse(parser);
            DetectedEncoding { arena, parser, _prefix: prefix }
        }
    }

    fn name(&self) -> Encoding {
        // SAFETY: prism returns a static, NUL-terminated encoding name.
        let name = unsafe { CStr::from_ptr(pm_parser_encoding_name(self.parser)) };
        name.to_str().unwrap_or("UTF-8")
    }

    /// The width of the character at the start of `bytes`, or 0 when it is
    /// an invalid byte sequence.
    fn char_width(&self, bytes: &[u8]) -> usize {
        // SAFETY: prism reads at most `bytes.len()` bytes from `bytes`.
        unsafe { pm_parser_encoding_char_width(self.parser, bytes.as_ptr(), bytes.len() as isize) }
    }
}

impl Drop for DetectedEncoding {
    fn drop(&mut self) {
        // SAFETY: created in `new` and freed only here.
        unsafe {
            pm_parser_free(self.parser);
            pm_arena_free(self.arena);
        }
    }
}

/// Walks the tree in the translator's order: a `def` attaches its comments
/// after its receiver and before its parameters and body; a `class` or
/// `module` after its name, superclass and body.
struct CommentAttacher<'a> {
    source: &'a [u8],
    source_string: &'a SourceString,
    comments: &'a [(usize, usize)],
    exception: Option<RubyException>,
}

impl CommentAttacher<'_> {
    fn attach_comments(&mut self, node_start: u32) {
        let node_start = node_start as usize;
        if self.exception.is_some() {
            return;
        }
        let source_string = self.source_string;
        let mut first_attached = None;
        let mut boundary = node_start;
        for &(start, end) in self.comments.iter().filter(|(start, _)| *start < node_start).rev() {
            let Some(gap) = source_string.slice(end, boundary) else {
                self.exception = Some(RubyException {
                    class: "NoMethodError",
                    message: "undefined method `match?' for nil".to_string(),
                });
                return;
            };
            if source_string.has_invalid_byte_sequence(gap) {
                self.exception = Some(source_string.invalid_byte_sequence());
                return;
            }
            if source_string.has_non_whitespace(self.source, gap) {
                break;
            }
            first_attached = Some(start);
            boundary = start;
        }
        // The comment text `gsub` reads; it is never nil, because the first
        // attached comment ends within the string.
        if let Some(start) = first_attached {
            if let Some(text) = source_string.slice(start, node_start) {
                if source_string.has_invalid_byte_sequence(text) {
                    self.exception = Some(source_string.invalid_byte_sequence());
                }
            }
        }
    }
}

impl<'pr> Visit<'pr> for CommentAttacher<'_> {
    fn visit_class_node(&mut self, node: &ruby_prism::ClassNode<'pr>) {
        ruby_prism::visit_class_node(self, node);
        self.attach_comments(node.location().start());
    }

    fn visit_module_node(&mut self, node: &ruby_prism::ModuleNode<'pr>) {
        ruby_prism::visit_module_node(self, node);
        self.attach_comments(node.location().start());
    }

    fn visit_def_node(&mut self, node: &ruby_prism::DefNode<'pr>) {
        if let Some(receiver) = node.receiver() {
            self.visit(&receiver);
        }
        self.attach_comments(node.location().start());
        if let Some(parameters) = node.parameters() {
            self.visit_parameters_node(&parameters);
        }
        if let Some(body) = node.body() {
            self.visit(&body);
        }
    }
}

/// The name of the encoding Prism reads `source` in: from a magic comment,
/// UTF-8 without one. Strings and symbols the translator builds have this
/// encoding unless an escape forces another.
pub fn source_encoding(source: &[u8]) -> &'static str {
    let detected = DetectedEncoding::new(source);
    // SAFETY: prism's encoding names are static, NUL-terminated strings.
    let name = unsafe { CStr::from_ptr(pm_parser_encoding_name(detected.parser)) };
    name.to_str().unwrap_or("UTF-8")
}

/// The `comments` that `attach_comments` sets on the sexp of each `class`,
/// `module` or `def` whose keyword starts at the given byte offset, for a
/// source the translator accepted: the source from the first attached
/// comment up to the keyword, with `gsub(/^ +#/, "#").gsub(/^ +$/, "")`
/// applied, or `None` when no comment is attached.
pub(crate) fn leading_comments(source: &[u8], node_starts: &[u32]) -> Vec<Option<RubyString>> {
    let options = ruby_prism::Options::default().partial_script(true).build();
    let parse_result = ruby_prism::parse_with_options(source, &options);
    let comments: Vec<(usize, usize)> = parse_result
        .comments()
        .map(|comment| {
            let location = comment.location();
            (location.start() as usize, location.end() as usize)
        })
        .collect();
    let source_string = SourceString::new(source);
    node_starts
        .iter()
        .map(|node_start| leading_comment(source, &source_string, &comments, *node_start as usize))
        .collect()
}

/// `attach_comments` for one node: walks back from the last comment
/// before the node while only whitespace separates each comment from what
/// follows it.
fn leading_comment(
    source: &[u8],
    source_string: &SourceString,
    comments: &[(usize, usize)],
    node_start: usize,
) -> Option<RubyString> {
    let leading = comments.partition_point(|(start, _)| *start < node_start);
    let mut first_attached = None;
    let mut boundary = node_start;
    for &(start, end) in comments[..leading].iter().rev() {
        let gap = source_string.slice(end, boundary)?;
        if source_string.has_non_whitespace(source, gap) {
            break;
        }
        first_attached = Some(start);
        boundary = start;
    }
    let (start, finish) = source_string.slice(first_attached?, node_start)?;
    let text = &source[source_string.char_starts[start]..source_string.char_starts[finish]];
    let text = remove_spaces_at_line_starts(text, |rest| rest.first() == Some(&b'#'));
    let text = remove_spaces_at_line_starts(&text, |rest| rest.is_empty() || rest[0] == b'\n');
    Some(RubyString::new(text, source_string.encoding_name))
}

/// `gsub(/^ +X/, "X")`: the spaces that start a line are removed when what
/// follows them satisfies `followed_by`.
fn remove_spaces_at_line_starts(text: &[u8], followed_by: impl Fn(&[u8]) -> bool) -> Vec<u8> {
    let mut result = Vec::with_capacity(text.len());
    let mut line_start = true;
    let mut position = 0;
    while position < text.len() {
        if line_start && text[position] == b' ' {
            let spaces = text[position..].iter().take_while(|byte| **byte == b' ').count();
            if followed_by(&text[position + spaces..]) {
                position += spaces;
                line_start = false;
                continue;
            }
        }
        line_start = text[position] == b'\n';
        result.push(text[position]);
        position += 1;
    }
    result
}
