//! Flay 2.14.5's duplication analysis, computed in Rust from Prism's syntax
//! tree.
//!
//! Flay parses each file with `Prism::Translation::RubyParser`, hashes the
//! structure of every sexp in the resulting tree, and reports structures
//! that appear more than once. [`parse_source`] builds the same sexp tree
//! (module `translate`); [`Flay`] keeps Flay's state across files and runs
//! the same steps: `process_sexp`, `prune`, the identical check and
//! `update_masses`.
//!
//! Also ported: the `fuzzy` and `liberal` options, ERB files (module
//! `erb`, Flay's `flay_erb` plugin), the report items, summary and report
//! (module `report`).

mod attach_comments;
pub mod erb;
pub mod matcher;
pub mod process;
pub mod report;
pub mod ruby2ruby;
pub mod ruby_format;
pub mod ruby_sort;
pub mod sexp;
mod translate;

use indexmap::{IndexMap, IndexSet};

use sexp::{SexpId, Tree, Value};

/// The Flay version whose results this crate reproduces.
pub const FLAY_COMPAT: &str = "2.14.5";

/// `Flay.default_options[:mass]`.
pub const DEFAULT_MASS: u64 = 16;

/// A Ruby exception: its class name and message.
#[derive(Clone, Debug, PartialEq)]
pub struct RubyException {
    pub class: &'static str,
    pub message: String,
}

/// Why Flay skipped a file. Flay prints a warning and goes on to the next.
#[derive(Clone, Debug, PartialEq)]
pub enum Skip {
    /// The file could not be read (`File.binread` raised); the message of
    /// Ruby's `SystemCallError` (see [`read_error_message`]).
    Unreadable(String),
    /// Prism reported a parse error; the translator raises
    /// `RubyParser::SyntaxError, "file:line :: message"`.
    SyntaxError(String),
    /// The translator raised another exception.
    Raised(RubyException),
}

/// One file parsed and translated, ready for [`Flay::process_parsed`].
#[derive(Clone, Debug)]
pub struct ParsedFile {
    pub path: String,
    pub outcome: Result<(Tree, Value), Skip>,
}

/// The Prism syntax version that `Prism.parse` uses by default under the
/// given Ruby version (`RUBY_VERSION`): the running Ruby's own syntax, 3.3
/// for older Rubies, and the latest syntax for newer ones or `"latest"`.
///
/// Flay's results depend on this: under Ruby 3.3, `it` in a block is a
/// method call; under 3.4 it is a local variable.
pub fn syntax_version_for_ruby(ruby_version: &str) -> ruby_prism::Version {
    use ruby_prism::Version;
    let mut parts = ruby_version.split('.');
    match (parts.next(), parts.next()) {
        (Some("3"), Some("3")) => Version::CRuby3_3,
        (Some("3"), Some("4")) => Version::CRuby3_4,
        (Some("3"), Some("5")) | (Some("4"), Some("0")) => Version::CRuby4_0,
        (Some("4"), Some("1")) => Version::CRuby4_1,
        _ if ruby_version != "latest" && ruby_version < "3.3" => Version::CRuby3_3,
        _ => Version::Latest,
    }
}

/// Parses and translates Ruby source as `Flay#process_rb` does
/// (`NotRubyParser.new.process(File.binread(file), file)`).
pub fn parse_source(source: &[u8], path: &str, ruby_version: &str) -> ParsedFile {
    let options = ruby_prism::Options::default()
        .filepath(path)
        .partial_script(true)
        .version(syntax_version_for_ruby(ruby_version))
        .build();
    let parse_result = ruby_prism::parse_with_options(source, &options);

    let outcome = if let Some(error) = parse_result.errors().next() {
        Err(Skip::SyntaxError(format!(
            "{}:{} :: {}",
            path,
            error.location().start_line(),
            String::from_utf8_lossy(error.message())
        )))
    } else if let Some(exception) = attach_comments::attach_comments_exception(source, &parse_result) {
        Err(Skip::Raised(exception))
    } else {
        let encoding = attach_comments::source_encoding(source);
        translate::translate(&parse_result.node(), encoding).map_err(Skip::Raised)
    };
    ParsedFile { path: path.to_string(), outcome }
}

/// Reads, parses and translates a file.
pub fn parse_file(path: &str, ruby_version: &str) -> ParsedFile {
    match std::fs::read(path) {
        Ok(source) => parse_source(&source, path, ruby_version),
        Err(error) => ParsedFile { path: path.to_string(), outcome: Err(Skip::Unreadable(read_error_message(&error, path))) },
    }
}

