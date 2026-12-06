//! `Prism::Translation::RubyParser` (prism 2.1.0, `translation/ruby_parser.rb`)
//! as Flay 2.14.5 uses it: builds the ruby_parser sexp tree for a Prism tree.
//!
//! Flay prepends two methods to the translator's compiler (`TweakIt` in
//! flay.rb): `it` and every local variable read, `_1` included, become
//! `s(:lvar, name)`.
//!
//! Each method here is named after the compiler method it ports and builds
//! the same elements in the same order, with the same `line` on each sexp.
//! Where Ruby would raise, the method returns the exception, and Flay skips
//! the file.

use ruby_prism::{ConstantId, Location, Node, NodeList};

use crate::sexp::{Encoding, Integer, Regexp, RubyString, Tree, Value, ASCII_8BIT, UTF_8};
use crate::RubyException;

type Result<T> = std::result::Result<T, RubyException>;

/// The compiler's `in_def` and `in_pattern` state (`copy_compiler`).
#[derive(Clone, Copy, Debug, Default)]
struct Scope {
    in_def: bool,
    in_pattern: bool,
}

impl Scope {
    fn with_in_def(self, in_def: bool) -> Self {
        Scope { in_def, ..self }
    }

    fn with_in_pattern(self, in_pattern: bool) -> Self {
        Scope { in_pattern, ..self }
    }
}

/// `Regexp::IGNORECASE` and the other option bits.
const IGNORECASE: u32 = 1;
const EXTENDED: u32 = 2;
const MULTILINE: u32 = 4;
const FIXEDENCODING: u32 = 16;
const NOENCODING: u32 = 32;

/// `Regexp#options` for a Prism regular expression node
/// (`RegularExpressionOptions.options(flags)` in prism's node_ext.rb).
macro_rules! regexp_options {
    ($node:expr) => {{
        let node = &$node;
        let mut options = 0;
        if node.is_ignore_case() {
            options |= IGNORECASE;
        }
        if node.is_extended() {
            options |= EXTENDED;
        }
        if node.is_multi_line() {
            options |= MULTILINE;
        }
        if node.is_euc_jp() || node.is_windows_31j() || node.is_utf_8() {
            options |= FIXEDENCODING;
        }
        if node.is_ascii_8bit() {
            options |= NOENCODING;
        }
        options
    }};
}

/// Translates a parsed program; `encoding` is the source's encoding. The
/// file path every sexp carries (`sexp.file`) is kept by [`crate::Flay`].
pub fn translate(program: &Node<'_>, encoding: Encoding) -> Result<(Tree, Value)> {
    let mut translator = Translator { tree: Tree::default(), encoding };
    let root = translator.visit_node(program, Scope::default())?;
    let mut tree = translator.tree;
    tree.finish();
    Ok((tree, root))
}

struct Translator {
    tree: Tree,
    encoding: Encoding,
}

/// One element of `visited` in `visit_interpolated_parts`.
enum Piece {
    Value(Value),
    Space,
}

fn no_method_error(method: &str, receiver: &str) -> RubyException {
    RubyException { class: "NoMethodError", message: format!("undefined method `{method}' for {receiver}") }
}

fn runtime_error(message: &str) -> RubyException {
    RubyException { class: "RuntimeError", message: message.to_string() }
}

impl Translator {
    // ---------------------------------------------------------------------
    // Building sexps

    /// `s(node, *arguments)`: a sexp with the node's first and last line.
    fn s(&mut self, node: &Node<'_>, elements: Vec<Value>) -> Value {
        self.s_at(&node.location(), elements)
    }

    fn s_at(&mut self, location: &Location<'_>, elements: Vec<Value>) -> Value {
        Value::Sexp(self.tree.add(elements, location.start_line(), location.end_line()))
    }

    /// A sexp type, or any other Symbol written in the translator's source.
    fn t(name: &str) -> Value {
        Value::static_symbol(name)
    }

    /// A Symbol from the source, in the source's encoding.
    fn sym(&mut self, bytes: &[u8]) -> Value {
        self.tree.intern(bytes, self.encoding)
    }

    /// `node.name` and other constant-pool Symbols.
    fn name(&mut self, id: &ConstantId<'_>) -> Value {
        self.sym(id.as_slice())
    }

    fn optional_name(&mut self, id: Option<ConstantId<'_>>) -> Value {
        id.map_or(Value::Nil, |id| self.name(&id))
    }

    /// `:"#{prefix}#{name}"` where `name` may be nil.
    fn prefixed_symbol(&mut self, prefix: &str, name: Option<&[u8]>) -> Value {
        let mut bytes = prefix.as_bytes().to_vec();
        bytes.extend_from_slice(name.unwrap_or_default());
        self.sym(&bytes)
    }

    /// `value[index]` for a sexp, or `None` when it is not a sexp or has no
    /// such element.
    fn element(&self, value: &Value, index: usize) -> Option<Value> {
        let id = value.as_sexp()?;
        self.tree.get(id).elements.get(index).cloned()
    }

    /// `value[0] == :type`.
    fn has_type(&self, value: &Value, type_name: &str) -> bool {
        value.as_sexp().is_some_and(|id| self.tree.sexp_type(id).is_some_and(|first| self.tree.is_symbol(first, type_name)))
    }

    /// `target << item` (and `concat`): `target` must be a sexp.
    fn push(&mut self, target: &Value, items: Vec<Value>) -> Result<()> {
        match target {
            Value::Sexp(id) => {
                self.tree.get_mut(*id).elements.extend(items);
                Ok(())
            }
            Value::Array(_) => Err(runtime_error("cannot append to a frozen Array")),
            other => Err(no_method_error("<<", ruby_class_text(other))),
        }
    }

    fn set_line(&mut self, value: &Value, line: i32) {
        if let Some(id) = value.as_sexp() {
            self.tree.get_mut(id).line = line;
        }
    }

    fn set_line_max(&mut self, value: &Value, line_max: i32) {
        if let Some(id) = value.as_sexp() {
            self.tree.get_mut(id).line_max = line_max;
        }
    }

    // ---------------------------------------------------------------------
    // Visiting

    fn visit(&mut self, node: Option<Node<'_>>, scope: Scope) -> Result<Value> {
        match node {
            Some(node) => self.visit_node(&node, scope),
            None => Ok(Value::Nil),
        }
    }

