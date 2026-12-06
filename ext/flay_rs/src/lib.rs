//! Ruby binding for flay-core: `FlayRs::Flay`, the public API of `::Flay`
//! 2.14.5 that tools such as RubyCritic use, and the `FlayRs::Node`,
//! `FlayRs::Flay::Item` and `FlayRs::Flay::Location` structs its results
//! are made of.

mod filters;

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};

use flay_core::process::{
    handler_for, parse_files, processing_warning, skip_reason, skip_warnings, unknown_file_type_warning, FileHandler,
    Handler, SkipReason, PROCESS_FUZZY_MESSAGE,
};
use flay_core::report::{Item, ReportOptions, TypeFilter};
use flay_core::ruby2ruby::{sexp_to_ruby, Comments};
use flay_core::sexp::{RubyString, SexpId, Tree, Value as SexpValue};
use flay_core::{erb, Flay, ProcessOptions, RubyException};
use magnus::{
    function, method, prelude::*, scan_args::scan_args, typed_data::Obj, value::ReprValue, Attr, Error, RArray,
    RClass, RHash, RModule, Ruby, Symbol, TryConvert, Value,
};

/// `Flay::DEFAULT_IGNORE`.
const DEFAULT_IGNORE: &str = ".flayignore";

/// Whether `FlayRs::Flay.load_plugins` ran: Flay processes `.erb` files
/// only once its `flay_erb` plugin is loaded.
static ERB_PLUGIN_LOADED: AtomicBool = AtomicBool::new(false);

/// One `FlayRs::Flay` instance: Flay's state, whether the Ruby views of it
/// (`@hashes`, `@identical`, `@masses`, `@total`) are current, and the
/// files it processed as ERB (`diff` reads their Ruby again).
#[magnus::wrap(class = "FlayRs::Flay", free_immediately, size)]
#[derive(Default)]
struct NativeFlay {
    flay: RefCell<Flay>,
    synced: Cell<bool>,
    erb_paths: RefCell<HashSet<String>>,
}

type FlayObj = Obj<NativeFlay>;

/// `Flay.default_options`, without `:parser`: FlayRs always parses as
/// Flay's default parser, `Prism::Translation::RubyParser`, does.
fn default_options(ruby: &Ruby) -> Result<RHash, Error> {
    let options = ruby.hash_new();
    let entries: [(&str, Value); 10] = [
        ("diff", ruby.qfalse().as_value()),
        ("mass", ruby.integer_from_i64(flay_core::DEFAULT_MASS as i64).as_value()),
        ("summary", ruby.qfalse().as_value()),
        ("verbose", ruby.qfalse().as_value()),
        ("number", ruby.qtrue().as_value()),
        ("timeout", ruby.integer_from_i64(10).as_value()),
        ("liberal", ruby.qfalse().as_value()),
        ("fuzzy", ruby.qfalse().as_value()),
        ("only", ruby.qnil().as_value()),
        ("filters", ruby.ary_new().as_value()),
    ];
    for (name, value) in entries {
        options.aset(ruby.to_symbol(name), value)?;
    }
    Ok(options)
}

/// `Flay.load_plugins`: loads `flay_erb`, the plugin that ships with Flay,
/// so `process` parses `.erb` files as ERB. Returns the plugin names.
fn load_plugins(ruby: &Ruby) -> RArray {
    ERB_PLUGIN_LOADED.store(true, Ordering::Relaxed);
    ruby.ary_from_vec(vec!["erb"])
}

/// `Flay#initialize(option = {})`.
fn initialize(ruby: &Ruby, rb_self: FlayObj, args: &[Value]) -> Result<(), Error> {
    let args = scan_args::<(), (Option<Value>,), (), (), (), ()>(args)?;
    let option: Value = match args.optional.0 {
        Some(option) => default_options(ruby)?.funcall("merge", (option,))?,
        None => default_options(ruby)?.as_value(),
    };
    rb_self.ivar_set("@option", option)?;
    let mass: Value = option.funcall("[]", (ruby.to_symbol("mass"),))?;
    rb_self.ivar_set("@mass_threshold", mass)?;
    rb_self.synced.set(false);
    Ok(())
}

