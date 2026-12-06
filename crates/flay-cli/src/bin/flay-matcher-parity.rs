//! `flay-matcher-parity`: recomputes the records `parity/matcher_oracle.rb`
//! writes from their inputs with flay-core's `matcher` module, and writes
//! them in the same format (see the oracle for the records).
//!
//!   flay-matcher-parity [--ruby-version=V] ORACLE.jsonl > OURS.jsonl

use std::process::ExitCode;

use flay_core::matcher::{filter_sexp, to_s, Filter};
use flay_core::sexp::{dump, RubyString, SexpId, Tree, Value};
use flay_core::{parse_file, RubyException};
use serde_json::{json, Map, Value as Json};

fn main() -> ExitCode {
    let mut ruby_version = "latest".to_string();
    let mut oracle = None;
    for argument in std::env::args().skip(1) {
        match argument.strip_prefix("--ruby-version=") {
            Some(version) => ruby_version = version.to_string(),
            None => oracle = Some(argument),
        }
    }
    let Some(oracle) = oracle else {
        eprintln!("usage: flay-matcher-parity [--ruby-version=V] ORACLE.jsonl");
        return ExitCode::FAILURE;
    };
    let text = match std::fs::read_to_string(&oracle) {
        Ok(text) => text,
        Err(error) => {
            eprintln!("{oracle}: {error}");
            return ExitCode::FAILURE;
        }
    };

    let mut subjects = Vec::new();
    let mut file: Option<(String, Tree, SexpId)> = None;
    for line in text.lines() {
        let record: Map<String, Json> = serde_json::from_str(line).expect("the oracle writes JSON objects");
        let output = match record["section"].as_str().unwrap() {
            "subjects" => {
                subjects = record["subjects"].as_array().unwrap().iter().map(|subject| ruby_string(subject.as_str().unwrap())).collect();
                Json::Object(record)
            }
            "parse" => parse_record(&record),
            "regexp" => regexp_record(&record, &subjects),
            "unsupported" => {
                let input = &record["filter"];
                let class = build_filter(input).err().map_or("", |error| error.class);
                json!({"section": "unsupported", "filter": input, "error_class": class})
            }
            section @ ("to_s" | "filter") => {
                let path = record["path"].as_str().unwrap();
                if file.as_ref().is_none_or(|(loaded, _, _)| loaded != path) {
                    let parsed = parse_file(path, &ruby_version);
                    file = match parsed.outcome {
                        Ok((tree, Value::Sexp(root))) => Some((path.to_string(), tree, root)),
                        _ => None,
                    };
                }
                match &file {
                    None => json!({"section": section, "path": path, "skipped": true}),
                    Some((_, tree, root)) if section == "to_s" => to_s_record(path, tree, *root),
                    Some((_, tree, root)) => filter_record(&record, tree, *root),
                }
            }
            other => panic!("unknown section {other}"),
        };
        println!("{output}");
    }
    ExitCode::SUCCESS
}

/// A String from the oracle's `ENCODING:HEX`.
fn ruby_string(text: &str) -> RubyString {
    let (encoding, hex) = text.split_once(':').unwrap();
    let encoding: &'static str = Box::leak(encoding.to_string().into_boxed_str());
    RubyString::new(unhex(hex), encoding)
}

fn unhex(hex: &str) -> Vec<u8> {
    (0..hex.len()).step_by(2).map(|index| u8::from_str_radix(&hex[index..index + 2], 16).unwrap()).collect()
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn error_text(error: &RubyException) -> String {
    format!("{}: {}", error.class, error.message)
}

fn parse_record(record: &Map<String, Json>) -> Json {
    let source = record["source"].as_str().unwrap();
    match Filter::parse(source) {
        Ok(filter) => json!({"section": "parse", "source": source, "result": filter.serialize()}),
        Err(error) => json!({"section": "parse", "source": source, "error": error_text(&error)}),
    }
}

/// The filter a record names: `{"source"}` for `Sexp::Matcher.parse`,
/// `{"serialized"}` for one built in Ruby.
fn build_filter(input: &Json) -> Result<Filter, RubyException> {
    match (input.get("source"), input.get("serialized")) {
        (Some(source), _) => Filter::parse(source.as_str().unwrap()),
        (_, Some(serialized)) => Filter::from_serialized(serialized.as_str().unwrap()),
        _ => panic!("a filter needs a source or a serialized form"),
    }
}

/// `satisfy?` for each value: `1`, `0` or `E`, and the distinct errors.
fn satisfy_results(filter: &Filter, tree: &Tree, values: impl IntoIterator<Item = Value>) -> (String, Vec<String>) {
    let mut errors = Vec::new();
    let results = values
        .into_iter()
        .map(|value| match filter.satisfy(tree, &value) {
            Ok(true) => '1',
            Ok(false) => '0',
            Err(error) => {
                let text = error_text(&error);
                if !errors.contains(&text) {
                    errors.push(text);
                }
                'E'
            }
        })
        .collect();
    (results, errors)
}

fn regexp_record(record: &Map<String, Json>, subjects: &[RubyString]) -> Json {
    let input = &record["filter"];
    match build_filter(input) {
        Ok(filter) => {
            let values = subjects.iter().map(|subject| Value::string(subject.clone()));
            let (results, errors) = satisfy_results(&filter, &Tree::default(), values);
            json!({"section": "regexp", "filter": input, "results": results, "errors": errors})
        }
        Err(error) => json!({"section": "regexp", "filter": input, "error": error_text(&error)}),
    }
}

/// The root and every sexp below it, in pre-order.
fn sexps(tree: &Tree, root: SexpId) -> Vec<SexpId> {
    let mut sexps = vec![root];
    tree.deep_each(root, |sexp| {
        sexps.push(sexp);
        true
    });
    sexps
}

fn to_s_record(path: &str, tree: &Tree, root: SexpId) -> Json {
    let mut values = Vec::new();
    for sexp in sexps(tree, root) {
        for element in &tree.get(sexp).elements {
            if matches!(element, Value::Sexp(_)) {
                continue;
            }
            values.push(match to_s(tree, element) {
                Ok(text) if text.bytes.is_ascii() => format!("ascii:{}", hex(&text.bytes)),
                Ok(text) => format!("{}:{}", text.encoding, hex(&text.bytes)),
                Err(error) => format!("error:{}", error_text(&error)),
            });
        }
    }
    json!({"section": "to_s", "path": path, "values": values})
}

fn filter_record(record: &Map<String, Json>, tree: &Tree, root: SexpId) -> Json {
    let inputs = record["filters"].as_array().unwrap();
    let mut output = json!({"section": "filter", "path": record["path"], "filters": inputs});
    let filters: Result<Vec<Filter>, RubyException> = inputs.iter().map(build_filter).collect();
    let filters = match filters {
        Ok(filters) => filters,
        Err(error) => {
            output["build_error"] = json!(error_text(&error));
            return output;
        }
    };
    if let [filter] = filters.as_slice() {
        let (results, errors) = satisfy_results(filter, tree, sexps(tree, root).into_iter().map(Value::Sexp));
        output["satisfy"] = json!(results);
        output["errors"] = json!(errors);
    }
    let mut copy = tree.clone();
    match filter_sexp(&mut copy, root, &filters) {
        Ok(()) => {
            let filtered = dump(&copy, &Value::Sexp(root));
            let original = dump(tree, &Value::Sexp(root));
            output["tree"] = json!(if filtered == original { "=".to_string() } else { filtered });
        }
        Err(error) => output["error"] = json!(error_text(&error)),
    }
    output
}
