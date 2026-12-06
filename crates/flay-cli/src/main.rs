//! `flay-rs`: Flay 2.14.5 results as JSON.
//!
//!   flay-rs [--mass=N] [--ruby-version=V] [--files-from=LIST] PATHS...
//!   flay-rs --dump [--ruby-version=V] [--files-from=LIST] PATHS...
//!   flay-rs --erb-dump [--ruby-version=V] [--files-from=LIST] FILES...
//!
//! `--files-from` reads more paths from a file, one per line.
//!
//! `--ruby-version` is the `RUBY_VERSION` whose syntax Flay would parse with
//! (default: latest).
//!
//! The default mode processes all files as one `Flay` instance would, runs
//! `analyze`, and writes one JSON object in the format `parity/oracle.rb`
//! writes: the skipped files, `total`, and `hashes`, `masses` and
//! `identical` in Flay's order.
//!
//! `--dump` writes one JSON line per file with its translated sexp tree as
//! text, or the reason it was skipped.
//!
//! `--erb-dump` reads every file as an ERB template, as Flay's `flay_erb.rb`
//! plugin does, and writes one JSON line per file in the format
//! `parity/erb_oracle.rb` writes: the Ruby `Flay::Erubi` generates (`src`) or
//! the exception it raises (`src_error`), and the translated tree or the
//! reason the file was skipped. Directories are not expanded in this mode.
//!
//! Directories are expanded to the `.rb` files under them, sorted. Files are
//! parsed in parallel and processed in input order.

use std::path::Path;
use std::process::ExitCode;

use flay_core::erb::{erb_to_ruby, parse_erb_source};
use flay_core::{dump_tree, parse_file, Flay, ParsedFile, Skip, DEFAULT_MASS};
use rayon::prelude::*;
use serde_json::{json, Value};

struct Arguments {
    mass: u64,
    dump: bool,
    erb_dump: bool,
    ruby_version: String,
    paths: Vec<String>,
}

fn parse_arguments() -> Result<Arguments, String> {
    let mut arguments =
        Arguments { mass: DEFAULT_MASS, dump: false, erb_dump: false, ruby_version: "latest".to_string(), paths: Vec::new() };
    for argument in std::env::args().skip(1) {
        match argument.as_str() {
            "--dump" => arguments.dump = true,
            "--erb-dump" => arguments.erb_dump = true,
            other if other.starts_with("--ruby-version=") => {
                arguments.ruby_version = other["--ruby-version=".len()..].to_string();
            }
            other if other.starts_with("--files-from=") => {
                let list = &other["--files-from=".len()..];
                let text = std::fs::read_to_string(list).map_err(|error| format!("{list}: {error}"))?;
                arguments.paths.extend(text.lines().filter(|line| !line.is_empty()).map(str::to_string));
            }
            other if other.starts_with("--mass=") => {
                let value = &other["--mass=".len()..];
                arguments.mass = value.parse().map_err(|_| format!("bad mass: {value}"))?;
            }
            other if other.starts_with('-') => return Err(format!("unknown option: {other}")),
            path => arguments.paths.push(path.to_string()),
        }
    }
    Ok(arguments)
}

fn expand_paths(paths: &[String]) -> Vec<String> {
    let mut files = Vec::new();
    for path in paths {
        if Path::new(path).is_dir() {
            let mut found = Vec::new();
            collect_ruby_files(Path::new(path), &mut found);
            found.sort();
            files.extend(found);
        } else {
            files.push(path.clone());
        }
    }
    files
}

fn collect_ruby_files(dir: &Path, found: &mut Vec<String>) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_ruby_files(&path, found);
        } else if path.extension().is_some_and(|extension| extension == "rb") {
            found.push(path.to_string_lossy().into_owned());
        }
    }
}

