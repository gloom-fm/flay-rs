//! The Rust side of the Ruby2Ruby parity check (`parity/ruby2ruby_run.sh`):
//! writes, for every sexp of every file's translated tree, the record
//! `parity/ruby2ruby_oracle.rb` writes for `Flay#sexp_to_rb`.
//!
//!   FLAY_RS_RUBY2RUBY_FILES=LIST FLAY_RS_RUBY2RUBY_OUT=OUT \
//!     [FLAY_RS_RUBY2RUBY_FULL=1] [FLAY_RS_RUBY_VERSION=3.3.14] \
//!     cargo test -p flay-core --release --test ruby2ruby_parity -- --ignored
//!
//! LIST holds one path per line. See `parity/ruby2ruby_oracle.rb` for the
//! record format.

use std::fmt::Write as _;

use flay_core::parse_source;
use flay_core::ruby2ruby::{sexp_to_ruby, Comments};
use flay_core::sexp::{SexpId, Tree, Value};

#[test]
#[ignore = "run by parity/ruby2ruby_run.sh"]
fn ruby2ruby_records() {
    let list = std::env::var("FLAY_RS_RUBY2RUBY_FILES").expect("FLAY_RS_RUBY2RUBY_FILES");
    let out = std::env::var("FLAY_RS_RUBY2RUBY_OUT").expect("FLAY_RS_RUBY2RUBY_OUT");
    let full = std::env::var("FLAY_RS_RUBY2RUBY_FULL").is_ok_and(|value| value == "1");
    let ruby_version = std::env::var("FLAY_RS_RUBY_VERSION").unwrap_or_else(|_| "latest".to_string());
    let text = std::fs::read_to_string(&list).expect("file list");
    let paths: Vec<&str> = text.lines().filter(|line| !line.is_empty()).collect();

    // Files in parallel; deep trees recurse deeply.
    let threads = std::thread::available_parallelism().map_or(4, |count| count.get());
    let chunk_size = paths.len().div_ceil(threads).max(1);
    let chunks: Vec<String> = std::thread::scope(|scope| {
        let handles: Vec<_> = paths
            .chunks(chunk_size)
            .map(|chunk| {
                let ruby_version = &ruby_version;
                std::thread::Builder::new()
                    .stack_size(256 << 20)
                    .spawn_scoped(scope, move || {
                        chunk.iter().map(|path| file_records(path, ruby_version, full)).collect::<String>()
                    })
                    .expect("thread")
            })
            .collect();
        handles.into_iter().map(|handle| handle.join().expect("records")).collect()
    });
    std::fs::write(out, chunks.concat()).expect("write records");
}

/// The records of one file: `# PATH`, then `skipped` or one line per sexp
/// in pre-order.
fn file_records(path: &str, ruby_version: &str, full: bool) -> String {
    let mut out = format!("# {path}\n");
    let source = std::fs::read(path).unwrap_or_default();
    let parsed = parse_source(&source, path, ruby_version);
    let Ok((tree, Value::Sexp(root))) = &parsed.outcome else {
        out.push_str("skipped\n");
        return out;
    };
    let comments = Comments::new(&source, tree);
    for (index, sexp) in preorder(tree, *root).into_iter().enumerate() {
        let elements = &tree.get(sexp).elements;
        let record = match sexp_to_ruby(tree, &comments, sexp, elements) {
            Ok(text) => {
                let encoding = if text.bytes.is_ascii() { "-" } else { text.encoding };
                let mut line = format!("ok {:08x} {} {}", crc32fast::hash(&text.bytes), text.bytes.len(), encoding);
                if full {
                    line.push(' ');
                    line.push_str(&escaped(&text.bytes));
                }
                line
            }
            Err(exception) => format!("raise {}: {}", exception.class, escaped(exception.message.as_bytes())),
        };
        writeln!(out, "{index} {} {record}", escaped(tree.type_name(sexp))).expect("write to String");
    }
    out
}

/// Every sexp from `root`, in pre-order.
fn preorder(tree: &Tree, root: SexpId) -> Vec<SexpId> {
    let mut order = Vec::new();
    let mut stack = vec![root];
    while let Some(sexp) = stack.pop() {
        order.push(sexp);
        stack.extend(tree.each_sexp(sexp).collect::<Vec<_>>().into_iter().rev());
    }
    order
}

/// Bytes 0x20..0x7E except `\` as they are, every other byte as `\xHH`.
fn escaped(bytes: &[u8]) -> String {
    let mut text = String::with_capacity(bytes.len());
    for byte in bytes {
        if (0x20..0x7f).contains(byte) && *byte != b'\\' {
            text.push(*byte as char);
        } else {
            write!(text, "\\x{byte:02X}").expect("write to String");
        }
    }
    text
}
