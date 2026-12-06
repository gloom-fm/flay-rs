//! `Flay#process(*files)`: the handler Flay picks for each file, parsing
//! the files in parallel, why a file is skipped and the warnings Flay
//! prints for it.

use rayon::prelude::*;

use crate::matcher::{filter_sexp, Filter};
use crate::sexp::Value;
use crate::{erb, parse_file, Flay, ParsedFile, ProcessOptions, RubyException, Skip};

/// How `Flay#process` handles a file, chosen by its extension the way Flay
/// calls `process_<ext>` when it responds to it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Handler {
    /// `process_rb`.
    Ruby,
    /// `process_erb`, once the `flay_erb` plugin is loaded.
    Erb,
    /// `process_sexp(file)`, which fails on the file name.
    ProcessSexp,
    /// `process_fuzzy(file)`, which takes two arguments.
    ProcessFuzzy,
    /// Any other extension: warns, then `process_rb`.
    Unknown,
}

/// A file's handler and the extension it was chosen by.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileHandler {
    pub handler: Handler,
    /// `File.extname(file).sub(/^\./, "")`, or `"rb"` when that is empty.
    pub extension: String,
}

/// The handler for `path`. `.erb` files are ERB only when `erb_plugin_loaded`.
pub fn handler_for(path: &str, erb_plugin_loaded: bool) -> FileHandler {
    let extname = ruby_extname(path);
    let extension = match extname.strip_prefix('.').unwrap_or(extname) {
        "" => "rb",
        other => other,
    };
    let handler = match extension {
        "rb" => Handler::Ruby,
        "erb" if erb_plugin_loaded => Handler::Erb,
        "sexp" => Handler::ProcessSexp,
        "fuzzy" => Handler::ProcessFuzzy,
        _ => Handler::Unknown,
    };
    FileHandler { handler, extension: extension.to_string() }
}

/// `File.extname(path)` on a POSIX system: the basename's text from its last
/// dot, ignoring leading dots; `"."` for a name ending in a dot.
fn ruby_extname(path: &str) -> &str {
    let trimmed = path.trim_end_matches('/');
    let basename = trimmed.rsplit('/').next().unwrap_or(trimmed);
    let name = basename.trim_start_matches('.');
    match name.rfind('.') {
        Some(dot) => &name[dot..],
        None => "",
    }
}

/// A parsed file after `Flay#filter_sexp`: its tree without the sexps a
/// filter is satisfied by, and the exception a filter raised, if any.
#[derive(Clone, Debug)]
pub struct FilteredFile {
    pub parsed: ParsedFile,
    pub filter_result: Result<(), RubyException>,
}

/// Parses and filters each file whose handler parses it, in parallel, in
/// input order; `None` for the files `process_sexp` and `process_fuzzy`
/// handle.
pub fn parse_files(
    paths: &[String],
    handlers: &[Handler],
    ruby_version: &str,
    filters: &[Filter],
) -> Result<Vec<Option<FilteredFile>>, rayon::ThreadPoolBuildError> {
    // Deeply nested code recurses deeply in the translator.
    let pool = rayon::ThreadPoolBuilder::new().stack_size(256 << 20).build()?;
    Ok(pool.install(|| {
        paths
            .par_iter()
            .zip(handlers)
            .map(|(path, handler)| {
                let parsed = match handler {
                    Handler::Ruby | Handler::Unknown => parse_file(path, ruby_version),
                    Handler::Erb => erb::parse_erb_file(path, ruby_version),
                    Handler::ProcessSexp | Handler::ProcessFuzzy => return None,
                };
                Some(filter_parsed_file(parsed, filters))
            })
            .collect()
    }))
}

/// `Flay#filter_sexp` on a parsed file's tree.
fn filter_parsed_file(mut parsed: ParsedFile, filters: &[Filter]) -> FilteredFile {
    let mut filter_result = Ok(());
    if !filters.is_empty() {
        if let Ok((tree, Value::Sexp(root))) = &mut parsed.outcome {
            filter_result = filter_sexp(tree, *root, filters);
            tree.finish();
        }
    }
    FilteredFile { parsed, filter_result }
}