/// The message of the `SystemCallError` that `File.binread(path)` (or
/// `File.read`) raises: the C library's text for the error, then where
/// Ruby saw it. A directory opens and fails on reading (`io_fread`); every
/// other error fails on opening (`rb_sysopen`).
pub fn read_error_message(error: &std::io::Error, path: &str) -> String {
    let text = error.to_string();
    let text = match text.rfind(" (os error ") {
        Some(suffix) => text[..suffix].to_string(),
        None => text,
    };
    let function = if error.kind() == std::io::ErrorKind::IsADirectory { "io_fread" } else { "rb_sysopen" };
    format!("{text} @ {function} - {path}")
}

/// A node in `Flay#hashes`: a sexp in one of the files Flay processed, or a
/// sexp the `fuzzy` option made from one. Equal `NodeRef`s are the same
/// Ruby object (`equal?`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct NodeRef {
    file: u32,
    /// The sexp, or for a fuzzy node the sexp it was copied from.
    pub sexp: SexpId,
    /// Index in `Flay::fuzzy_nodes` for a node `process_fuzzy` made.
    fuzzy: Option<u32>,
}

/// A sexp `process_fuzzy` made: a copy of `NodeRef::sexp` with some of its
/// code removed, marked `modified`. It keeps the original's file and line.
#[derive(Clone, Debug)]
struct FuzzyNode {
    elements: Vec<Value>,
    mass: u64,
    structural_hash: u32,
}

/// The parts of a sexp Flay's results show.
#[derive(Clone, Debug, PartialEq)]
pub struct NodeInfo<'a> {
    /// `sexp_type`, a Symbol's bytes.
    pub sexp_type: &'a [u8],
    /// `file`: the path given to `process`.
    pub file: &'a str,
    pub line: i32,
    pub mass: u64,
    /// `modified?`: true for the nodes the `fuzzy` option made.
    pub modified: bool,
}

/// `Flay::MAX_NODE_SIZE`: `process_fuzzy` skips sexps with more elements.
const MAX_NODE_SIZE: usize = 10;

/// `Flay::MAX_AVG_MASS`: `process_fuzzy` skips sexps whose mass per element
/// is higher.
const MAX_AVG_MASS: u64 = 12;

/// The options that change what [`Flay::process_parsed`] adds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProcessOptions {
    /// `mass_threshold`.
    pub mass_threshold: u64,
    /// `option[:fuzzy]`: how many code elements a fuzzy match may lack, or
    /// `None` when the option is off.
    pub fuzzy: Option<i64>,
}

/// The state of one `Flay` instance: `hashes`, `identical`, `masses` and
/// `total`, in Flay's insertion order.
#[derive(Clone, Debug, Default)]
pub struct Flay {
    /// Path and tree of each file that contributed a node.
    files: Vec<(String, Tree)>,
    fuzzy_nodes: Vec<FuzzyNode>,
    hashes: IndexMap<u32, Vec<NodeRef>>,
    identical: IndexMap<u32, bool>,
    masses: IndexMap<u32, u64>,
    total: u64,
}

impl Flay {
    pub fn new() -> Self {
        Self::default()
    }

    /// `Flay#process_sexp` for one parsed file: every sexp below the root
    /// that has a sexp child and a mass of at least `mass_threshold` goes
    /// into the bucket for its structural hash, followed by its fuzzy
    /// variants when `fuzzy` is set. A skipped file adds nothing.
    pub fn process_parsed(&mut self, parsed: ParsedFile, options: ProcessOptions) {
        let Ok((tree, Value::Sexp(root))) = parsed.outcome else {
            return;
        };
        let file = self.files.len() as u32;
        let mut nodes = Vec::new();
        tree.deep_each(root, |sexp| {
            if tree.each_sexp(sexp).next().is_none() || tree.mass(sexp) < options.mass_threshold {
                return false;
            }
            nodes.push(sexp);
            true
        });
        if nodes.is_empty() {
            return;
        }
        self.files.push((parsed.path, tree));
        for sexp in nodes {
            let node = NodeRef { file, sexp, fuzzy: None };
            let hash = self.files[file as usize].1.structural_hash(sexp);
            self.hashes.entry(hash).or_default().push(node);
            if let Some(difference) = options.fuzzy {
                self.process_fuzzy(node, difference, options.mass_threshold);
            }
        }
    }