    fn visit_all<'pr>(&mut self, nodes: impl IntoIterator<Item = Node<'pr>>, scope: Scope) -> Result<Vec<Value>> {
        nodes.into_iter().map(|node| self.visit_node(&node, scope)).collect()
    }

    /// `elements.flat_map { |element| visit(element) }`: Arrays (and sexps,
    /// which are Arrays) are spliced in.
    fn visit_flat<'pr>(&mut self, nodes: impl IntoIterator<Item = Node<'pr>>, scope: Scope) -> Result<Vec<Value>> {
        let mut values = Vec::new();
        for node in nodes {
            match self.visit_node(&node, scope)? {
                Value::Array(elements) => values.extend(*elements),
                Value::Sexp(id) => values.extend(self.tree.get(id).elements.clone()),
                other => values.push(other),
            }
        }
        Ok(values)
    }

    fn visit_node(&mut self, node: &Node<'_>, scope: Scope) -> Result<Value> {
        match node {
            Node::AliasMethodNode { .. } => {
                let alias = node.as_alias_method_node().unwrap();
                let new_name = self.visit_node(&alias.new_name(), scope)?;
                let old_name = self.visit_node(&alias.old_name(), scope)?;
                Ok(self.s(node, vec![Self::t("alias"), new_name, old_name]))
            }
            Node::AliasGlobalVariableNode { .. } => {
                let alias = node.as_alias_global_variable_node().unwrap();
                let new_name = self.global_name(&alias.new_name())?;
                let old_name = self.global_name(&alias.old_name())?;
                Ok(self.s(node, vec![Self::t("valias"), new_name, old_name]))
            }
            Node::AlternationPatternNode { .. } => {
                let pattern = node.as_alternation_pattern_node().unwrap();
                let left = self.visit_node(&pattern.left(), scope)?;
                let right = self.visit_node(&pattern.right(), scope)?;
                Ok(self.s(node, vec![Self::t("or"), left, right]))
            }
            Node::AndNode { .. } => {
                let and = node.as_and_node().unwrap();
                self.visit_and_or(node, "and", &and.left(), &and.right(), scope)
            }
            Node::OrNode { .. } => {
                let or = node.as_or_node().unwrap();
                self.visit_and_or(node, "or", &or.left(), &or.right(), scope)
            }
            Node::ArrayNode { .. } => {
                let elements = self.visit_all(node.as_array_node().unwrap().elements().iter(), scope)?;
                let mut sexp = if scope.in_pattern {
                    vec![Self::t("array_pat"), Value::Nil]
                } else {
                    vec![Self::t("array")]
                };
                sexp.extend(elements);
                Ok(self.s(node, sexp))
            }
            Node::ArrayPatternNode { .. } => self.visit_array_pattern_node(node, scope),
            Node::ArgumentsNode { .. } => Err(runtime_error("Cannot visit arguments directly")),
            Node::AssocNode { .. } => {
                let assoc = node.as_assoc_node().unwrap();
                let key = self.visit_node(&assoc.key(), scope)?;
                let value = self.visit_node(&assoc.value(), scope)?;
                Ok(Value::Array(Box::new(vec![key, value])))
            }
            Node::AssocSplatNode { .. } => {
                let splat = node.as_assoc_splat_node().unwrap();
                let sexp = match splat.value() {
                    None => self.s(node, vec![Self::t("kwsplat")]),
                    Some(value) => {
                        let value = self.visit_node(&value, scope)?;
                        self.s(node, vec![Self::t("kwsplat"), value])
                    }
                };
                Ok(Value::Array(Box::new(vec![sexp])))
            }
            Node::BackReferenceReadNode { .. } => {
                let name = node.as_back_reference_read_node().unwrap().name();
                let bytes = name.as_slice();
                let name = self.sym(bytes.strip_prefix(b"$").unwrap_or(bytes));
                Ok(self.s(node, vec![Self::t("back_ref"), name]))
            }
            Node::BeginNode { .. } => self.visit_begin_node(node, scope),
            Node::BlockArgumentNode { .. } => {
                let expression = node.as_block_argument_node().unwrap().expression();
                let mut sexp = vec![Self::t("block_pass")];
                if let Some(expression) = expression {
                    sexp.push(self.visit_node(&expression, scope)?);
                }
                Ok(self.s(node, sexp))
            }
            Node::BlockLocalVariableNode { .. } => Ok(self.name(&node.as_block_local_variable_node().unwrap().name())),
            Node::BlockNode { .. } => Err(no_method_error("expression", "an instance of Prism::BlockNode")),
            Node::BlockParameterNode { .. } => {
                let name = node.as_block_parameter_node().unwrap().name();
                Ok(self.prefixed_symbol("&", name.as_ref().map(ConstantId::as_slice)))
            }
            Node::BlockParametersNode { .. } => self.visit_block_parameters_node(node, scope),
            Node::BreakNode { .. } => {
                let arguments = node.as_break_node().unwrap().arguments();
                self.visit_jump(node, "break", arguments, false, scope)
            }
            Node::NextNode { .. } => {
                let arguments = node.as_next_node().unwrap().arguments();
                self.visit_jump(node, "next", arguments, true, scope)
            }
            Node::ReturnNode { .. } => {
                let arguments = node.as_return_node().unwrap().arguments();
                self.visit_jump(node, "return", arguments, true, scope)
            }
            Node::CallNode { .. } => {
                let call = node.as_call_node().unwrap();
                self.visit_call_node(node, &call, call.name().as_slice(), scope)
            }
            Node::CallOperatorWriteNode { .. } => {
                let write = node.as_call_operator_write_node().unwrap();
                let operator = self.name(&write.binary_operator());
                self.visit_call_write(
                    node,
                    CallWrite {
                        receiver: write.receiver(),
                        call_operator: write.call_operator_loc(),
                        safe_navigation: write.is_safe_navigation(),
                        read_name: write.read_name().as_slice(),
                        write_name: write.write_name().as_slice(),
                        operator,
                        value: write.value(),
                    },
                    scope,
                )
            }
            Node::CallAndWriteNode { .. } => {
                let write = node.as_call_and_write_node().unwrap();
                self.visit_call_write(
                    node,
                    CallWrite {
                        receiver: write.receiver(),
                        call_operator: write.call_operator_loc(),
                        safe_navigation: write.is_safe_navigation(),
                        read_name: write.read_name().as_slice(),
                        write_name: write.write_name().as_slice(),
                        operator: Self::t("&&"),
                        value: write.value(),
                    },
                    scope,
                )
            }
            Node::CallOrWriteNode { .. } => {
                let write = node.as_call_or_write_node().unwrap();
                self.visit_call_write(
                    node,
                    CallWrite {
                        receiver: write.receiver(),
                        call_operator: write.call_operator_loc(),
                        safe_navigation: write.is_safe_navigation(),
                        read_name: write.read_name().as_slice(),
                        write_name: write.write_name().as_slice(),
                        operator: Self::t("||"),
                        value: write.value(),
                    },
                    scope,
                )
            }
            Node::CallTargetNode { .. } => {
                let target = node.as_call_target_node().unwrap();
                let receiver = self.visit_node(&target.receiver(), scope)?;
                let name = self.name(&target.name());
                Ok(self.s(node, vec![Self::t("attrasgn"), receiver, name]))
            }
            Node::CapturePatternNode { .. } => {
                let capture = node.as_capture_pattern_node().unwrap();
                let target = self.visit_node(&capture.target().as_node(), scope)?;
                let value = self.visit_node(&capture.value(), scope)?;
                self.push(&target, vec![value])?;
                Ok(target)
            }
            Node::CaseNode { .. } => {
                let case = node.as_case_node().unwrap();
                let predicate = self.visit(case.predicate(), scope)?;
                let conditions = self.visit_all(case.conditions().iter(), scope)?;
                let else_clause = self.visit(case.else_clause().map(|clause| clause.as_node()), scope)?;
                let mut sexp = vec![Self::t("case"), predicate];
                sexp.extend(conditions);
                sexp.push(else_clause);
                Ok(self.s(node, sexp))
            }
            Node::CaseMatchNode { .. } => {
                let case = node.as_case_match_node().unwrap();
                let predicate = self.visit(case.predicate(), scope)?;
                let conditions = self.visit_all(case.conditions().iter(), scope)?;
                let else_clause = self.visit(case.else_clause().map(|clause| clause.as_node()), scope)?;
                let mut sexp = vec![Self::t("case"), predicate];
                sexp.extend(conditions);
                sexp.push(else_clause);
                Ok(self.s(node, sexp))
            }
            Node::ClassNode { .. } => {
                let class = node.as_class_node().unwrap();
                let name = self.visit_definition_name(&class.constant_path(), &class.name(), scope)?;
                let superclass = self.visit(class.superclass(), scope)?;
                let mut sexp = vec![Self::t("class"), name, superclass];
                sexp.extend(self.visit_definition_body(class.body(), scope.with_in_def(false))?);
                let result = self.s(node, sexp);
                self.tree.add_definition_start(&result, node.location().start());
                Ok(result)
            }
            Node::ModuleNode { .. } => {
                let module = node.as_module_node().unwrap();
                let name = self.visit_definition_name(&module.constant_path(), &module.name(), scope)?;
                let mut sexp = vec![Self::t("module"), name];
                sexp.extend(self.visit_definition_body(module.body(), scope.with_in_def(false))?);
                let result = self.s(node, sexp);
                self.tree.add_definition_start(&result, node.location().start());
                Ok(result)
            }
            Node::ClassVariableReadNode { .. } => {
                let name = self.name(&node.as_class_variable_read_node().unwrap().name());
                Ok(self.s(node, vec![Self::t("cvar"), name]))
            }
            Node::ClassVariableWriteNode { .. } => {
                let write = node.as_class_variable_write_node().unwrap();
                let name = self.name(&write.name());
                let value = self.visit_write_value(&write.value(), scope)?;
                Ok(self.s(node, vec![Self::class_variable_write_type(scope), name, value]))
            }
            Node::ClassVariableOperatorWriteNode { .. } => {
                let write = node.as_class_variable_operator_write_node().unwrap();
                let name = self.name(&write.name());
                let operator = self.name(&write.binary_operator());
                let read = self.s(node, vec![Self::t("cvar"), name.clone()]);
                let value = self.visit_write_value(&write.value(), scope)?;
                let call = self.s(node, vec![Self::t("call"), read, operator, value]);
                Ok(self.s(node, vec![Self::class_variable_write_type(scope), name, call]))
            }
            Node::ClassVariableAndWriteNode { .. } => {
                let write = node.as_class_variable_and_write_node().unwrap();
                let name = self.name(&write.name());
                let value = self.visit_write_value(&write.value(), scope)?;
                self.visit_variable_logical_write(node, "op_asgn_and", "cvar", Self::class_variable_write_type(scope), name, value)
            }
            Node::ClassVariableOrWriteNode { .. } => {
                let write = node.as_class_variable_or_write_node().unwrap();
                let name = self.name(&write.name());
                let value = self.visit_write_value(&write.value(), scope)?;
                self.visit_variable_logical_write(node, "op_asgn_or", "cvar", Self::class_variable_write_type(scope), name, value)
            }
            Node::ClassVariableTargetNode { .. } => {
                let name = self.name(&node.as_class_variable_target_node().unwrap().name());
                Ok(self.s(node, vec![Self::class_variable_write_type(scope), name]))
            }
            Node::ConstantReadNode { .. } => {
                let name = self.name(&node.as_constant_read_node().unwrap().name());
                Ok(self.s(node, vec![Self::t("const"), name]))
            }
            Node::ConstantWriteNode { .. } => {
                let write = node.as_constant_write_node().unwrap();
                let name = self.name(&write.name());
                let value = self.visit_write_value(&write.value(), scope)?;
                Ok(self.s(node, vec![Self::t("cdecl"), name, value]))
            }
            Node::ConstantOperatorWriteNode { .. } => {
                let write = node.as_constant_operator_write_node().unwrap();
                let name = self.name(&write.name());
                let operator = self.name(&write.binary_operator());
                let read = self.s(node, vec![Self::t("const"), name.clone()]);
                let value = self.visit_write_value(&write.value(), scope)?;
                let call = self.s(node, vec![Self::t("call"), read, operator, value]);
                Ok(self.s(node, vec![Self::t("cdecl"), name, call]))
            }
            Node::ConstantAndWriteNode { .. } => {
                let write = node.as_constant_and_write_node().unwrap();
                let name = self.name(&write.name());
                let value = self.visit_node(&write.value(), scope)?;
                self.visit_variable_logical_write(node, "op_asgn_and", "const", Self::t("cdecl"), name, value)
            }
            Node::ConstantOrWriteNode { .. } => {
                let write = node.as_constant_or_write_node().unwrap();
                let name = self.name(&write.name());
                let value = self.visit_node(&write.value(), scope)?;
                self.visit_variable_logical_write(node, "op_asgn_or", "const", Self::t("cdecl"), name, value)
            }
            Node::ConstantTargetNode { .. } => {
                let name = self.name(&node.as_constant_target_node().unwrap().name());
                Ok(self.s(node, vec![Self::t("cdecl"), name]))
            }
            Node::ConstantPathNode { .. } => {
                let path = node.as_constant_path_node().unwrap();
                self.visit_constant_path(node, path.parent(), path.name(), scope)
            }
            Node::ConstantPathWriteNode { .. } => {
                let write = node.as_constant_path_write_node().unwrap();
                let target = self.visit_node(&write.target().as_node(), scope)?;
                let value = self.visit_write_value(&write.value(), scope)?;
                Ok(self.s(node, vec![Self::t("cdecl"), target, value]))
            }
            Node::ConstantPathOperatorWriteNode { .. } => {
                let write = node.as_constant_path_operator_write_node().unwrap();
                let target = self.visit_node(&write.target().as_node(), scope)?;
                let operator = self.name(&write.binary_operator());
                let value = self.visit_write_value(&write.value(), scope)?;
                Ok(self.s(node, vec![Self::t("op_asgn"), target, operator, value]))
            }
            Node::ConstantPathAndWriteNode { .. } => {
                let write = node.as_constant_path_and_write_node().unwrap();
                let target = self.visit_node(&write.target().as_node(), scope)?;
                let value = self.visit_write_value(&write.value(), scope)?;
                Ok(self.s(node, vec![Self::t("op_asgn_and"), target, value]))
            }
            Node::ConstantPathOrWriteNode { .. } => {
                let write = node.as_constant_path_or_write_node().unwrap();
                let target = self.visit_node(&write.target().as_node(), scope)?;
                let value = self.visit_write_value(&write.value(), scope)?;
                Ok(self.s(node, vec![Self::t("op_asgn_or"), target, value]))
            }
            Node::ConstantPathTargetNode { .. } => {
                let target = node.as_constant_path_target_node().unwrap();
                let inner = self.visit_constant_path(node, target.parent(), target.name(), scope)?;
                Ok(self.s(node, vec![Self::t("const"), inner]))
            }
            Node::DefNode { .. } => self.visit_def_node(node, scope),
            Node::DefinedNode { .. } => {
                let value = self.visit_node(&node.as_defined_node().unwrap().value(), scope)?;
                Ok(self.s(node, vec![Self::t("defined"), value]))
            }
            Node::ElseNode { .. } => {
                let statements = node.as_else_node().unwrap().statements();
                self.visit(statements.map(|statements| statements.as_node()), scope)
            }
            Node::EmbeddedStatementsNode { .. } => {
                let statements = node.as_embedded_statements_node().unwrap().statements();
                let mut sexp = vec![Self::t("evstr")];
                if let Some(statements) = statements {
                    sexp.push(self.visit_node(&statements.as_node(), scope)?);
                }
                Ok(self.s(node, sexp))
            }
            Node::EmbeddedVariableNode { .. } => {
                let variable = self.visit_node(&node.as_embedded_variable_node().unwrap().variable(), scope)?;
                Ok(self.s(node, vec![Self::t("evstr"), variable]))
            }
            Node::EnsureNode { .. } => match node.as_ensure_node().unwrap().statements() {
                None => Ok(self.s(node, vec![Self::t("nil")])),
                Some(statements) => self.visit_node(&statements.as_node(), scope),
            },
            Node::ErrorRecoveryNode { .. } => Err(runtime_error("Cannot visit error recovery node directly")),
            Node::FalseNode { .. } => Ok(self.s(node, vec![Self::t("false")])),
            Node::FindPatternNode { .. } => {
                let pattern = node.as_find_pattern_node().unwrap();
                let constant = self.visit_pattern_constant(pattern.constant(), scope)?;
                let left = self.splat_name_symbol(&pattern.left().as_node());
                let requireds = self.visit_all(pattern.requireds().iter(), scope)?;
                let right = self.splat_name_symbol(&pattern.right().as_node());
                let mut sexp = vec![Self::t("find_pat"), constant, left];
                sexp.extend(requireds);
                sexp.push(right);
                Ok(self.s(node, sexp))
            }
            Node::FlipFlopNode { .. } => {
                let flip_flop = node.as_flip_flop_node().unwrap();
                let exclusive = flip_flop.is_exclude_end();
                if let (Some(Node::IntegerNode { .. }), Some(Node::IntegerNode { .. })) =
                    (flip_flop.left(), flip_flop.right())
                {
                    let first = integer_value(&flip_flop.left().unwrap());
                    let last = integer_value(&flip_flop.right().unwrap());
                    return Ok(self.s(node, vec![Self::t("lit"), Value::Range(Box::new((Some(first), Some(last), exclusive)))]));
                }
                let left = self.visit(flip_flop.left(), scope)?;
                let right = self.visit(flip_flop.right(), scope)?;
                let type_name = if exclusive { "flip3" } else { "flip2" };
                Ok(self.s(node, vec![Self::t(type_name), left, right]))
            }
            Node::FloatNode { .. } => {
                let value = node.as_float_node().unwrap().value();
                Ok(self.s(node, vec![Self::t("lit"), Value::Float(value)]))
            }
            Node::ForNode { .. } => {
                let for_node = node.as_for_node().unwrap();
                let collection = self.visit_node(&for_node.collection(), scope)?;
                let index = self.visit_node(&for_node.index(), scope)?;
                let statements = self.visit(for_node.statements().map(|statements| statements.as_node()), scope)?;
                Ok(self.s(node, vec![Self::t("for"), collection, index, statements]))
            }
            Node::ForwardingArgumentsNode { .. } | Node::ForwardingParameterNode { .. } => {
                Ok(self.s(node, vec![Self::t("forward_args")]))
            }
            Node::ForwardingSuperNode { .. } => {
                let block = node.as_forwarding_super_node().unwrap().block();
                let zsuper = self.s(node, vec![Self::t("zsuper")]);
                self.visit_block(node, zsuper, block.map(|block| block.as_node()), scope)
            }
            Node::GlobalVariableReadNode { .. } => {
                let name = self.name(&node.as_global_variable_read_node().unwrap().name());
                Ok(self.s(node, vec![Self::t("gvar"), name]))
            }
            Node::GlobalVariableWriteNode { .. } => {
                let write = node.as_global_variable_write_node().unwrap();
                let name = self.name(&write.name());
                let value = self.visit_write_value(&write.value(), scope)?;
                Ok(self.s(node, vec![Self::t("gasgn"), name, value]))
            }
            Node::GlobalVariableOperatorWriteNode { .. } => {
                let write = node.as_global_variable_operator_write_node().unwrap();
                let name = self.name(&write.name());
                let operator = self.name(&write.binary_operator());
                let read = self.s(node, vec![Self::t("gvar"), name.clone()]);
                // The only operator write that visits its value without
                // visit_write_value.
                let value = self.visit_node(&write.value(), scope)?;
                let call = self.s(node, vec![Self::t("call"), read, operator, value]);
                Ok(self.s(node, vec![Self::t("gasgn"), name, call]))
            }
            Node::GlobalVariableAndWriteNode { .. } => {
                let write = node.as_global_variable_and_write_node().unwrap();
                let name = self.name(&write.name());
                let value = self.visit_write_value(&write.value(), scope)?;
                self.visit_variable_logical_write(node, "op_asgn_and", "gvar", Self::t("gasgn"), name, value)
            }
            Node::GlobalVariableOrWriteNode { .. } => {
                let write = node.as_global_variable_or_write_node().unwrap();
                let name = self.name(&write.name());
                let value = self.visit_write_value(&write.value(), scope)?;
                self.visit_variable_logical_write(node, "op_asgn_or", "gvar", Self::t("gasgn"), name, value)
            }
            Node::GlobalVariableTargetNode { .. } => {
                let name = self.name(&node.as_global_variable_target_node().unwrap().name());
                Ok(self.s(node, vec![Self::t("gasgn"), name]))
            }
            Node::HashNode { .. } => {
                let elements = self.visit_flat(node.as_hash_node().unwrap().elements().iter(), scope)?;
                let mut sexp = vec![Self::t("hash")];
                sexp.extend(elements);
                Ok(self.s(node, sexp))
            }
            Node::KeywordHashNode { .. } => {
                let elements = self.visit_flat(node.as_keyword_hash_node().unwrap().elements().iter(), scope)?;
                let mut sexp = vec![Self::t("hash")];
                sexp.extend(elements);
                Ok(self.s(node, sexp))
            }
            Node::HashPatternNode { .. } => {
                let pattern = node.as_hash_pattern_node().unwrap();
                let constant = self.visit_pattern_constant(pattern.constant(), scope)?;
                let elements = self.visit_flat(pattern.elements().iter(), scope)?;
                let mut sexp = vec![Self::t("hash_pat"), constant];
                sexp.extend(elements);
                match pattern.rest() {
                    Some(rest @ Node::AssocSplatNode { .. }) => {
                        let name = rest.as_assoc_splat_node().unwrap().value().and_then(|value| local_name(&value));
                        let symbol = self.prefixed_symbol("**", name);
                        sexp.push(self.s(&rest, vec![Self::t("kwrest"), symbol]));
                    }
                    Some(rest @ Node::NoKeywordsParameterNode { .. }) => sexp.push(self.visit_node(&rest, scope)?),
                    _ => {}
                }
                Ok(self.s(node, sexp))
            }
            Node::IfNode { .. } => {
                let if_node = node.as_if_node().unwrap();
                let predicate = self.visit_node(&if_node.predicate(), scope)?;
                let statements = self.visit(if_node.statements().map(|statements| statements.as_node()), scope)?;
                let subsequent = self.visit(if_node.subsequent(), scope)?;
                Ok(self.s(node, vec![Self::t("if"), predicate, statements, subsequent]))
            }
            Node::UnlessNode { .. } => {
                let unless = node.as_unless_node().unwrap();
                let predicate = self.visit_node(&unless.predicate(), scope)?;
                let else_clause = self.visit(unless.else_clause().map(|clause| clause.as_node()), scope)?;
                let statements = self.visit(unless.statements().map(|statements| statements.as_node()), scope)?;
                Ok(self.s(node, vec![Self::t("if"), predicate, else_clause, statements]))
            }
            Node::ImaginaryNode { .. } => {
                let value = numeric_value(node);
                Ok(self.s(node, vec![Self::t("lit"), value]))
            }
            Node::ImplicitNode { .. } | Node::ImplicitRestNode { .. } => Ok(Value::Nil),
            Node::InNode { .. } => {
                let in_node = node.as_in_node().unwrap();
                let pattern_node = in_node.pattern();
                let pattern = if let Node::ConstantPathNode { .. } = pattern_node {
                    let path = self.visit_node(&pattern_node, scope)?;
                    self.s(&pattern_node, vec![Self::t("const"), path])
                } else {
                    self.visit_node(&pattern_node, scope.with_in_pattern(true))?
                };
                let mut sexp = vec![Self::t("in"), pattern];
                match in_node.statements() {
                    None => sexp.push(Value::Nil),
                    Some(statements) => sexp.extend(self.visit_all(statements.body().iter(), scope)?),
                }
                Ok(self.s(node, sexp))
            }
            Node::IndexOperatorWriteNode { .. } => {
                let write = node.as_index_operator_write_node().unwrap();
                let operator = self.name(&write.binary_operator());
                self.visit_index_write(
                    node,
                    write.receiver(),
                    write.arguments().map(|arguments| arguments.arguments()),
                    write.block().map(|block| block.as_node()),
                    operator,
                    &write.value(),
                    scope,
                )
            }
            Node::IndexAndWriteNode { .. } => {
                let write = node.as_index_and_write_node().unwrap();
                self.visit_index_write(
                    node,
                    write.receiver(),
                    write.arguments().map(|arguments| arguments.arguments()),
                    write.block().map(|block| block.as_node()),
                    Self::t("&&"),
                    &write.value(),
                    scope,
                )
            }
            Node::IndexOrWriteNode { .. } => {
                let write = node.as_index_or_write_node().unwrap();
                self.visit_index_write(
                    node,
                    write.receiver(),
                    write.arguments().map(|arguments| arguments.arguments()),
                    write.block().map(|block| block.as_node()),
                    Self::t("||"),
                    &write.value(),
                    scope,
                )
            }
            Node::IndexTargetNode { .. } => {
                let target = node.as_index_target_node().unwrap();
                let receiver = self.visit_node(&target.receiver(), scope)?;
                let mut arguments = match target.arguments() {
                    Some(arguments) => self.visit_all(arguments.arguments().iter(), scope)?,
                    None => Vec::new(),
                };
                if let Some(block) = target.block() {
                    arguments.push(self.visit_node(&block.as_node(), scope)?);
                }
                let mut sexp = vec![Self::t("attrasgn"), receiver, Self::t("[]=")];
                sexp.extend(arguments);
                Ok(self.s(node, sexp))
            }
            Node::InstanceVariableReadNode { .. } => {
                let name = self.name(&node.as_instance_variable_read_node().unwrap().name());
                Ok(self.s(node, vec![Self::t("ivar"), name]))
            }
            Node::InstanceVariableWriteNode { .. } => {
                let write = node.as_instance_variable_write_node().unwrap();
                let name = self.name(&write.name());
                let value = self.visit_write_value(&write.value(), scope)?;
                Ok(self.s(node, vec![Self::t("iasgn"), name, value]))
            }
            Node::InstanceVariableOperatorWriteNode { .. } => {
                let write = node.as_instance_variable_operator_write_node().unwrap();
                let name = self.name(&write.name());
                let operator = self.name(&write.binary_operator());
                let read = self.s(node, vec![Self::t("ivar"), name.clone()]);
                let value = self.visit_write_value(&write.value(), scope)?;
                let call = self.s(node, vec![Self::t("call"), read, operator, value]);
                Ok(self.s(node, vec![Self::t("iasgn"), name, call]))
            }
            Node::InstanceVariableAndWriteNode { .. } => {
                let write = node.as_instance_variable_and_write_node().unwrap();
                let name = self.name(&write.name());
                let value = self.visit_node(&write.value(), scope)?;
                self.visit_variable_logical_write(node, "op_asgn_and", "ivar", Self::t("iasgn"), name, value)
            }
            Node::InstanceVariableOrWriteNode { .. } => {
                let write = node.as_instance_variable_or_write_node().unwrap();
                let name = self.name(&write.name());
                let value = self.visit_node(&write.value(), scope)?;
                self.visit_variable_logical_write(node, "op_asgn_or", "ivar", Self::t("iasgn"), name, value)
            }
            Node::InstanceVariableTargetNode { .. } => {
                let name = self.name(&node.as_instance_variable_target_node().unwrap().name());
                Ok(self.s(node, vec![Self::t("iasgn"), name]))
            }
            Node::IntegerNode { .. } => {
                let value = Value::integer(integer_value(node));
                Ok(self.s(node, vec![Self::t("lit"), value]))
            }
            Node::InterpolatedMatchLastLineNode { .. } => {
                let regexp_node = node.as_interpolated_match_last_line_node().unwrap();
                let options = regexp_options!(regexp_node);
                let regexp = self.visit_interpolated_regexp(node, regexp_node.parts(), options, scope)?;
                Ok(self.s(node, vec![Self::t("match"), regexp]))
            }
            Node::InterpolatedRegularExpressionNode { .. } => {
                let regexp_node = node.as_interpolated_regular_expression_node().unwrap();
                let options = regexp_options!(regexp_node);
                self.visit_interpolated_regexp(node, regexp_node.parts(), options, scope)
            }
            Node::InterpolatedStringNode { .. } => {
                let parts = self.visit_interpolated_parts(node.as_interpolated_string_node().unwrap().parts(), scope)?;
                if parts.len() == 1 {
                    let value = parts.into_iter().next().unwrap();
                    Ok(self.s(node, vec![Self::t("str"), value]))
                } else {
                    let mut sexp = vec![Self::t("dstr")];
                    sexp.extend(parts);
                    Ok(self.s(node, sexp))
                }
            }
            Node::InterpolatedSymbolNode { .. } => {
                let parts = self.visit_interpolated_parts(node.as_interpolated_symbol_node().unwrap().parts(), scope)?;
                if parts.len() == 1 {
                    let symbol = self.intern_symbol(parts.into_iter().next().unwrap())?;
                    Ok(self.s(node, vec![Self::t("lit"), symbol]))
                } else {
                    let mut sexp = vec![Self::t("dsym")];
                    sexp.extend(parts);
                    Ok(self.s(node, sexp))
                }
            }
            Node::InterpolatedXStringNode { .. } => {
                let xstring = node.as_interpolated_x_string_node().unwrap();
                let heredoc = xstring.opening_loc().as_slice().starts_with(b"<<");
                let location = if heredoc {
                    match xstring.parts().first() {
                        Some(first) => first.location(),
                        None => return Err(no_method_error("location", "nil")),
                    }
                } else {
                    node.location()
                };
                let parts = self.visit_interpolated_parts(xstring.parts(), scope)?;
                if parts.len() == 1 {
                    let value = parts.into_iter().next().unwrap();
                    Ok(self.s_at(&location, vec![Self::t("xstr"), value]))
                } else {
                    let mut sexp = vec![Self::t("dxstr")];
                    sexp.extend(parts);
                    Ok(self.s_at(&location, sexp))
                }
            }
            // Flay's TweakIt: `it` is a local variable.
            Node::ItLocalVariableReadNode { .. } => Ok(self.s(node, vec![Self::t("lvar"), Self::t("it")])),
            // Prism::Compiler#visit_child_nodes: ItParametersNode has no children.
            Node::ItParametersNode { .. } => Ok(Value::Array(Box::default())),
            Node::KeywordRestParameterNode { .. } => {
                let name = node.as_keyword_rest_parameter_node().unwrap().name();
                Ok(self.prefixed_symbol("**", name.as_ref().map(ConstantId::as_slice)))
            }
            Node::LambdaNode { .. } => {
                let lambda = node.as_lambda_node().unwrap();
                let parameters = self.visit_block_parameters_or_zero(lambda.parameters(), scope)?;
                let lambda_call = self.s(node, vec![Self::t("lambda")]);
                let mut sexp = vec![Self::t("iter"), lambda_call, parameters];
                if let Some(body) = lambda.body() {
                    sexp.push(self.visit_node(&body, scope)?);
                }
                Ok(self.s(node, sexp))
            }
            // Flay's TweakIt: every local variable read is an lvar, `_1` too.
            Node::LocalVariableReadNode { .. } => {
                let name = self.name(&node.as_local_variable_read_node().unwrap().name());
                Ok(self.s(node, vec![Self::t("lvar"), name]))
            }
            Node::LocalVariableWriteNode { .. } => {
                let write = node.as_local_variable_write_node().unwrap();
                let name = self.name(&write.name());
                let value = self.visit_write_value(&write.value(), scope)?;
                Ok(self.s(node, vec![Self::t("lasgn"), name, value]))
            }
            Node::LocalVariableOperatorWriteNode { .. } => {
                let write = node.as_local_variable_operator_write_node().unwrap();
                let name = self.name(&write.name());
                let operator = self.name(&write.binary_operator());
                let read = self.s(node, vec![Self::t("lvar"), name.clone()]);
                let value = self.visit_write_value(&write.value(), scope)?;
                let call = self.s(node, vec![Self::t("call"), read, operator, value]);
                Ok(self.s(node, vec![Self::t("lasgn"), name, call]))
            }
            Node::LocalVariableAndWriteNode { .. } => {
                let write = node.as_local_variable_and_write_node().unwrap();
                let name = self.name(&write.name());
                let value = self.visit_write_value(&write.value(), scope)?;
                self.visit_variable_logical_write(node, "op_asgn_and", "lvar", Self::t("lasgn"), name, value)
            }
            Node::LocalVariableOrWriteNode { .. } => {
                let write = node.as_local_variable_or_write_node().unwrap();
                let name = self.name(&write.name());
                let value = self.visit_write_value(&write.value(), scope)?;
                self.visit_variable_logical_write(node, "op_asgn_or", "lvar", Self::t("lasgn"), name, value)
            }
            Node::LocalVariableTargetNode { .. } => {
                let name = self.name(&node.as_local_variable_target_node().unwrap().name());
                Ok(self.s(node, vec![Self::t("lasgn"), name]))
            }
            Node::MatchLastLineNode { .. } => {
                let regexp_node = node.as_match_last_line_node().unwrap();
                let options = regexp_options!(regexp_node);
                let source = RubyString::new(regexp_node.unescaped(), self.encoding);
                let regexp = regexp_new(source, options)?;
                let literal = self.s(node, vec![Self::t("lit"), regexp]);
                Ok(self.s(node, vec![Self::t("match"), literal]))
            }
            Node::MatchPredicateNode { .. } => {
                let predicate = node.as_match_predicate_node().unwrap();
                self.visit_match(node, &predicate.value(), &predicate.pattern(), scope)
            }
            Node::MatchRequiredNode { .. } => {
                let required = node.as_match_required_node().unwrap();
                self.visit_match(node, &required.value(), &required.pattern(), scope)
            }
            Node::MatchWriteNode { .. } => {
                let call = node.as_match_write_node().unwrap().call();
                let receiver = self.visit(call.receiver(), scope)?;
                let argument = call.arguments().and_then(|arguments| arguments.arguments().first());
                let argument = self.visit(argument, scope)?;
                Ok(self.s(node, vec![Self::t("match2"), receiver, argument]))
            }
            Node::MultiTargetNode { .. } => {
                let target = node.as_multi_target_node().unwrap();
                let targets = self.visit_targets(target.lefts(), target.rest(), target.rights(), scope)?;
                let array = self.s(node, targets);
                Ok(self.s(node, vec![Self::t("masgn"), array]))
            }
            Node::MultiWriteNode { .. } => self.visit_multi_write_node(node, scope),
            Node::NilNode { .. } => Ok(self.s(node, vec![Self::t("nil")])),
            Node::NoBlockParameterNode { .. } => Ok(Self::t("&nil")),
            Node::NoKeywordsParameterNode { .. } => {
                if scope.in_pattern {
                    Ok(self.s(node, vec![Self::t("kwrest"), Self::t("**nil")]))
                } else {
                    Ok(Self::t("**nil"))
                }
            }
            Node::NumberedParametersNode { .. } => Err(runtime_error("Cannot visit numbered parameters directly")),
            Node::NumberedReferenceReadNode { .. } => {
                let number = node.as_numbered_reference_read_node().unwrap().number();
                Ok(self.s(node, vec![Self::t("nth_ref"), Value::integer(Integer::from_i64(i64::from(number)))]))
            }
            Node::OptionalKeywordParameterNode { .. } => {
                let parameter = node.as_optional_keyword_parameter_node().unwrap();
                let name = self.name(&parameter.name());
                let value = self.visit_node(&parameter.value(), scope)?;
                Ok(self.s(node, vec![Self::t("kwarg"), name, value]))
            }
            Node::OptionalParameterNode { .. } => {
                let parameter = node.as_optional_parameter_node().unwrap();
                let name = self.name(&parameter.name());
                let value = self.visit_node(&parameter.value(), scope)?;
                Ok(self.s(node, vec![Self::t("lasgn"), name, value]))
            }
            Node::ParametersNode { .. } => self.visit_parameters_node(node, scope),
            Node::ParenthesesNode { .. } => match node.as_parentheses_node().unwrap().body() {
                None => Ok(self.s(node, vec![Self::t("nil")])),
                Some(body) => self.visit_node(&body, scope),
            },
            Node::PinnedExpressionNode { .. } => {
                let expression = node.as_pinned_expression_node().unwrap().expression();
                self.visit_node(&expression, scope.with_in_pattern(false))
            }
            Node::PinnedVariableNode { .. } => {
                let variable = node.as_pinned_variable_node().unwrap().variable();
                if let Some(read) = variable.as_local_variable_read_node() {
                    let name = read.name();
                    if is_numbered_parameter_name(name.as_slice()) {
                        let name = self.name(&name);
                        return Ok(self.s(node, vec![Self::t("lvar"), name]));
                    }
                }
                self.visit_node(&variable, scope)
            }
            Node::PostExecutionNode { .. } => {
                let statements = node.as_post_execution_node().unwrap().statements();
                self.visit_execution_block(node, "postexe", statements.map(|statements| statements.as_node()), scope)
            }
            Node::PreExecutionNode { .. } => {
                let statements = node.as_pre_execution_node().unwrap().statements();
                self.visit_execution_block(node, "preexe", statements.map(|statements| statements.as_node()), scope)
            }
            Node::ProgramNode { .. } => {
                let statements = node.as_program_node().unwrap().statements();
                self.visit_node(&statements.as_node(), scope)
            }
            Node::RangeNode { .. } => self.visit_range_node(node, scope),
            Node::RationalNode { .. } => {
                let value = numeric_value(node);
                Ok(self.s(node, vec![Self::t("lit"), value]))
            }
            Node::RedoNode { .. } => Ok(self.s(node, vec![Self::t("redo")])),
            Node::RegularExpressionNode { .. } => {
                let regexp_node = node.as_regular_expression_node().unwrap();
                let options = regexp_options!(regexp_node);
                let source = RubyString::new(regexp_node.unescaped(), self.encoding);
                let regexp = regexp_new(source, options)?;
                Ok(self.s(node, vec![Self::t("lit"), regexp]))
            }
            Node::RequiredKeywordParameterNode { .. } => {
                let name = self.name(&node.as_required_keyword_parameter_node().unwrap().name());
                Ok(self.s(node, vec![Self::t("kwarg"), name]))
            }
            Node::RequiredParameterNode { .. } => Ok(self.name(&node.as_required_parameter_node().unwrap().name())),
            Node::RescueModifierNode { .. } => {
                let rescue = node.as_rescue_modifier_node().unwrap();
                let expression = self.visit_node(&rescue.expression(), scope)?;
                let rescue_expression = rescue.rescue_expression();
                let array = self.s(&rescue_expression, vec![Self::t("array")]);
                let value = self.visit_node(&rescue_expression, scope)?;
                let resbody = self.s(&rescue_expression, vec![Self::t("resbody"), array, value]);
                Ok(self.s(node, vec![Self::t("rescue"), expression, resbody]))
            }
            Node::RescueNode { .. } => self.visit_rescue_node(node, scope),
            Node::RestParameterNode { .. } => {
                let name = node.as_rest_parameter_node().unwrap().name();
                Ok(self.prefixed_symbol("*", name.as_ref().map(ConstantId::as_slice)))
            }
            Node::RetryNode { .. } => Ok(self.s(node, vec![Self::t("retry")])),
            Node::SelfNode { .. } => Ok(self.s(node, vec![Self::t("self")])),
            Node::ShareableConstantNode { .. } => {
                let write = node.as_shareable_constant_node().unwrap().write();
                self.visit_node(&write, scope)
            }
            Node::SingletonClassNode { .. } => {
                let singleton = node.as_singleton_class_node().unwrap();
                let expression = self.visit_node(&singleton.expression(), scope)?;
                let mut sexp = vec![Self::t("sclass"), expression];
                if let Some(body) = singleton.body() {
                    sexp.push(self.visit_node(&body, scope.with_in_def(false))?);
                }
                Ok(self.s(node, sexp))
            }
            Node::SourceEncodingNode { .. } => {
                let encoding = self.s(node, vec![Self::t("const"), Self::t("Encoding")]);
                Ok(self.s(node, vec![Self::t("colon2"), encoding, Self::t("UTF_8")]))
            }
            Node::SourceFileNode { .. } => {
                let file = node.as_source_file_node().unwrap();
                let string = RubyString::new(file.filepath(), self.encoding);
                Ok(self.s(node, vec![Self::t("str"), Value::string(string)]))
            }
            Node::SourceLineNode { .. } => {
                let line = node.location().start_line();
                Ok(self.s(node, vec![Self::t("lit"), Value::integer(Integer::from_i64(i64::from(line)))]))
            }
            Node::SplatNode { .. } => match node.as_splat_node().unwrap().expression() {
                None => Ok(self.s(node, vec![Self::t("splat")])),
                Some(expression) => {
                    let expression = self.visit_node(&expression, scope)?;
                    Ok(self.s(node, vec![Self::t("splat"), expression]))
                }
            },
            Node::StatementsNode { .. } => {
                let body = node.as_statements_node().unwrap().body();
                if body.len() <= 1 {
                    self.visit(body.first(), scope)
                } else {
                    let mut sexp = vec![Self::t("block")];
                    sexp.extend(self.visit_all(body.iter(), scope)?);
                    Ok(self.s(node, sexp))
                }
            }
            Node::StringNode { .. } => {
                let string = node.as_string_node().unwrap();
                // Prism's `unescaped` is in the source's encoding; the
                // translator forces only binary.
                let encoding = if string.is_forced_binary_encoding() { ASCII_8BIT } else { self.encoding };
                let value = RubyString::new(string.unescaped(), encoding);
                Ok(self.s(node, vec![Self::t("str"), Value::string(value)]))
            }
            Node::SuperNode { .. } => {
                let super_node = node.as_super_node().unwrap();
                let mut arguments: Vec<Node<'_>> =
                    super_node.arguments().map(|arguments| arguments.arguments().iter().collect()).unwrap_or_default();
                let mut block = super_node.block();
                if let Some(argument @ Node::BlockArgumentNode { .. }) = block {
                    arguments.push(argument);
                    block = None;
                }
                let mut sexp = vec![Self::t("super")];
                sexp.extend(self.visit_all(arguments, scope)?);
                let super_sexp = self.s(node, sexp);
                self.visit_block(node, super_sexp, block, scope)
            }
            Node::SymbolNode { .. } => {
                let symbol = node.as_symbol_node().unwrap();
                if symbol.content_loc().as_slice() == b"!@" {
                    return Ok(self.s(node, vec![Self::t("lit"), Self::t("!@")]));
                }
                let value = self.intern_symbol(Value::string(RubyString::new(symbol.unescaped(), self.encoding)))?;
                Ok(self.s(node, vec![Self::t("lit"), value]))
            }
            Node::TrueNode { .. } => Ok(self.s(node, vec![Self::t("true")])),
            Node::UndefNode { .. } => {
                let names = node.as_undef_node().unwrap().names();
                let mut undefs = Vec::with_capacity(names.len());
                for name in names.iter() {
                    let name = self.visit_node(&name, scope)?;
                    undefs.push(self.s(node, vec![Self::t("undef"), name]));
                }
                if undefs.len() == 1 {
                    Ok(undefs.pop().unwrap())
                } else {
                    let mut sexp = vec![Self::t("block")];
                    sexp.extend(undefs);
                    Ok(self.s(node, sexp))
                }
            }
            Node::UntilNode { .. } => {
                let until = node.as_until_node().unwrap();
                let predicate = self.visit_node(&until.predicate(), scope)?;
                let statements = self.visit(until.statements().map(|statements| statements.as_node()), scope)?;
                let modifier = if until.is_begin_modifier() { Value::False } else { Value::True };
                Ok(self.s(node, vec![Self::t("until"), predicate, statements, modifier]))
            }
            Node::WhileNode { .. } => {
                let while_node = node.as_while_node().unwrap();
                let predicate = self.visit_node(&while_node.predicate(), scope)?;
                let statements = self.visit(while_node.statements().map(|statements| statements.as_node()), scope)?;
                let modifier = if while_node.is_begin_modifier() { Value::False } else { Value::True };
                Ok(self.s(node, vec![Self::t("while"), predicate, statements, modifier]))
            }
            Node::WhenNode { .. } => {
                let when = node.as_when_node().unwrap();
                let mut conditions = vec![Self::t("array")];
                conditions.extend(self.visit_all(when.conditions().iter(), scope)?);
                let conditions = self.s(node, conditions);
                let mut sexp = vec![Self::t("when"), conditions];
                match when.statements() {
                    None => sexp.push(Value::Nil),
                    Some(statements) => sexp.extend(self.visit_all(statements.body().iter(), scope)?),
                }
                Ok(self.s(node, sexp))
            }
            Node::XStringNode { .. } => {
                let xstring = node.as_x_string_node().unwrap();
                let value = RubyString::new(xstring.unescaped(), self.encoding);
                let result = self.s(node, vec![Self::t("xstr"), Value::string(value)]);
                if xstring.opening_loc().as_slice().starts_with(b"<<") {
                    let content = xstring.content_loc();
                    self.set_line(&result, content.start_line());
                    self.set_line_max(&result, content.end_line());
                }
                Ok(result)
            }
            Node::YieldNode { .. } => {
                let arguments = node.as_yield_node().unwrap().arguments();
                let mut sexp = vec![Self::t("yield")];
                if let Some(arguments) = arguments {
                    sexp.extend(self.visit_all(arguments.arguments().iter(), scope)?);
                }
                Ok(self.s(node, sexp))
            }
        }
    }

    // ---------------------------------------------------------------------
    // Ports of the longer compiler methods, in the translator's order

    /// `visit_and_node` / `visit_or_node`: ruby_parser nests `a and b and c`
    /// to the right.
    fn visit_and_or(&mut self, node: &Node<'_>, type_name: &str, left: &Node<'_>, right: &Node<'_>, scope: Scope) -> Result<Value> {
        let left = self.visit_node(left, scope)?;
        if self.has_type(&left, type_name) {
            let mut nest = left.clone();
            while let Some(inner) = self.element(&nest, 2).filter(|inner| self.has_type(inner, type_name)) {
                nest = inner;
            }
            let nest_right = self.element(&nest, 2).unwrap_or(Value::Nil);
            let right = self.visit_node(right, scope)?;
            let replacement = self.s(node, vec![Self::t(type_name), nest_right, right]);
            let nest_id = nest.as_sexp().unwrap();
            let elements = &mut self.tree.get_mut(nest_id).elements;
            while elements.len() < 3 {
                elements.push(Value::Nil);
            }
            elements[2] = replacement;
            Ok(left)
        } else {
            let right = self.visit_node(right, scope)?;
            Ok(self.s(node, vec![Self::t(type_name), left, right]))
        }
    }

    fn visit_array_pattern_node(&mut self, node: &Node<'_>, scope: Scope) -> Result<Value> {
        let pattern = node.as_array_pattern_node().unwrap();
        if pattern.constant().is_none()
            && pattern.requireds().is_empty()
            && pattern.rest().is_none()
            && pattern.posts().is_empty()
        {
            return Ok(self.s(node, vec![Self::t("array_pat")]));
        }
        let constant = self.visit_pattern_constant(pattern.constant(), scope)?;
        let mut elements = vec![Self::t("array_pat"), constant];
        elements.extend(self.visit_all(pattern.requireds().iter(), scope)?);
        let mut line_666 = false;
        match pattern.rest() {
            Some(rest @ Node::SplatNode { .. }) => elements.push(self.splat_name_symbol(&rest)),
            Some(Node::ImplicitRestNode { .. }) => {
                elements.push(Self::t("*"));
                // "This doesn't make any sense at all, but since we're trying
                // to replicate the behavior directly, we'll copy it."
                line_666 = true;
            }
            _ => {}
        }
        elements.extend(self.visit_all(pattern.posts().iter(), scope)?);
        let result = self.s(node, elements);
        if line_666 {
            self.set_line(&result, 666);
        }
        Ok(result)
    }

    /// `:"*#{node.expression&.name}"` for a splat in a pattern.
    fn splat_name_symbol(&mut self, splat: &Node<'_>) -> Value {
        let name = splat.as_splat_node().and_then(|splat| splat.expression()).and_then(|expression| local_name(&expression));
        self.prefixed_symbol("*", name)
    }

    fn visit_begin_node(&mut self, node: &Node<'_>, scope: Scope) -> Result<Value> {
        let begin = node.as_begin_node().unwrap();
        let statements = begin.statements().map(|statements| statements.as_node());
        let rescue_clause = begin.rescue_clause();
        let else_clause = begin.else_clause();
        let ensure_clause = begin.ensure_clause();

        let mut result = match &statements {
            None => self.s(node, vec![Self::t("nil")]),
            Some(statements) => self.visit_node(statements, scope)?,
        };

        if let Some(rescue) = &rescue_clause {
            let rescue_node = rescue.as_node();
            let resbody = self.visit_node(&rescue_node, scope)?;
            result = match &statements {
                Some(statements) => self.s(statements, vec![Self::t("rescue"), result, resbody]),
                None => self.s(&rescue_node, vec![Self::t("rescue"), resbody]),
            };
            let mut current = rescue.subsequent();
            while let Some(subsequent) = current {
                let resbody = self.visit_node(&subsequent.as_node(), scope)?;
                self.push(&result, vec![resbody])?;
                current = subsequent.subsequent();
            }
        }

        if let Some(else_clause) = &else_clause {
            if else_clause.statements().is_some() {
                let value = self.visit_node(&else_clause.as_node(), scope)?;
                self.push(&result, vec![value])?;
            }
        }

        if let Some(ensure) = &ensure_clause {
            let ensure_node = ensure.as_node();
            let ensure_value = self.visit_node(&ensure_node, scope)?;
            result = if statements.is_some() || rescue_clause.is_some() || else_clause.is_some() {
                let location_node = begin
                    .statements()
                    .map(|statements| statements.as_node())
                    .or_else(|| rescue_clause.as_ref().map(|rescue| rescue.as_node()))
                    .or_else(|| else_clause.as_ref().map(|clause| clause.as_node()))
                    .unwrap();
                self.s(&location_node, vec![Self::t("ensure"), result, ensure_value])
            } else {
                self.s(&ensure_node, vec![Self::t("ensure"), ensure_value])
            };
        }

        Ok(result)
    }

    fn visit_block_parameters_node(&mut self, node: &Node<'_>, scope: Scope) -> Result<Value> {
        let parameters = node.as_block_parameters_node().unwrap();
        // With no parameters inside pipes, the args take their lines from
        // the shadow locals, even when those are on other lines.
        let mut shadow_location = true;
        let result = match parameters.parameters() {
            None => self.s(node, vec![Self::t("args")]),
            Some(inner) => {
                shadow_location = false;
                self.visit_node(&inner.as_node(), scope)?
            }
        };

        if parameters.opening_loc().is_some_and(|opening| opening.as_slice() == b"(") {
            self.set_line(&result, parameters.opening_loc().unwrap().start_line());
            if let Some(closing) = parameters.closing_loc() {
                self.set_line_max(&result, closing.end_line());
            }
            shadow_location = false;
        }

        let locals = parameters.locals();
        if !locals.is_empty() {
            let mut shadow = vec![Self::t("shadow")];
            shadow.extend(self.visit_all(locals.iter(), scope)?);
            let shadow = self.s(node, shadow);
            let line = locals.first().unwrap().location().start_line();
            let line_max = locals.last().unwrap().location().end_line();
            self.set_line(&shadow, line);
            self.set_line_max(&shadow, line_max);
            self.push(&result, vec![shadow])?;
            if shadow_location {
                self.set_line(&result, line);
                self.set_line_max(&result, line_max);
            }
        }

        Ok(result)
    }

    /// `visit_break_node`, `visit_next_node` and `visit_return_node`. Only
    /// `next` and `return` wrap a lone splat in `svalue`.
    fn visit_jump(
        &mut self,
        node: &Node<'_>,
        type_name: &str,
        arguments_node: Option<ruby_prism::ArgumentsNode<'_>>,
        svalue: bool,
        scope: Scope,
    ) -> Result<Value> {
        let Some(arguments_node) = arguments_node else {
            return Ok(self.s(node, vec![Self::t(type_name)]));
        };
        let arguments = arguments_node.arguments();
        if arguments.len() == 1 {
            let argument = arguments.first().unwrap();
            let value = if svalue && matches!(argument, Node::SplatNode { .. }) {
                let splat = self.visit_node(&argument, scope)?;
                self.s(node, vec![Self::t("svalue"), splat])
            } else {
                self.visit_node(&argument, scope)?
            };
            Ok(self.s(node, vec![Self::t(type_name), value]))
        } else {
            // `s(node.arguments, :array)` in break; `s(node, :array)` in next
            // and return.
            let mut array = vec![Self::t("array")];
            array.extend(self.visit_all(arguments.iter(), scope)?);
            let array = if type_name == "break" {
                self.s(&arguments_node.as_node(), array)
            } else {
                self.s(node, array)
            };
            Ok(self.s(node, vec![Self::t(type_name), array]))
        }
    }

    fn visit_call_node(&mut self, node: &Node<'_>, call: &ruby_prism::CallNode<'_>, name: &[u8], scope: Scope) -> Result<Value> {
        let arguments: Vec<Node<'_>> = call.arguments().map(|arguments| arguments.arguments().iter().collect()).unwrap_or_default();
        match name {
            b"!~" => {
                // `s(node, :not, visit(node.copy(name: :"=~")))`
                let matched = self.visit_call_node(node, call, b"=~", scope)?;
                return Ok(self.s(node, vec![Self::t("not"), matched]));
            }
            b"=~" if arguments.len() == 1 && call.block().is_none() => {
                let argument = &arguments[0];
                match call.receiver() {
                    Some(receiver @ Node::StringNode { .. }) => {
                        let argument = self.visit_node(argument, scope)?;
                        let receiver = self.visit_node(&receiver, scope)?;
                        return Ok(self.s(node, vec![Self::t("match3"), argument, receiver]));
                    }
                    Some(
                        receiver @ (Node::RegularExpressionNode { .. } | Node::InterpolatedRegularExpressionNode { .. }),
                    ) => {
                        let receiver = self.visit_node(&receiver, scope)?;
                        let argument = self.visit_node(argument, scope)?;
                        return Ok(self.s(node, vec![Self::t("match2"), receiver, argument]));
                    }
                    _ => {}
                }
                if matches!(argument, Node::RegularExpressionNode { .. } | Node::InterpolatedRegularExpressionNode { .. }) {
                    let argument = self.visit_node(argument, scope)?;
                    let receiver = self.visit(call.receiver(), scope)?;
                    return Ok(self.s(node, vec![Self::t("match3"), argument, receiver]));
                }
            }
            _ => {}
        }

        let attribute_write = call.is_attribute_write();
        let type_name = match (attribute_write, call.is_safe_navigation()) {
            (true, true) => "safe_attrasgn",
            (true, false) => "attrasgn",
            (false, true) => "safe_call",
            (false, false) => "call",
        };

        let mut arguments = arguments;
        // `arguments.pop if type == :attrasgn`: not for `safe_attrasgn`.
        let write_value = if type_name == "attrasgn" { arguments.pop() } else { None };
        let mut block = call.block();
        if let Some(argument @ Node::BlockArgumentNode { .. }) = block {
            arguments.push(argument);
            block = None;
        }

        let receiver = self.visit(call.receiver(), scope)?;
        let mut elements = vec![Self::t(type_name), receiver, self.sym(name)];
        elements.extend(self.visit_all(arguments, scope)?);
        let result = self.s(node, elements);
        if let Some(write_value) = write_value {
            let value = self.visit_write_value(&write_value, scope)?;
            self.push(&result, vec![value])?;
        }
        self.visit_block(node, result, block, scope)
    }

    /// `visit_call_operator_write_node`, `visit_call_and_write_node` and
    /// `visit_call_or_write_node`.
    fn visit_call_write(&mut self, node: &Node<'_>, write: CallWrite<'_, '_>, scope: Scope) -> Result<Value> {
        // op_asgn?: `node.call_operator == "::" || (value is a CallNode
        // without parentheses but with arguments)`.
        let double_colon = write.call_operator.as_ref().is_some_and(|operator| operator.as_slice() == b"::");
        let value_is_command_call = write
            .value
            .as_call_node()
            .is_some_and(|call| call.opening_loc().is_none() && call.arguments().is_some());
        let op_asgn = double_colon || value_is_command_call;
        let safe = if write.safe_navigation { "safe_" } else { "" };

        let receiver = self.visit(write.receiver, scope)?;
        if op_asgn {
            let value = self.visit_write_value(&write.value, scope)?;
            let read_name = self.sym(write.read_name);
            Ok(self.s(node, vec![Self::t(&format!("{safe}op_asgn")), receiver, value, read_name, write.operator]))
        } else {
            let write_name = self.sym(write.write_name);
            let value = self.visit_write_value(&write.value, scope)?;
            Ok(self.s(node, vec![Self::t(&format!("{safe}op_asgn2")), receiver, write_name, write.operator, value]))
        }
    }

    fn class_variable_write_type(scope: Scope) -> Value {
        Self::t(if scope.in_def { "cvasgn" } else { "cvdecl" })
    }

    /// `s(node, :op_asgn_and, s(node, :ivar, name), s(node, :iasgn, name, value))`
    /// and the other `&&=`/`||=` writes to variables and constants.
    fn visit_variable_logical_write(
        &mut self,
        node: &Node<'_>,
        type_name: &str,
        read_type: &str,
        write_type: Value,
        name: Value,
        value: Value,
    ) -> Result<Value> {
        let read = self.s(node, vec![Self::t(read_type), name.clone()]);
        let write = self.s(node, vec![write_type, name, value]);
        Ok(self.s(node, vec![Self::t(type_name), read, write]))
    }

    /// The name of a class or module: its Symbol for a plain constant,
    /// otherwise the visited constant path.
    fn visit_definition_name(&mut self, constant_path: &Node<'_>, name: &ConstantId<'_>, scope: Scope) -> Result<Value> {
        if let Node::ConstantReadNode { .. } = constant_path {
            Ok(self.name(name))
        } else {
            self.visit_node(constant_path, scope)
        }
    }

    /// The body elements of a class or module: each statement, or the one
    /// visited body (a `begin` with `rescue`).
    fn visit_definition_body(&mut self, body: Option<Node<'_>>, scope: Scope) -> Result<Vec<Value>> {
        match body {
            None => Ok(Vec::new()),
            Some(Node::StatementsNode { .. }) => {
                let statements = body.unwrap().as_statements_node().unwrap();
                self.visit_all(statements.body().iter(), scope)
            }
            Some(body) => Ok(vec![self.visit_node(&body, scope)?]),
        }
    }

    fn visit_constant_path(&mut self, node: &Node<'_>, parent: Option<Node<'_>>, name: Option<ConstantId<'_>>, scope: Scope) -> Result<Value> {
        let name = self.optional_name(name);
        match parent {
            None => Ok(self.s(node, vec![Self::t("colon3"), name])),
            Some(parent) => {
                let parent = self.visit_node(&parent, scope)?;
                Ok(self.s(node, vec![Self::t("colon2"), parent, name]))
            }
        }
    }

    fn visit_def_node(&mut self, node: &Node<'_>, scope: Scope) -> Result<Value> {
        let def = node.as_def_node().unwrap();
        let name_location = def.name_loc();
        let name = self.sym(name_location.as_slice());
        let mut elements = match def.receiver() {
            None => vec![Self::t("defn"), name],
            Some(receiver) => {
                let receiver = self.visit_node(&receiver, scope)?;
                vec![Self::t("defs"), receiver, name]
            }
        };
        let name_line = name_location.start_line();

        match def.parameters() {
            None => {
                let args = self.s(node, vec![Self::t("args")]);
                self.set_line(&args, name_line);
                elements.push(args);
            }
            Some(parameters) => elements.push(self.visit_node(&parameters.as_node(), scope)?),
        }

        let body_scope = scope.with_in_def(true);
        match def.body() {
            None => elements.push(self.s(node, vec![Self::t("nil")])),
            Some(Node::StatementsNode { .. }) => {
                let statements = def.body().unwrap().as_statements_node().unwrap();
                elements.extend(self.visit_all(statements.body().iter(), body_scope)?);
            }
            Some(body) => elements.push(self.visit_node(&body, body_scope)?),
        }

        let result = self.s(node, elements);
        self.set_line(&result, name_line);
        self.tree.add_definition_start(&result, node.location().start());
        Ok(result)
    }

    /// `visit_index_operator_write_node`, `visit_index_and_write_node` and
    /// `visit_index_or_write_node`.
    #[allow(clippy::too_many_arguments)]
    fn visit_index_write(
        &mut self,
        node: &Node<'_>,
        receiver: Option<Node<'_>>,
        arguments: Option<NodeList<'_>>,
        block: Option<Node<'_>>,
        operator: Value,
        value: &Node<'_>,
        scope: Scope,
    ) -> Result<Value> {
        let arglist = if arguments.is_some() || block.is_some() {
            let mut arglist = vec![Self::t("arglist")];
            if let Some(arguments) = &arguments {
                arglist.extend(self.visit_all(arguments.iter(), scope)?);
            }
            if let Some(block) = &block {
                arglist.push(self.visit_node(block, scope)?);
            }
            self.s(node, arglist)
        } else {
            Value::Nil
        };
        let receiver = self.visit(receiver, scope)?;
        let value = self.visit_write_value(value, scope)?;
        Ok(self.s(node, vec![Self::t("op_asgn1"), receiver, arglist, operator, value]))
    }

    fn visit_interpolated_regexp(&mut self, node: &Node<'_>, parts: NodeList<'_>, options: u32, scope: Scope) -> Result<Value> {
        let parts = self.visit_interpolated_parts(parts, scope)?;
        if parts.len() == 1 {
            let Value::String(source) = parts.into_iter().next().unwrap() else {
                return Err(RubyException { class: "TypeError", message: "no implicit conversion into String".to_string() });
            };
            let regexp = regexp_new(*source, options)?;
            Ok(self.s(node, vec![Self::t("lit"), regexp]))
        } else {
            let mut sexp = vec![Self::t("dregx")];
            sexp.extend(parts);
            if options != 0 {
                sexp.push(Value::integer(Integer::from_i64(i64::from(options))));
            }
            Ok(self.s(node, sexp))
        }
    }

    /// `visit_interpolated_parts`: joins adjacent string content and lifts
    /// string sexps out of `#{}`.
    fn visit_interpolated_parts(&mut self, parts: NodeList<'_>, scope: Scope) -> Result<Vec<Value>> {
        let mut visited: Vec<Piece> = Vec::new();

        for part in parts.iter() {
            let result = self.visit_node(&part, scope)?;
            let evstr_content = if self.has_type(&result, "evstr") {
                self.element(&result, 1).filter(|content| !matches!(content, Value::Nil | Value::False))
            } else {
                None
            };
            if let Some(content) = evstr_content {
                if self.has_type(&content, "str") {
                    visited.push(Piece::Value(content));
                } else if self.has_type(&content, "dstr") {
                    let elements = self.tree.get(content.as_sexp().unwrap()).elements[1..].to_vec();
                    visited.extend(elements.into_iter().map(Piece::Value));
                } else {
                    visited.push(Piece::Value(result));
                }
                visited.push(Piece::Space);
            } else if self.has_type(&result, "dstr") {
                if !visited.is_empty() {
                    if let Some(first @ Node::StringNode { .. }) =
                        part.as_interpolated_string_node().and_then(|string| string.parts().first())
                    {
                        // In the middle of an implicitly concatenated string,
                        // the first part becomes a str sexp, not a String.
                        let first = self.visit_node(&first, scope)?;
                        let id = result.as_sexp().unwrap();
                        let elements = &mut self.tree.get_mut(id).elements;
                        if elements.len() < 2 {
                            elements.resize(2, Value::Nil);
                        }
                        elements[1] = first;
                    }
                }
                let elements = self.tree.get(result.as_sexp().unwrap()).elements[1..].to_vec();
                visited.extend(elements.into_iter().map(Piece::Value));
            } else {
                visited.push(Piece::Value(result));
            }
        }

        #[derive(PartialEq)]
        enum State {
            Beginning,
            StringContent,
            InterpolatedContent,
        }
        let mut state = State::Beginning;
        let mut results: Vec<Value> = Vec::new();

        for index in 0..visited.len() {
            match state {
                State::Beginning => match &visited[index] {
                    Piece::Value(Value::String(string)) => {
                        results.push(Value::String(string.clone()));
                        state = State::StringContent;
                    }
                    Piece::Value(value) if self.has_type(value, "str") => {
                        results.push(self.element(value, 1).unwrap_or(Value::Nil));
                        state = State::StringContent;
                    }
                    piece => {
                        let value = piece_value(piece);
                        results.push(Value::string(RubyString::new(Vec::new(), UTF_8)));
                        results.push(value);
                        state = State::InterpolatedContent;
                    }
                },
                State::StringContent => match &visited[index] {
                    Piece::Space => {}
                    Piece::Value(Value::String(string)) => {
                        results[0] = interpolate(&results[0], &Value::String(string.clone()))?;
                    }
                    Piece::Value(value) if self.has_type(value, "str") => {
                        let content = self.element(value, 1).unwrap_or(Value::Nil);
                        results[0] = interpolate(&results[0], &content)?;
                    }
                    Piece::Value(value) => {
                        results.push(value.clone());
                        state = State::InterpolatedContent;
                    }
                },
                State::InterpolatedContent => match &visited[index] {
                    Piece::Space => {}
                    Piece::Value(value) => {
                        let previous_is_space = matches!(visited[index - 1], Piece::Space);
                        let last = results.last().cloned().unwrap_or(Value::Nil);
                        let joins = !previous_is_space
                            && self.has_type(value, "str")
                            && self.has_type(&last, "str")
                            && self.tree.get(last.as_sexp().unwrap()).line_max == self.tree.line(value.as_sexp().unwrap());
                        if joins {
                            let last_id = last.as_sexp().unwrap();
                            let value_id = value.as_sexp().unwrap();
                            let joined = interpolate(
                                &self.element(&last, 1).unwrap_or(Value::Nil),
                                &self.element(value, 1).unwrap_or(Value::Nil),
                            )?;
                            let line_max = self.tree.get(value_id).line_max;
                            let last_sexp = self.tree.get_mut(last_id);
                            last_sexp.elements[1] = joined;
                            last_sexp.line_max = line_max;
                        } else {
                            results.push(value.clone());
                        }
                    }
                },
            }
        }

        Ok(results)
    }

    /// `visit_match_predicate_node` and `visit_match_required_node`.
    fn visit_match(&mut self, node: &Node<'_>, value: &Node<'_>, pattern: &Node<'_>, scope: Scope) -> Result<Value> {
        let value = self.visit_node(value, scope)?;
        let pattern = self.visit_node(pattern, scope.with_in_pattern(true))?;
        let in_sexp = self.s(node, vec![Self::t("in"), pattern, Value::Nil]);
        Ok(self.s(node, vec![Self::t("case"), value, in_sexp, Value::Nil]))
    }

    /// The `s(node, :array, *targets)` of a multiple assignment.
    fn visit_targets(&mut self, lefts: NodeList<'_>, rest: Option<Node<'_>>, rights: NodeList<'_>, scope: Scope) -> Result<Vec<Value>> {
        let mut targets: Vec<Node<'_>> = lefts.iter().collect();
        if let Some(rest) = rest {
            if !matches!(rest, Node::ImplicitRestNode { .. }) {
                targets.push(rest);
            }
        }
        targets.extend(rights.iter());
        let mut elements = vec![Self::t("array")];
        elements.extend(self.visit_all(targets, scope)?);
        Ok(elements)
    }

    fn visit_multi_write_node(&mut self, node: &Node<'_>, scope: Scope) -> Result<Value> {
        let write = node.as_multi_write_node().unwrap();
        let targets = self.visit_targets(write.lefts(), write.rest(), write.rights(), scope)?;
        let array = self.s(node, targets);
        let value_node = write.value();
        let value = match value_node.as_array_node() {
            Some(array_node) if array_node.opening_loc().is_none() => {
                let elements = array_node.elements();
                if elements.len() == 1 && matches!(elements.first(), Some(Node::SplatNode { .. })) {
                    self.visit_node(&elements.first().unwrap(), scope)?
                } else {
                    self.visit_node(&value_node, scope)?
                }
            }
            _ => {
                let value = self.visit_node(&value_node, scope)?;
                self.s(&value_node, vec![Self::t("to_ary"), value])
            }
        };
        Ok(self.s(node, vec![Self::t("masgn"), array, value]))
    }

    fn visit_parameters_node(&mut self, node: &Node<'_>, scope: Scope) -> Result<Value> {
        let parameters = node.as_parameters_node().unwrap();
        // each_child_node order.
        let mut children: Vec<Node<'_>> = parameters.requireds().iter().collect();
        children.extend(parameters.optionals().iter());
        children.extend(parameters.rest());
        children.extend(parameters.posts().iter());
        children.extend(parameters.keywords().iter());
        children.extend(parameters.keyword_rest());
        children.extend(parameters.block());

        let mut elements = vec![Self::t("args")];
        for child in children {
            let value = if let Node::MultiTargetNode { .. } = child {
                self.visit_destructured_parameter(&child, scope)?
            } else {
                self.visit_node(&child, scope)?
            };
            elements.push(value);
        }
        Ok(self.s(node, elements))
    }

    fn visit_destructured_parameter(&mut self, node: &Node<'_>, scope: Scope) -> Result<Value> {
        let target = node.as_multi_target_node().unwrap();
        let mut children: Vec<Node<'_>> = target.lefts().iter().collect();
        children.extend(target.rest());
        children.extend(target.rights().iter());

        let mut elements = vec![Self::t("masgn")];
        for child in children {
            let value = match child {
                Node::RequiredParameterNode { .. } => self.visit_node(&child, scope)?,
                Node::MultiTargetNode { .. } => self.visit_destructured_parameter(&child, scope)?,
                Node::SplatNode { .. } => self.splat_name_symbol(&child),
                // A bare `raise`.
                _ => return Err(runtime_error("unhandled exception")),
            };
            elements.push(value);
        }
        Ok(self.s(node, elements))
    }

    fn visit_execution_block(&mut self, node: &Node<'_>, type_name: &str, statements: Option<Node<'_>>, scope: Scope) -> Result<Value> {
        let call = self.s(node, vec![Self::t(type_name)]);
        let statements = self.visit(statements, scope)?;
        Ok(self.s(node, vec![Self::t("iter"), call, Value::integer(Integer::from_i64(0)), statements]))
    }

    fn visit_range_node(&mut self, node: &Node<'_>, scope: Scope) -> Result<Value> {
        let range = node.as_range_node().unwrap();
        let exclusive = range.is_exclude_end();
        let literal_bound = |bound: &Option<Node<'_>>| matches!(bound, Some(Node::NilNode { .. } | Node::IntegerNode { .. }));
        let (left, right) = (range.left(), range.right());
        if !scope.in_pattern && literal_bound(&left) && literal_bound(&right) {
            let bound = |bound: &Option<Node<'_>>| match bound {
                Some(integer @ Node::IntegerNode { .. }) => Some(integer_value(integer)),
                _ => None,
            };
            let value = Value::Range(Box::new((bound(&left), bound(&right), exclusive)));
            return Ok(self.s(node, vec![Self::t("lit"), value]));
        }
        let left = self.visit_range_bound(left, scope)?;
        let right = self.visit_range_bound(right, scope)?;
        Ok(self.s(node, vec![Self::t(if exclusive { "dot3" } else { "dot2" }), left, right]))
    }

    /// Empty parentheses as a range bound are `s(:begin)`, not `s(:nil)`.
    fn visit_range_bound(&mut self, bound: Option<Node<'_>>, scope: Scope) -> Result<Value> {
        match bound {
            Some(parentheses @ Node::ParenthesesNode { .. })
                if parentheses.as_parentheses_node().unwrap().body().is_none() =>
            {
                Ok(self.s(&parentheses, vec![Self::t("begin")]))
            }
            other => self.visit(other, scope),
        }
    }

    fn visit_rescue_node(&mut self, node: &Node<'_>, scope: Scope) -> Result<Value> {
        let rescue = node.as_rescue_node().unwrap();
        let exceptions = rescue.exceptions();
        let exceptions_value = if exceptions.len() == 1 && matches!(exceptions.first(), Some(Node::SplatNode { .. })) {
            self.visit_node(&exceptions.first().unwrap(), scope)?
        } else {
            let mut array = vec![Self::t("array")];
            array.extend(self.visit_all(exceptions.iter(), scope)?);
            self.s(node, array)
        };

        if let Some(reference) = rescue.reference() {
            let target = self.visit_node(&reference, scope)?;
            let error = self.s(&reference, vec![Self::t("gvar"), Self::t("$!")]);
            self.push(&target, vec![error])?;
            self.push(&exceptions_value, vec![target])?;
        }

        let mut elements = vec![Self::t("resbody"), exceptions_value];
        match rescue.statements() {
            None => elements.push(Value::Nil),
            Some(statements) => elements.extend(self.visit_all(statements.body().iter(), scope)?),
        }
        Ok(self.s(node, elements))
    }

    /// `visit_block`: wraps a call in `s(:iter, call, params, body)`.
    fn visit_block(&mut self, node: &Node<'_>, sexp: Value, block: Option<Node<'_>>, scope: Scope) -> Result<Value> {
        let Some(block) = block else {
            return Ok(sexp);
        };
        let Some(block) = block.as_block_node() else {
            return Err(no_method_error("parameters", "an instance of a Prism node"));
        };
        let parameters = self.visit_block_parameters_or_zero(block.parameters(), scope)?;
        let mut elements = vec![Self::t("iter"), sexp, parameters];
        if let Some(body) = block.body() {
            elements.push(self.visit_node(&body, scope)?);
        }
        Ok(self.s(node, elements))
    }

    /// Block or lambda parameters: `0` for none, `it` or numbered ones.
    fn visit_block_parameters_or_zero(&mut self, parameters: Option<Node<'_>>, scope: Scope) -> Result<Value> {
        match parameters {
            None | Some(Node::ItParametersNode { .. } | Node::NumberedParametersNode { .. }) => {
                Ok(Value::integer(Integer::from_i64(0)))
            }
            Some(parameters) => self.visit_node(&parameters, scope),
        }
    }

    /// Pattern constants get wrapped in another layer of `:const`.
    fn visit_pattern_constant(&mut self, node: Option<Node<'_>>, scope: Scope) -> Result<Value> {
        match node {
            None => Ok(Value::Nil),
            Some(constant @ Node::ConstantReadNode { .. }) => self.visit_node(&constant, scope),
            Some(constant) => {
                let inner = self.visit_node(&constant, scope)?;
                Ok(self.s(&constant, vec![Self::t("const"), inner]))
            }
        }
    }

    /// The right-hand side of a write: an implicit array becomes `svalue`.
    fn visit_write_value(&mut self, node: &Node<'_>, scope: Scope) -> Result<Value> {
        if let Some(array) = node.as_array_node() {
            if array.opening_loc().is_none() {
                let elements = array.elements();
                let inner = if elements.len() == 1 && matches!(elements.first(), Some(Node::SplatNode { .. })) {
                    self.visit_node(&elements.first().unwrap(), scope)?
                } else {
                    self.visit_node(node, scope)?
                };
                return Ok(self.s(node, vec![Self::t("svalue"), inner]));
            }
        }
        self.visit_node(node, scope)
    }

    /// `String#to_sym`: raises `EncodingError` for an invalid byte sequence.
    fn intern_symbol(&mut self, value: Value) -> Result<Value> {
        match value {
            Value::String(string) => {
                let invalid = match string.encoding {
                    UTF_8 => std::str::from_utf8(&string.bytes).is_err(),
                    "US-ASCII" => !string.bytes.is_ascii(),
                    _ => false,
                };
                if invalid {
                    return Err(RubyException {
                        class: "EncodingError",
                        message: format!("invalid symbol in encoding {} :{:?}", string.encoding, String::from_utf8_lossy(&string.bytes)),
                    });
                }
                Ok(self.tree.intern(&string.bytes, string.encoding))
            }
            Value::Symbol(symbol) => Ok(Value::Symbol(symbol)),
            other => Err(no_method_error("to_sym", ruby_class_text(&other))),
        }
    }

    /// `node.new_name.name` in `visit_alias_global_variable_node`.
    fn global_name(&mut self, node: &Node<'_>) -> Result<Value> {
        match node {
            Node::GlobalVariableReadNode { .. } => Ok(self.name(&node.as_global_variable_read_node().unwrap().name())),
            Node::BackReferenceReadNode { .. } => Ok(self.name(&node.as_back_reference_read_node().unwrap().name())),
            _ => Err(no_method_error("name", "a Prism node without a name")),
        }
    }
}

