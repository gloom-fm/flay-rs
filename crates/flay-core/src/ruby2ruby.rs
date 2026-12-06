//! Ruby2Ruby 2.6.2 (`ruby2ruby.rb`, on sexp_processor 4.17.6's
//! `SexpProcessor`): the Ruby source that Flay 2.14.5's `--diff` report
//! prints for each node.
//!
//! ```ruby
//! def sexp_to_rb sexp
//!   @r2r ||= Ruby2Ruby.new
//!   @r2r.process sexp.deep_clone
//! end
//! ```
//!
//! Flay reuses one `Ruby2Ruby` for the whole report, but nothing it keeps
//! between `process` calls changes the output: `context` is restored by
//! `in_context`'s `ensure` even when processing raises, `@calls` is only
//! pushed and popped, and `@unsupported_checked` only skips a check that
//! never raises for Ruby2Ruby. So every call here starts from a fresh state.
//!
//! [`sexp_to_ruby`] returns what `process` returns, or the exception it
//! raises (class and message), for any sexp of a translated tree or a copy
//! of one with some elements removed (Flay's fuzzy nodes).
//!
//! Ruby's default external encoding is taken to be UTF-8 (it decides how
//! `Symbol#inspect`, `String#inspect` and `Regexp#inspect` show non-ASCII
//! characters). Non-ASCII characters in encodings other than UTF-8 are
//! treated as single bytes, and `[[:print:]]` for non-ASCII Unicode
//! characters is approximated (see [`unicode_is_print`]).

use std::borrow::Cow;
use std::collections::HashMap;

use crate::ruby_format::float_to_s;
use crate::sexp::{Encoding, Integer, RubyString, SexpId, Tree, Value, ASCII_8BIT, UTF_8};
use crate::RubyException;

type Result<T> = std::result::Result<T, RubyException>;

/// `"#{a}#{b}..."`: the pieces concatenated as Ruby concatenates strings
/// (see [`Code::push_code`]); nil pieces add nothing.
macro_rules! interpolate {
    ($($piece:expr),* $(,)?) => {{
        let mut code = Code::default();
        $( Piece::append_to(&$piece, &mut code)?; )*
        code
    }};
}

/// `Ruby2Ruby::LINE_LENGTH`: the cutoff for one-liners.
const LINE_LENGTH: usize = 78;

/// `Ruby2Ruby::BINARY`: binary operation messages.
const BINARY: &[&str] = &["<=>", "==", "<", ">", "<=", ">=", "-", "+", "*", "/", "%", "<<", ">>", "**", "!=", "^", "|", "&"];

/// `Ruby2Ruby::ASSIGN_NODES`: nodes that probably need () around them.
const ASSIGN_NODES: &[&str] = &[
    "dasgn", "flip2", "flip3", "lasgn", "masgn", "match3", "attrasgn", "op_asgn1", "op_asgn2", "op_asgn_and",
    "op_asgn_or", "return", "if", "rescue",
];

/// `Ruby2Ruby::HASH_VAL_NO_PAREN`: hash values printed without parens.
const HASH_VAL_NO_PAREN: &[&str] = &["call", "false", "lit", "lvar", "nil", "str", "true"];

/// `Ruby2Ruby::MUST_BE_CURLY`.
const MUST_BE_CURLY: &[&str] = &["BEGIN", "END"];

/// `SexpProcessor#unsupported` as Ruby2Ruby leaves it.
const UNSUPPORTED: &[&str] = &["alloca", "cfunc", "cref", "ifunc", "last", "memo", "newline", "opt_n", "method"];

/// The indentation `Ruby2Ruby#indent` adds (`@indent`).
const INDENT: &str = "  ";

/// `Flay#sexp_to_rb`: `Ruby2Ruby.new.process(sexp.deep_clone)` for the
/// sexp whose elements are `elements`.
///
/// `node` is the tree sexp those elements were copied from: the sexp
/// itself, or the original of a fuzzy node (`tmpl + subcode` keeps the
/// original's `comments`). Every element below the top level is a sexp of
/// `tree`. `comments` holds the `comments` of `tree`'s sexps.
///
/// The result's encoding is the encoding Ruby gives it when it has a
/// non-ASCII byte, and UTF-8 otherwise (Ruby's encoding for an ASCII-only
/// result varies, and does not show in Flay's report).
pub fn sexp_to_ruby(tree: &Tree, comments: &Comments, node: SexpId, elements: &[Value]) -> Result<RubyString> {
    let mut ruby2ruby = Ruby2Ruby { tree, comments, context: Vec::new() };
    let exp = Sexp {
        elements: elements.iter().map(|value| ruby2ruby.element(value)).collect(),
        comments: comments.of(node),
    };
    // SexpProcessor#process: a sexp processed with an empty context is
    // rewritten first.
    let exp = ruby2ruby.rewrite(exp)?;
    let code = ruby2ruby.process_sexp(&exp)?;
    Ok(RubyString::new(code.bytes, code.encoding.unwrap_or(UTF_8)))
}

/// The `comments` the translator attaches (`attach_comments`) to the
/// `class`, `module`, `defn` and `defs` sexps of one file's tree.
#[derive(Clone, Debug, Default)]
pub struct Comments {
    by_sexp: HashMap<SexpId, RubyString>,
}

impl Comments {
    /// The comments of `tree`, the translated tree of `source`.
    pub fn new(source: &[u8], tree: &Tree) -> Comments {
        let definition_starts = tree.definition_starts();
        let node_starts: Vec<u32> = definition_starts.iter().map(|(_, start)| *start).collect();
        let texts = crate::attach_comments::leading_comments(source, &node_starts);
        let by_sexp = definition_starts
            .iter()
            .zip(texts)
            .filter_map(|((sexp, _), text)| text.map(|text| (*sexp, text)))
            .collect();
        Comments { by_sexp }
    }

    fn of(&self, sexp: SexpId) -> Option<&RubyString> {
        self.by_sexp.get(&sexp)
    }
}

// -------------------------------------------------------------------------
// The sexp being processed

/// A copy of a sexp that Ruby2Ruby rewrites and processes (`deep_clone`):
/// its elements and `Sexp#comments`.
#[derive(Clone, Debug)]
struct Sexp<'t> {
    elements: Vec<Element<'t>>,
    comments: Option<&'t RubyString>,
}

/// One element of a [`Sexp`].
#[derive(Clone, Debug)]
enum Element<'t> {
    Sexp(Sexp<'t>),
    Symbol(Symbol<'t>),
    Nil,
    /// A String Ruby2Ruby builds (`process_defs`'s method name).
    Text(Code),
    /// Any other value of the tree: `true`, `false`, a String, a number, a
    /// Range, a Regexp or a plain Array.
    Value(&'t Value),
}

/// A Symbol: its bytes and encoding.
#[derive(Clone, Debug, PartialEq)]
struct Symbol<'t> {
    bytes: Cow<'t, [u8]>,
    encoding: Encoding,
}

impl<'t> Symbol<'t> {
    /// A Symbol written in Ruby2Ruby's source (all ASCII).
    fn named(name: &'static str) -> Self {
        Symbol { bytes: Cow::Borrowed(name.as_bytes()), encoding: UTF_8 }
    }

    fn is(&self, name: &str) -> bool {
        self.bytes.as_ref() == name.as_bytes()
    }

    fn is_any(&self, names: &[&str]) -> bool {
        names.iter().any(|name| self.is(name))
    }

    /// `Symbol#to_s`.
    fn to_code(&self) -> Code {
        Code::new(self.bytes.to_vec(), self.encoding)
    }
}

impl<'t> Sexp<'t> {
    fn new(elements: Vec<Element<'t>>) -> Self {
        Sexp { elements, comments: None }
    }

    /// The element at `index`, `None` for nil or past the end (what Ruby's
    /// destructuring `_, a, b = exp` gives).
    fn nth(&self, index: usize) -> Option<&Element<'t>> {
        match self.elements.get(index) {
            None | Some(Element::Nil) => None,
            Some(element) => Some(element),
        }
    }

    /// The elements from `index` on (`_, *rest = exp`).
    fn rest(&self, index: usize) -> &[Element<'t>] {
        self.elements.get(index..).unwrap_or(&[])
    }

    fn last(&self) -> Option<&Element<'t>> {
        self.elements.last().filter(|element| !matches!(element, Element::Nil))
    }

    /// `sexp_type`, when it is a Symbol.
    fn type_symbol(&self) -> Option<&Symbol<'t>> {
        match self.elements.first() {
            Some(Element::Symbol(symbol)) => Some(symbol),
            _ => None,
        }
    }

    /// `sexp_type == :name`.
    fn is_type(&self, name: &str) -> bool {
        self.type_symbol().is_some_and(|symbol| symbol.is(name))
    }

    /// `self == s(:name)`.
    fn is_only(&self, name: &str) -> bool {
        self.elements.len() == 1 && self.is_type(name)
    }

    /// `find_nodes(name)`: the indexes of the sexp children of type `name`.
    fn find_nodes(&self, name: &str) -> Vec<usize> {
        (0..self.elements.len())
            .filter(|index| matches!(&self.elements[*index], Element::Sexp(sexp) if sexp.is_type(name)))
            .collect()
    }
}

/// `element == s(:name)`.
fn is_only(element: Option<&Element<'_>>, name: &str) -> bool {
    matches!(element, Some(Element::Sexp(sexp)) if sexp.is_only(name))
}

/// Ruby truthiness: anything but nil and false.
fn truthy(element: Option<&Element<'_>>) -> bool {
    !matches!(element, None | Some(Element::Nil) | Some(Element::Value(Value::False)))
}

// -------------------------------------------------------------------------
// The processor

/// `Ruby2Ruby` (a `SexpProcessor`) while it processes one sexp.
struct Ruby2Ruby<'t> {
    tree: &'t Tree,
    comments: &'t Comments,
    /// `context`: the types of the sexps being rewritten or processed,
    /// innermost last (`None` for a type that is not a Symbol).
    context: Vec<Option<Symbol<'t>>>,
}

impl<'t> Ruby2Ruby<'t> {
    /// A copy of a tree value (`deep_clone`).
    fn element(&self, value: &'t Value) -> Element<'t> {
        match value {
            Value::Nil => Element::Nil,
            Value::Symbol(id) => {
                let (bytes, encoding) = self.tree.symbol(*id);
                Element::Symbol(Symbol { bytes: Cow::Borrowed(bytes), encoding })
            }
            Value::Sexp(id) => Element::Sexp(Sexp {
                elements: self.tree.get(*id).elements.iter().map(|value| self.element(value)).collect(),
                comments: self.comments.of(*id),
            }),
            other => Element::Value(other),
        }
    }

    /// `context[index]`: 0 is the innermost.
    fn context_at(&self, index: usize) -> Option<&Symbol<'t>> {
        let position = self.context.len().checked_sub(index + 1)?;
        self.context[position].as_ref()
    }

    /// `context[index] == :name`.
    fn context_is(&self, index: usize, name: &str) -> bool {
        self.context_at(index).is_some_and(|symbol| symbol.is(name))
    }

    /// `case context[index] when /_pat$/`.
    fn context_is_pattern(&self, index: usize) -> bool {
        self.context_at(index).is_some_and(|symbol| matches_end_of_line(&symbol.bytes, b"_pat"))
    }

    // ---------------------------------------------------------------------
    // Rewriting