/// `option[name]`.
fn option(ruby: &Ruby, rb_self: FlayObj, name: &str) -> Result<Value, Error> {
    rb_self.ivar_get::<_, Value>("@option")?.funcall("[]", (ruby.to_symbol(name),))
}

/// `Flay#process(*files)`: parses the files and applies `option[:filters]`
/// in parallel, then processes them in order with the warnings Flay prints
/// for each. An exception a filter raises is raised when its file's turn
/// comes, as Flay's `filter_sexp` raises it out of `process`.
fn process(ruby: &Ruby, rb_self: FlayObj, files: &[Value]) -> Result<RArray, Error> {
    let paths: Vec<String> = files.iter().map(|file| file.to_r_string()?.to_string()).collect::<Result<_, _>>()?;
    let erb_plugin_loaded = ERB_PLUGIN_LOADED.load(Ordering::Relaxed);
    let handlers: Vec<FileHandler> = paths.iter().map(|path| handler_for(path, erb_plugin_loaded)).collect();
    let kinds: Vec<Handler> = handlers.iter().map(|handler| handler.handler).collect();

    let version = ruby_version(ruby)?;
    let filters = filters::convert(ruby, option(ruby, rb_self, "filters")?)?;
    let parsed = parse_files(&paths, &kinds, &version, &filters)
        .map_err(|error| Error::new(ruby.exception_runtime_error(), error.to_string()))?;

    let verbose = option(ruby, rb_self, "verbose")?.to_bool();
    let options = process_options(ruby, rb_self)?;
    for ((path, handler), parsed) in paths.iter().zip(&handlers).zip(parsed) {
        if verbose {
            warn(ruby, processing_warning(path))?;
        }
        if handler.handler == Handler::Unknown {
            warn(ruby, unknown_file_type_warning(&handler.extension))?;
        }
        if let Some(reason) = skip_reason(handler.handler, parsed.as_ref()) {
            let message = skip_message(ruby, rb_self, handler.handler, path, reason)?;
            for warning in skip_warnings(path, &message) {
                warn(ruby, warning)?;
            }
            continue;
        }
        let Some(filtered) = parsed else { continue };
        if let Err(exception) = filtered.filter_result {
            rb_self.synced.set(false);
            return Err(ruby_exception(ruby, &exception));
        }
        if handler.handler == Handler::Erb {
            rb_self.erb_paths.borrow_mut().insert(path.clone());
        }
        rb_self.flay.borrow_mut().process_parsed(filtered.parsed, options);
    }
    rb_self.synced.set(false);
    Ok(ruby.ary_from_iter(files.iter().copied()))
}

/// The options `process_parsed` reads: `mass_threshold` and `fuzzy`.
fn process_options(ruby: &Ruby, rb_self: FlayObj) -> Result<ProcessOptions, Error> {
    let mass_threshold: u64 = rb_self.ivar_get("@mass_threshold")?;
    let fuzzy = option(ruby, rb_self, "fuzzy")?;
    let fuzzy = if fuzzy.to_bool() { Some(i64::try_convert(fuzzy)?) } else { None };
    Ok(ProcessOptions { mass_threshold, fuzzy })
}

/// The message of the exception that made Flay skip a file, in Ruby's own
/// wording where Ruby raises it. With `verbose`, an ERB file whose Ruby
/// failed to parse first has that Ruby printed, as `Flay#process_erb` does.
fn skip_message(
    ruby: &Ruby,
    rb_self: FlayObj,
    handler: Handler,
    path: &str,
    reason: SkipReason,
) -> Result<String, Error> {
    let parses_ruby = matches!(reason, SkipReason::SyntaxError(_) | SkipReason::Raised(_));
    if handler == Handler::Erb && parses_ruby && option(ruby, rb_self, "verbose")?.to_bool() {
        let source = std::fs::read(path).unwrap_or_default();
        if let Ok(generated) = erb::erb_to_ruby(&source) {
            warn(ruby, String::from_utf8_lossy(&generated))?;
        }
    }
    Ok(match reason {
        SkipReason::ProcessSexp => process_sexp_message(ruby, path)?,
        SkipReason::ProcessFuzzy => PROCESS_FUZZY_MESSAGE.to_string(),
        SkipReason::Unreadable(_) => read_error_message(ruby, path, handler)?,
        SkipReason::SyntaxError(message) => message.to_string(),
        SkipReason::Raised(exception) => exception.message.clone(),
    })
}