    /// `Flay#process_fuzzy`: for a sexp with a code section (see
    /// [`code_index`]) and at most [`MAX_NODE_SIZE`] elements, adds each
    /// copy that lacks 1 to `difference` of its code elements (in
    /// `Array#combination` order), unless the copy has no sexp element, is
    /// lighter than `mass_threshold`, or its bucket already holds a node
    /// from the same file and line.
    fn process_fuzzy(&mut self, node: NodeRef, difference: i64, mass_threshold: u64) {
        let (path, tree) = &self.files[node.file as usize];
        let elements = &tree.get(node.sexp).elements;
        let Some(index) = code_index(tree.type_name(node.sexp)) else {
            return;
        };
        let size = elements.len();
        let average_mass = tree.mass(node.sexp) / size as u64;
        if size > MAX_NODE_SIZE || average_mass > MAX_AVG_MASS {
            return;
        }
        // `split_code`: `self[0..index]` and `self[index + 1..-1]`.
        let split = (index + 1).min(size);
        let (template, code) = elements.split_at(split);
        let line = tree.line(node.sexp);

        let code_size = code.len() as i64;
        let mut new_nodes = Vec::new();
        for count in (code_size - difference..code_size).rev() {
            let Ok(count) = usize::try_from(count) else { break };
            for subcode in combinations(code.len(), count) {
                let elements: Vec<Value> =
                    template.iter().cloned().chain(subcode.iter().map(|&i| code[i].clone())).collect();
                if !elements.iter().any(|element| element.as_sexp().is_some()) {
                    continue;
                }
                let mass = tree.elements_mass(&elements);
                if mass < mass_threshold {
                    continue;
                }
                let structural_hash = tree.elements_structural_hash(&elements);
                new_nodes.push(FuzzyNode { elements, mass, structural_hash });
            }
        }

        let path = path.clone();
        for fuzzy_node in new_nodes {
            let bucket = self.hashes.entry(fuzzy_node.structural_hash).or_default();
            let same_place = bucket.iter().any(|other| {
                let (other_path, other_tree) = &self.files[other.file as usize];
                *other_path == path && other_tree.line(other.sexp) == line
            });
            if same_place {
                continue;
            }
            bucket.push(NodeRef { fuzzy: Some(self.fuzzy_nodes.len() as u32), ..node });
            self.fuzzy_nodes.push(fuzzy_node);
        }
    }

    /// `Flay#analyze` without building the report items: `prune`, the
    /// identical check, then `update_masses`.
    pub fn analyze(&mut self, liberal: bool) {
        self.prune(liberal);
        self.check_identical();
        self.update_masses();
    }

    /// `Flay#prune`: drops buckets with one node and buckets of fuzzy nodes
    /// only, then prunes liberally or conservatively.
    pub fn prune(&mut self, liberal: bool) {
        self.hashes.retain(|_, nodes| nodes.len() != 1);
        // `nodes.all?(&:modified?)`, which is also true for an empty bucket.
        self.hashes.retain(|_, nodes| !nodes.iter().all(|node| node.fuzzy.is_some()));
        if liberal {
            self.prune_liberally();
        } else {
            self.prune_conservatively();
        }
    }

    /// `Flay#prune_conservatively`: drops every bucket whose structure
    /// appears inside the first node of a bucket.
    fn prune_conservatively(&mut self) {
        let mut hashes_to_prune = IndexSet::new();
        for nodes in self.hashes.values() {
            let first = nodes[0];
            let tree = self.tree(first);
            self.deep_each(first, |sexp| {
                hashes_to_prune.insert(tree.structural_hash(sexp));
            });
        }
        self.hashes.retain(|hash, _| !hashes_to_prune.contains(hash));
    }

    /// `Flay#prune_liberally`: after `update_masses`, removes from each
    /// bucket the nodes that are inside a node of another bucket whose mass
    /// is at least the inner bucket's, then drops buckets left with one
    /// node or none.
    fn prune_liberally(&mut self) {
        self.update_masses();

        let mut hashes_to_prune: IndexMap<u32, IndexSet<NodeRef>> = IndexMap::new();
        for nodes in self.hashes.values() {
            for &node in nodes {
                let top_score = self.masses.get(&self.structural_hash(node)).copied();
                let tree = self.tree(node);
                self.deep_each(node, |sexp| {
                    let sub_hash = tree.structural_hash(sexp);
                    let sub_score = self.masses.get(&sub_hash).copied();
                    if let (Some(sub_score), Some(top_score)) = (sub_score, top_score) {
                        if sub_score > top_score {
                            return;
                        }
                    }
                    hashes_to_prune.entry(sub_hash).or_default().insert(NodeRef { sexp, fuzzy: None, ..node });
                });
            }
        }

        for (hash, nodes) in self.hashes.iter_mut() {
            if let Some(pruned) = hashes_to_prune.get(hash) {
                nodes.retain(|node| !pruned.contains(node));
            }
        }
        self.hashes.retain(|_, nodes| nodes.len() > 1);
    }