/// The receiver, names, operator and value of a call operator write.
struct CallWrite<'pr, 'a> {
    receiver: Option<Node<'pr>>,
    call_operator: Option<Location<'pr>>,
    safe_navigation: bool,
    read_name: &'a [u8],
    write_name: &'a [u8],
    operator: Value,
    value: Node<'pr>,
}

fn piece_value(piece: &Piece) -> Value {
    match piece {
        Piece::Value(value) => value.clone(),
        Piece::Space => Value::static_symbol("space"),
    }
}

fn ruby_class_text(value: &Value) -> &'static str {
    match value {
        Value::Nil => "nil",
        Value::True => "true",
        Value::False => "false",
        Value::Symbol(_) => "an instance of Symbol",
        Value::String(_) => "an instance of String",
        Value::Integer(_) => "an instance of Integer",
        Value::Float(_) => "an instance of Float",
        Value::Rational(..) => "an instance of Rational",
        Value::Complex(..) => "an instance of Complex",
        Value::Range(..) => "an instance of Range",
        Value::Regexp(_) => "an instance of Regexp",
        Value::Array(_) => "an instance of Array",
        Value::Sexp(_) => "an instance of Sexp",
    }
}

/// `node&.name` for the expression of a splat (`*name`).
fn local_name<'pr>(node: &Node<'pr>) -> Option<&'pr [u8]> {
    match node {
        Node::LocalVariableTargetNode { .. } => Some(node.as_local_variable_target_node().unwrap().name().as_slice()),
        Node::LocalVariableReadNode { .. } => Some(node.as_local_variable_read_node().unwrap().name().as_slice()),
        Node::RequiredParameterNode { .. } => Some(node.as_required_parameter_node().unwrap().name().as_slice()),
        _ => None,
    }
}