/// The message of the exception `File.binread` (or `File.read` for ERB)
/// raises for a file that can't be read.
fn read_error_message(ruby: &Ruby, path: &str, handler: Handler) -> Result<String, Error> {
    let file_class: RClass = ruby.class_object().const_get("File")?;
    let read = if handler == Handler::Erb { "read" } else { "binread" };
    match file_class.funcall::<_, _, Value>(read, (path,)) {
        Ok(_) => Ok(format!("could not read {path}")),
        Err(error) => exception_message(error),
    }
}

/// The message of the NoMethodError `process_sexp(file)` raises when
/// `filter_sexp` calls `delete_if` on the file name.
fn process_sexp_message(ruby: &Ruby, path: &str) -> Result<String, Error> {
    match ruby.str_new(path).funcall::<_, _, Value>("delete_if", ()) {
        Ok(_) => Ok(String::new()),
        Err(error) => exception_message(error),
    }
}

fn exception_message(error: Error) -> Result<String, Error> {
    match error.value() {
        Some(exception) => exception.funcall("message", ()),
        None => Err(error),
    }
}

/// `Kernel#warn`, so messages go to `$stderr` as Flay's do.
fn warn(ruby: &Ruby, message: impl AsRef<str>) -> Result<(), Error> {
    ruby.module_kernel().funcall::<_, _, Value>("warn", (message.as_ref(),))?;
    Ok(())
}

/// `RUBY_VERSION`, which decides the syntax Prism parses.
fn ruby_version(ruby: &Ruby) -> Result<String, Error> {
    ruby.class_object().const_get("RUBY_VERSION")
}

/// `Flay#analyze(filter = nil)`: prunes, finds identical nodes, updates
/// masses, and returns the report items sorted by mass.
fn analyze(ruby: &Ruby, rb_self: FlayObj, args: &[Value]) -> Result<RArray, Error> {
    let args = scan_args::<(), (Option<Value>,), (), (), (), ()>(args)?;
    let filter = type_filter(args.optional.0.unwrap_or_else(|| ruby.qnil().as_value()));
    let liberal = option(ruby, rb_self, "liberal")?.to_bool();
    let items = rb_self.flay.borrow_mut().analyze_items(liberal, &filter);
    rb_self.synced.set(false);
    let array = ruby.ary_new_capa(items.len());
    for item in &items {
        array.push(item_to_ruby(ruby, item)?)?;
    }
    Ok(array)
}

/// The `filter` of `Flay#analyze`, compared to each item's `sexp_type`
/// with `==`.
fn type_filter(filter: Value) -> TypeFilter {
    if !filter.to_bool() {
        return TypeFilter::All;
    }
    match Symbol::from_value(filter).map(|symbol| symbol.name().map(|name| name.into_owned())) {
        Some(Ok(name)) => TypeFilter::Only(name.into_bytes()),
        _ => TypeFilter::Nothing,
    }
}

/// A `FlayRs::Flay::Item` with its `FlayRs::Flay::Location`s.
fn item_to_ruby(ruby: &Ruby, item: &Item) -> Result<Value, Error> {
    let flay_class = flay_class(ruby)?;
    let location_class: RClass = flay_class.const_get("Location")?;
    let locations = ruby.ary_new_capa(item.locations.len());
    for location in &item.locations {
        let fuzzy = if location.fuzzy { ruby.to_symbol("fuzzy").as_value() } else { ruby.qnil().as_value() };
        locations.push(location_class.new_instance((location.file.as_str(), location.line, fuzzy))?)?;
    }
    let item_class: RClass = flay_class.const_get("Item")?;
    let name = ruby.to_symbol(String::from_utf8_lossy(&item.name));
    item_class.new_instance((item.structural_hash, name, item.bonus.clone(), item.mass, locations))
}

fn flay_rs_module(ruby: &Ruby) -> Result<RModule, Error> {
    ruby.class_object().const_get("FlayRs")
}

fn flay_class(ruby: &Ruby) -> Result<RClass, Error> {
    flay_rs_module(ruby)?.const_get("Flay")
}