    /// `Sexp#deep_each` on a node: every sexp below it, in pre-order.
    fn deep_each(&self, node: NodeRef, mut visit: impl FnMut(SexpId)) {
        let tree = self.tree(node);
        for child in self.elements(node).iter().filter_map(Value::as_sexp) {
            visit(child);
            tree.deep_each(child, |sexp| {
                visit(sexp);
                true
            });
        }
    }

    /// `identical[hash] = nodes[1..-1].all? { |n| n == nodes.first }`.
    pub fn check_identical(&mut self) {
        for (hash, nodes) in &self.hashes {
            let first = nodes[0];
            let same = nodes[1..].iter().all(|node| {
                sexp::elements_eq(self.tree(*node), self.elements(*node), self.tree(first), self.elements(first))
            });
            self.identical.insert(*hash, same);
        }
    }

    /// `Flay#update_masses`: each bucket's mass is the first node's mass
    /// times the number of nodes, times that number again when identical.
    pub fn update_masses(&mut self) {
        self.total = 0;
        self.masses.clear();
        for (hash, nodes) in &self.hashes {
            let size = nodes.len() as u64;
            let mut mass = self.node(nodes[0]).mass * size;
            if self.identical.get(hash).copied().unwrap_or(false) {
                mass *= size;
            }
            self.masses.insert(*hash, mass);
            self.total += mass;
        }
    }

    fn tree(&self, node: NodeRef) -> &Tree {
        &self.files[node.file as usize].1
    }

    /// The node's elements: its sexp's, or the fuzzy copy's.
    fn elements(&self, node: NodeRef) -> &[Value] {
        match node.fuzzy {
            Some(index) => &self.fuzzy_nodes[index as usize].elements,
            None => &self.tree(node).get(node.sexp).elements,
        }
    }

    fn structural_hash(&self, node: NodeRef) -> u32 {
        match node.fuzzy {
            Some(index) => self.fuzzy_nodes[index as usize].structural_hash,
            None => self.tree(node).structural_hash(node.sexp),
        }
    }

    pub fn node(&self, node: NodeRef) -> NodeInfo<'_> {
        let (path, tree) = &self.files[node.file as usize];
        let mass = match node.fuzzy {
            Some(index) => self.fuzzy_nodes[index as usize].mass,
            None => tree.mass(node.sexp),
        };
        NodeInfo {
            sexp_type: tree.type_name(node.sexp),
            file: path,
            line: tree.line(node.sexp),
            mass,
            modified: node.fuzzy.is_some(),
        }
    }

    /// The node's tree and elements, for [`ruby2ruby`].
    pub fn node_sexp(&self, node: NodeRef) -> (&Tree, &[Value]) {
        (self.tree(node), self.elements(node))
    }

    /// `hashes`: structural hash to nodes, in insertion order.
    pub fn hashes(&self) -> &IndexMap<u32, Vec<NodeRef>> {
        &self.hashes
    }

    pub fn identical(&self) -> &IndexMap<u32, bool> {
        &self.identical
    }

    pub fn masses(&self) -> &IndexMap<u32, u64> {
        &self.masses
    }

    pub fn total(&self) -> u64 {
        self.total
    }
}

/// `Sexp#code_index`: the index of the last element before the code of a
/// `block`, `class`, `module`, `defn`, `defs` or `iter`; `None` for other
/// types (`has_code?` is false).
fn code_index(sexp_type: &[u8]) -> Option<usize> {
    match sexp_type {
        b"block" => Some(0),
        b"module" => Some(1),
        b"class" | b"defn" | b"iter" => Some(2),
        b"defs" => Some(3),
        _ => None,
    }
}

/// `(0...size).to_a.combination(count)`: every choice of `count` indexes,
/// in Ruby's (lexicographic) order.
fn combinations(size: usize, count: usize) -> Vec<Vec<usize>> {
    if count > size {
        return Vec::new();
    }
    let mut result = Vec::new();
    let mut indexes: Vec<usize> = (0..count).collect();
    loop {
        result.push(indexes.clone());
        let Some(position) = (0..count).rev().find(|&i| indexes[i] != i + size - count) else {
            return result;
        };
        indexes[position] += 1;
        for i in position + 1..count {
            indexes[i] = indexes[i - 1] + 1;
        }
    }
}

/// The translated tree of a parsed file as text (see `parity/oracle.rb`),
/// or `None` when the file was skipped.
pub fn dump_tree(parsed: &ParsedFile) -> Option<String> {
    let (tree, root) = parsed.outcome.as_ref().ok()?;
    Some(sexp::dump(tree, root))
}