/// `/^_\d$/`: a numbered block parameter's name.
fn is_numbered_parameter_name(name: &[u8]) -> bool {
    name.len() == 2 && name[0] == b'_' && name[1].is_ascii_digit()
}

fn integer_value(node: &Node<'_>) -> Integer {
    let value = node.as_integer_node().unwrap().value();
    let (negative, limbs) = value.to_u32_digits();
    Integer::new(negative, limbs)
}

/// `node.value` for an Integer, Float, Rational or Imaginary node.
fn numeric_value(node: &Node<'_>) -> Value {
    match node {
        Node::IntegerNode { .. } => Value::integer(integer_value(node)),
        Node::FloatNode { .. } => Value::Float(node.as_float_node().unwrap().value()),
        Node::RationalNode { .. } => {
            let rational = node.as_rational_node().unwrap();
            let (numerator, denominator) = (rational.numerator(), rational.denominator());
            let (negative, numerator) = numerator.to_u32_digits();
            let (_, denominator) = denominator.to_u32_digits();
            let (numerator, denominator) = reduce(Integer::new(negative, numerator), Integer::new(false, denominator));
            Value::Rational(Box::new((numerator, denominator)))
        }
        // Complex(0, numeric.value)
        Node::ImaginaryNode { .. } => {
            let numeric = node.as_imaginary_node().unwrap().numeric();
            Value::Complex(Box::new((Value::integer(Integer::from_i64(0)), numeric_value(&numeric))))
        }
        _ => Value::Nil,
    }
}