/// `Flay#prune`, conservative or (with `liberal`) liberal.
fn prune(ruby: &Ruby, rb_self: FlayObj) -> Result<(), Error> {
    let liberal = option(ruby, rb_self, "liberal")?.to_bool();
    rb_self.flay.borrow_mut().prune(liberal);
    rb_self.synced.set(false);
    Ok(())
}

/// `Flay#update_masses`.
fn update_masses(rb_self: FlayObj) {
    rb_self.flay.borrow_mut().update_masses();
    rb_self.synced.set(false);
}

/// `{ structural_hash => [FlayRs::Node, ...] }`, in Flay's order.
fn hashes(ruby: &Ruby, rb_self: FlayObj) -> Result<Value, Error> {
    sync(ruby, rb_self)?;
    rb_self.ivar_get("@hashes")
}

/// `{ structural_hash => true/false }`.
fn identical(ruby: &Ruby, rb_self: FlayObj) -> Result<Value, Error> {
    sync(ruby, rb_self)?;
    rb_self.ivar_get("@identical")
}

/// `{ structural_hash => mass }`.
fn masses(ruby: &Ruby, rb_self: FlayObj) -> Result<Value, Error> {
    sync(ruby, rb_self)?;
    rb_self.ivar_get("@masses")
}

fn total(rb_self: FlayObj) -> u64 {
    rb_self.flay.borrow().total()
}

/// Builds the Ruby views of the state after it changed. `@hashes` has
/// Flay's default (`Hash.new { |h, k| h[k] = [] }`).
fn sync(ruby: &Ruby, rb_self: FlayObj) -> Result<(), Error> {
    if rb_self.synced.get() {
        return Ok(());
    }
    let node_class: RClass = flay_rs_module(ruby)?.const_get("Node")?;
    let default = ruby.proc_from_fn(|ruby, args, _block| -> Result<Value, Error> {
        let hash = RHash::from_value(args[0]).expect("Hash default proc receives the hash");
        let list = ruby.ary_new();
        hash.aset(args[1], list)?;
        Ok(list.as_value())
    });
    let hashes: RHash = ruby.class_hash().funcall_with_block("new", (), default)?;
    let identical = ruby.hash_new();
    let masses = ruby.hash_new();
    {
        let flay = rb_self.flay.borrow();
        for (hash, nodes) in flay.hashes() {
            let list = ruby.ary_new_capa(nodes.len());
            for node in nodes {
                let info = flay.node(*node);
                let sexp_type = ruby.to_symbol(String::from_utf8_lossy(info.sexp_type));
                list.push(node_class.new_instance((sexp_type, info.file, info.line, info.mass, *hash, info.modified))?)?;
            }
            hashes.aset(*hash, list)?;
        }
        for (hash, same) in flay.identical() {
            identical.aset(*hash, *same)?;
        }
        for (hash, mass) in flay.masses() {
            masses.aset(*hash, *mass)?;
        }
    }
    rb_self.ivar_set("@hashes", hashes)?;
    rb_self.ivar_set("@identical", identical)?;
    rb_self.ivar_set("@masses", masses)?;
    rb_self.synced.set(true);
    Ok(())
}

/// `Flay#summary`: `{ file => score }` (`Hash.new 0`).
fn summary(ruby: &Ruby, rb_self: FlayObj) -> Result<RHash, Error> {
    let score = ruby.hash_new();
    score.funcall::<_, _, Value>("default=", (0,))?;
    for (file, value) in rb_self.flay.borrow().summary() {
        score.aset(file, value)?;
    }
    Ok(score)
}

/// `Flay#report(io = $stdout)`: analyzes, then writes Flay's report to `io`
/// with `puts`, then raises the exception Flay raises, if any.
fn report(ruby: &Ruby, rb_self: FlayObj, args: &[Value]) -> Result<(), Error> {
    let args = scan_args::<(), (Option<Value>,), (), (), (), ()>(args)?;
    let io = match args.optional.0 {
        Some(io) => io,
        None => ruby.eval("$stdout")?,
    };
    let options = ReportOptions {
        only: type_filter(option(ruby, rb_self, "only")?),
        summary: option(ruby, rb_self, "summary")?.to_bool(),
        number: option(ruby, rb_self, "number")?.to_bool(),
        diff: option(ruby, rb_self, "diff")?.to_bool(),
        liberal: option(ruby, rb_self, "liberal")?.to_bool(),
    };
    let mut sources = DiffSources { erb_paths: &rb_self.erb_paths.borrow(), comments: HashMap::new(), read_error: None };
    let mut lines = Vec::new();
    let result = rb_self.flay.borrow_mut().report(
        &options,
        |path, tree, sexp, elements| sources.sexp_to_rb(ruby, path, tree, sexp, elements),
        &mut lines,
    );
    rb_self.synced.set(false);
    // Flay prints each line as it goes, so the lines before an exception
    // are printed.
    for line in lines {
        io.funcall::<_, _, Value>("puts", (ruby_string(ruby, &line)?,))?;
    }
    if let Some(error) = sources.read_error {
        return Err(error);
    }
    result.map_err(|exception| ruby_exception(ruby, &exception))
}