fn skip_text(skip: &Skip) -> String {
    match skip {
        Skip::Unreadable(message) => format!("Errno: {message}"),
        Skip::SyntaxError(message) => format!("RubyParser::SyntaxError: {message}"),
        Skip::Raised(exception) => format!("{}: {}", exception.class, exception.message),
    }
}

/// One `--erb-dump` record: the converted Ruby, then the translated tree.
fn erb_dump_record(path: &str, ruby_version: &str) -> Value {
    let source = match std::fs::read(path) {
        Ok(source) => source,
        Err(error) => return json!({ "path": path, "skipped": skip_text(&Skip::Unreadable(error.to_string())) }),
    };
    let mut record = json!({ "path": path });
    match erb_to_ruby(&source) {
        Ok(ruby) => record["src"] = json!(String::from_utf8_lossy(&ruby)),
        Err(exception) => record["src_error"] = json!(format!("{}: {}", exception.class, exception.message)),
    }
    let parsed = parse_erb_source(&source, path, ruby_version);
    match (dump_tree(&parsed), &parsed.outcome) {
        (Some(tree), _) => record["tree"] = json!(tree),
        (None, Err(skip)) => record["skipped"] = json!(skip_text(skip)),
        (None, Ok(_)) => record["tree"] = json!("nil"),
    }
    record
}

fn analysis_json(flay: &Flay, skipped: Vec<Value>) -> Value {
    let hashes: Vec<Value> = flay
        .hashes()
        .iter()
        .map(|(hash, nodes)| {
            let nodes: Vec<Value> = nodes
                .iter()
                .map(|node| {
                    let info = flay.node(*node);
                    json!([String::from_utf8_lossy(info.sexp_type), info.file, info.line, info.mass])
                })
                .collect();
            json!([hash, nodes])
        })
        .collect();
    let masses: Vec<Value> = flay.masses().iter().map(|(hash, mass)| json!([hash, mass])).collect();
    let identical: Vec<Value> = flay.identical().iter().map(|(hash, same)| json!([hash, same])).collect();
    json!({
        "skipped": skipped,
        "total": flay.total(),
        "hashes": hashes,
        "masses": masses,
        "identical": identical,
    })
}

fn main() -> ExitCode {
    let arguments = match parse_arguments() {
        Ok(arguments) => arguments,
        Err(message) => {
            eprintln!("flay-rs: {message}");
            return ExitCode::from(2);
        }
    };
    let files = expand_paths(&arguments.paths);

    // Deeply nested code recurses deeply in the translator.
    let pool = rayon::ThreadPoolBuilder::new().stack_size(256 << 20).build().expect("thread pool");

    if arguments.erb_dump {
        let records: Vec<Value> = pool.install(|| {
            arguments.paths.par_iter().map(|path| erb_dump_record(path, &arguments.ruby_version)).collect()
        });
        for record in records {
            println!("{record}");
        }
        return ExitCode::SUCCESS;
    }
    let parsed: Vec<ParsedFile> =
        pool.install(|| files.par_iter().map(|path| parse_file(path, &arguments.ruby_version)).collect());

    if arguments.dump {
        for file in &parsed {
            let record = match dump_tree(file) {
                Some(tree) => json!({ "path": file.path, "tree": tree }),
                None => match &file.outcome {
                    Err(skip) => json!({ "path": file.path, "skipped": skip_text(skip) }),
                    Ok(_) => json!({ "path": file.path, "tree": "nil" }),
                },
            };
            println!("{record}");
        }
        return ExitCode::SUCCESS;
    }

    let skipped: Vec<Value> = parsed
        .iter()
        .filter_map(|file| file.outcome.as_ref().err().map(|skip| json!([file.path, skip_text(skip)])))
        .collect();
    let mut flay = Flay::new();
    for file in parsed {
        flay.process_parsed(file, flay_core::ProcessOptions { mass_threshold: arguments.mass, fuzzy: None });
    }
    flay.analyze(false);
    println!("{}", analysis_json(&flay, skipped));
    ExitCode::SUCCESS
}