/// `Rational(numerator, denominator)` reduces to lowest terms. Values past
/// 64 bits are left as Prism gives them.
fn reduce(numerator: Integer, denominator: Integer) -> (Integer, Integer) {
    fn to_u64(integer: &Integer) -> Option<u64> {
        match integer.limbs.as_slice() {
            [] => Some(0),
            [low] => Some(u64::from(*low)),
            [low, high] => Some(u64::from(*low) | (u64::from(*high) << 32)),
            _ => None,
        }
    }
    fn gcd(mut a: u64, mut b: u64) -> u64 {
        while b != 0 {
            (a, b) = (b, a % b);
        }
        a
    }
    let (Some(n), Some(d)) = (to_u64(&numerator), to_u64(&denominator)) else {
        return (numerator, denominator);
    };
    if n == 0 {
        return (Integer::new(false, &[]), Integer::from_i64(1));
    }
    let divisor = gcd(n, d).max(1);
    let reduced = |value: u64| [(value / divisor) as u32, ((value / divisor) >> 32) as u32];
    (Integer::new(numerator.negative, &reduced(n)), Integer::new(false, &reduced(d)))
}

/// `"#{a}#{b}"` for two Strings: the bytes joined, in the encoding of
/// whichever has non-ASCII bytes; two different encodings with non-ASCII
/// bytes raise `Encoding::CompatibilityError`.
fn interpolate(a: &Value, b: &Value) -> Result<Value> {
    let (Value::String(a), Value::String(b)) = (a, b) else {
        return Err(RubyException { class: "TypeError", message: "interpolating a non-String".to_string() });
    };
    let encoding = match (a.bytes.is_ascii(), b.bytes.is_ascii()) {
        (true, true) | (false, true) => a.encoding,
        (true, false) => b.encoding,
        (false, false) if a.encoding == b.encoding => a.encoding,
        (false, false) => {
            return Err(RubyException {
                class: "Encoding::CompatibilityError",
                message: format!("incompatible character encodings: {} and {}", a.encoding, b.encoding),
            })
        }
    };
    let mut bytes = a.bytes.clone();
    bytes.extend_from_slice(&b.bytes);
    Ok(Value::string(RubyString::new(bytes, encoding)))
}