/// What the `diff` report needs to write a node as Ruby: the comments of
/// each file's tree, read again from the file (for an ERB file, from the
/// Ruby its ERB compiles to).
struct DiffSources<'a> {
    erb_paths: &'a HashSet<String>,
    comments: HashMap<String, Comments>,
    /// The error reading a file raised; the report stops at it.
    read_error: Option<Error>,
}

impl DiffSources<'_> {
    /// `Flay#sexp_to_rb`, with Ruby2Ruby ported to Rust.
    fn sexp_to_rb(
        &mut self,
        ruby: &Ruby,
        path: &str,
        tree: &Tree,
        sexp: SexpId,
        elements: &[SexpValue],
    ) -> Result<RubyString, RubyException> {
        if !self.comments.contains_key(path) {
            let source = self.source(ruby, path)?;
            self.comments.insert(path.to_string(), Comments::new(&source, tree));
        }
        sexp_to_ruby(tree, &self.comments[path], sexp, elements)
    }

    /// The Ruby source of a processed file.
    fn source(&mut self, ruby: &Ruby, path: &str) -> Result<Vec<u8>, RubyException> {
        let file_class: RClass = ruby.class_object().const_get("File").map_err(|error| self.stop(error))?;
        let contents: magnus::RString = file_class.funcall("binread", (path,)).map_err(|error| self.stop(error))?;
        // SAFETY: the bytes are copied before any Ruby code runs.
        let bytes = unsafe { contents.as_slice() }.to_vec();
        if self.erb_paths.contains(path) {
            return erb::erb_to_ruby(&bytes);
        }
        Ok(bytes)
    }

    /// Keeps a Ruby error to raise once the report stops.
    fn stop(&mut self, error: Error) -> RubyException {
        self.read_error = Some(error);
        RubyException { class: "RuntimeError", message: String::new() }
    }
}

/// A flay-core exception as a Ruby error of the same class.
fn ruby_exception(ruby: &Ruby, exception: &RubyException) -> Error {
    // `Object.const_get` resolves nested names such as
    // `Encoding::CompatibilityError`.
    let class = match ruby.class_object().funcall::<_, _, magnus::ExceptionClass>("const_get", (exception.class,)) {
        Ok(class) => class,
        Err(error) => return error,
    };
    let mut message = exception.message.clone();
    if exception.class == "NoMethodError" {
        if let Some(ruby_message) = no_method_error_message_for_literal(ruby, &message) {
            message = ruby_message;
        } else if quotes_method_names_with_apostrophes(ruby) {
            message = message.replacen('`', "'", 1);
        }
    }
    if exception.class == "Encoding::CompatibilityError" {
        match binary_encoding_name(ruby) {
            Ok(name) => message = message.replace("ASCII-8BIT", &name),
            Err(error) => return error,
        }
    }
    Error::new(class, message)
}

/// For a NoMethodError message flay-core writes for nil, true or false
/// (`` undefined method `name' for nil ``), the message the running Ruby
/// gives: Ruby 3.2 writes `for nil:NilClass`, Ruby 3.4 quotes `'name'`.
fn no_method_error_message_for_literal(ruby: &Ruby, message: &str) -> Option<String> {
    let rest = message.strip_prefix("undefined method `")?;
    let (name, receiver) = rest.split_once("' for ")?;
    let receiver = match receiver {
        "nil" => ruby.qnil().as_value(),
        "true" => ruby.qtrue().as_value(),
        "false" => ruby.qfalse().as_value(),
        _ => return None,
    };
    let error = receiver.funcall::<_, _, Value>("public_send", (ruby.to_symbol(name),)).err()?;
    if !error.is_kind_of(ruby.exception_no_method_error()) {
        return None;
    }
    exception_message(error).ok()
}

