//! ERB templates, as Flay's plugin `flay_erb.rb` processes them.
//!
//! `Flay#process_erb(file)` reads the template with `File.read`, converts it
//! to Ruby with `Flay::Erubi.new(erb).src` (a subclass of `Erubi::Engine`
//! 1.13.1), and parses that Ruby as `Flay#process_rb` parses a `.rb` file:
//!
//! ```ruby
//! erb = File.read file
//! ruby = Erubi.new(erb).src
//! begin
//!   parser = option[:parser].new
//!   parser.process(ruby, file, option[:timeout])
//! rescue => e
//!   warn ruby if option[:verbose]
//!   raise e
//! end
//! ```
//!
//! `Flay::Erubi` sets `postamble: "_buf.to_s"`, `bufvar: "_buf"` and
//! `freeze_template_literals: false`, leaves every other option at Erubi's
//! default (`DEFAULT_REGEXP`, `trim: true`, no escaping, preamble
//! `"_buf = ::String.new;"`), and overrides `add_text`, `add_expression`,
//! `add_code` and `add_postamble` so that newline-only text is batched into
//! the next `_buf.safe_append='...'` and block expressions (`<%= x do %>`)
//! are not wrapped in parentheses.
//!
//! `File.read` returns a String in `Encoding.default_external`; this module
//! assumes UTF-8, the default under a UTF-8 locale. The Ruby source Erubi
//! builds is ASCII-8BIT when it is all ASCII and UTF-8 otherwise, but Prism
//! ignores the encoding of the String it parses (it reads the bytes, and the
//! strings in its result take the encoding of the source's magic comment,
//! UTF-8 without one), so the converted Ruby parses exactly as
//! `File.binread` bytes would in [`parse_source`].

use crate::{parse_source, ParsedFile, RubyException, Skip};

/// `Flay#process_erb` on the contents of a file: [`erb_to_ruby`], then
/// `NotRubyParser.new.process(ruby, file)` ([`parse_source`]).
///
/// An exception from the conversion (`Flay::Erubi.new`) and one from the
/// parser both make `Flay#process` skip the file. Only for the parser's does
/// `process_erb` first `warn ruby if option[:verbose]`, the converted Ruby.
pub fn parse_erb_source(source: &[u8], path: &str, ruby_version: &str) -> ParsedFile {
    match erb_to_ruby(source) {
        Ok(ruby) => parse_source(&ruby, path, ruby_version),
        Err(exception) => ParsedFile { path: path.to_string(), outcome: Err(Skip::Raised(exception)) },
    }
}

/// Reads an ERB file and processes it as `Flay#process_erb` does
/// ([`parse_erb_source`]).
pub fn parse_erb_file(path: &str, ruby_version: &str) -> ParsedFile {
    match std::fs::read(path) {
        Ok(source) => parse_erb_source(&source, path, ruby_version),
        Err(error) => ParsedFile { path: path.to_string(), outcome: Err(Skip::Unreadable(crate::read_error_message(&error, path))) },
    }
}

/// `Flay::Erubi.new(erb).src` for the template `erb` read as a UTF-8 String.
///
/// `Erubi::Engine#initialize` scans the template with a regexp, and Ruby's
/// regexp search raises `ArgumentError, "invalid byte sequence in UTF-8"`
/// on a String that is not valid UTF-8, before any Ruby is generated. No
/// other exception is reachable: `Erubi::Engine#handle` raises for an
/// unknown indicator, but `DEFAULT_REGEXP` only matches known ones.
pub fn erb_to_ruby(erb: &[u8]) -> Result<Vec<u8>, RubyException> {
    let Ok(erb) = std::str::from_utf8(erb) else {
        return Err(RubyException { class: "ArgumentError", message: "invalid byte sequence in UTF-8".to_string() });
    };
    Ok(FlayErubi::convert(erb).into_bytes())
}

/// `Flay::Erubi`: the state of one conversion.
struct FlayErubi {
    /// `@src`, which starts with the preamble.
    src: String,
    /// `@newline_pending`: how many `"\n"` texts are waiting to be appended.
    newline_pending: usize,
}

/// `Erubi::Engine`'s default preamble, `"#{bufvar} = #{bufval};"`.
const PREAMBLE: &str = "_buf = ::String.new;";

/// The `:postamble` `Flay::Erubi` sets.
const POSTAMBLE: &str = "_buf.to_s";