    /// `SexpProcessor#rewrite`: rewrites every sub-sexp first, then applies
    /// the `rewrite_*` method for the sexp's type until the type stops
    /// changing.
    fn rewrite(&mut self, exp: Sexp<'t>) -> Result<Sexp<'t>> {
        let mut sexp_type = exp.type_symbol().cloned();
        let comments = exp.comments;

        self.context.push(sexp_type.clone());
        let mut elements = Vec::with_capacity(exp.elements.len());
        let mut failure = None;
        for sub in exp.elements {
            match sub {
                Element::Sexp(sexp) => match self.rewrite(sexp) {
                    Ok(sexp) => elements.push(Element::Sexp(sexp)),
                    Err(error) => {
                        failure = Some(error);
                        break;
                    }
                },
                // `rewrite` of a plain Array calls `sexp_type` on it.
                Element::Value(Value::Array(_)) => {
                    failure = Some(no_method_error("sexp_type", "an instance of Array"));
                    break;
                }
                other => elements.push(other),
            }
        }
        self.context.pop();
        if let Some(error) = failure {
            return Err(error);
        }

        let mut exp = Sexp { elements, comments };
        loop {
            exp = match sexp_type.as_ref().map(|symbol| symbol.bytes.as_ref()) {
                Some(b"attrasgn") => self.rewrite_attrasgn(exp)?,
                Some(b"call") => rewrite_call(exp),
                Some(b"ensure") => self.rewrite_ensure(exp),
                Some(b"if") => rewrite_if(exp)?,
                Some(b"resbody") => self.rewrite_resbody(exp)?,
                Some(b"rescue") => self.rewrite_rescue(exp)?,
                Some(b"svalue") => self.rewrite_svalue(exp)?,
                Some(b"until") => rewrite_until(exp)?,
                Some(b"while") => rewrite_while(exp)?,
                _ => exp,
            };
            let old_type = std::mem::replace(&mut sexp_type, exp.type_symbol().cloned());
            if old_type == sexp_type {
                break;
            }
        }
        exp.comments = comments;
        Ok(exp)
    }

    /// `Ruby2Ruby#rewrite_attrasgn`: an attribute assignment that is a
    /// target of a multiple assignment becomes a call.
    fn rewrite_attrasgn(&self, exp: Sexp<'t>) -> Result<Sexp<'t>> {
        let in_masgn_array = self.context.len() >= 2 && self.context_is(0, "array") && self.context_is(1, "masgn");
        if !in_masgn_array {
            return Ok(exp);
        }
        // s(:call, recv, msg.to_s.chomp("=").to_sym, *args)
        let message = to_s_element(self.tree, exp.nth(2))?;
        let name = chomp_suffix(&message.bytes, b"=");
        let symbol = Symbol { bytes: Cow::Owned(name.to_vec()), encoding: message.encoding.unwrap_or(UTF_8) };
        let mut elements = vec![Element::Symbol(Symbol::named("call")), exp.elements.get(1).cloned().unwrap_or(Element::Nil)];
        elements.push(Element::Symbol(symbol));
        elements.extend(exp.rest(3).iter().cloned());
        Ok(Sexp::new(elements))
    }

    /// `Ruby2Ruby#rewrite_ensure`: an `ensure` outside a `begin` gets one.
    fn rewrite_ensure(&self, exp: Sexp<'t>) -> Sexp<'t> {
        if self.context_is(0, "begin") {
            exp
        } else {
            Sexp::new(vec![Element::Symbol(Symbol::named("begin")), Element::Sexp(exp)])
        }
    }

    /// `Ruby2Ruby#rewrite_resbody`: checks the exception list.
    fn rewrite_resbody(&self, exp: Sexp<'t>) -> Result<Sexp<'t>> {
        let args = exp.nth(1);
        if !(exp.elements.len() > 2 && truthy(args)) {
            return Err(runtime_error(format!("no exception list in {}", inspect_sexp(self.tree, &exp))));
        }
        if !type_is(args, "array")? {
            return Err(runtime_error(inspect_element(self.tree, args).lossy()));
        }
        Ok(exp)
    }

    /// `Ruby2Ruby#rewrite_rescue`: a complex `rescue` outside an `ensure`
    /// is wrapped in a `begin`.
    fn rewrite_rescue(&self, exp: Sexp<'t>) -> Result<Sexp<'t>> {
        let mut complex = exp.elements.len() > 3;
        if !complex {
            // exp.resbody.block
            let resbody = self.find_node(&exp, "resbody")?;
            complex = match resbody {
                Some(resbody) => self.find_node(resbody, "block")?.is_some(),
                None => return Err(no_method_error("block", "nil")),
            };
        }
        if !complex {
            // exp.resbody.size > 3
            if let Some(resbody) = self.find_node(&exp, "resbody")? {
                complex = resbody.elements.len() > 3;
            }
        }
        let resbodies: Vec<&Sexp<'t>> = exp.find_nodes("resbody").into_iter().map(|index| as_sexp(&exp.elements[index])).collect();
        if !complex {
            complex = resbodies.iter().any(|resbody| !is_only(resbody.nth(1), "array"));
        }
        if !complex {
            complex = resbodies.iter().any(|resbody| resbody.last().is_none());
        }
        if !complex {
            // body and body.node_type == :block: `node_type` is not a Sexp
            // method, so `method_missing` finds no child of that type.
            for resbody in &resbodies {
                let body = resbody.nth(2);
                if truthy(body) && !matches!(body, Some(Element::Sexp(_))) {
                    return Err(no_method_error("node_type", receiver_text(body)));
                }
            }
        }
        let handled = self.context_is(0, "ensure");
        if complex && !handled {
            Ok(Sexp::new(vec![Element::Symbol(Symbol::named("begin")), Element::Sexp(exp)]))
        } else {
            Ok(exp)
        }
    }

    /// `Ruby2Ruby#rewrite_svalue`.
    fn rewrite_svalue(&self, exp: Sexp<'t>) -> Result<Sexp<'t>> {
        let last = exp.last();
        if type_is(last, "array")? {
            // s(:svalue, *exp[1].sexp_body)
            let body = match exp.nth(1) {
                Some(Element::Sexp(array)) => array.rest(1).to_vec(),
                other => return Err(no_method_error("sexp_body", receiver_text(other))),
            };
            let mut elements = vec![Element::Symbol(Symbol::named("svalue"))];
            elements.extend(body);
            Ok(Sexp::new(elements))
        } else if type_is(last, "splat")? {
            Ok(exp)
        } else {
            Err(runtime_error(format!("huh: {}", inspect_sexp(self.tree, &exp))))
        }
    }

    /// `Sexp#find_node(name)` (what `sexp.name` calls through
    /// `method_missing`): the one child of type `name`, if any.
    fn find_node<'a>(&self, sexp: &'a Sexp<'t>, name: &str) -> Result<Option<&'a Sexp<'t>>> {
        match sexp.find_nodes(name).as_slice() {
            [] => Ok(None),
            [index] => Ok(Some(as_sexp(&sexp.elements[*index]))),
            _ => Err(RubyException {
                class: "NoMethodError",
                message: format!("multiple nodes for {name} were found in {}", inspect_sexp(self.tree, sexp)),
            }),
        }
    }

    // ---------------------------------------------------------------------
    // Processing

    /// `SexpProcessor#process` (after rewriting): nil for nil, otherwise
    /// the `process_*` method for the sexp's type.
    fn process(&mut self, exp: Option<&Element<'t>>) -> Result<Option<Code>> {
        match exp {
            None | Some(Element::Nil) => Ok(None),
            Some(Element::Sexp(sexp)) => self.process_sexp(sexp).map(Some),
            Some(other) => Err(RubyException {
                class: "SexpTypeError",
                message: format!(
                    "exp must be a Sexp, was {}:{}",
                    class_name(Some(other)),
                    inspect_element(self.tree, Some(other))
                ),
            }),
        }
    }

    /// `process` for a sexp: calls the `process_*` method for its type in
    /// the context of that type.
    fn process_sexp(&mut self, exp: &Sexp<'t>) -> Result<Code> {
        let Some(sexp_type) = exp.type_symbol().cloned() else {
            let first = exp.elements.first().filter(|element| !matches!(element, Element::Nil));
            return Err(runtime_error(format!("type should be a Symbol, not: {}", inspect_element(self.tree, first))));
        };
        self.context.push(Some(sexp_type.clone()));
        let result = self.dispatch(&sexp_type, exp);
        self.context.pop();
        result
    }

    /// The `process_*` method for `sexp_type` (strict: an unknown type
    /// raises).
    fn dispatch(&mut self, sexp_type: &Symbol<'t>, exp: &Sexp<'t>) -> Result<Code> {
        let name = sexp_type.bytes.as_ref();
        if UNSUPPORTED.iter().any(|unsupported| unsupported.as_bytes() == name) {
            return Err(RubyException {
                class: "UnsupportedNodeError",
                message: format!("'{}' is not a supported node type", String::from_utf8_lossy(name)),
            });
        }
        match name {
            b"alias" => self.process_alias(exp),
            b"and" => self.process_and(exp),
            b"arglist" => self.process_arglist(exp),
            b"args" => self.process_args(exp),
            b"array" => self.process_array(exp),
            b"attrasgn" => self.process_attrasgn(exp),
            b"back_ref" => self.process_back_ref(exp),
            b"begin" => self.process_begin(exp),
            b"block" => self.process_block(exp),
            b"block_pass" => self.process_block_pass(exp),
            b"break" => self.process_break(exp),
            b"call" => self.process_call(exp, false),
            b"safe_call" => self.process_call(exp, true),
            b"case" => self.process_case(exp),
            b"cdecl" => self.process_cdecl(exp),
            b"class" => self.process_class(exp),
            b"colon2" => self.process_colon2(exp),
            b"colon3" => self.process_colon3(exp),
            b"const" => self.process_const(exp),
            b"cvar" | b"gvar" | b"ivar" | b"lvar" => self.process_var(exp),
            b"cvasgn" | b"cvdecl" => self.process_cvasgn(exp),
            b"defined" => self.process_defined(exp),
            b"defn" => self.process_defn(exp),
            b"defs" => self.process_defs(exp),
            b"dot2" => self.process_dot(exp, ".."),
            b"dot3" => self.process_dot(exp, "..."),
            b"dregx" => self.process_dregx(exp),
            b"dregx_once" => self.process_dregx_once(exp),
            b"dstr" => self.process_dstr(exp),
            b"dsym" => self.process_dsym(exp),
            b"dxstr" => self.process_dxstr(exp),
            b"ensure" => self.process_ensure(exp),
            b"evstr" => self.process_evstr(exp),
            b"false" => Ok(Code::from("false")),
            b"flip2" => self.process_flip(exp, ".."),
            b"flip3" => self.process_flip(exp, "..."),
            b"for" => self.process_for(exp),
            b"forward_args" => Ok(Code::from("...")),
            b"gasgn" | b"iasgn" => self.process_iasgn(exp),
            b"hash" => self.process_hash(exp),
            b"in" => self.process_in(exp),
            b"find_pat" => self.process_find_pat(exp),
            b"array_pat" => self.process_array_pat(exp),
            b"kwrest" => self.process_kwrest(exp),
            b"hash_pat" => self.process_hash_pat(exp),
            b"preexe" => Ok(Code::from("BEGIN")),
            b"if" => self.process_if(exp),
            b"lambda" => Ok(Code::from("->")),
            b"iter" => self.process_iter(exp),
            b"kwsplat" => self.process_kwsplat(exp),
            b"lasgn" => self.process_lasgn(exp),
            b"lit" => self.process_lit(exp),
            b"masgn" => self.process_masgn(exp),
            b"match" => self.process_match(exp),
            b"match2" => self.process_match2(exp),
            b"match3" => self.process_match3(exp),
            b"module" => self.process_module(exp),
            b"next" => self.process_next(exp),
            b"nil" => Ok(Code::from("nil")),
            b"not" => self.process_not(exp),
            b"nth_ref" => self.process_nth_ref(exp),
            b"op_asgn" => self.process_op_asgn(exp),
            b"op_asgn1" => self.process_op_asgn1(exp),
            b"op_asgn2" => self.process_op_asgn2(exp, "."),
            b"op_asgn_and" => self.process_op_asgn_and_or(exp, "&&="),
            b"op_asgn_or" => self.process_op_asgn_and_or(exp, "||="),
            b"or" => self.process_or(exp),
            b"postexe" => Ok(Code::from("END")),
            b"redo" => Ok(Code::from("redo")),
            b"resbody" => self.process_resbody(exp),
            b"rescue" => self.process_rescue(exp),
            b"retry" => Ok(Code::from("retry")),
            b"return" => self.process_return(exp),
            b"safe_attrasgn" => self.process_safe_attrasgn(exp),
            b"safe_op_asgn" => self.process_safe_op_asgn(exp),
            b"safe_op_asgn2" => self.process_op_asgn2(exp, "&."),
            b"sclass" => self.process_sclass(exp),
            b"self" => Ok(Code::from("self")),
            b"splat" => self.process_splat(exp),
            b"str" => process_str(exp),
            b"super" => self.process_super(exp),
            b"svalue" => self.process_svalue(exp),
            b"to_ary" => self.process_to_ary(exp),
            b"true" => Ok(Code::from("true")),
            b"undef" => self.process_undef(exp),
            b"until" => self.cond_loop(exp, "until"),
            b"valias" => self.process_valias(exp),
            b"when" => self.process_when(exp),
            b"while" => self.cond_loop(exp, "while"),
            b"xstr" => process_xstr(exp),
            b"yield" => self.process_yield(exp),
            b"zsuper" => Ok(Code::from("super")),
            b"dummy" => Err(not_ported("SexpProcessor#process_dummy")),
            _ => Err(RubyException {
                class: "UnknownNodeError",
                message: format!(
                    "Bug! Unknown node-type {} to Ruby2Ruby",
                    inspect_symbol(&sexp_type.bytes, sexp_type.encoding).lossy()
                ),
            }),
        }
    }

    /// `Ruby2Ruby#process_alias`.
    fn process_alias(&mut self, exp: &Sexp<'t>) -> Result<Code> {
        let lhs = self.process(exp.nth(1))?;
        let rhs = self.process(exp.nth(2))?;
        let code = interpolate!("alias ", lhs, " ", rhs);
        self.parenthesize(code)
    }

    /// `Ruby2Ruby#process_and`.
    fn process_and(&mut self, exp: &Sexp<'t>) -> Result<Code> {
        let lhs = self.process(exp.nth(1))?;
        let rhs = self.process(exp.nth(2))?;
        let code = interpolate!(lhs, " and ", rhs);
        self.parenthesize(code)
    }

    /// `Ruby2Ruby#process_arglist`: the arguments joined with ", ", a
    /// `rescue` modifier in parens.
    fn process_arglist(&mut self, exp: &Sexp<'t>) -> Result<Code> {
        let mut args = Vec::new();
        for arg in exp.rest(1) {
            let arg = some(arg);
            let code = self.process(arg)?;
            if type_is(arg, "rescue")? {
                args.push(Some(interpolate!("(", code, ")")));
            } else {
                args.push(code);
            }
        }
        join(&args, ", ")
    }

    /// `Ruby2Ruby#process_args`: a parameter list in parens.
    fn process_args(&mut self, exp: &Sexp<'t>) -> Result<Code> {
        let mut args = Vec::new();
        let mut shadow = Vec::new();
        for arg in exp.rest(1) {
            match arg {
                Element::Symbol(symbol) => args.push(Some(symbol.to_code())),
                Element::Sexp(sexp) => match sexp.type_symbol().map(|symbol| symbol.bytes.as_ref()) {
                    Some(b"lasgn") | Some(b"masgn") => args.push(Some(self.process_sexp(sexp)?)),
                    Some(b"kwarg") => {
                        let name = to_s_element(self.tree, sexp.nth(1))?;
                        let value = self.process(sexp.nth(2))?;
                        args.push(Some(interpolate!(name, ": ", value)));
                    }
                    Some(b"shadow") => shadow.push(join_flat(self.tree, sexp.rest(1), ", ")?),
                    Some(b"forward_args") => args.push(Some(Code::from("..."))),
                    _ => {
                        let first = sexp.elements.first().filter(|element| !matches!(element, Element::Nil));
                        return Err(runtime_error(format!("unknown arg type {}", inspect_element(self.tree, first))));
                    }
                },
                Element::Nil => args.push(Some(Code::default())),
                other => {
                    return Err(runtime_error(format!("unknown arg type {}", inspect_element(self.tree, Some(other)))));
                }
            }
        }

        let args = strip(&join(&args, ", ")?);
        let shadow: Vec<Option<Code>> = shadow.into_iter().map(Some).collect();
        let mut shadow = strip(&join(&shadow, ", ")?);
        if !shadow.bytes.is_empty() {
            shadow = interpolate!("; ", shadow);
        }
        Ok(interpolate!("(", args, shadow, ")"))
    }

    /// `Ruby2Ruby#process_array`.
    fn process_array(&mut self, exp: &Sexp<'t>) -> Result<Code> {
        let args = self.process_arglist(exp)?;
        Ok(interpolate!("[", args, "]"))
    }

    /// `Ruby2Ruby#process_attrasgn`: `recv[args] = rhs` or
    /// `recv.name = rhs`.
    fn process_attrasgn(&mut self, exp: &Sexp<'t>) -> Result<Code> {
        let recv = exp.nth(1);
        let name = exp.nth(2);
        let mut args = exp.rest(3).to_vec();
        let rhs = args.pop();
        let rhs = rhs.as_ref().and_then(some);
        let mut array = vec![Element::Symbol(Symbol::named("array"))];
        array.extend(args);
        let args = Sexp::new(array);
        let receiver = self.process(recv)?;

        if matches!(name, Some(Element::Symbol(symbol)) if symbol.is("[]=")) {
            let args = self.process_sexp(&args)?;
            let rhs = self.process(rhs)?;
            return Ok(interpolate!(receiver, args, " = ", rhs));
        }
        if args.elements.len() != 1 {
            return Err(runtime_error(format!("dunno what to do: {}", inspect_sexp(self.tree, &args))));
        }
        let name = to_s_element(self.tree, name)?;
        let name = Code { bytes: chomp_suffix(&name.bytes, b"=").to_vec(), encoding: name.encoding };
        if truthy(rhs) && !is_only(rhs, "arglist") {
            let rhs = self.process(rhs)?;
            Ok(interpolate!(receiver, ".", name, " = ", rhs))
        } else {
            Err(runtime_error(format!("dunno what to do: {}", inspect_element(self.tree, rhs))))
        }
    }

    /// `Ruby2Ruby#process_back_ref`.
    fn process_back_ref(&mut self, exp: &Sexp<'t>) -> Result<Code> {
        let name = to_s_element(self.tree, exp.nth(1))?;
        Ok(interpolate!("$", name))
    }

    /// `Ruby2Ruby#process_begin`: each statement indented unless it has a
    /// line starting with `rescue` or `ensure`, between `begin` and `end`.
    fn process_begin(&mut self, exp: &Sexp<'t>) -> Result<Code> {
        let mut code = vec![Some(Code::from("begin"))];
        for sexp in exp.rest(1) {
            let src = self.process(some(sexp))?;
            let at_level_zero = match &src {
                Some(src) => {
                    check_regexp_target(src)?;
                    has_line_starting_with(&src.bytes, b"rescue") || has_line_starting_with(&src.bytes, b"ensure")
                }
                None => false,
            };
            code.push(Some(if at_level_zero { src.unwrap_or_default() } else { indent(src.as_ref())? }));
        }
        code.push(Some(Code::from("end")));
        join(&code, "\n")
    }

    /// `Ruby2Ruby#process_block`: the statements on separate lines.
    fn process_block(&mut self, exp: &Sexp<'t>) -> Result<Code> {
        let mut result = Vec::new();
        for sexp in exp.rest(1) {
            result.push(self.process(some(sexp))?);
        }
        if result.is_empty() {
            result.push(Some(Code::from("# do nothing\n")));
        }
        let mut result = self.parenthesize(join(&result, "\n")?)?;
        if !result.bytes.starts_with(b"(") {
            result.push_str("\n");
        }
        Ok(result)
    }

    /// `Ruby2Ruby#process_block_pass`.
    fn process_block_pass(&mut self, exp: &Sexp<'t>) -> Result<Code> {
        if exp.elements.len() > 2 {
            return Err(runtime_error(format!("huh?: {}", inspect_sexp(self.tree, exp))));
        }
        let code = self.process(exp.nth(1))?;
        Ok(interpolate!("&", code))
    }

    /// `Ruby2Ruby#process_break`.
    fn process_break(&mut self, exp: &Sexp<'t>) -> Result<Code> {
        match self.process(exp.nth(1))? {
            Some(value) => Ok(interpolate!("break ", value)),
            None => Ok(Code::from("break")),
        }
    }

    /// `Ruby2Ruby#process_call` (and `process_safe_call`).
    fn process_call(&mut self, exp: &Sexp<'t>, safe_call: bool) -> Result<Code> {
        let recv = exp.nth(1);
        let name = exp.nth(2);
        let args = exp.rest(3);

        let receiver_node_type = if truthy(recv) { sexp_type(recv)? } else { None };
        let mut receiver = self.process(recv)?;
        if is_symbol_in(receiver_node_type, ASSIGN_NODES) {
            receiver = Some(interpolate!("(", receiver, ")"));
        }

        self.context.push(Some(Symbol::named("arglist")));
        let processed = self.process_call_args(args, name);
        self.context.pop();
        let mut args: Vec<Code> = processed?.into_iter().flatten().collect();

        let name_is = |candidate: &str| matches!(name, Some(Element::Symbol(symbol)) if symbol.is(candidate));
        let name_text = to_s_element(self.tree, name)?;
        if BINARY.iter().any(|operator| name_is(operator)) {
            let joined = join_codes(&args, ", ")?;
            if safe_call {
                Ok(interpolate!(receiver, "&.", name_text, "(", joined, ")"))
            } else if args.len() > 1 {
                Ok(interpolate!(receiver, ".", name_text, "(", joined, ")"))
            } else {
                Ok(interpolate!("(", receiver, " ", name_text, " ", joined, ")"))
            }
        } else if name_is("[]") {
            let receiver = receiver.unwrap_or_else(|| Code::from("self"));
            let joined = join_codes(&args, ", ")?;
            Ok(interpolate!(receiver, "[", joined, "]"))
        } else if name_is("[]=") {
            let receiver = receiver.unwrap_or_else(|| Code::from("self"));
            let rhs = args.pop();
            let joined = join_codes(&args, ", ")?;
            Ok(interpolate!(receiver, "[", joined, "] = ", rhs))
        } else if name_is("!") {
            Ok(interpolate!("(not ", receiver, ")"))
        } else if name_is("-@") {
            Ok(interpolate!("-", receiver))
        } else if name_is("+@") {
            Ok(interpolate!("+", receiver))
        } else {
            let args = if args.is_empty() { None } else { Some(interpolate!("(", join_codes(&args, ", ")?, ")")) };
            let receiver = match receiver {
                Some(receiver) if safe_call => Some(interpolate!(receiver, "&.")),
                Some(receiver) => Some(interpolate!(receiver, ".")),
                None => None,
            };
            Ok(interpolate!(receiver, name_text, args))
        }
    }

    /// The `args.map.with_index` of `process_call`, in the `:arglist`
    /// context: each argument processed, a trailing hash without braces, an
    /// assignment in parens, nil (dropped) for an empty one.
    fn process_call_args(&mut self, args: &[Element<'t>], name: Option<&Element<'t>>) -> Result<Vec<Option<Code>>> {
        let binary = matches!(name, Some(Element::Symbol(symbol)) if symbol.is_any(BINARY));
        let mut result = Vec::with_capacity(args.len());
        for (index, arg) in args.iter().enumerate() {
            let arg = some(arg);
            let arg_type = sexp_type(arg)?;
            let is_empty_hash = is_only(arg, "hash");
            let Some(code) = self.process(arg)? else {
                return Err(no_method_error("empty?", "nil"));
            };
            if code.bytes.is_empty() {
                result.push(None);
                continue;
            }
            let arg_is_hash = is_symbol_in(arg_type, &["hash"]);
            let strip_hash = arg_is_hash
                && !binary
                && !is_empty_hash
                && (index == args.len() - 1 || type_is(some(&args[index + 1]), "splat")?);
            let wrap_arg = is_symbol_in(arg_type, ASSIGN_NODES);

            let mut code = Some(code);
            if strip_hash {
                code = code.and_then(|code| code.slice(2, -3));
            }
            if wrap_arg {
                code = Some(interpolate!("(", code, ")"));
            }
            result.push(code);
        }
        Ok(result)
    }

    /// `Ruby2Ruby#process_case`.
    fn process_case(&mut self, exp: &Sexp<'t>) -> Result<Code> {
        let expr = self.process(exp.nth(1))?;
        let mut result = vec![Some(match expr {
            Some(expr) => interpolate!("case ", expr),
            None => Code::from("case"),
        })];
        for pt in exp.rest(2) {
            let pt = some(pt);
            if truthy(pt) && is_symbol_in(sexp_type(pt)?, &["when", "in"]) {
                result.push(self.process(pt)?);
            } else {
                if !truthy(pt) {
                    continue;
                }
                let processed = self.process(pt)?;
                let mut code = indent(processed.as_ref())?;
                check_regexp_target(&code)?;
                if has_blank_line(&code.bytes) {
                    code = indent(Some(&Code::from("# do nothing")))?;
                }
                result.push(Some(interpolate!("else\n", code)));
            }
        }
        result.push(Some(Code::from("end")));
        let result: Vec<Option<Code>> = result.into_iter().filter(Option::is_some).collect();
        join(&result, "\n")
    }

    /// `Ruby2Ruby#process_cdecl`.
    fn process_cdecl(&mut self, exp: &Sexp<'t>) -> Result<Code> {
        let lhs = match exp.nth(1) {
            lhs @ Some(Element::Sexp(_)) => self.process(lhs)?.unwrap_or_default(),
            lhs => to_s_element(self.tree, lhs)?,
        };
        let rhs = exp.nth(2);
        if truthy(rhs) {
            let rhs = self.process(rhs)?;
            Ok(interpolate!(lhs, " = ", rhs))
        } else {
            Ok(lhs)
        }
    }

    /// `Ruby2Ruby#comments`: the sexp's comments ending in a newline.
    fn comments(&self, exp: &Sexp<'t>) -> Option<Code> {
        let comments = exp.comments?;
        let mut code = Code::new(comments.bytes.clone(), comments.encoding);
        if !code.bytes.ends_with(b"\n") {
            code.push_str("\n");
        }
        Some(code)
    }

    /// `Ruby2Ruby#process_class`.
    fn process_class(&mut self, exp: &Sexp<'t>) -> Result<Code> {
        let comments = self.comments(exp);
        let class = self.util_module_or_class(exp, true)?;
        Ok(interpolate!(comments, "class ", class))
    }

    /// `Ruby2Ruby#process_colon2`.
    fn process_colon2(&mut self, exp: &Sexp<'t>) -> Result<Code> {
        let lhs = self.process(exp.nth(1))?;
        let rhs = to_s_element(self.tree, exp.nth(2))?;
        Ok(interpolate!(lhs, "::", rhs))
    }

    /// `Ruby2Ruby#process_colon3`.
    fn process_colon3(&mut self, exp: &Sexp<'t>) -> Result<Code> {
        let rhs = to_s_element(self.tree, exp.nth(1))?;
        Ok(interpolate!("::", rhs))
    }

    /// `Ruby2Ruby#process_const`.
    fn process_const(&mut self, exp: &Sexp<'t>) -> Result<Code> {
        match exp.nth(1) {
            name @ Some(Element::Sexp(_)) => Ok(self.process(name)?.unwrap_or_default()),
            name => to_s_element(self.tree, name),
        }
    }

    /// `Ruby2Ruby#process_cvar`, `process_gvar`, `process_ivar` and
    /// `process_lvar`, through `__var`: the name, pinned (`^name`) in a
    /// pattern.
    fn process_var(&mut self, exp: &Sexp<'t>) -> Result<Code> {
        let name = to_s_element(self.tree, exp.nth(1))?;
        if self.context_is_pattern(1) || self.context_is(1, "in") {
            Ok(interpolate!("^", name))
        } else {
            Ok(name)
        }
    }

    /// `Ruby2Ruby#process_cvasgn` and `process_cvdecl`.
    fn process_cvasgn(&mut self, exp: &Sexp<'t>) -> Result<Code> {
        let lhs = to_s_element(self.tree, exp.nth(1))?;
        let rhs = self.process(exp.nth(2))?;
        Ok(interpolate!(lhs, " = ", rhs))
    }

    /// `Ruby2Ruby#process_defined`.
    fn process_defined(&mut self, exp: &Sexp<'t>) -> Result<Code> {
        let rhs = self.process(exp.nth(1))?;
        if self.context_is(1, "if") {
            Ok(interpolate!("defined?(", rhs, ")"))
        } else {
            Ok(interpolate!("defined? ", rhs))
        }
    }

    /// `Ruby2Ruby#process_defn`.
    fn process_defn(&mut self, exp: &Sexp<'t>) -> Result<Code> {
        let name = exp.nth(1);
        let mut body: Vec<Element<'t>> = exp.rest(3).to_vec();

        let comm = self.comments(exp);
        let mut args = self.process(exp.nth(2))?;
        if args.as_ref().is_some_and(|args| args.bytes == b"()") {
            args = Some(Code::default());
        }

        // empty it out of a default nil expression
        if body.len() == 1 && is_only(some(&body[0]), "nil") {
            body.clear();
        }

        // `case exp when s{ q(...) }`: Sexp::Matcher#=== also matches any
        // sub-sexp, but the code below reads the method's own body.
        if matches_anywhere(exp, &is_ivar_reader) {
            let ivar = body.first().and_then(|first| match first {
                Element::Sexp(sexp) => sexp.nth(1),
                _ => None,
            });
            let ivar = to_s_element(self.tree, ivar)?.slice(1, -1);
            let reader = to_s_element(self.tree, name)?;
            if ivar.is_some_and(|ivar| ivar.bytes == reader.bytes) {
                let name = inspect_element(self.tree, name);
                return Ok(interpolate!("attr_reader ", name));
            }
        } else if matches_anywhere(exp, &is_ivar_writer) {
            let ivar = body.first().and_then(|first| match first {
                Element::Sexp(sexp) => sexp.nth(1),
                _ => None,
            });
            let ivar = to_s_element(self.tree, ivar)?.slice(1, -1);
            let reader = to_s_element(self.tree, name)?;
            let reader = Code { bytes: chomp_suffix(&reader.bytes, b"=").to_vec(), encoding: reader.encoding };
            if ivar.is_some_and(|ivar| ivar.bytes == reader.bytes) {
                return Ok(interpolate!("attr_writer :", reader));
            }
        }

        let mut processed = Vec::with_capacity(body.len());
        for sexp in &body {
            processed.push(self.process(some(sexp))?);
        }
        let simple = processed.len() <= 1;
        if processed.is_empty() {
            processed.push(Some(Code::from("# do nothing")));
        }
        let mut body = join(&processed, "\n")?;
        check_regexp_target(&body)?;
        if simple && body.bytes.starts_with(b"begin") && is_line_at_end(&body.bytes, b"end") {
            // body.lines.to_a[1..-2].join("\n")
            let lines = lines(&body.bytes);
            let inner = if lines.len() >= 2 { &lines[1..lines.len() - 1] } else { &[][..] };
            let inner: Vec<Option<Code>> =
                inner.iter().map(|line| Some(Code { bytes: line.to_vec(), encoding: body.encoding })).collect();
            body = join(&inner, "\n")?;
        }
        if !(simple && has_line_starting_with(&body.bytes, b"rescue")) {
            body = indent(Some(&body))?;
        }

        let name = to_s_element(self.tree, name)?;
        let code = interpolate!(comm, "def ", name, args, "\n", body, "\nend");
        check_regexp_target(&code)?;
        Ok(Code { bytes: squeeze_blank_lines(&code.bytes), encoding: code.encoding })
    }

    /// `Ruby2Ruby#process_defs`: `process_defn` with the name
    /// `receiver.name`.
    fn process_defs(&mut self, exp: &Sexp<'t>) -> Result<Code> {
        let lhs = exp.nth(1);
        let var = is_symbol_in(sexp_type(lhs)?, &["self", "cvar", "dvar", "ivar", "gvar", "lvar"]);
        let mut lhs = self.process(lhs)?;
        if !var {
            lhs = Some(interpolate!("(", lhs, ")"));
        }
        let name = to_s_element(self.tree, exp.nth(2))?;
        let name = interpolate!(lhs, ".", name);
        let mut elements = vec![
            Element::Symbol(Symbol::named("defn")),
            Element::Text(name),
            exp.elements.get(3).cloned().unwrap_or(Element::Nil),
        ];
        elements.extend(exp.rest(4).iter().cloned());
        self.process_defn(&Sexp::new(elements))
    }

    /// `Ruby2Ruby#process_dot2` and `process_dot3`.
    fn process_dot(&mut self, exp: &Sexp<'t>, operator: &str) -> Result<Code> {
        let lhs = self.process(exp.nth(1))?;
        let rhs = self.process(exp.nth(2))?;
        Ok(interpolate!("(", lhs, operator, rhs, ")"))
    }

    /// `Ruby2Ruby#process_dregx`: `/.../` with the options a trailing
    /// Integer gives.
    fn process_dregx(&mut self, exp: &Sexp<'t>) -> Result<Code> {
        let mut rest = exp.rest(2).to_vec();
        let options = match rest.last() {
            Some(Element::Value(Value::Integer(options))) => {
                let options = re_opt(options);
                rest.pop();
                Some(options)
            }
            _ => None,
        };
        let mut elements = vec![Element::Symbol(Symbol::named("dregx")), exp.elements.get(1).cloned().unwrap_or(Element::Nil)];
        elements.extend(rest);
        let body = self.util_dthing(DthingType::Dregx, &Sexp::new(elements))?;
        Ok(interpolate!("/", body, "/", options))
    }

    /// `Ruby2Ruby#process_dregx_once`.
    fn process_dregx_once(&mut self, exp: &Sexp<'t>) -> Result<Code> {
        let code = self.process_dregx(exp)?;
        Ok(interpolate!(code, "o"))
    }

    /// `Ruby2Ruby#process_dstr`.
    fn process_dstr(&mut self, exp: &Sexp<'t>) -> Result<Code> {
        let body = self.util_dthing(DthingType::Dstr, exp)?;
        Ok(interpolate!("\"", body, "\""))
    }

    /// `Ruby2Ruby#process_dsym`.
    fn process_dsym(&mut self, exp: &Sexp<'t>) -> Result<Code> {
        let body = self.util_dthing(DthingType::Dsym, exp)?;
        Ok(interpolate!(":\"", body, "\""))
    }

    /// `Ruby2Ruby#process_dxstr`.
    fn process_dxstr(&mut self, exp: &Sexp<'t>) -> Result<Code> {
        let body = self.util_dthing(DthingType::Dxstr, exp)?;
        Ok(interpolate!("`", body, "`"))
    }

    /// `Ruby2Ruby#process_ensure`.
    fn process_ensure(&mut self, exp: &Sexp<'t>) -> Result<Code> {
        let body = self.process(exp.nth(1))?;
        let ens = if is_only(exp.nth(2), "nil") { None } else { exp.nth(2) };
        let mut ens = self.process(ens)?.unwrap_or_else(|| Code::from("# do nothing"));
        check_regexp_target(&ens)?;
        if has_line_starting_with(&ens.bytes, b"rescue") {
            ens = interpolate!("begin\n", ens, "\nend\n");
        }
        let Some(body) = body else {
            return Err(no_method_error("sub", "nil"));
        };
        check_regexp_target(&body)?;
        let mut body = Code { bytes: remove_trailing_end(&body.bytes), encoding: body.encoding };
        if !has_line_starting_with(&body.bytes, b"rescue") {
            body = indent(Some(&body))?;
        }
        let ens = indent(Some(&ens))?;
        Ok(interpolate!(body, "\nensure\n", ens))
    }

    /// `Ruby2Ruby#process_evstr`.
    fn process_evstr(&mut self, exp: &Sexp<'t>) -> Result<Code> {
        let x = exp.nth(1);
        if truthy(x) {
            Ok(self.process(x)?.unwrap_or_default())
        } else {
            Ok(Code::default())
        }
    }

    /// `Ruby2Ruby#process_flip2` and `process_flip3`.
    fn process_flip(&mut self, exp: &Sexp<'t>, operator: &str) -> Result<Code> {
        let lhs = self.process(exp.nth(1))?;
        let rhs = self.process(exp.nth(2))?;
        Ok(interpolate!(lhs, operator, rhs))
    }

    /// `Ruby2Ruby#process_for`.
    fn process_for(&mut self, exp: &Sexp<'t>) -> Result<Code> {
        let recv = self.process(exp.nth(1))?;
        let iter = self.process(exp.nth(2))?;
        let body = self.process(exp.nth(3))?.unwrap_or_else(|| Code::from("# do nothing"));
        let body = indent(Some(&body))?;
        Ok(interpolate!("for ", iter, " in ", recv, " do\n", body, "\nend"))
    }

    /// `Ruby2Ruby#process_hash`.
    fn process_hash(&mut self, exp: &Sexp<'t>) -> Result<Code> {
        let pairs = exp.rest(1);
        let mut result = Vec::new();
        for pair in pairs.chunks(2) {
            let k = some(&pair[0]);
            let v = pair.get(1).and_then(some);
            if type_is(k, "kwsplat")? {
                result.push(Some(self.process(k)?.unwrap_or_default()));
            } else if v.is_none() {
                // Shorthand hash syntax
                let value = if type_is(k, "lit")? { Some(sexp_value(k)?) } else { None };
                let symbol_value = match value {
                    Some(Some(Element::Symbol(symbol))) => symbol.to_code(),
                    _ => {
                        return Err(runtime_error(format!(
                            "Expected symbol for hash key, but got {}",
                            inspect_element(self.tree, k)
                        )));
                    }
                };
                result.push(Some(interpolate!(symbol_value, ":")));
            } else {
                let t = sexp_type(v)?;
                let lhs = self.process(k)?;
                let mut rhs = self.process(v)?;
                if !is_symbol_in(t, HASH_VAL_NO_PAREN) {
                    rhs = Some(interpolate!("(", rhs, ")"));
                }
                result.push(Some(interpolate!(lhs, " => ", rhs)));
            }
        }
        if result.is_empty() {
            Ok(Code::from("{}"))
        } else {
            let joined = join(&result, ", ")?;
            Ok(interpolate!("{ ", joined, " }"))
        }
    }

    /// `Ruby2Ruby#process_iasgn` (and `process_gasgn`).
    fn process_iasgn(&mut self, exp: &Sexp<'t>) -> Result<Code> {
        let lhs = to_s_element(self.tree, exp.nth(1))?;
        let rhs = exp.nth(2);
        if truthy(rhs) {
            let rhs = self.process(rhs)?;
            Ok(interpolate!(lhs, " = ", rhs))
        } else {
            Ok(lhs)
        }
    }

    /// `Ruby2Ruby#process_in`.
    fn process_in(&mut self, exp: &Sexp<'t>) -> Result<Code> {
        let cond = self.process(exp.nth(1))?;
        let mut body = Vec::new();
        for sexp in exp.rest(2).iter().filter(|sexp| !matches!(sexp, Element::Nil)) {
            self.context.push(Some(Symbol::named("in_body")));
            let processed = self.process(Some(sexp));
            self.context.pop();
            body.push(Some(indent(processed?.as_ref())?));
        }
        if body.is_empty() {
            body.push(Some(indent(Some(&Code::from("# do nothing")))?));
        }
        let body = chomp(&join(&body, "\n")?);
        Ok(interpolate!("in ", cond, " then\n", body))
    }

    /// `Ruby2Ruby#process_find_pat`.
    fn process_find_pat(&mut self, exp: &Sexp<'t>) -> Result<Code> {
        // _, a, b, *c, d = exp
        let elements = &exp.elements;
        let a = exp.nth(1);
        let b = exp.nth(2);
        let (c, d) = if elements.len() >= 4 {
            (&elements[3..elements.len() - 1], exp.nth(elements.len() - 1))
        } else {
            (&[][..], None)
        };

        let a = self.process(a)?;
        let b = self.process_sexp_else_to_s(b)?;
        let mut middle = Vec::with_capacity(c.len());
        for sexp in c {
            middle.push(self.process(some(sexp))?);
        }
        let c = join(&middle, ", ")?;
        let d = self.process_sexp_else_to_s(d)?;
        Ok(interpolate!(a, "[", b, ", ", c, ", ", d, "]"))
    }

    /// `x = process x if Sexp === x`, then `x.to_s`.
    fn process_sexp_else_to_s(&mut self, element: Option<&Element<'t>>) -> Result<Code> {
        match element {
            Some(Element::Sexp(_)) => Ok(self.process(element)?.unwrap_or_default()),
            other => to_s_element(self.tree, other),
        }
    }

    /// `Ruby2Ruby#process_array_pat`.
    fn process_array_pat(&mut self, exp: &Sexp<'t>) -> Result<Code> {
        let const_ = exp.nth(1);
        let const_ = if truthy(const_) { self.process(const_)? } else { to_s_or_nil(self.tree, const_)? };
        let mut rest = Vec::new();
        for sexp in exp.rest(2) {
            rest.push(Some(self.process_sexp_else_to_s(some(sexp))?));
        }
        let rest = join(&rest, ", ")?;
        Ok(interpolate!(const_, "[", rest, "]"))
    }

    /// `Ruby2Ruby#process_kwrest`.
    fn process_kwrest(&mut self, exp: &Sexp<'t>) -> Result<Code> {
        to_s_element(self.tree, exp.nth(1))
    }

    /// `Ruby2Ruby#process_hash_pat`.
    fn process_hash_pat(&mut self, exp: &Sexp<'t>) -> Result<Code> {
        let const_ = exp.nth(1);
        let mut rest = exp.rest(2).to_vec();
        let const_ = if truthy(const_) { Some(self.process(const_)?.unwrap_or_default()) } else { None };

        let mut kwrest = None;
        let last = rest.last().and_then(some);
        if truthy(last) && type_is(last, "kwrest")? {
            let last = rest.pop();
            kwrest = self.process(last.as_ref().and_then(some))?;
        }
        let mut pairs = Vec::new();
        for pair in rest.chunks(2) {
            let Some(k) = self.process(some(&pair[0]))? else {
                return Err(no_method_error("delete_prefix", "nil"));
            };
            let k = Code { bytes: k.bytes.strip_prefix(b":").unwrap_or(&k.bytes).to_vec(), encoding: k.encoding };
            let v = self.process(pair.get(1).and_then(some))?;
            pairs.push(Some(strip(&interpolate!(k, ": ", v))));
        }
        if kwrest.is_some() {
            pairs.push(kwrest);
        }

        match const_ {
            Some(const_) if pairs.is_empty() => Ok(interpolate!(const_, "[]")),
            Some(const_) => {
                let joined = join(&pairs, ", ")?;
                Ok(interpolate!(const_, "[", joined, "]"))
            }
            None if pairs.is_empty() => Ok(Code::from("{}")),
            None => {
                let joined = join(&pairs, ", ")?;
                Ok(interpolate!("{ ", joined, " }"))
            }
        }
    }

    /// `Ruby2Ruby#process_if`: a one-liner (`t if c`, `c ? (t) : (f)`,
    /// `f unless c`) when it fits, otherwise `if`/`unless` blocks.
    fn process_if(&mut self, exp: &Sexp<'t>) -> Result<Code> {
        let c = exp.nth(1);
        let expand = is_symbol_in(sexp_type(c)?, ASSIGN_NODES);
        let c = self.process(c)?;
        let t = self.process(exp.nth(2))?;
        let f = self.process(exp.nth(3))?;

        let mut c = c.unwrap_or_default();
        check_regexp_target(&c)?;
        if c.bytes.contains(&b'\n') {
            c = interpolate!("(", chomp(&c), ")");
        }

        if let Some(t) = t {
            if !expand {
                let r = match &f {
                    Some(f) => {
                        let r = interpolate!(c, " ? (", t, ") : (", f, ")");
                        check_regexp_target(&r)?;
                        if contains(&r.bytes, b"return") {
                            None
                        } else {
                            Some(r)
                        }
                    }
                    None => Some(interpolate!(t, " if ", c)),
                };
                if let Some(r) = r {
                    check_regexp_target(&r)?;
                    if INDENT.len() + r.char_count() < LINE_LENGTH && !r.bytes.contains(&b'\n') {
                        return Ok(r);
                    }
                }
            }
            let t = indent(Some(&t))?;
            let mut r = interpolate!("if ", c, " then\n", t, "\n");
            if let Some(f) = f {
                let f = indent(Some(&f))?;
                r = interpolate!(r, "else\n", f, "\n");
            }
            Ok(interpolate!(r, "end"))
        } else if let Some(f) = f {
            if !expand {
                let r = interpolate!(f, " unless ", c);
                check_regexp_target(&r)?;
                if INDENT.len() + r.char_count() < LINE_LENGTH && !r.bytes.contains(&b'\n') {
                    return Ok(r);
                }
            }
            let f = indent(Some(&f))?;
            Ok(interpolate!("unless ", c, " then\n", f, "\nend"))
        } else {
            // empty if statement, just do it in case of side effects from condition
            let nothing = indent(Some(&Code::from("# do nothing")))?;
            Ok(interpolate!("if ", c, " then\n", nothing, "\nend"))
        }
    }

    /// `Ruby2Ruby#process_iter`: a block in braces when it fits on one
    /// line, otherwise `do ... end` (braces for `BEGIN`/`END`).
    fn process_iter(&mut self, exp: &Sexp<'t>) -> Result<Code> {
        let iter = exp.nth(1);
        let args = exp.nth(2);
        let body = exp.nth(3);

        let is_lambda = type_is(iter, "lambda")?;
        let iter = self.process(iter)?.unwrap_or_default();
        let body = if truthy(body) { self.process(body)? } else { None };

        let args_is_zero = matches!(args, Some(Element::Value(value)) if is_numeric_zero(value));
        let args = if args_is_zero {
            Code::default()
        } else {
            let processed = self.process(args)?;
            let Some(inner) = processed.and_then(|processed| processed.slice(1, -2)) else {
                return Err(no_method_error("[]", "nil"));
            };
            if is_lambda {
                interpolate!(" (", inner, ")")
            } else {
                interpolate!(" |", inner, "|")
            }
        };

        let curly = MUST_BE_CURLY.iter().any(|name| iter.bytes == name.as_bytes());
        let (b, e) = if curly { ("{", "}") } else { ("do", "end") };

        check_regexp_target(&iter)?;
        let iter = Code { bytes: remove_empty_parens_at_end_of_line(&iter.bytes), encoding: iter.encoding };

        let body_text = match &body {
            Some(body) => interpolate!(" ", strip(body), " "),
            None => Code::from(" "),
        };
        let result = if is_lambda {
            interpolate!(iter, args, " {", body_text, "}")
        } else {
            interpolate!(iter, " {", args, body_text, "}")
        };
        check_regexp_target(&result)?;
        if !result.bytes.contains(&b'\n') && result.char_count() < LINE_LENGTH {
            return Ok(result);
        }

        let mut result = if is_lambda {
            interpolate!(iter, args, " ", b)
        } else {
            interpolate!(iter, " ", b, args)
        };
        result.push_str("\n");
        if let Some(body) = body {
            let body = indent(Some(&strip(&body)))?;
            result = interpolate!(result, body, "\n");
        }
        Ok(interpolate!(result, e))
    }

    /// `Ruby2Ruby#process_kwsplat`.
    fn process_kwsplat(&mut self, exp: &Sexp<'t>) -> Result<Code> {
        let kw = self.process(exp.nth(1))?;
        Ok(interpolate!("**", kw))
    }

    /// `Ruby2Ruby#process_lasgn`: `name = value`, or `value => name` in a
    /// pattern.
    fn process_lasgn(&mut self, exp: &Sexp<'t>) -> Result<Code> {
        let name = to_s_element(self.tree, exp.nth(1))?;
        match self.process(exp.nth(2))? {
            Some(value) if self.context_is_pattern(1) => Ok(interpolate!(value, " => ", name)),
            Some(value) => Ok(interpolate!(name, " = ", value)),
            None => Ok(name),
        }
    }

    /// `Ruby2Ruby#process_lit`: the value's `inspect`, a Range in parens.
    fn process_lit(&mut self, exp: &Sexp<'t>) -> Result<Code> {
        let obj = exp.nth(1);
        let code = inspect_element(self.tree, obj);
        if matches!(obj, Some(Element::Value(Value::Range(_)))) {
            Ok(interpolate!("(", code, ")"))
        } else {
            Ok(code)
        }
    }

    /// `Ruby2Ruby#process_masgn`.
    fn process_masgn(&mut self, exp: &Sexp<'t>) -> Result<Code> {
        let mut parenthesize = true;
        let mut result = Vec::new();
        for sexp in exp.rest(1) {
            match sexp {
                Element::Sexp(inner) if inner.is_type("array") => {
                    parenthesize = self.context.iter().filter(|entry| entry.as_ref().is_some_and(|symbol| symbol.is("masgn"))).count() > 1;
                    let res = self.process_sexp(inner)?;
                    result.push(res.slice(1, -2));
                }
                Element::Sexp(inner) => result.push(Some(self.process_sexp(inner)?)),
                Element::Symbol(symbol) => result.push(Some(symbol.to_code())),
                other => {
                    let other = some(other);
                    return Err(runtime_error(format!("unknown masgn: {}", inspect_element(self.tree, other))));
                }
            }
        }
        if parenthesize {
            let joined = join(&result, ", ")?;
            Ok(interpolate!("(", joined, ")"))
        } else {
            join(&result, " = ")
        }
    }

    /// `Ruby2Ruby#process_match`.
    fn process_match(&mut self, exp: &Sexp<'t>) -> Result<Code> {
        Ok(self.process(exp.nth(1))?.unwrap_or_default())
    }

    /// `Ruby2Ruby#process_match2`.
    fn process_match2(&mut self, exp: &Sexp<'t>) -> Result<Code> {
        let lhs = self.process(exp.nth(1))?;
        let rhs = self.process(exp.nth(2))?;
        Ok(interpolate!(lhs, " =~ ", rhs))
    }

    /// `Ruby2Ruby#process_match3` (its elements are backwards).
    fn process_match3(&mut self, exp: &Sexp<'t>) -> Result<Code> {
        let rhs = exp.nth(1);
        let lhs = exp.nth(2);
        let left_type = sexp_type(lhs)?;
        let lhs = self.process(lhs)?;
        let rhs = self.process(rhs)?;
        if is_symbol_in(left_type, ASSIGN_NODES) {
            Ok(interpolate!("(", lhs, ") =~ ", rhs))
        } else {
            Ok(interpolate!(lhs, " =~ ", rhs))
        }
    }

    /// `Ruby2Ruby#process_module`.
    fn process_module(&mut self, exp: &Sexp<'t>) -> Result<Code> {
        let comments = self.comments(exp);
        let module = self.util_module_or_class(exp, false)?;
        Ok(interpolate!(comments, "module ", module))
    }

    /// `Ruby2Ruby#process_next`.
    fn process_next(&mut self, exp: &Sexp<'t>) -> Result<Code> {
        let rhs = exp.nth(1);
        let value = if truthy(rhs) { self.process(rhs)? } else { None };
        match value {
            Some(value) => Ok(interpolate!("next ", value)),
            None => Ok(Code::from("next")),
        }
    }

    /// `Ruby2Ruby#process_not`.
    fn process_not(&mut self, exp: &Sexp<'t>) -> Result<Code> {
        let sexp = self.process(exp.nth(1))?;
        Ok(interpolate!("(not ", sexp, ")"))
    }

    /// `Ruby2Ruby#process_nth_ref`.
    fn process_nth_ref(&mut self, exp: &Sexp<'t>) -> Result<Code> {
        let n = to_s_element(self.tree, exp.nth(1))?;
        Ok(interpolate!("$", n))
    }

    /// `Ruby2Ruby#process_op_asgn`.
    fn process_op_asgn(&mut self, exp: &Sexp<'t>) -> Result<Code> {
        match exp.elements.len() {
            4 => {
                let lhs = self.process(exp.nth(1))?;
                let op = to_s_element(self.tree, exp.nth(2))?;
                let rhs = self.process(exp.nth(3))?;
                Ok(interpolate!(lhs, " ", op, "= ", rhs))
            }
            5 => {
                let lhs = self.process(exp.nth(1))?;
                let rhs = self.process(exp.nth(2))?;
                let index = to_s_element(self.tree, exp.nth(3))?;
                let op = to_s_element(self.tree, exp.nth(4))?;
                Ok(interpolate!(lhs, ".", index, " ", op, "= ", rhs))
            }
            _ => Err(RubyException {
                class: "ArgumentError",
                message: format!("Don't know how to process this length: {}", inspect_sexp(self.tree, exp)),
            }),
        }
    }

    /// `Ruby2Ruby#process_op_asgn1`.
    fn process_op_asgn1(&mut self, exp: &Sexp<'t>) -> Result<Code> {
        let lhs = self.process(exp.nth(1))?;
        let index = self.process(exp.nth(2))?;
        let msg = to_s_element(self.tree, exp.nth(3))?;
        let rhs = self.process(exp.nth(4))?;
        Ok(interpolate!(lhs, "[", index, "] ", msg, "= ", rhs))
    }

    /// `Ruby2Ruby#process_op_asgn2` and `process_safe_op_asgn2` (`call`
    /// is "." or "&.").
    fn process_op_asgn2(&mut self, exp: &Sexp<'t>, call: &str) -> Result<Code> {
        let lhs = self.process(exp.nth(1))?;
        let index = to_s_element(self.tree, exp.nth(2))?.slice(0, -2);
        let msg = to_s_element(self.tree, exp.nth(3))?;
        let rhs = self.process(exp.nth(4))?;
        Ok(interpolate!(lhs, call, index, " ", msg, "= ", rhs))
    }

    /// `Ruby2Ruby#process_op_asgn_and` and `process_op_asgn_or`: the
    /// assignment with its first `=` replaced by `operator`.
    fn process_op_asgn_and_or(&mut self, exp: &Sexp<'t>, operator: &str) -> Result<Code> {
        let Some(rhs) = self.process(exp.nth(2))? else {
            return Err(no_method_error("sub", "nil"));
        };
        check_regexp_target(&rhs)?;
        let mut bytes = rhs.bytes.clone();
        if let Some(position) = bytes.iter().position(|byte| *byte == b'=') {
            bytes.splice(position..=position, operator.bytes());
        }
        Ok(Code { bytes, encoding: rhs.encoding })
    }

    /// `Ruby2Ruby#process_or`: `|` between pattern alternatives.
    fn process_or(&mut self, exp: &Sexp<'t>) -> Result<Code> {
        let lhs = self.process(exp.nth(1))?;
        let rhs = self.process(exp.nth(2))?;
        if self.context_is(1, "in") {
            Ok(interpolate!("(", lhs, " | ", rhs, ")"))
        } else {
            Ok(interpolate!("(", lhs, " or ", rhs, ")"))
        }
    }

    /// `Ruby2Ruby#process_resbody`.
    fn process_resbody(&mut self, exp: &Sexp<'t>) -> Result<Code> {
        let args = exp.nth(1);
        let mut body = Vec::new();
        for sexp in exp.rest(2).iter().filter(|sexp| !matches!(sexp, Element::Nil)) {
            body.push(self.process(Some(sexp))?);
        }
        if body.is_empty() {
            body.push(Some(Code::from("# do nothing")));
        }

        // name = args.lasgn true; name ||= args.iasgn true
        let Some(Element::Sexp(args)) = args else {
            return Err(no_method_error("lasgn", receiver_text(args)));
        };
        let mut args = args.clone();
        let mut name = None;
        for assignment in ["lasgn", "iasgn"] {
            if let Some(found) = self.find_node(&args, assignment)? {
                name = Some(to_s_element(self.tree, found.nth(1))?);
                let index = args.find_nodes(assignment)[0];
                args.elements.remove(index);
                break;
            }
        }
        let processed = self.process_sexp(&args)?;
        let Some(mut args) = processed.slice(1, -2) else {
            return Err(no_method_error("empty?", "nil"));
        };
        if !args.bytes.is_empty() {
            args = interpolate!(" ", args);
        }
        if let Some(name) = name {
            args = interpolate!(args, " => ", name);
        }
        let body = indent(Some(&join(&body, "\n")?))?;
        Ok(interpolate!("rescue", args, "\n", body))
    }

    /// `Ruby2Ruby#process_rescue`: `body rescue value` when simple,
    /// otherwise the body and `rescue` clauses (and `else`) on lines.
    fn process_rescue(&mut self, exp: &Sexp<'t>) -> Result<Code> {
        let mut rest: Vec<Element<'t>> = exp.rest(1).to_vec();

        let mut body = None;
        if !type_is(rest.first().and_then(some), "resbody")? {
            let first = if rest.is_empty() { None } else { Some(rest.remove(0)) };
            body = self.process(first.as_ref().and_then(some))?;
        }
        let mut els = None;
        let last = rest.last().and_then(some);
        if !(truthy(last) && type_is(last, "resbody")?) {
            let last = rest.pop();
            els = self.process(last.as_ref().and_then(some))?;
        }
        let body = body.unwrap_or_else(|| Code::from("# do nothing"));

        // simple = rest.size == 1 && rest.first.size <= 3 &&
        //   !rest.first.block && !rest.first.return
        let mut simple = false;
        if rest.len() == 1 {
            match some(&rest[0]) {
                Some(Element::Sexp(first)) => {
                    simple = first.elements.len() <= 3
                        && self.find_node(first, "block")?.is_none()
                        && self.find_node(first, "return")?.is_none();
                }
                None => return Err(no_method_error("size", "nil")),
                Some(_) => return Err(not_ported("Ruby2Ruby#process_rescue with an atom for its only rescue clause")),
            }
        }

        let mut resbodies = Vec::with_capacity(rest.len());
        for resbody in &rest {
            let resbody = some(resbody);
            // _, rb_args, rb_body, *rb_rest = resbody
            let (rb_args, rb_body, rb_rest_empty) = match resbody {
                Some(Element::Sexp(sexp)) => (sexp.nth(1), sexp.nth(2), sexp.elements.len() <= 3),
                _ => (None, None, true),
            };
            if simple {
                simple = is_only(rb_args, "array");
            }
            if simple {
                simple = rb_rest_empty && truthy(rb_body);
                // rb_body.node_type: nil through method_missing for a sexp.
                if simple && !matches!(rb_body, Some(Element::Sexp(_))) {
                    return Err(no_method_error("node_type", receiver_text(rb_body)));
                }
            }
            resbodies.push(self.process(resbody)?);
        }

        let resbodies_joined = join(&resbodies, "\n")?;
        if let Some(els) = els {
            let body = indent(Some(&body))?;
            let els = indent(Some(&els))?;
            Ok(interpolate!(body, "\n", resbodies_joined, "\nelse\n", els))
        } else if simple {
            let first = resbodies.first().cloned().flatten().unwrap_or_default();
            check_regexp_target(&first)?;
            let resbody = Code { bytes: join_first_line_break(&first.bytes), encoding: first.encoding };
            Ok(interpolate!(body, " ", resbody))
        } else {
            let body = indent(Some(&body))?;
            Ok(interpolate!(body, "\n", resbodies_joined))
        }
    }

    /// `Ruby2Ruby#process_return`.
    fn process_return(&mut self, exp: &Sexp<'t>) -> Result<Code> {
        let rhs = exp.nth(1);
        if !truthy(rhs) {
            return Ok(Code::from("return"));
        }
        let rhs_type = sexp_type(rhs)?;
        let mut rhs = self.process(rhs)?;
        if is_symbol_in(rhs_type, ASSIGN_NODES) {
            rhs = Some(interpolate!("(", rhs, ")"));
        }
        Ok(interpolate!("return ", rhs))
    }

    /// `Ruby2Ruby#process_safe_attrasgn`.
    fn process_safe_attrasgn(&mut self, exp: &Sexp<'t>) -> Result<Code> {
        let receiver = self.process(exp.nth(1))?;
        let mut rest = exp.rest(3).to_vec();
        let rhs = rest.pop();
        let args = rest.pop();
        let rhs = rhs.as_ref().and_then(some);
        let args = args.as_ref().and_then(some);
        if truthy(args) {
            return Err(runtime_error(format!("dunno what to do: {}", inspect_element(self.tree, args))));
        }
        let name = to_s_element(self.tree, exp.nth(2))?;
        check_regexp_target(&name)?;
        let name = Code { bytes: remove_equals_at_end_of_line(&name.bytes), encoding: name.encoding };
        if truthy(rhs) && !is_only(rhs, "arglist") {
            let rhs = self.process(rhs)?;
            Ok(interpolate!(receiver, "&.", name, " = ", rhs))
        } else {
            Err(runtime_error(format!("dunno what to do: {}", inspect_element(self.tree, rhs))))
        }
    }

    /// `Ruby2Ruby#process_safe_op_asgn`.
    fn process_safe_op_asgn(&mut self, exp: &Sexp<'t>) -> Result<Code> {
        let lhs = self.process(exp.nth(1))?;
        let rhs = self.process(exp.nth(2))?;
        let index = to_s_element(self.tree, exp.nth(3))?;
        let op = to_s_element(self.tree, exp.nth(4))?;
        Ok(interpolate!(lhs, "&.", index, " ", op, "= ", rhs))
    }

    /// `Ruby2Ruby#process_sclass`.
    fn process_sclass(&mut self, exp: &Sexp<'t>) -> Result<Code> {
        let recv = self.process(exp.nth(1))?;
        let mut block = vec![Element::Symbol(Symbol::named("block"))];
        block.extend(exp.rest(2).iter().cloned());
        let block = self.process_block(&Sexp::new(block))?;
        let block = indent(Some(&block))?;
        Ok(interpolate!("class << ", recv, "\n", block, "\nend"))
    }

    /// `Ruby2Ruby#process_splat`.
    fn process_splat(&mut self, exp: &Sexp<'t>) -> Result<Code> {
        match exp.nth(1) {
            None => Ok(Code::from("*")),
            arg => {
                let arg = self.process(arg)?;
                Ok(interpolate!("*", arg))
            }
        }
    }

    /// `Ruby2Ruby#process_super`.
    fn process_super(&mut self, exp: &Sexp<'t>) -> Result<Code> {
        let mut args = Vec::new();
        for arg in exp.rest(1) {
            args.push(self.process(some(arg))?);
        }
        let joined = join(&args, ", ")?;
        Ok(interpolate!("super(", joined, ")"))
    }

    /// `Ruby2Ruby#process_svalue`.
    fn process_svalue(&mut self, exp: &Sexp<'t>) -> Result<Code> {
        let mut args = Vec::new();
        for arg in exp.rest(1) {
            args.push(self.process(some(arg))?);
        }
        join(&args, ", ")
    }

    /// `Ruby2Ruby#process_to_ary`.
    fn process_to_ary(&mut self, exp: &Sexp<'t>) -> Result<Code> {
        Ok(self.process(exp.nth(1))?.unwrap_or_default())
    }

    /// `Ruby2Ruby#process_undef`.
    fn process_undef(&mut self, exp: &Sexp<'t>) -> Result<Code> {
        let name = self.process(exp.nth(1))?;
        Ok(interpolate!("undef ", name))
    }

    /// `Ruby2Ruby#process_valias`.
    fn process_valias(&mut self, exp: &Sexp<'t>) -> Result<Code> {
        let lhs = to_s_element(self.tree, exp.nth(1))?;
        let rhs = to_s_element(self.tree, exp.nth(2))?;
        Ok(interpolate!("alias ", lhs, " ", rhs))
    }

    /// `Ruby2Ruby#process_when`.
    fn process_when(&mut self, exp: &Sexp<'t>) -> Result<Code> {
        let Some(cond) = self.process(exp.nth(1))? else {
            return Err(no_method_error("[]", "nil"));
        };
        let cond = cond.slice(1, -2);
        let mut rhs = Vec::new();
        for sexp in exp.rest(2).iter().filter(|sexp| !matches!(sexp, Element::Nil)) {
            let processed = self.process(Some(sexp))?;
            rhs.push(Some(indent(processed.as_ref())?));
        }
        if rhs.is_empty() {
            rhs.push(Some(indent(Some(&Code::from("# do nothing")))?));
        }
        let rhs = chomp(&join(&rhs, "\n")?);
        Ok(interpolate!("when ", cond, " then\n", rhs))
    }

    /// `Ruby2Ruby#process_yield`.
    fn process_yield(&mut self, exp: &Sexp<'t>) -> Result<Code> {
        let mut args = Vec::new();
        for arg in exp.rest(1) {
            args.push(self.process(some(arg))?);
        }
        if args.is_empty() {
            Ok(Code::from("yield"))
        } else {
            let joined = join(&args, ", ")?;
            Ok(interpolate!("yield(", joined, ")"))
        }
    }

    // ---------------------------------------------------------------------
    // Utility methods

    /// `Ruby2Ruby#cond_loop`: a `while`/`until` loop, `begin ... end while`
    /// when the condition is checked after the body.
    fn cond_loop(&mut self, exp: &Sexp<'t>, name: &str) -> Result<Code> {
        let cond = self.process(exp.nth(1))?;
        let body = self.process(exp.nth(2))?;
        let head_controlled = truthy(exp.nth(3));

        let body = match body {
            Some(body) => Some(chomp(&indent(Some(&body))?)),
            None => None,
        };

        let mut code = Vec::new();
        if head_controlled {
            code.push(Some(interpolate!(name, " ", cond, " do")));
            if body.is_some() {
                code.push(body);
            }
            code.push(Some(Code::from("end")));
        } else {
            code.push(Some(Code::from("begin")));
            if body.is_some() {
                code.push(body);
            }
            code.push(Some(interpolate!("end ", name, " ", cond)));
        }
        join(&code, "\n")
    }

    /// `Ruby2Ruby#parenthesize`: parens unless the parent's type makes
    /// them unnecessary.
    fn parenthesize(&self, exp: Code) -> Result<Code> {
        let bare = match self.context_at(1) {
            None => true,
            Some(parent) => parent.is_any(&["defn", "defs", "class", "sclass", "if", "iter", "resbody", "when", "while"]),
        };
        if bare {
            Ok(exp)
        } else {
            Ok(interpolate!("(", exp, ")"))
        }
    }

    /// `Ruby2Ruby#util_dthing`: the inside of an interpolated string,
    /// symbol, regexp or command.
    fn util_dthing(&mut self, dthing_type: DthingType, exp: &Sexp<'t>) -> Result<Code> {
        let mut result = dthing_escape(dthing_type, exp.nth(1))?;
        for pt in exp.rest(2) {
            let pt = some(pt);
            if type_is(pt, "str")? {
                let last = match pt {
                    Some(Element::Sexp(sexp)) => sexp.last(),
                    _ => None,
                };
                let escaped = dthing_escape(dthing_type, last)?;
                result.push_code(&escaped)?;
            } else if type_is(pt, "evstr")? {
                let code = self.process(pt)?;
                result = interpolate!(result, "#{", code, "}");
            } else {
                return Err(runtime_error(format!("unknown type: {}", inspect_element(self.tree, pt))));
            }
        }
        Ok(result)
    }

    /// `Ruby2Ruby#util_module_or_class`: the name, superclass and body of
    /// a class or module, ending in `end`.
    fn util_module_or_class(&mut self, exp: &Sexp<'t>, is_class: bool) -> Result<Code> {
        let name = exp.nth(1);
        let mut body: &[Element<'t>] = exp.rest(2);
        let mut superk = None;
        if is_class && !body.is_empty() {
            superk = some(&body[0]);
            body = &body[1..];
        }

        let name = match name {
            Some(Element::Sexp(_)) => self.process(name)?.unwrap_or_default(),
            other => to_s_element(self.tree, other)?,
        };
        let mut result = name;

        if truthy(superk) {
            if let Some(superk) = self.process(superk)? {
                result = interpolate!(result, " < ", superk);
            }
        }
        result.push_str("\n");

        let mut processed = Vec::with_capacity(body.len());
        for sexp in body {
            let Some(code) = self.process(some(sexp))? else {
                return Err(no_method_error("chomp", "nil"));
            };
            processed.push(Some(chomp(&code)));
        }
        if !processed.is_empty() {
            let body = indent(Some(&join(&processed, "\n\n")?))?;
            result = interpolate!(result, body, "\n");
        }
        Ok(interpolate!(result, "end"))
    }
}

/// `Ruby2Ruby#rewrite_call`: `recv.!` without arguments becomes `not`.
fn rewrite_call(exp: Sexp<'_>) -> Sexp<'_> {
    let is_not = matches!(exp.nth(2), Some(Element::Symbol(symbol)) if symbol.is("!")) && exp.rest(3).is_empty();
    if !is_not {
        return exp;
    }
    let recv = exp.elements.get(1).cloned().unwrap_or(Element::Nil);
    Sexp::new(vec![Element::Symbol(Symbol::named("not")), recv])
}

/// `Ruby2Ruby#rewrite_if`: `if not c` becomes `if c` with the branches
/// swapped.
fn rewrite_if(exp: Sexp<'_>) -> Result<Sexp<'_>> {
    let c = exp.nth(1);
    if !type_is(c, "not")? {
        return Ok(exp);
    }
    let nc = as_sexp(c.expect("a sexp")).elements.get(1).cloned().unwrap_or(Element::Nil);
    let t = exp.elements.get(2).cloned().unwrap_or(Element::Nil);
    let f = exp.elements.get(3).cloned().unwrap_or(Element::Nil);
    Ok(Sexp::new(vec![Element::Symbol(Symbol::named("if")), nc, f, t]))
}

/// `Ruby2Ruby#rewrite_until`: `until not c` becomes `while c`.
fn rewrite_until(exp: Sexp<'_>) -> Result<Sexp<'_>> {
    rewrite_negated_loop(exp, "while")
}

/// `Ruby2Ruby#rewrite_while`: `while not c` becomes `until c`.
fn rewrite_while(exp: Sexp<'_>) -> Result<Sexp<'_>> {
    rewrite_negated_loop(exp, "until")
}

/// The loop with condition `not c` as the opposite loop on `c`.
fn rewrite_negated_loop<'t>(exp: Sexp<'t>, opposite: &'static str) -> Result<Sexp<'t>> {
    let c = exp.nth(1);
    if !type_is(c, "not")? {
        return Ok(exp);
    }
    let nc = as_sexp(c.expect("a sexp")).elements.get(1).cloned().unwrap_or(Element::Nil);
    let mut elements = vec![Element::Symbol(Symbol::named(opposite)), nc];
    elements.extend(exp.rest(2).iter().cloned());
    Ok(Sexp::new(elements))
}

/// `Ruby2Ruby#process_str`: `String#dump` of the string.
fn process_str(exp: &Sexp<'_>) -> Result<Code> {
    match exp.nth(1) {
        Some(Element::Value(Value::String(string))) => Ok(dump(&string.bytes, string.encoding)),
        other => Err(no_method_error("dump", receiver_text(other))),
    }
}

/// `Ruby2Ruby#process_xstr`.
fn process_xstr(exp: &Sexp<'_>) -> Result<Code> {
    let dumped = process_str(exp)?;
    let inner = dumped.slice(1, -2);
    Ok(interpolate!("`", inner, "`"))
}

/// The pattern of `process_defn`'s first `when`:
/// `q(:defn, atom, t(:args), q(:ivar, atom))`.
fn is_ivar_reader(sexp: &Sexp<'_>) -> bool {
    matches!(sexp.elements.as_slice(), [Element::Symbol(defn), name, Element::Sexp(args), Element::Sexp(ivar)]
        if defn.is("defn") && is_atom(name) && args.is_type("args")
            && matches!(ivar.elements.as_slice(), [Element::Symbol(kind), value] if kind.is("ivar") && is_atom(value)))
}

/// The pattern of `process_defn`'s second `when`:
/// `q(:defn, atom, t(:args), q(:iasgn, atom, q(:lvar, atom)))`.
fn is_ivar_writer(sexp: &Sexp<'_>) -> bool {
    matches!(sexp.elements.as_slice(), [Element::Symbol(defn), name, Element::Sexp(args), Element::Sexp(iasgn)]
        if defn.is("defn") && is_atom(name) && args.is_type("args")
            && matches!(iasgn.elements.as_slice(), [Element::Symbol(kind), ivar, Element::Sexp(lvar)]
                if kind.is("iasgn") && is_atom(ivar)
                    && matches!(lvar.elements.as_slice(), [Element::Symbol(kind), value] if kind.is("lvar") && is_atom(value))))
}

/// `Sexp::Matcher#=~`: the pattern is satisfied by `sexp` or by any sexp
/// below it (`match_subs?` is true).
fn matches_anywhere(sexp: &Sexp<'_>, pattern: &dyn Fn(&Sexp<'_>) -> bool) -> bool {
    pattern(sexp)
        || sexp.elements.iter().any(|element| matches!(element, Element::Sexp(sub) if matches_anywhere(sub, pattern)))
}

/// `Sexp::Atom#satisfy?`: anything but a sexp.
fn is_atom(element: &Element<'_>) -> bool {
    !matches!(element, Element::Sexp(_))
}

/// `Sexp#value` (the last element of a sexp of at most two elements) of a
/// `lit` sexp.
fn sexp_value<'a, 't>(element: Option<&'a Element<'t>>) -> Result<Option<&'a Element<'t>>> {
    match element {
        Some(Element::Sexp(sexp)) if sexp.elements.len() > 2 => Err(runtime_error("multi item sexp".to_string())),
        Some(Element::Sexp(sexp)) => Ok(sexp.last()),
        other => Err(no_method_error("value", receiver_text(other))),
    }
}

/// The `type` argument of `Ruby2Ruby#dthing_escape`.
#[derive(Clone, Copy, Debug)]
enum DthingType {
    Dregx,
    Dstr,
    Dsym,
    Dxstr,
}

/// `Ruby2Ruby#dthing_escape`: a literal part of an interpolated string as
/// it is written inside the delimiters.
fn dthing_escape(dthing_type: DthingType, lit: Option<&Element<'_>>) -> Result<Code> {
    let (method, string) = match dthing_type {
        DthingType::Dregx | DthingType::Dxstr => ("gsub", lit),
        DthingType::Dstr | DthingType::Dsym => ("dump", lit),
    };
    let string = match string {
        Some(Element::Value(Value::String(string))) => Code::new(string.bytes.clone(), string.encoding),
        Some(Element::Text(code)) => code.clone(),
        other => return Err(no_method_error(method, receiver_text(other))),
    };
    match dthing_type {
        DthingType::Dregx => {
            check_regexp_target(&string)?;
            Ok(Code { bytes: escape_slashes(&string.bytes), encoding: string.encoding })
        }
        DthingType::Dstr | DthingType::Dsym => {
            let dumped = dump(&string.bytes, string.encoding.unwrap_or(UTF_8));
            Ok(dumped.slice(1, -2).unwrap_or_default())
        }
        DthingType::Dxstr => {
            check_regexp_target(&string)?;
            Ok(Code { bytes: replace_backticks_with_prematch(&string.bytes), encoding: string.encoding })
        }
    }
}

/// `Ruby2Ruby#re_opt`: the regexp flags for a numeric code (bits 0..8;
/// `Regexp::CODES` is `{2=>"x", 1=>"i", 4=>"m", 32=>"n", 16=>"u"}`).
fn re_opt(options: &Integer) -> Code {
    let low = options.limbs.first().copied().unwrap_or(0);
    let mut flags = String::new();
    for bit in 0..=8 {
        if low & (1 << bit) != 0 {
            match 1u32 << bit {
                1 => flags.push('i'),
                2 => flags.push('x'),
                4 => flags.push('m'),
                16 => flags.push('u'),
                32 => flags.push('n'),
                _ => {}
            }
        }
    }
    Code::from(flags.as_str())
}

/// The sexp inside an element known to be one.
fn as_sexp<'a, 't>(element: &'a Element<'t>) -> &'a Sexp<'t> {
    match element {
        Element::Sexp(sexp) => sexp,
        _ => unreachable!("find_nodes returns sexps"),
    }
}

/// An element as Ruby2Ruby's `process` sees it: nil as `None`.
fn some<'a, 't>(element: &'a Element<'t>) -> Option<&'a Element<'t>> {
    match element {
        Element::Nil => None,
        other => Some(other),
    }
}

/// `element.sexp_type`: the first element of a sexp; `NoMethodError` for
/// anything else.
fn sexp_type<'a, 't>(element: Option<&'a Element<'t>>) -> Result<Option<&'a Symbol<'t>>> {
    match element {
        Some(Element::Sexp(sexp)) => Ok(sexp.type_symbol()),
        other => Err(no_method_error("sexp_type", receiver_text(other))),
    }
}

/// `element.sexp_type == :name`.
fn type_is(element: Option<&Element<'_>>, name: &str) -> Result<bool> {
    Ok(sexp_type(element)?.is_some_and(|symbol| symbol.is(name)))
}

/// `names.include? sexp_type`.
fn is_symbol_in(sexp_type: Option<&Symbol<'_>>, names: &[&str]) -> bool {
    sexp_type.is_some_and(|symbol| symbol.is_any(names))
}

/// `value == 0` for the numbers the translator writes.
fn is_numeric_zero(value: &Value) -> bool {
    match value {
        Value::Integer(integer) => integer.is_zero(),
        Value::Float(float) => *float == 0.0,
        Value::Rational(rational) => rational.0.is_zero(),
        _ => false,
    }
}

// -------------------------------------------------------------------------
// Exceptions

fn runtime_error(message: String) -> RubyException {
    RubyException { class: "RuntimeError", message }
}

/// `NoMethodError` as Ruby 3.3 words it.
fn no_method_error(method: &str, receiver: &str) -> RubyException {
    RubyException { class: "NoMethodError", message: format!("undefined method `{method}' for {receiver}") }
}

/// A path through Ruby2Ruby that needs Ruby behavior this port does not
/// have, and that no translated tree reaches.
fn not_ported(what: &str) -> RubyException {
    RubyException { class: "NotImplementedError", message: format!("flay_rs does not port {what}") }
}

/// The receiver in a Ruby 3.3 `NoMethodError` message.
fn receiver_text(element: Option<&Element<'_>>) -> &'static str {
    match element {
        None | Some(Element::Nil) => "nil",
        Some(Element::Value(Value::True)) => "true",
        Some(Element::Value(Value::False)) => "false",
        other => match class_name(other) {
            "Symbol" => "an instance of Symbol",
            "String" => "an instance of String",
            "Integer" => "an instance of Integer",
            "Float" => "an instance of Float",
            "Rational" => "an instance of Rational",
            "Complex" => "an instance of Complex",
            "Range" => "an instance of Range",
            "Regexp" => "an instance of Regexp",
            "Array" => "an instance of Array",
            _ => "an instance of Sexp",
        },
    }
}

/// The class of an element.
fn class_name(element: Option<&Element<'_>>) -> &'static str {
    match element {
        None | Some(Element::Nil) => "NilClass",
        Some(Element::Sexp(_)) => "Sexp",
        Some(Element::Symbol(_)) => "Symbol",
        Some(Element::Text(_)) => "String",
        Some(Element::Value(value)) => match value {
            Value::Nil => "NilClass",
            Value::True => "TrueClass",
            Value::False => "FalseClass",
            Value::Symbol(_) => "Symbol",
            Value::String(_) => "String",
            Value::Integer(_) => "Integer",
            Value::Float(_) => "Float",
            Value::Rational(_) => "Rational",
            Value::Complex(_) => "Complex",
            Value::Range(_) => "Range",
            Value::Regexp(_) => "Regexp",
            Value::Array(_) => "Array",
            Value::Sexp(_) => "Sexp",
        },
    }
}

// -------------------------------------------------------------------------
// Strings

/// A Ruby String that Ruby2Ruby builds: its bytes, and the encoding of its
/// non-ASCII bytes (`None` while it has none).
#[derive(Clone, Debug, Default, PartialEq)]
struct Code {
    bytes: Vec<u8>,
    encoding: Option<Encoding>,
}

impl From<&str> for Code {
    fn from(text: &str) -> Self {
        Code { bytes: text.as_bytes().to_vec(), encoding: None }
    }
}

impl Code {
    fn new(bytes: Vec<u8>, encoding: Encoding) -> Self {
        let encoding = if bytes.is_ascii() { None } else { Some(encoding) };
        Code { bytes, encoding }
    }

    fn push_str(&mut self, text: &str) {
        self.bytes.extend_from_slice(text.as_bytes());
    }

    /// Appends `other` as Ruby appends strings: an ASCII-only string takes
    /// the other's encoding; two strings with non-ASCII bytes in different
    /// encodings raise `Encoding::CompatibilityError`.
    fn push_code(&mut self, other: &Code) -> Result<()> {
        match (self.encoding, other.encoding) {
            (Some(mine), Some(theirs)) if mine != theirs => {
                return Err(RubyException {
                    class: "Encoding::CompatibilityError",
                    message: format!("incompatible character encodings: {mine} and {theirs}"),
                });
            }
            (None, Some(theirs)) => self.encoding = Some(theirs),
            _ => {}
        }
        self.bytes.extend_from_slice(&other.bytes);
        Ok(())
    }

    /// The start of each character: UTF-8 sequences for a UTF-8 string,
    /// bytes otherwise.
    fn char_starts(&self) -> Vec<usize> {
        if self.encoding == Some(UTF_8) {
            (0..self.bytes.len()).filter(|index| !matches!(self.bytes[*index], 0x80..=0xbf)).collect()
        } else {
            (0..self.bytes.len()).collect()
        }
    }

    /// `String#size`.
    fn char_count(&self) -> usize {
        self.char_starts().len()
    }

    /// `self[start..finish]` with character indexes, negative ones counting
    /// from the end; `None` (Ruby's nil) when `start` is out of range.
    fn slice(&self, start: i64, finish: i64) -> Option<Code> {
        let starts = self.char_starts();
        let length = starts.len() as i64;
        let start = if start < 0 { start + length } else { start };
        if start < 0 || start > length {
            return None;
        }
        let finish = if finish < 0 { finish + length } else { finish };
        let finish = (finish + 1).min(length).max(start);
        let byte_at = |index: i64| starts.get(index as usize).copied().unwrap_or(self.bytes.len());
        Some(Code::new(self.bytes[byte_at(start)..byte_at(finish)].to_vec(), self.encoding.unwrap_or(UTF_8)))
    }

    /// The bytes as text, for an exception message.
    fn lossy(&self) -> String {
        String::from_utf8_lossy(&self.bytes).into_owned()
    }
}

/// The bytes as text, for an exception message.
impl std::fmt::Display for Code {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&String::from_utf8_lossy(&self.bytes))
    }
}

/// A piece of `"#{a}#{b}"`.
trait Piece {
    fn append_to(&self, code: &mut Code) -> Result<()>;
}

impl Piece for str {
    fn append_to(&self, code: &mut Code) -> Result<()> {
        code.push_str(self);
        Ok(())
    }
}

impl Piece for Code {
    fn append_to(&self, code: &mut Code) -> Result<()> {
        code.push_code(self)
    }
}

/// nil interpolates as "".
impl Piece for Option<Code> {
    fn append_to(&self, code: &mut Code) -> Result<()> {
        match self {
            Some(piece) => code.push_code(piece),
            None => Ok(()),
        }
    }
}

impl<T: Piece + ?Sized> Piece for &T {
    fn append_to(&self, code: &mut Code) -> Result<()> {
        (**self).append_to(code)
    }
}


/// `Array#join(separator)`; nil joins as "".
fn join(parts: &[Option<Code>], separator: &str) -> Result<Code> {
    let mut code = Code::default();
    for (index, part) in parts.iter().enumerate() {
        if index > 0 {
            code.push_str(separator);
        }
        part.append_to(&mut code)?;
    }
    Ok(code)
}

fn join_codes(parts: &[Code], separator: &str) -> Result<Code> {
    let parts: Vec<Option<Code>> = parts.iter().cloned().map(Some).collect();
    join(&parts, separator)
}

/// `Array#join(separator)` of sexp elements: a sexp (an Array) is joined
/// recursively with the same separator, anything else with `to_s`.
fn join_flat(tree: &Tree, elements: &[Element<'_>], separator: &str) -> Result<Code> {
    let mut parts = Vec::with_capacity(elements.len());
    for element in elements {
        parts.push(Some(match element {
            Element::Sexp(sexp) => join_flat(tree, &sexp.elements, separator)?,
            other => to_s_element(tree, Some(other))?,
        }));
    }
    join(&parts, separator)
}

/// Ruby raises `ArgumentError` when a regexp is matched against a string
/// with an invalid byte sequence.
fn check_regexp_target(code: &Code) -> Result<()> {
    if code.encoding == Some(UTF_8) && std::str::from_utf8(&code.bytes).is_err() {
        return Err(RubyException { class: "ArgumentError", message: "invalid byte sequence in UTF-8".to_string() });
    }
    Ok(())
}

/// `Ruby2Ruby#indent`: `@indent` before every line
/// (`s.to_s.split(/\n/)`, which drops trailing empty lines).
fn indent(code: Option<&Code>) -> Result<Code> {
    let Some(code) = code else {
        return Ok(Code::default());
    };
    check_regexp_target(code)?;
    let mut lines: Vec<&[u8]> = code.bytes.split(|byte| *byte == b'\n').collect();
    while lines.last().is_some_and(|line| line.is_empty()) {
        lines.pop();
    }
    let mut bytes = Vec::with_capacity(code.bytes.len() + INDENT.len() * lines.len());
    for (index, line) in lines.iter().enumerate() {
        if index > 0 {
            bytes.push(b'\n');
        }
        bytes.extend_from_slice(INDENT.as_bytes());
        bytes.extend_from_slice(line);
    }
    Ok(Code { bytes, encoding: code.encoding })
}

/// `String#lines`: lines keeping their "\n".
fn lines(bytes: &[u8]) -> Vec<&[u8]> {
    bytes.split_inclusive(|byte| *byte == b'\n').collect()
}

/// `String#strip`: leading and trailing whitespace and NULs removed.
fn strip(code: &Code) -> Code {
    let is_strippable = |byte: &u8| matches!(byte, b'\0' | b' ' | b'\t' | b'\n' | 0x0b | 0x0c | b'\r');
    let start = code.bytes.iter().position(|byte| !is_strippable(byte)).unwrap_or(code.bytes.len());
    let end = code.bytes.iter().rposition(|byte| !is_strippable(byte)).map_or(start, |index| index + 1);
    Code::new(code.bytes[start..end.max(start)].to_vec(), code.encoding.unwrap_or(UTF_8))
}

/// `String#chomp`: one trailing "\r\n", "\n" or "\r" removed.
fn chomp(code: &Code) -> Code {
    let bytes = &code.bytes;
    let end = if bytes.ends_with(b"\r\n") {
        bytes.len() - 2
    } else if bytes.ends_with(b"\n") || bytes.ends_with(b"\r") {
        bytes.len() - 1
    } else {
        bytes.len()
    };
    Code::new(bytes[..end].to_vec(), code.encoding.unwrap_or(UTF_8))
}

/// `String#chomp(suffix)`.
fn chomp_suffix<'a>(bytes: &'a [u8], suffix: &[u8]) -> &'a [u8] {
    bytes.strip_suffix(suffix).unwrap_or(bytes)
}

fn contains(bytes: &[u8], needle: &[u8]) -> bool {
    bytes.windows(needle.len()).any(|window| window == needle)
}

/// `/\A...\z/`-free `/(^|\n)word/`: a line starts with `word`.
fn has_line_starting_with(bytes: &[u8], word: &[u8]) -> bool {
    if bytes.starts_with(word) {
        return true;
    }
    let mut needle = vec![b'\n'];
    needle.extend_from_slice(word);
    contains(bytes, &needle)
}

/// `/^end\z/`: the last line is exactly `word`.
fn is_line_at_end(bytes: &[u8], word: &[u8]) -> bool {
    bytes.ends_with(word) && (bytes.len() == word.len() || bytes[bytes.len() - word.len() - 1] == b'\n')
}

/// `name =~ /SUFFIX$/` for a Symbol name: `suffix` at the end, or before a
/// newline.
fn matches_end_of_line(bytes: &[u8], suffix: &[u8]) -> bool {
    let mut position = 0;
    while let Some(offset) = bytes[position..].windows(suffix.len()).position(|window| window == suffix) {
        let end = position + offset + suffix.len();
        if end == bytes.len() || bytes[end] == b'\n' {
            return true;
        }
        position += offset + 1;
    }
    false
}

/// Ruby's `\s`: space, tab, newline, vertical tab, form feed, carriage
/// return.
fn is_space(byte: u8) -> bool {
    matches!(byte, b' ' | b'\t' | b'\n' | 0x0b | 0x0c | b'\r')
}

/// `code =~ /^\s*$/`: some line holds only whitespace (or the string is
/// empty). `^` does not match after a newline that ends the string.
fn has_blank_line(bytes: &[u8]) -> bool {
    if bytes.is_empty() {
        return true;
    }
    let mut line_start = 0;
    while line_start < bytes.len() {
        let line_end = bytes[line_start..].iter().position(|byte| *byte == b'\n').map_or(bytes.len(), |offset| line_start + offset);
        if bytes[line_start..line_end].iter().all(|byte| is_space(*byte)) {
            return true;
        }
        line_start = line_end + 1;
    }
    false
}

/// `gsub(/\n\s*\n+/, "\n")`: from a newline to the last newline of the
/// whitespace after it becomes one newline.
fn squeeze_blank_lines(bytes: &[u8]) -> Vec<u8> {
    let mut result = Vec::with_capacity(bytes.len());
    let mut position = 0;
    while position < bytes.len() {
        if bytes[position] == b'\n' {
            let run_end = bytes[position + 1..].iter().position(|byte| !is_space(*byte)).map_or(bytes.len(), |offset| position + 1 + offset);
            if let Some(last_newline) = bytes[position + 1..run_end].iter().rposition(|byte| *byte == b'\n') {
                result.push(b'\n');
                position = position + 1 + last_newline + 1;
                continue;
            }
        }
        result.push(bytes[position]);
        position += 1;
    }
    result
}

/// `sub(/\n\s*end\z/, "")`: the final `end` and the whitespace before it,
/// from that whitespace's first newline.
fn remove_trailing_end(bytes: &[u8]) -> Vec<u8> {
    if !bytes.ends_with(b"end") {
        return bytes.to_vec();
    }
    let end_start = bytes.len() - 3;
    let mut run_start = end_start;
    while run_start > 0 && is_space(bytes[run_start - 1]) {
        run_start -= 1;
    }
    match bytes[run_start..end_start].iter().position(|byte| *byte == b'\n') {
        Some(offset) => bytes[..run_start + offset].to_vec(),
        None => bytes.to_vec(),
    }
}

/// `sub(/\(\)$/, "")`: the first `()` at the end of a line removed.
fn remove_empty_parens_at_end_of_line(bytes: &[u8]) -> Vec<u8> {
    let found = (0..bytes.len().saturating_sub(1))
        .find(|index| &bytes[*index..*index + 2] == b"()" && (index + 2 == bytes.len() || bytes[index + 2] == b'\n'));
    match found {
        Some(index) => [&bytes[..index], &bytes[index + 2..]].concat(),
        None => bytes.to_vec(),
    }
}

/// `sub(/=$/, "")`: the first `=` at the end of a line removed.
fn remove_equals_at_end_of_line(bytes: &[u8]) -> Vec<u8> {
    let found = (0..bytes.len()).find(|index| bytes[*index] == b'=' && (index + 1 == bytes.len() || bytes[index + 1] == b'\n'));
    match found {
        Some(index) => [&bytes[..index], &bytes[index + 1..]].concat(),
        None => bytes.to_vec(),
    }
}

/// `sub(/\n\s*/, " ")`: the first newline and the whitespace after it
/// become a space.
fn join_first_line_break(bytes: &[u8]) -> Vec<u8> {
    let Some(newline) = bytes.iter().position(|byte| *byte == b'\n') else {
        return bytes.to_vec();
    };
    let rest = bytes[newline + 1..].iter().position(|byte| !is_space(*byte)).map_or(bytes.len(), |offset| newline + 1 + offset);
    [&bytes[..newline], b" ", &bytes[rest..]].concat()
}

/// `gsub(/(\A|[^\\])\//, '\1\/')`: a `/` not after a backslash gets one.
fn escape_slashes(bytes: &[u8]) -> Vec<u8> {
    let mut result = Vec::with_capacity(bytes.len());
    let mut position = 0;
    while position < bytes.len() {
        if position == 0 && bytes[0] == b'/' {
            result.extend_from_slice(b"\\/");
            position = 1;
        } else if bytes[position] != b'\\' && bytes.get(position + 1) == Some(&b'/') {
            result.push(bytes[position]);
            result.extend_from_slice(b"\\/");
            position += 2;
        } else {
            result.push(bytes[position]);
            position += 1;
        }
    }
    result
}

/// `gsub(/`/, '\`')`: in a replacement string "\`" is the text before the
/// match, so each backtick becomes everything before it.
fn replace_backticks_with_prematch(bytes: &[u8]) -> Vec<u8> {
    let mut result = Vec::with_capacity(bytes.len());
    for (index, byte) in bytes.iter().enumerate() {
        if *byte == b'`' {
            result.extend_from_slice(&bytes[..index]);
        } else {
            result.push(*byte);
        }
    }
    result
}

// -------------------------------------------------------------------------
// Ruby's to_s and inspect

/// `to_s` of an element (what `"#{element}"` interpolates).
fn to_s_element(tree: &Tree, element: Option<&Element<'_>>) -> Result<Code> {
    match element {
        None | Some(Element::Nil) => Ok(Code::default()),
        Some(Element::Symbol(symbol)) => Ok(symbol.to_code()),
        Some(Element::Text(code)) => Ok(code.clone()),
        // Sexp#to_s is inspect.
        Some(Element::Sexp(sexp)) => Ok(inspect_sexp(tree, sexp)),
        Some(Element::Value(value)) => to_s_value(tree, value),
    }
}

/// `"%s" % [x]` where `x` may be nil: "" for nil.
fn to_s_or_nil(tree: &Tree, element: Option<&Element<'_>>) -> Result<Option<Code>> {
    match element {
        None | Some(Element::Nil) => Ok(None),
        other => to_s_element(tree, other).map(Some),
    }
}

/// `to_s` of a tree value.
fn to_s_value(tree: &Tree, value: &Value) -> Result<Code> {
    match value {
        Value::Nil => Ok(Code::default()),
        Value::True => Ok(Code::from("true")),
        Value::False => Ok(Code::from("false")),
        Value::Symbol(id) => {
            let (bytes, encoding) = tree.symbol(*id);
            Ok(Code::new(bytes.to_vec(), encoding))
        }
        Value::String(string) => Ok(Code::new(string.bytes.clone(), string.encoding)),
        Value::Integer(integer) => Ok(Code::from(integer.to_s().as_str())),
        Value::Float(float) => Ok(Code::from(float_to_s(*float).as_str())),
        Value::Rational(rational) => Ok(Code::from(format!("{}/{}", rational.0.to_s(), rational.1.to_s()).as_str())),
        Value::Sexp(id) => Ok(inspect_tree_sexp(tree, *id)),
        // Array#to_s is inspect.
        Value::Array(_) => Ok(inspect_value(tree, value)),
        Value::Complex(_) | Value::Range(_) | Value::Regexp(_) => {
            Err(not_ported(&format!("{}#to_s", class_name(Some(&Element::Value(value))))))
        }
    }
}

/// `inspect` of an element.
fn inspect_element(tree: &Tree, element: Option<&Element<'_>>) -> Code {
    match element {
        None | Some(Element::Nil) => Code::from("nil"),
        Some(Element::Sexp(sexp)) => inspect_sexp(tree, sexp),
        Some(Element::Symbol(symbol)) => inspect_symbol(&symbol.bytes, symbol.encoding),
        Some(Element::Text(code)) => inspect_string(&code.bytes, code.encoding.unwrap_or(UTF_8)),
        Some(Element::Value(value)) => inspect_value(tree, value),
    }
}

/// `Sexp#inspect`: `s(a, b, ...)`.
fn inspect_sexp(tree: &Tree, sexp: &Sexp<'_>) -> Code {
    let parts: Vec<Code> = sexp.elements.iter().map(|element| inspect_element(tree, Some(element))).collect();
    inspect_list("s(", &parts, ")")
}

fn inspect_tree_sexp(tree: &Tree, id: SexpId) -> Code {
    let parts: Vec<Code> = tree.get(id).elements.iter().map(|value| inspect_value(tree, value)).collect();
    inspect_list("s(", &parts, ")")
}

/// The parts joined with ", " between `open` and `close`. Inspect strings
/// never conflict in encoding: non-ASCII ones are all UTF-8 or escaped.
fn inspect_list(open: &str, parts: &[Code], close: &str) -> Code {
    let mut code = Code::from(open);
    for (index, part) in parts.iter().enumerate() {
        if index > 0 {
            code.push_str(", ");
        }
        if code.push_code(part).is_err() {
            code.bytes.extend_from_slice(&part.bytes);
        }
    }
    code.push_str(close);
    code
}

/// `inspect` of a tree value.
fn inspect_value(tree: &Tree, value: &Value) -> Code {
    match value {
        Value::Nil => Code::from("nil"),
        Value::True => Code::from("true"),
        Value::False => Code::from("false"),
        Value::Symbol(id) => {
            let (bytes, encoding) = tree.symbol(*id);
            inspect_symbol(bytes, encoding)
        }
        Value::String(string) => inspect_string(&string.bytes, string.encoding),
        Value::Integer(integer) => Code::from(integer.to_s().as_str()),
        Value::Float(float) => Code::from(float_to_s(*float).as_str()),
        Value::Rational(rational) => Code::from(format!("({}/{})", rational.0.to_s(), rational.1.to_s()).as_str()),
        Value::Complex(complex) => inspect_complex(tree, &complex.0, &complex.1),
        Value::Range(range) => inspect_range(range),
        Value::Regexp(regexp) => inspect_regexp(&regexp.source, regexp.options, regexp.encoding),
        Value::Array(elements) => {
            let parts: Vec<Code> = elements.iter().map(|element| inspect_value(tree, element)).collect();
            inspect_list("[", &parts, "]")
        }
        Value::Sexp(id) => inspect_tree_sexp(tree, *id),
    }
}

/// `Complex#inspect` (`f_format`): `(real+imaginaryi)`, with `*` before
/// the `i` when the imaginary part does not end in a digit.
fn inspect_complex(tree: &Tree, real: &Value, imaginary: &Value) -> Code {
    let mut text = inspect_value(tree, real).lossy();
    let negative = match imaginary {
        Value::Integer(integer) => integer.negative,
        Value::Float(float) => !float.is_nan() && float.is_sign_negative(),
        Value::Rational(rational) => rational.0.negative,
        _ => false,
    };
    text.push(if negative { '-' } else { '+' });
    let magnitude = match imaginary {
        Value::Integer(integer) => Value::integer(Integer::new(false, &integer.limbs)),
        Value::Float(float) => Value::Float(float.abs()),
        Value::Rational(rational) => {
            Value::Rational(Box::new((Integer::new(false, &rational.0.limbs), rational.1.clone())))
        }
        other => other.clone(),
    };
    text.push_str(&inspect_value(tree, &magnitude).lossy());
    if !text.ends_with(|character: char| character.is_ascii_digit()) {
        text.push('*');
    }
    text.push('i');
    Code::from(format!("({text})").as_str())
}

/// `Range#inspect`: the beginning unless it is nil (and the end is not),
/// the end unless it is nil (and the beginning is not).
fn inspect_range(range: &(Option<Integer>, Option<Integer>, bool)) -> Code {
    let (first, last, exclude_end) = range;
    let mut text = String::new();
    if first.is_some() || last.is_none() {
        text.push_str(&first.as_ref().map_or("nil".to_string(), Integer::to_s));
    }
    text.push_str(if *exclude_end { "..." } else { ".." });
    if first.is_none() || last.is_some() {
        text.push_str(&last.as_ref().map_or("nil".to_string(), Integer::to_s));
    }
    Code::from(text.as_str())
}

/// `Symbol#inspect` (`sym_inspect`): `:name` when the name is a valid
/// symbol name that prints as is, otherwise `:"..."` (`String#inspect`).
fn inspect_symbol(bytes: &[u8], encoding: Encoding) -> Code {
    if is_symname(bytes, encoding) {
        let mut code = Code::from(":");
        code.bytes.extend_from_slice(bytes);
        if !bytes.is_ascii() {
            code.encoding = Some(encoding);
        }
        code
    } else {
        // A Symbol whose bytes are all ASCII is US-ASCII, so NUL and other
        // controls show as \x escapes rather than \u.
        let encoding = if bytes.is_ascii() { US_ASCII } else { encoding };
        let inspected = inspect_string(bytes, encoding);
        let mut code = Code::from(":");
        code.bytes.extend_from_slice(&inspected.bytes);
        code.encoding = inspected.encoding;
        code
    }
}

/// The US-ASCII encoding's name.
const US_ASCII: Encoding = "US-ASCII";

/// `rb_str_symname_p`: the name is a valid symbol name, in the default
/// external encoding (UTF-8) unless it is ASCII, without NULs, and every
/// character prints.
fn is_symname(bytes: &[u8], encoding: Encoding) -> bool {
    if encoding != UTF_8 && !bytes.is_ascii() {
        return false;
    }
    if bytes.contains(&0) || symname_type(bytes).is_none() {
        return false;
    }
    match std::str::from_utf8(bytes) {
        Ok(text) => text.chars().all(|character| is_print(character as u32)),
        Err(_) => false,
    }
}

/// Ruby's ID types (`enum ruby_id_types`).
#[derive(Clone, Copy, Debug, PartialEq)]
enum IdType {
    Local,
    Instance,
    Global,
    Attrset,
    Const,
    Class,
    Junk,
}

/// `rb_enc_symname_type` with `IDSET_ATTRSET_FOR_SYNTAX` (a local or
/// constant name may end in `=`): the name's ID type, or `None` when it is
/// not a symbol name. Constants and locals are told apart by an ASCII
/// capital only; both allow the same suffixes, so this never changes the
/// answer.
fn symname_type(name: &[u8]) -> Option<IdType> {
    let attrset_allowed = |id_type: IdType| matches!(id_type, IdType::Local | IdType::Const);
    let at = |index: usize| name.get(index).copied().unwrap_or(0);
    let len = name.len();
    if len == 0 {
        return None;
    }

    // enc_synmane_type_leading_chars: (stop here?, type, bytes read)
    let (stop, mut id_type, nread) = match at(0) {
        0 => return None,
        b'$' => {
            if is_special_global_name(&name[1..]) {
                (true, IdType::Global, len)
            } else {
                (false, IdType::Global, 1)
            }
        }
        b'@' => match at(1) {
            b'@' => (false, IdType::Class, 2),
            _ => (false, IdType::Instance, 1),
        },
        b'<' => match at(1) {
            b'<' => (true, IdType::Junk, 2),
            b'=' => match at(2) {
                b'>' => (true, IdType::Junk, 3),
                _ => (true, IdType::Junk, 2),
            },
            _ => (true, IdType::Junk, 1),
        },
        b'>' => match at(1) {
            b'>' | b'=' => (true, IdType::Junk, 2),
            _ => (true, IdType::Junk, 1),
        },
        b'=' => match at(1) {
            b'~' => (true, IdType::Junk, 2),
            b'=' => match at(2) {
                b'=' => (true, IdType::Junk, 3),
                _ => (true, IdType::Junk, 2),
            },
            _ => return None,
        },
        b'*' => match at(1) {
            b'*' => (true, IdType::Junk, 2),
            _ => (true, IdType::Junk, 1),
        },
        b'+' | b'-' => match at(1) {
            b'@' => (true, IdType::Junk, 2),
            _ => (true, IdType::Junk, 1),
        },
        b'|' | b'^' | b'&' | b'/' | b'%' | b'~' | b'`' => (true, IdType::Junk, 1),
        b'[' => match at(1) {
            b']' => match at(2) {
                b'=' => (true, IdType::Junk, 3),
                _ => (true, IdType::Junk, 2),
            },
            _ => (false, IdType::Junk, 0),
        },
        b'!' => match at(1) {
            b'=' | b'~' => (true, IdType::Junk, 2),
            // JUNK is not in IDSET_ATTRSET_FOR_SYNTAX.
            _ => (true, IdType::Junk, 1),
        },
        first if first.is_ascii_uppercase() => (false, IdType::Const, 0),
        _ => (false, IdType::Local, 0),
    };

    let mut m = nread;
    if !stop {
        if m >= len || (at(m) != b'_' && !at(m).is_ascii_alphabetic() && at(m).is_ascii()) {
            if len > 1 && name[len - 1] == b'=' {
                if let Some(prefix_type) = symname_type(&name[..len - 1]) {
                    if attrset_allowed(prefix_type) {
                        return Some(IdType::Attrset);
                    }
                }
            }
            return None;
        }
        while m < len && is_identchar(at(m)) {
            m += utf8_char_length(&name[m..]);
        }
        if m < len {
            match at(m) {
                b'!' | b'?' => {
                    if matches!(id_type, IdType::Global | IdType::Class | IdType::Instance) {
                        return None;
                    }
                    id_type = IdType::Junk;
                    m += 1;
                    if m + 1 >= len && at(m) == b'=' {
                        if !attrset_allowed(id_type) {
                            return None;
                        }
                        id_type = IdType::Attrset;
                        m += 1;
                    }
                }
                b'=' => {
                    if !attrset_allowed(id_type) {
                        return None;
                    }
                    id_type = IdType::Attrset;
                    m += 1;
                }
                _ => {}
            }
        }
    }
    if m == len {
        Some(id_type)
    } else {
        None
    }
}

/// `is_special_global_name`: `$` followed by one punctuation character,
/// `-` and one identifier character, or digits.
fn is_special_global_name(rest: &[u8]) -> bool {
    let Some(first) = rest.first() else {
        return false;
    };
    let end = if b"~*$?!@/\\;,.=:<>\"&`'+0".contains(first) {
        1
    } else if *first == b'-' {
        match rest.get(1) {
            None => return false,
            Some(next) if is_identchar(*next) => 1 + utf8_char_length(&rest[1..]),
            Some(_) => 1,
        }
    } else if first.is_ascii_digit() {
        rest.iter().take_while(|byte| byte.is_ascii_digit()).count()
    } else {
        return false;
    };
    end == rest.len()
}

/// `is_identchar`: an ASCII letter, digit or `_`, or any non-ASCII byte.
fn is_identchar(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_' || !byte.is_ascii()
}

/// `rb_enc_mbclen` in UTF-8: the length of the character at the start, 1
/// for an invalid byte.
fn utf8_char_length(bytes: &[u8]) -> usize {
    decode_utf8(bytes).map_or(1, |(_, length)| length)
}

/// The UTF-8 character at the start of `bytes` and its length.
fn decode_utf8(bytes: &[u8]) -> Option<(u32, usize)> {
    let length = match bytes.first()? {
        0x00..=0x7f => 1,
        0xc2..=0xdf => 2,
        0xe0..=0xef => 3,
        0xf0..=0xf4 => 4,
        _ => return None,
    };
    let text = std::str::from_utf8(bytes.get(..length)?).ok()?;
    Some((text.chars().next()? as u32, length))
}

/// `rb_enc_isprint` for a character: ASCII 0x20..0x7E, or a non-ASCII
/// Unicode character for which [`unicode_is_print`] holds.
fn is_print(codepoint: u32) -> bool {
    if codepoint < 0x80 {
        (0x20..0x7f).contains(&codepoint)
    } else {
        unicode_is_print(codepoint)
    }
}

/// `[[:print:]]` for a non-ASCII Unicode character, approximated: every
/// character but the C1 controls, the line and paragraph separators,
/// surrogates and noncharacters. Onigmo's table also leaves out unassigned
/// code points and a few format characters.
fn unicode_is_print(codepoint: u32) -> bool {
    !((0x80..=0x9f).contains(&codepoint)
        || codepoint == 0x2028
        || codepoint == 0x2029
        || (0xd800..=0xdfff).contains(&codepoint)
        || (0xfdd0..=0xfdef).contains(&codepoint)
        || codepoint & 0xfffe == 0xfffe)
}

/// `String#inspect` (`rb_str_inspect`) with UTF-8 as the default external
/// encoding.
fn inspect_string(bytes: &[u8], encoding: Encoding) -> Code {
    let unicode = encoding == UTF_8;
    let mut out = Vec::with_capacity(bytes.len() + 2);
    out.push(b'"');
    let mut position = 0;
    while position < bytes.len() {
        let character = if unicode {
            decode_utf8(&bytes[position..])
        } else if encoding == ASCII_8BIT || bytes[position].is_ascii() {
            Some((u32::from(bytes[position]), 1))
        } else {
            None
        };
        let Some((c, length)) = character else {
            out.extend_from_slice(format!("\\x{:02X}", bytes[position]).as_bytes());
            position += 1;
            continue;
        };
        let next = position + length;
        let escaped_interpolation = c == u32::from(b'#') && matches!(bytes.get(next), Some(b'$' | b'@' | b'{'));
        if c == u32::from(b'"') || c == u32::from(b'\\') || escaped_interpolation {
            out.push(b'\\');
            out.extend_from_slice(&bytes[position..next]);
        } else if let Some(escape) = special_escape(c) {
            out.extend_from_slice(escape.as_bytes());
        } else if (unicode && is_print(c) && c != 0x85) || (c < 0x80 && is_print(c)) {
            out.extend_from_slice(&bytes[position..next]);
        } else {
            out.extend_from_slice(escaped_char(c, unicode).as_bytes());
        }
        position = next;
    }
    out.push(b'"');
    Code::new(out, UTF_8)
}

/// The backslash escapes `String#inspect` uses for control characters.
fn special_escape(c: u32) -> Option<&'static str> {
    Some(match c {
        0x0a => "\\n",
        0x0d => "\\r",
        0x09 => "\\t",
        0x0c => "\\f",
        0x0b => "\\v",
        0x08 => "\\b",
        0x07 => "\\a",
        0x1b => "\\e",
        _ => return None,
    })
}

/// `rb_str_buf_cat_escaped_char`.
fn escaped_char(c: u32, unicode: bool) -> String {
    if unicode {
        if c < 0x7f && is_print(c) {
            char::from_u32(c).map(String::from).unwrap_or_default()
        } else if c < 0x10000 {
            format!("\\u{c:04X}")
        } else {
            format!("\\u{{{c:X}}}")
        }
    } else if c < 0x100 {
        format!("\\x{c:02X}")
    } else {
        format!("\\x{{{c:X}}}")
    }
}

/// `String#dump` (`rb_str_dump`): ASCII only, `\u` escapes for UTF-8
/// characters, `\x` for other non-printing bytes.
fn dump(bytes: &[u8], encoding: Encoding) -> Code {
    let utf8 = encoding == UTF_8;
    let mut out = Vec::with_capacity(bytes.len() + 2);
    out.push(b'"');
    let mut position = 0;
    while position < bytes.len() {
        let c = bytes[position];
        position += 1;
        match c {
            b'"' | b'\\' => out.extend_from_slice(&[b'\\', c]),
            b'#' => {
                if matches!(bytes.get(position), Some(b'$' | b'@' | b'{')) {
                    out.push(b'\\');
                }
                out.push(b'#');
            }
            b'\n' => out.extend_from_slice(b"\\n"),
            b'\r' => out.extend_from_slice(b"\\r"),
            b'\t' => out.extend_from_slice(b"\\t"),
            0x0c => out.extend_from_slice(b"\\f"),
            0x0b => out.extend_from_slice(b"\\v"),
            0x08 => out.extend_from_slice(b"\\b"),
            0x07 => out.extend_from_slice(b"\\a"),
            0x1b => out.extend_from_slice(b"\\e"),
            0x20..=0x7e => out.push(c),
            _ => {
                if utf8 && c > 0x7f {
                    if let Some((codepoint, length)) = decode_utf8(&bytes[position - 1..]) {
                        position += length - 1;
                        let escape = if codepoint <= 0xffff { format!("\\u{codepoint:04X}") } else { format!("\\u{{{codepoint:X}}}") };
                        out.extend_from_slice(escape.as_bytes());
                        continue;
                    }
                }
                out.extend_from_slice(format!("\\x{c:02X}").as_bytes());
            }
        }
    }
    out.push(b'"');
    Code { bytes: out, encoding: None }
}

/// `Regexp#inspect` (`rb_reg_desc`) with UTF-8 as the default external
/// encoding: `/source/` with `/` escaped, then the `m`, `i`, `x` and `n`
/// flags.
fn inspect_regexp(source: &[u8], options: u32, encoding: Encoding) -> Code {
    const IGNORECASE: u32 = 1;
    const EXTENDED: u32 = 2;
    const MULTILINE: u32 = 4;
    const NOENCODING: u32 = 32;

    let mut out = vec![b'/'];
    out.extend_from_slice(&regexp_source_text(source, encoding));
    out.push(b'/');
    if options & MULTILINE != 0 {
        out.push(b'm');
    }
    if options & IGNORECASE != 0 {
        out.push(b'i');
    }
    if options & EXTENDED != 0 {
        out.push(b'x');
    }
    if options & NOENCODING != 0 {
        out.push(b'n');
    }
    Code::new(out, encoding)
}

/// `rb_reg_expr_str` with `/` as the terminator: the source as is when
/// every character prints (non-ASCII ones only in the default external
/// encoding) and there is no unescaped `/`; otherwise escaped.
fn regexp_source_text(source: &[u8], encoding: Encoding) -> Vec<u8> {
    let utf8 = encoding == UTF_8;
    let valid = !utf8 || std::str::from_utf8(source).is_ok();
    let needs_escape = !valid
        || source.iter().any(|byte| {
            if byte.is_ascii() {
                *byte == b'/' || !(0x20..0x7f).contains(byte)
            } else {
                !utf8
            }
        });
    if !needs_escape {
        return source.to_vec();
    }

    let mut out = Vec::with_capacity(source.len() + 4);
    let mut position = 0;
    while position < source.len() {
        let byte = source[position];
        if byte == b'\\' && position + 1 < source.len() {
            let next_length = if utf8 { utf8_char_length(&source[position + 1..]) } else { 1 };
            let end = (position + 1 + next_length).min(source.len());
            out.extend_from_slice(&source[position..end]);
            position = end;
        } else if !byte.is_ascii() {
            match if utf8 { decode_utf8(&source[position..]) } else { None } {
                Some((codepoint, length)) => {
                    out.extend_from_slice(escaped_char(codepoint, true).as_bytes());
                    position += length;
                }
                None => {
                    out.extend_from_slice(format!("\\x{byte:02X}").as_bytes());
                    position += 1;
                }
            }
        } else if byte == b'/' {
            out.extend_from_slice(b"\\/");
            position += 1;
        } else if (0x20..0x7f).contains(&byte) || is_space(byte) {
            out.push(byte);
            position += 1;
        } else {
            out.extend_from_slice(format!("\\x{byte:02X}").as_bytes());
            position += 1;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn code(text: &str) -> Code {
        Code::from(text)
    }

    /// `Ruby2Ruby.new.process(sexp.deep_clone)` for each statement of a
    /// source, as Ruby 3.3.14 with ruby2ruby 2.6.2 prints them.
    #[test]
    fn statements_print_as_ruby2ruby_does() {
        let source = b"# c\ndef m\n  1\nend\ncase x\nin {a: 1, **nil} then 1\nin [Integer => y, *rest] then 2\nend\n\
/a#{b}c/io\n`ls #{x} \\`y`\nx = *a\ndef foo(...) = bar(...)\nclass A; end\nfoo(a, b: 1)\n";
        let parsed = crate::parse_source(source, "t.rb", "3.3.14");
        let Ok((tree, Value::Sexp(root))) = &parsed.outcome else { panic!("parsed") };
        let comments = Comments::new(source, tree);
        let printed: Vec<String> = tree
            .each_sexp(*root)
            .map(|sexp| match sexp_to_ruby(tree, &comments, sexp, &tree.get(sexp).elements) {
                Ok(text) => String::from_utf8(text.bytes).unwrap(),
                Err(exception) => format!("{}: {}", exception.class, exception.message),
            })
            .collect();
        assert_eq!(
            printed,
            [
                "# c\ndef m\n  1\nend",
                "case x\nin { a: 1, **nil } then\n  1\nin [Integer => y, *rest] then\n  2\nend",
                "/a#{b}c/i",
                "`ls #{x}  y`",
                "x = *a",
                "def foo(...)\n  bar(...)\nend",
                "class A\nend",
                "foo(a, :b => 1)",
            ]
        );
        // A keyword parameter alone has no process_kwarg.
        let parsed = crate::parse_source(b"def f(k: 1); end\n", "t.rb", "3.3.14");
        let Ok((tree, _)) = &parsed.outcome else { panic!("parsed") };
        let kwarg = (0..tree.sexps.len() as SexpId).find(|id| tree.type_name(*id) == b"kwarg").unwrap();
        let error = sexp_to_ruby(tree, &Comments::default(), kwarg, &tree.get(kwarg).elements).unwrap_err();
        assert_eq!(error.message, "Bug! Unknown node-type :kwarg to Ruby2Ruby");
    }

    #[test]
    fn indent_drops_trailing_empty_lines() {
        assert_eq!(indent(Some(&code("a\n\nb\n\n"))).unwrap().bytes, b"  a\n  \n  b");
        assert_eq!(indent(Some(&code(""))).unwrap().bytes, b"");
        assert_eq!(indent(None).unwrap().bytes, b"");
    }

    #[test]
    fn regexp_emulations_match_ruby() {
        // "a\n" =~ /^$/ is nil in Ruby: ^ does not match at the very end.
        assert!(!has_blank_line(b"a\n"));
        assert!(has_blank_line(b"a\n\nb"));
        assert!(has_blank_line(b""));
        assert!(has_blank_line(b"a\n  \nb"));
        assert_eq!(squeeze_blank_lines(b"a \n \n b"), b"a \n b");
        assert_eq!(squeeze_blank_lines(b"a\n\n\nb\nc"), b"a\nb\nc");
        assert_eq!(remove_trailing_end(b"x\n\n  end"), b"x");
        assert_eq!(remove_trailing_end(b"x end"), b"x end");
        assert_eq!(remove_empty_parens_at_end_of_line(b"foo()\nbar()"), b"foo\nbar()");
        assert_eq!(join_first_line_break(b"rescue\n  x"), b"rescue x");
        // "a/b//c".gsub(/(\A|[^\\])\//, '\1\/') and "ab`cd`e".gsub(/`/, '\`')
        assert_eq!(escape_slashes(b"a/b//c"), br"a\/b\//c");
        assert_eq!(escape_slashes(b"/x"), br"\/x");
        assert_eq!(replace_backticks_with_prematch(b"ab`cd`e"), b"ababcdab`cde");
    }

    #[test]
    fn strip_removes_nuls_too() {
        assert_eq!(strip(&code("\0 a \0")).bytes, b"a");
    }

    #[test]
    fn symbols_inspect_as_ruby_does() {
        let inspect = |name: &str| String::from_utf8(inspect_symbol(name.as_bytes(), UTF_8).bytes).unwrap();
        assert_eq!(inspect("a"), ":a");
        assert_eq!(inspect("a b"), ":\"a b\"");
        assert_eq!(inspect("foo="), ":foo=");
        assert_eq!(inspect("[]="), ":[]=");
        assert_eq!(inspect("é"), ":é");
        assert_eq!(inspect("@a"), ":@a");
        assert_eq!(inspect("$1"), ":$1");
        assert_eq!(inspect("Foo?"), ":Foo?");
        assert_eq!(inspect("a?="), ":\"a?=\"");
        assert_eq!(inspect("$~"), ":$~");
        assert_eq!(inspect("$-w"), ":$-w");
        assert_eq!(inspect("$-"), ":\"$-\"");
        assert_eq!(inspect("!"), ":!");
        assert_eq!(inspect("!x"), ":\"!x\"");
        assert_eq!(inspect("a!="), ":\"a!=\"");
        assert_eq!(inspect("[]?"), ":\"[]?\"");
        assert_eq!(inspect("Foo="), ":Foo=");
        assert_eq!(inspect("@a="), ":\"@a=\"");
        assert_eq!(inspect("["), ":\"[\"");
        // :"\0__detached_thread__" in timeout.rb: a US-ASCII Symbol.
        assert_eq!(inspect("\0a"), ":\"\\x00a\"");
    }

    #[test]
    fn strings_dump_as_ruby_does() {
        assert_eq!(dump("é\x01#{".as_bytes(), UTF_8).bytes, b"\"\\u00E9\\x01\\#{\"");
        assert_eq!(dump(b"\xff", ASCII_8BIT).bytes, br#""\xFF""#);
    }

    #[test]
    fn regexps_inspect_as_ruby_does() {
        let inspect = |source: &str, options| String::from_utf8(inspect_regexp(source.as_bytes(), options, UTF_8).bytes).unwrap();
        assert_eq!(inspect("x", 32), "/x/n");
        assert_eq!(inspect("a/b\\/c", 16), "/a\\/b\\/c/");
        assert_eq!(inspect("é/", 16), "/\\u00E9\\//");
        assert_eq!(inspect("é", 16), "/é/");
        assert_eq!(inspect("\x01/", 0), "/\\x01\\//");
        assert_eq!(inspect("a\nb/", 0), "/a\nb\\//");
    }
}