/// Whether NoMethodError messages quote the method name as `'name'`, as
/// Ruby 3.4 and later do. flay-core writes them as Ruby 3.3 does:
/// `` `name' ``.
fn quotes_method_names_with_apostrophes(ruby: &Ruby) -> bool {
    match ruby.qnil().funcall::<_, _, Value>("flay_rs_undefined_method", ()) {
        Ok(_) => false,
        Err(error) => exception_message(error).is_ok_and(|message| message.contains("'flay_rs_undefined_method'")),
    }
}

/// How `Encoding::CompatibilityError` messages name ASCII-8BIT:
/// `ASCII-8BIT` before Ruby 3.4, `BINARY (ASCII-8BIT)` since (the name
/// `Encoding#inspect` shows). flay-core writes `ASCII-8BIT`.
fn binary_encoding_name(ruby: &Ruby) -> Result<String, Error> {
    let inspect: String = ruby.eval("Encoding::ASCII_8BIT.inspect")?;
    Ok(inspect.trim_start_matches("#<Encoding:").trim_end_matches('>').to_string())
}

/// A flay-core String as a Ruby String in its encoding.
fn ruby_string(ruby: &Ruby, string: &RubyString) -> Result<magnus::RString, Error> {
    let rstring = ruby.str_from_slice(&string.bytes);
    rstring.funcall::<_, _, Value>("force_encoding", (string.encoding,))?;
    Ok(rstring)
}

/// Defines a Struct class with the members and the aliases given.
fn define_struct(ruby: &Ruby, members: &[&str], aliases: &[(&str, &str)]) -> Result<RClass, Error> {
    let symbols: Vec<Symbol> = members.iter().map(|member| ruby.to_symbol(member)).collect();
    let class: RClass = ruby.class_struct().funcall("new", symbols.as_slice())?;
    for (alias, original) in aliases {
        class.define_alias(*alias, *original)?;
    }
    Ok(class)
}

#[magnus::init]
fn init(ruby: &Ruby) -> Result<(), Error> {
    let flay_rs = ruby.define_module("FlayRs")?;
    let native = flay_rs.define_module("Native")?;
    native.const_set("FLAY_COMPAT", flay_core::FLAY_COMPAT)?;

    // A node in `Flay#hashes`: what Flay's results read from a Sexp
    // (`first` is its type; `modified?` is true for nodes `fuzzy` made).
    let node = define_struct(
        ruby,
        &["sexp_type", "file", "line", "mass", "structural_hash", "modified"],
        &[("first", "sexp_type"), ("modified?", "modified")],
    )?;
    flay_rs.const_set("Node", node)?;

    let class = flay_rs.define_class("Flay", ruby.class_object())?;
    class.define_alloc_func::<NativeFlay>();
    class.const_set("DEFAULT_IGNORE", DEFAULT_IGNORE)?;
    class.const_set(
        "Item",
        define_struct(ruby, &["structural_hash", "name", "bonus", "mass", "locations"], &[("identical?", "bonus")])?,
    )?;
    class.const_set("Location", define_struct(ruby, &["file", "line", "fuzzy"], &[("fuzzy?", "fuzzy")])?)?;
    class.define_singleton_method("default_options", function!(default_options, 0))?;
    class.define_singleton_method("load_plugins", function!(load_plugins, 0))?;
    class.define_attr("mass_threshold", Attr::ReadWrite)?;
    class.define_attr("option", Attr::Read)?;
    class.define_method("initialize", method!(initialize, -1))?;
    class.define_method("process", method!(process, -1))?;
    class.define_method("analyze", method!(analyze, -1))?;
    class.define_method("prune", method!(prune, 0))?;
    class.define_method("update_masses", method!(update_masses, 0))?;
    class.define_method("hashes", method!(hashes, 0))?;
    class.define_method("identical", method!(identical, 0))?;
    class.define_method("masses", method!(masses, 0))?;
    class.define_method("total", method!(total, 0))?;
    class.define_method("summary", method!(summary, 0))?;
    class.define_method("report", method!(report, -1))?;
    Ok(())
}