impl FlayErubi {
    /// `Erubi::Engine#initialize` with `Flay::Erubi`'s properties: walks the
    /// tags `DEFAULT_REGEXP` finds and adds the text before each, the tag,
    /// and the text after the last one.
    fn convert(input: &str) -> String {
        let mut engine = FlayErubi { src: String::from(PREAMBLE), newline_pending: 0 };
        let mut pos = 0;
        let mut is_bol = true;
        while let Some(tag) = next_tag(input, pos) {
            let mut text = &input[pos..tag.start];
            pos = tag.end;

            // The spaces and tabs before a tag that starts a line.
            let mut lspace = None;
            if !tag.indicator.is_some_and(|indicator| indicator.starts_with('=')) {
                if text.is_empty() {
                    if is_bol {
                        lspace = Some("");
                    }
                } else if text.ends_with('\n') {
                    lspace = Some("");
                } else if let Some(rindex) = text.rfind('\n') {
                    let last_line = &text[rindex + 1..];
                    if is_spaces_and_tabs(last_line) {
                        lspace = Some(last_line);
                        text = &text[..rindex + 1];
                    }
                } else if is_bol && is_spaces_and_tabs(text) {
                    lspace = Some(text);
                    text = "";
                }
            }

            is_bol = tag.rspace.is_some();
            engine.add_text(text);
            engine.add_tag(&tag, lspace);
        }
        engine.add_text(&input[pos..]);

        if !engine.src.ends_with('\n') {
            engine.src.push('\n');
        }
        engine.add_postamble();
        engine.src
    }

    /// The `case ch` in `Erubi::Engine#initialize`, with `trim` true (Flay
    /// does not set `:trim`). A code or comment tag alone on its line
    /// (`lspace` and `rspace` both present) becomes code that includes the
    /// surrounding whitespace.
    fn add_tag(&mut self, tag: &Tag<'_>, lspace: Option<&str>) {
        let code = tag.code;
        let rspace = tag.rspace;
        match tag.indicator {
            Some("=") | Some("==") => {
                self.add_expression(tag.indicator, code);
                // `-%>` or `=%>` swallows the newline after the tag.
                if tag.tailch.is_none() {
                    if let Some(rspace) = rspace {
                        self.add_text(rspace);
                    }
                }
            }
            None | Some("-") => match (lspace, rspace) {
                (Some(lspace), Some(rspace)) => self.add_code(&format!("{lspace}{code}{rspace}")),
                _ => {
                    self.add_text(lspace.unwrap_or(""));
                    self.add_code(code);
                    self.add_text(rspace.unwrap_or(""));
                }
            },
            Some("#") => {
                let newlines = "\n".repeat(code.matches('\n').count() + usize::from(rspace.is_some()));
                match (lspace, rspace) {
                    (Some(_), Some(_)) => self.add_code(&newlines),
                    _ => {
                        self.add_text(lspace.unwrap_or(""));
                        self.add_code(&newlines);
                        self.add_text(rspace.unwrap_or(""));
                    }
                }
            }
            // `<%%`: the tag as text, with `literal_prefix` `<%` and
            // `literal_postfix` `%>`.
            Some("%") => self.add_text(&format!(
                "{}<%{}{}%>{}",
                lspace.unwrap_or(""),
                code,
                tag.tailch.unwrap_or(""),
                rspace.unwrap_or("")
            )),
            Some(indicator) => unreachable!("DEFAULT_REGEXP matched indicator {indicator:?}"),
        }
    }

    /// `Flay::Erubi#add_text`: a text of one newline is counted and appended
    /// with the next text, expression, code or the postamble; other text is
    /// appended as `_buf.safe_append='...';` after the pending newlines,
    /// with `'` and `\` escaped. Empty text adds nothing.
    fn add_text(&mut self, text: &str) {
        if text.is_empty() {
            return;
        }
        if text == "\n" {
            self.newline_pending += 1;
            return;
        }
        self.src.push_str("_buf.safe_append='");
        self.src.push_str(&"\n".repeat(self.newline_pending));
        for character in text.chars() {
            if character == '\'' || character == '\\' {
                self.src.push('\\');
            }
            self.src.push(character);
        }
        self.src.push_str("';");
        self.newline_pending = 0;
    }