/// `Regexp.new(source, options)` (`rb_reg_initialize` in re.c): the
/// options and encoding Ruby gives the Regexp, or the `RegexpError` it
/// raises.
fn regexp_new(source: RubyString, options: u32) -> Result<Value> {
    let regexp_error = |message: &str| RubyException {
        class: "RegexpError",
        message: format!("{message}: /{}/", String::from_utf8_lossy(&source.bytes)),
    };
    let mut encoding = source.encoding;
    if options & NOENCODING != 0 && encoding != ASCII_8BIT {
        if !source.bytes.is_ascii() {
            return Err(regexp_error("/.../n has a non escaped non ASCII character in non ASCII-8BIT script"));
        }
        encoding = ASCII_8BIT;
    }
    let fixed_encoding = preprocess(&source.bytes, encoding).map_err(&regexp_error)?;
    if let Some(fixed) = fixed_encoding {
        let incompatible = (fixed != encoding && options & FIXEDENCODING != 0)
            || (fixed != ASCII_8BIT && options & NOENCODING != 0);
        if incompatible {
            return Err(regexp_error("incompatible character encoding"));
        }
        if fixed != ASCII_8BIT {
            encoding = fixed;
        }
    } else if options & FIXEDENCODING == 0 {
        encoding = "US-ASCII";
    }
    // KCODE_FIXED is set by the option or by a fixed encoding.
    let fixed_flag = if options & FIXEDENCODING != 0 || fixed_encoding.is_some() { FIXEDENCODING } else { 0 };
    let options = (options & (IGNORECASE | EXTENDED | MULTILINE | NOENCODING)) | fixed_flag;
    Ok(Value::Regexp(Box::new(Regexp { source: source.bytes, options, encoding })))
}