/// Why Flay skipped a file.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum SkipReason<'a> {
    /// `process_sexp(file)` raised `NoMethodError` on the file name.
    ProcessSexp,
    /// `process_fuzzy(file)` raised `ArgumentError`.
    ProcessFuzzy,
    /// Reading the file raised (see [`Skip::Unreadable`]).
    Unreadable(&'a str),
    /// Parsing raised `RubyParser::SyntaxError` with this message.
    SyntaxError(&'a str),
    /// Translating raised another exception.
    Raised(&'a RubyException),
}

/// Why Flay skips a file with this handler and parse result, or `None` when
/// it processes the file.
pub fn skip_reason(handler: Handler, parsed: Option<&FilteredFile>) -> Option<SkipReason<'_>> {
    match (handler, parsed) {
        (Handler::ProcessSexp, _) => Some(SkipReason::ProcessSexp),
        (Handler::ProcessFuzzy, _) => Some(SkipReason::ProcessFuzzy),
        (_, Some(filtered)) => match &filtered.parsed.outcome {
            Ok(_) => None,
            Err(Skip::Unreadable(message)) => Some(SkipReason::Unreadable(message)),
            Err(Skip::SyntaxError(message)) => Some(SkipReason::SyntaxError(message)),
            Err(Skip::Raised(exception)) => Some(SkipReason::Raised(exception)),
        },
        (_, None) => None,
    }
}

/// The message of `process_fuzzy(file)`'s `ArgumentError`.
pub const PROCESS_FUZZY_MESSAGE: &str = "wrong number of arguments (given 1, expected 2)";

/// `"Processing #{file}"`, warned for each file with `verbose`.
pub fn processing_warning(path: &str) -> String {
    format!("Processing {path}")
}

/// The warning for a file whose extension has no handler.
pub fn unknown_file_type_warning(extension: &str) -> String {
    format!("  Unknown file type: {extension}, defaulting to ruby")
}

/// The two warnings for a skipped file: the exception's message, stripped
/// as `String#strip` does, then `skipping`.
pub fn skip_warnings(path: &str, message: &str) -> [String; 2] {
    let stripped = message.trim_matches(|c: char| c.is_ascii_whitespace() || c == '\0');
    [format!("  {stripped}"), format!("  skipping {path}")]
}

/// The message of the `NoMethodError` that `process_sexp(file)` raises when
/// `filter_sexp` calls `delete_if` on the file name, in the wording of the
/// given `RUBY_VERSION`.
pub fn process_sexp_message(path: &str, ruby_version: &str) -> String {
    let mut parts = ruby_version.split('.').map(|part| part.parse::<u32>().unwrap_or(0));
    let version = (parts.next().unwrap_or(0), parts.next().unwrap_or(0));
    if ruby_version == "latest" || version >= (3, 4) {
        "undefined method 'delete_if' for an instance of String".to_string()
    } else if version >= (3, 3) {
        "undefined method `delete_if' for an instance of String".to_string()
    } else {
        format!("undefined method `delete_if' for {}:String", crate::ruby_format::string_inspect(path))
    }
}

/// The options of `Flay#process` that [`Flay::process`] reads.
#[derive(Clone, Debug)]
pub struct ProcessFilesOptions<'a> {
    pub process: ProcessOptions,
    /// Whether `Flay.load_plugins` loaded `flay_erb`.
    pub erb_plugin_loaded: bool,
    /// `option[:filters]`.
    pub filters: &'a [Filter],
    /// `option[:verbose]`.
    pub verbose: bool,
    /// The `RUBY_VERSION` Flay would run under.
    pub ruby_version: &'a str,
}

/// What [`Flay::process`] did besides adding nodes.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ProcessReport {
    /// The messages Flay passes to `warn`, in order.
    pub warnings: Vec<String>,
    /// The exception a filter raised, which ends `process` (the files
    /// before it stay processed).
    pub exception: Option<RubyException>,
}