    /// `Flay::Erubi#add_expression`: `<%==` appends with
    /// `_buf.safe_expr_append=`, `<%=` with `_buf.append=`. A block
    /// expression is appended as is; any other code in parentheses.
    fn add_expression(&mut self, indicator: Option<&str>, code: &str) {
        self.flush_newline_if_pending();
        if indicator == Some("==") {
            self.src.push_str("_buf.safe_expr_append=");
        } else {
            self.src.push_str("_buf.append=");
        }
        if block_expression(code) {
            self.src.push(' ');
            self.src.push_str(code);
        } else {
            self.src.push('(');
            self.src.push_str(code);
            self.src.push_str(");");
        }
    }

    /// `Flay::Erubi#add_code`, then `Erubi::Engine#add_code`: the code,
    /// followed by `;` unless it ends with a newline.
    fn add_code(&mut self, code: &str) {
        self.flush_newline_if_pending();
        self.src.push_str(code);
        if !code.ends_with('\n') {
            self.src.push(';');
        }
    }

    /// `Flay::Erubi#add_postamble`, then `Erubi::Engine#add_postamble`.
    fn add_postamble(&mut self) {
        self.flush_newline_if_pending();
        self.src.push_str(POSTAMBLE);
    }

    /// `Flay::Erubi#flush_newline_if_pending`: appends the pending newlines
    /// as `_buf.safe_append='\n...';`.
    fn flush_newline_if_pending(&mut self) {
        if self.newline_pending > 0 {
            self.src.push_str("_buf.safe_append='");
            self.src.push_str(&"\n".repeat(self.newline_pending));
            self.src.push_str("';");
            self.newline_pending = 0;
        }
    }
}

/// One match of `Erubi::Engine::DEFAULT_REGEXP`,
/// `/<%(={1,2}|-|\#|%)?(.*?)([-=])?%>([ \t]*\r?\n)?/m`, as byte offsets
/// into the template and its four groups.
struct Tag<'a> {
    start: usize,
    end: usize,
    indicator: Option<&'a str>,
    code: &'a str,
    tailch: Option<&'a str>,
    rspace: Option<&'a str>,
}

/// The first match of `DEFAULT_REGEXP` at or after `from`, as
/// `input.scan(regexp)` finds it.
///
/// The regexp starts at the first `<%`. It tries the indicator first
/// (`==` before `=`) and without it only when no `%>` follows the
/// indicator; that happens only for `<%%>` with no later `%>`. The lazy
/// code ends at the first `%>`, less a `-` or `=` (`tailch`) just before
/// it. When the first `<%` has no `%>` after it, no later one does either.
fn next_tag(input: &str, from: usize) -> Option<Tag<'_>> {
    let bytes = input.as_bytes();
    let start = from + input[from..].find("<%")?;
    let after_open = start + 2;
    for indicator_length in indicator_lengths(&bytes[after_open..]) {
        let code_start = after_open + indicator_length;
        let Some(close) = input[code_start..].find("%>").map(|offset| code_start + offset) else {
            continue;
        };
        let code_end = if close > code_start && matches!(bytes[close - 1], b'-' | b'=') { close - 1 } else { close };
        let close_end = close + 2;
        let rspace_length = rspace_length(&bytes[close_end..]);
        return Some(Tag {
            start,
            end: close_end + rspace_length,
            indicator: (indicator_length > 0).then(|| &input[after_open..code_start]),
            code: &input[code_start..code_end],
            tailch: (code_end < close).then(|| &input[code_end..close]),
            rspace: (rspace_length > 0).then(|| &input[close_end..close_end + rspace_length]),
        });
    }
    None
}

/// The lengths the optional indicator group `(={1,2}|-|\#|%)?` tries, in
/// order, for the text after `<%`: the indicator, if any, then none.
fn indicator_lengths(after_open: &[u8]) -> Vec<usize> {
    match after_open {
        [b'=', b'=', ..] => vec![2, 1, 0],
        [b'=' | b'-' | b'#' | b'%', ..] => vec![1, 0],
        _ => vec![0],
    }
}

/// The length of `([ \t]*\r?\n)?` at the start of `after_close`: spaces and
/// tabs, an optional carriage return and a newline, or nothing.
fn rspace_length(after_close: &[u8]) -> usize {
    let blanks = after_close.iter().take_while(|&&byte| byte == b' ' || byte == b'\t').count();
    match &after_close[blanks..] {
        [b'\n', ..] => blanks + 1,
        [b'\r', b'\n', ..] => blanks + 2,
        _ => 0,
    }
}