/// The encoding `rb_reg_preprocess` (`unescape_nonascii` in re.c) fixes for
/// a regexp source read in `encoding`: a non-ASCII character, written or
/// escaped, fixes `encoding`; a `\u` escape above U+007F fixes UTF-8; a
/// `\p{...}` property fixes `encoding` when nothing else did. Returns the
/// message of the error Ruby raises for an invalid character.
///
/// Characters are checked for validity in UTF-8 only; in other multibyte
/// encodings any non-ASCII byte counts as a character.
fn preprocess(source: &[u8], encoding: Encoding) -> std::result::Result<Option<Encoding>, &'static str> {
    let mut fixed: Option<Encoding> = None;
    let mut has_property = false;
    let mut fix = |fixed: &mut Option<Encoding>, to: Encoding| -> std::result::Result<(), &'static str> {
        match fixed {
            None => {
                *fixed = Some(to);
                Ok(())
            }
            Some(current) if *current == to => Ok(()),
            Some(_) => Err("escaped non ASCII character in different encoding"),
        }
    };
    let mut index = 0;
    while index < source.len() {
        let byte = source[index];
        if byte >= 0x80 {
            index += char_width(&source[index..], encoding).ok_or("invalid multibyte character")?;
            fix(&mut fixed, encoding)?;
            continue;
        }
        if byte != b'\\' {
            index += 1;
            continue;
        }
        let Some(&escaped) = source.get(index + 1) else {
            return Err("too short escape sequence");
        };
        match escaped {
            b'1'..=b'7' => {
                // A back reference or a 7-bit octal escape stays as it is.
                let (value, _) = scan_octal(&source[index + 1..]);
                if value <= 0o177 {
                    index += 2;
                    continue;
                }
                index = escaped_character(source, index, encoding, &mut fixed, &mut fix)?;
            }
            b'0' | b'x' | b'c' | b'C' | b'M' => {
                index = escaped_character(source, index, encoding, &mut fixed, &mut fix)?;
            }
            b'u' => {
                let (code, next) = unicode_escape(source, index + 2).ok_or("invalid Unicode escape")?;
                if code.iter().any(|code| *code >= 0x80) {
                    if fixed.is_some_and(|current| current != UTF_8) {
                        return Err("UTF-8 character in non UTF-8 regexp");
                    }
                    fixed = Some(UTF_8);
                }
                index = next;
            }
            b'p' | b'P' => {
                if fixed.is_none() {
                    has_property = true;
                }
                index += 2;
            }
            0x80..=0xff => {
                // A backslash before a multibyte character.
                index += 1 + char_width(&source[index + 1..], encoding).ok_or("invalid multibyte character")?;
                fix(&mut fixed, encoding)?;
            }
            _ => index += 2,
        }
    }
    if has_property && fixed.is_none() {
        fixed = Some(encoding);
    }
    Ok(fixed)
}