impl Flay {
    /// `Flay#process(*files)`. With `verbose`, an ERB file whose Ruby fails
    /// to parse does not have that Ruby printed (the Ruby binding prints it).
    pub fn process(
        &mut self,
        paths: &[String],
        options: &ProcessFilesOptions,
    ) -> Result<ProcessReport, rayon::ThreadPoolBuildError> {
        let handlers: Vec<FileHandler> =
            paths.iter().map(|path| handler_for(path, options.erb_plugin_loaded)).collect();
        let kinds: Vec<Handler> = handlers.iter().map(|handler| handler.handler).collect();
        let parsed = parse_files(paths, &kinds, options.ruby_version, options.filters)?;

        let mut report = ProcessReport::default();
        for ((path, handler), parsed) in paths.iter().zip(&handlers).zip(parsed) {
            if options.verbose {
                report.warnings.push(processing_warning(path));
            }
            if handler.handler == Handler::Unknown {
                report.warnings.push(unknown_file_type_warning(&handler.extension));
            }
            if let Some(reason) = skip_reason(handler.handler, parsed.as_ref()) {
                let message = match reason {
                    SkipReason::ProcessSexp => process_sexp_message(path, options.ruby_version),
                    SkipReason::ProcessFuzzy => PROCESS_FUZZY_MESSAGE.to_string(),
                    SkipReason::Unreadable(message) | SkipReason::SyntaxError(message) => message.to_string(),
                    SkipReason::Raised(exception) => exception.message.clone(),
                };
                report.warnings.extend(skip_warnings(path, &message));
                continue;
            }
            let Some(filtered) = parsed else { continue };
            if let Err(exception) = filtered.filter_result {
                report.exception = Some(exception);
                return Ok(report);
            }
            self.process_parsed(filtered.parsed, options.process);
        }
        Ok(report)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extname_follows_ruby() {
        assert_eq!(ruby_extname("a/b.rb"), ".rb");
        assert_eq!(ruby_extname("a.b/c"), "");
        assert_eq!(ruby_extname(".bashrc"), "");
        assert_eq!(ruby_extname("..rb"), "");
        assert_eq!(ruby_extname("e."), ".");
        assert_eq!(ruby_extname("x.tar.gz"), ".gz");
    }

    #[test]
    fn handlers_follow_the_extension() {
        assert_eq!(handler_for("a.rb", false), FileHandler { handler: Handler::Ruby, extension: "rb".into() });
        assert_eq!(handler_for("bin/tool", false), FileHandler { handler: Handler::Ruby, extension: "rb".into() });
        assert_eq!(handler_for("e.", false), FileHandler { handler: Handler::Ruby, extension: "rb".into() });
        assert_eq!(handler_for("a.erb", false).handler, Handler::Unknown);
        assert_eq!(handler_for("a.erb", true).handler, Handler::Erb);
        assert_eq!(handler_for("a.sexp", false).handler, Handler::ProcessSexp);
        assert_eq!(handler_for("a.fuzzy", false).handler, Handler::ProcessFuzzy);
        assert_eq!(
            handler_for("Rakefile.rake", false),
            FileHandler { handler: Handler::Unknown, extension: "rake".into() }
        );
    }

    #[test]
    fn process_sexp_message_follows_the_ruby_version() {
        assert_eq!(process_sexp_message("a.sexp", "3.4.1"), "undefined method 'delete_if' for an instance of String");
        assert_eq!(process_sexp_message("a.sexp", "3.3.0"), "undefined method `delete_if' for an instance of String");
        assert_eq!(process_sexp_message("a.sexp", "3.2.9"), "undefined method `delete_if' for \"a.sexp\":String");
    }

    #[test]
    fn process_warns_and_skips_like_flay() {
        let directory = std::env::temp_dir().join(format!("flay-core-process-{}", std::process::id()));
        std::fs::create_dir_all(&directory).unwrap();
        let write = |name: &str, source: &str| {
            let path = directory.join(name);
            std::fs::write(&path, source).unwrap();
            path.to_string_lossy().into_owned()
        };
        let good = write("good.rake", "def a\n  [1, 2, 3].map { |x| x * 2 }\nend\n");
        let bad = write("bad.rb", "def a(\n");
        let fuzzy = write("c.fuzzy", "");
        let missing = directory.join("missing.rb").to_string_lossy().into_owned();
        let paths = vec![good.clone(), bad.clone(), fuzzy.clone(), missing.clone()];

        let mut flay = Flay::new();
        let options = ProcessFilesOptions {
            process: ProcessOptions { mass_threshold: crate::DEFAULT_MASS, fuzzy: None },
            erb_plugin_loaded: false,
            filters: &[],
            verbose: false,
            ruby_version: "3.4.0",
        };
        let report = flay.process(&paths, &options).unwrap();
        std::fs::remove_dir_all(&directory).unwrap();

        assert_eq!(report.exception, None);
        assert_eq!(report.warnings[0], "  Unknown file type: rake, defaulting to ruby");
        assert!(report.warnings[1].starts_with(&format!("  {bad}:1 :: ")));
        assert_eq!(report.warnings[2], format!("  skipping {bad}"));
        assert_eq!(report.warnings[3], format!("  {PROCESS_FUZZY_MESSAGE}"));
        assert_eq!(report.warnings[4], format!("  skipping {fuzzy}"));
        assert_eq!(report.warnings[5], format!("  No such file or directory @ rb_sysopen - {missing}"));
        assert_eq!(report.warnings[6], format!("  skipping {missing}"));
        assert_eq!(report.warnings.len(), 7);
    }
}