/// `/\A[ \t]*\z/.match?(text)`.
fn is_spaces_and_tabs(text: &str) -> bool {
    text.bytes().all(|byte| byte == b' ' || byte == b'\t')
}

/// `Flay::Erubi::BLOCK_EXPR.match?(code)`, with
/// `BLOCK_EXPR = /\s*((\s+|\))do|\{)(\s*\|[^|]*\|)?\s*\Z/`.
///
/// The regexp is not anchored at the start and its trailing `\s*\Z` reaches
/// the end of the code, so it matches when the code, without trailing
/// whitespace, ends with `{` or with `do` after whitespace or `)`, optionally
/// followed by block parameters: whitespace, then `|`, anything but `|`,
/// and `|`.
fn block_expression(code: &str) -> bool {
    let code = trim_end_whitespace(code);
    let before_parameters = match code.strip_suffix('|') {
        Some(rest) => match rest.rfind('|') {
            Some(opening) => trim_end_whitespace(&rest[..opening]),
            None => return false,
        },
        None => code,
    };
    if before_parameters.ends_with('{') {
        return true;
    }
    match before_parameters.strip_suffix("do") {
        Some(rest) => rest.ends_with(|character: char| character == ')' || is_whitespace(character)),
        None => false,
    }
}

/// The text without trailing `\s` characters.
fn trim_end_whitespace(text: &str) -> &str {
    text.trim_end_matches(is_whitespace)
}

/// Ruby's regexp `\s`: `[ \t\r\n\f\v]`, ASCII only.
fn is_whitespace(character: char) -> bool {
    matches!(character, ' ' | '\t' | '\r' | '\n' | '\x0C' | '\x0B')
}

#[cfg(test)]
mod tests {
    use super::*;

    fn src(erb: &str) -> String {
        String::from_utf8(erb_to_ruby(erb.as_bytes()).unwrap()).unwrap()
    }

    #[test]
    fn text_escapes_quotes_and_backslashes() {
        assert_eq!(src("it's a \\ test"), "_buf = ::String.new;_buf.safe_append='it\\'s a \\\\ test';\n_buf.to_s");
    }

    #[test]
    fn newlines_wait_for_the_next_text() {
        assert_eq!(
            src("<% a %>\n\n\nb\n"),
            "_buf = ::String.new; a \n_buf.safe_append='\n\nb\n';\n_buf.to_s"
        );
        assert_eq!(src("<%= a %>\n\n"), "_buf = ::String.new;_buf.append=( a );\n_buf.safe_append='\n\n';_buf.to_s");
    }

    #[test]
    fn expressions() {
        assert_eq!(src("<%== a %>"), "_buf = ::String.new;_buf.safe_expr_append=( a );\n_buf.to_s");
        assert_eq!(
            src("<%= form do |f| %>x<% end %>"),
            "_buf = ::String.new;_buf.append=  form do |f| _buf.safe_append='x'; end ;\n_buf.to_s"
        );
        assert_eq!(src("<%= a -%>\nb"), "_buf = ::String.new;_buf.append=( a );_buf.safe_append='b';\n_buf.to_s");
    }

    #[test]
    fn block_expressions() {
        assert!(block_expression(" form_for x do |f| "));
        assert!(block_expression(" foo(x)do"));
        assert!(block_expression(" foo {\n"));
        assert!(block_expression(" foo { |a,\n b| "));
        assert!(!block_expression("do"));
        assert!(!block_expression(" todo"));
        assert!(!block_expression(" foo { |a| }"));
        assert!(!block_expression(" foo do |a"));
        assert!(!block_expression(" foo\u{a0}do"));
    }

    #[test]
    fn comments_and_literals() {
        assert_eq!(src("  <%# a\nb %>\nc"), "_buf = ::String.new;\n\n_buf.safe_append='c';\n_buf.to_s");
        assert_eq!(src("a<%#%>b"), "_buf = ::String.new;_buf.safe_append='a';;_buf.safe_append='b';\n_buf.to_s");
        assert_eq!(src("<%% a -%>\n"), "_buf = ::String.new;_buf.safe_append='<% a -%>\n';\n_buf.to_s");
        assert_eq!(src("<%%>"), "_buf = ::String.new;;\n_buf.to_s");
    }

    #[test]
    fn invalid_utf8_raises() {
        let error = erb_to_ruby(b"a\xFFb").unwrap_err();
        assert_eq!(error, RubyException { class: "ArgumentError", message: "invalid byte sequence in UTF-8".to_string() });
    }
}