type Fix<'a> = dyn FnMut(&mut Option<Encoding>, Encoding) -> std::result::Result<(), &'static str> + 'a;

/// `unescape_escaped_nonascii`: reads escaped bytes until they form one
/// character; a non-ASCII character fixes the encoding. Returns the index
/// after the escapes.
fn escaped_character(
    source: &[u8],
    start: usize,
    encoding: Encoding,
    fixed: &mut Option<Encoding>,
    fix: &mut Fix<'_>,
) -> std::result::Result<usize, &'static str> {
    let (byte, next) = read_escaped_byte(source, start)?;
    // In a US-ASCII regexp an escaped byte is kept as it is.
    if encoding == "US-ASCII" {
        return Ok(next);
    }
    let max_length = if encoding == UTF_8 { 4 } else { 1 };
    let mut bytes = Vec::new();
    let mut index;
    bytes.push(byte);
    index = next;
    while bytes.len() < max_length && utf8_needs_more(&bytes) {
        let (byte, next) = read_escaped_byte(source, index).map_err(|_| "too short escaped multibyte character")?;
        bytes.push(byte);
        index = next;
    }
    if encoding == UTF_8 && !bytes.is_ascii() && std::str::from_utf8(&bytes).is_err() {
        return Err("invalid multibyte escape");
    }
    if bytes.len() > 1 || bytes[0] & 0x80 != 0 {
        fix(fixed, encoding)?;
    }
    Ok(index)
}

/// Whether `bytes` start a UTF-8 character that needs more bytes.
fn utf8_needs_more(bytes: &[u8]) -> bool {
    let width = match bytes[0] {
        0xc2..=0xdf => 2,
        0xe0..=0xef => 3,
        0xf0..=0xf4 => 4,
        _ => return false,
    };
    bytes.len() < width
}

/// `read_escaped_byte`: one `\xHH`, `\OOO`, `\cX`, `\C-X` or `\M-X`
/// escape (control and meta escapes nest) starting at a backslash.
fn read_escaped_byte(source: &[u8], index: usize) -> std::result::Result<(u8, usize), &'static str> {
    if source.get(index) != Some(&b'\\') {
        return Err("too short escaped multibyte character");
    }
    let Some(&kind) = source.get(index + 1) else {
        return Err("too short escape sequence");
    };
    match kind {
        b'0'..=b'7' => {
            let (value, length) = scan_octal(&source[index + 1..]);
            Ok(((value & 0xff) as u8, index + 1 + length))
        }
        b'x' => {
            let digits = source[index + 2..].iter().take(2).take_while(|byte| byte.is_ascii_hexdigit()).count();
            if digits == 0 {
                return Err("invalid hex escape");
            }
            let text = std::str::from_utf8(&source[index + 2..index + 2 + digits]).unwrap();
            Ok((u8::from_str_radix(text, 16).unwrap(), index + 2 + digits))
        }
        b'c' => {
            let (value, next) = control_target(source, index + 2)?;
            Ok((value & 0x9f, next))
        }
        b'C' => {
            if source.get(index + 2) != Some(&b'-') {
                return Err("invalid control escape");
            }
            let (value, next) = control_target(source, index + 3)?;
            Ok((value & 0x9f, next))
        }
        b'M' => {
            if source.get(index + 2) != Some(&b'-') {
                return Err("invalid meta escape");
            }
            let (value, next) = match source.get(index + 3) {
                Some(b'\\') => read_escaped_byte(source, index + 3)?,
                Some(byte) => (*byte, index + 4),
                None => return Err("too short meta escape"),
            };
            Ok((value | 0x80, next))
        }
        _ => Err("invalid escape"),
    }
}

/// The character after `\c` or `\C-`, which may itself be an escape.
fn control_target(source: &[u8], index: usize) -> std::result::Result<(u8, usize), &'static str> {
    match source.get(index) {
        Some(b'\\') => read_escaped_byte(source, index),
        Some(b'?') => Ok((0x7f, index + 1)),
        Some(byte) => Ok((*byte, index + 1)),
        None => Err("too short control escape"),
    }
}

/// Up to three octal digits: their value and how many were read.
fn scan_octal(bytes: &[u8]) -> (u32, usize) {
    let digits = bytes.iter().take(3).take_while(|byte| (b'0'..=b'7').contains(byte)).count();
    let value = bytes[..digits].iter().fold(0, |value, digit| value * 8 + u32::from(digit - b'0'));
    (value, digits)
}

/// The code points of a `\uHHHH` or `\u{H ...}` escape whose `u` is just
/// before `index`, and the index after it.
fn unicode_escape(source: &[u8], index: usize) -> Option<(Vec<u32>, usize)> {
    if source.get(index) == Some(&b'{') {
        let close = index + source[index..].iter().position(|byte| *byte == b'}')?;
        let text = std::str::from_utf8(&source[index + 1..close]).ok()?;
        let codes = text.split_ascii_whitespace().map(|hex| u32::from_str_radix(hex, 16).ok()).collect::<Option<Vec<_>>>()?;
        Some((codes, close + 1))
    } else {
        let hex = source.get(index..index + 4)?;
        let code = u32::from_str_radix(std::str::from_utf8(hex).ok()?, 16).ok()?;
        Some((vec![code], index + 4))
    }
}

/// The width of the character at the start of `bytes` in `encoding`, or
/// `None` for an invalid byte sequence (checked in UTF-8 only).
fn char_width(bytes: &[u8], encoding: Encoding) -> Option<usize> {
    if encoding != UTF_8 {
        return Some(1);
    }
    let width = match bytes[0] {
        0x00..=0x7f => 1,
        0xc2..=0xdf => 2,
        0xe0..=0xef => 3,
        0xf0..=0xf4 => 4,
        _ => return None,
    };
    let candidate = bytes.get(..width)?;
    std::str::from_utf8(candidate).ok().map(|_| width)
}
