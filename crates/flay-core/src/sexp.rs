//! The ruby_parser `Sexp` tree that `Prism::Translation::RubyParser` builds,
//! stored in an arena, with the `Sexp` methods Flay 2.14.5 uses: `==`,
//! `mass`, `structural_hash` and `deep_each`.

use crate::ruby_format::{float_to_s, integer_to_s};

/// Index of a sexp in its [`Tree`].
pub type SexpId = u32;

/// A Ruby encoding name, as `Encoding#name` gives it ("UTF-8", "ASCII-8BIT").
pub type Encoding = &'static str;

pub const UTF_8: Encoding = "UTF-8";
pub const ASCII_8BIT: Encoding = "ASCII-8BIT";

/// A Ruby String or Symbol: its bytes and encoding.
#[derive(Clone, Debug)]
pub struct RubyString {
    pub bytes: Vec<u8>,
    pub encoding: Encoding,
}

impl RubyString {
    pub fn new(bytes: impl Into<Vec<u8>>, encoding: Encoding) -> Self {
        RubyString { bytes: bytes.into(), encoding }
    }

    /// `String#==` (and Symbol identity): the same bytes, in the same
    /// encoding unless the bytes are all ASCII.
    pub fn ruby_eq(&self, other: &RubyString) -> bool {
        self.bytes == other.bytes && (self.encoding == other.encoding || self.bytes.is_ascii())
    }
}

/// A Ruby Integer: sign and little-endian base 2**32 digits, without
/// leading zero digits. Zero is `{ negative: false, limbs: [] }`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Integer {
    pub negative: bool,
    pub limbs: Vec<u32>,
}

impl Integer {
    pub fn new(negative: bool, limbs: &[u32]) -> Self {
        let mut limbs = limbs.to_vec();
        while limbs.last() == Some(&0) {
            limbs.pop();
        }
        let negative = negative && !limbs.is_empty();
        Integer { negative, limbs }
    }

    pub fn from_i64(value: i64) -> Self {
        let magnitude = value.unsigned_abs();
        Integer::new(value < 0, &[magnitude as u32, (magnitude >> 32) as u32])
    }

    pub fn is_zero(&self) -> bool {
        self.limbs.is_empty()
    }

    fn is_one(&self) -> bool {
        !self.negative && self.limbs == [1]
    }

    /// The value as a float, as Ruby converts a Fixnum (`(double)n`).
    fn to_f64(&self) -> f64 {
        let magnitude = self.limbs.iter().rev().fold(0.0, |sum, limb| sum * 4_294_967_296.0 + f64::from(*limb));
        if self.negative {
            -magnitude
        } else {
            magnitude
        }
    }

    /// The integer equal to `value`, or `None` when `value` has a fraction
    /// or is not finite.
    fn from_integral_f64(value: f64) -> Option<Self> {
        if !value.is_finite() || value.fract() != 0.0 {
            return None;
        }
        let bits = value.abs().to_bits();
        let exponent = ((bits >> 52) & 0x7ff) as i32;
        if exponent == 0 {
            return Some(Integer::new(false, &[]));
        }
        let mantissa = (bits & ((1 << 52) - 1)) | (1 << 52);
        let shift = exponent - 1075;
        let mut limbs: Vec<u32> = vec![mantissa as u32, (mantissa >> 32) as u32];
        if shift < 0 {
            let shifted = mantissa >> (-shift);
            limbs = vec![shifted as u32, (shifted >> 32) as u32];
        } else {
            let (whole, bits) = ((shift / 32) as usize, (shift % 32) as u32);
            let mut shifted = vec![0u32; whole];
            let mut carry = 0u32;
            for limb in limbs {
                let wide = (u64::from(limb) << bits) | u64::from(carry);
                shifted.push(wide as u32);
                carry = (wide >> 32) as u32;
            }
            shifted.push(carry);
            limbs = shifted;
        }
        Some(Integer::new(value < 0.0, &limbs))
    }

    pub fn to_s(&self) -> String {
        integer_to_s(self.negative, &self.limbs)
    }
}

/// A Ruby Regexp built by `Regexp.new(source, options)`.
#[derive(Clone, Debug)]
pub struct Regexp {
    pub source: Vec<u8>,
    /// `Regexp#options`.
    pub options: u32,
    pub encoding: Encoding,
}

/// Index of a Symbol: below `STATIC_SYMBOLS.len()` a name from
/// [`STATIC_SYMBOLS`], above it a Symbol interned in the [`Tree`].
pub type SymbolId = u32;

/// The Symbols the translator writes in its own source (sexp types and a
/// few names), shared by every tree. All are ASCII.
pub const STATIC_SYMBOLS: &[&str] = &[
    "!@", "&&", "*", "[]=", "||", "$!", "alias", "and", "arglist", "args", "array", "array_pat", "attrasgn",
    "back_ref", "begin", "block", "block_pass", "break", "call", "case", "cdecl", "class", "colon2", "colon3",
    "const", "cvar", "cvasgn", "cvdecl", "defined", "defn", "defs", "dot2", "dot3", "dregx", "dstr", "dsym",
    "dxstr", "Encoding", "ensure", "evstr", "false", "find_pat", "flip2", "flip3", "for", "forward_args", "gasgn",
    "gvar", "hash", "hash_pat", "iasgn", "if", "in", "it", "iter", "ivar", "kwarg", "kwrest", "kwsplat", "lambda",
    "lasgn", "lit", "lvar", "masgn", "match", "match2", "match3", "module", "&nil", "**nil", "next", "nil", "not",
    "nth_ref", "op_asgn", "op_asgn1", "op_asgn2", "op_asgn_and", "op_asgn_or", "or", "postexe", "preexe", "redo",
    "resbody", "rescue", "retry", "return", "safe_attrasgn", "safe_call", "safe_op_asgn", "safe_op_asgn2",
    "sclass", "self", "shadow", "space", "splat", "str", "super", "svalue", "to_ary", "true", "undef", "until",
    "UTF_8", "valias", "when", "while", "xstr", "yield", "zsuper",
];

/// One element of a sexp: another sexp or a Ruby value. Kept to 16 bytes:
/// Symbols are interned and rarer values are boxed.
#[derive(Clone, Debug)]
pub enum Value {
    Nil,
    True,
    False,
    Symbol(SymbolId),
    String(Box<RubyString>),
    Integer(Box<Integer>),
    Float(f64),
    /// A normalized Rational: numerator, positive denominator.
    Rational(Box<(Integer, Integer)>),
    /// `Complex(real, imaginary)`.
    Complex(Box<(Value, Value)>),
    /// `Range.new(first, last, exclude_end)` with Integer or nil bounds.
    Range(Box<(Option<Integer>, Option<Integer>, bool)>),
    Regexp(Box<Regexp>),
    /// A plain Ruby Array (not a Sexp).
    Array(Box<Vec<Value>>),
    Sexp(SexpId),
}

impl Value {
    /// A Symbol from [`STATIC_SYMBOLS`].
    pub fn static_symbol(name: &str) -> Value {
        match STATIC_SYMBOLS.iter().position(|candidate| *candidate == name) {
            Some(index) => Value::Symbol(index as SymbolId),
            None => panic!("{name:?} is not in STATIC_SYMBOLS"),
        }
    }

    pub fn integer(integer: Integer) -> Value {
        Value::Integer(Box::new(integer))
    }

    pub fn string(string: RubyString) -> Value {
        Value::String(Box::new(string))
    }

    pub fn as_sexp(&self) -> Option<SexpId> {
        match self {
            Value::Sexp(id) => Some(*id),
            _ => None,
        }
    }
}

/// One sexp: its elements (the first is its type), its line and `line_max`.
#[derive(Clone, Debug)]
pub struct Sexp {
    pub elements: Vec<Value>,
    pub line: i32,
    pub line_max: i32,
}

/// All the sexps one file's translation created.
#[derive(Clone, Debug, Default)]
pub struct Tree {
    pub sexps: Vec<Sexp>,
    /// Symbols from the source, indexed by `SymbolId - STATIC_SYMBOLS.len()`.
    symbols: Vec<RubyString>,
    /// Finds an interned Symbol while the tree is built.
    symbol_index: std::collections::HashMap<(Vec<u8>, Encoding), SymbolId>,
    /// `mass` of each sexp, filled in by [`Tree::finish`].
    masses: Vec<u64>,
    /// `structural_hash` of each sexp, filled in by [`Tree::finish`].
    structural_hashes: Vec<u32>,
    /// Each `class`, `module`, `defn` and `defs` sexp, with the byte offset
    /// of its keyword: the translator's `attach_comments` gives these sexps
    /// the comments before that offset.
    definition_starts: Vec<(SexpId, u32)>,
}

impl Tree {
    pub fn add(&mut self, elements: Vec<Value>, line: i32, line_max: i32) -> SexpId {
        self.sexps.push(Sexp { elements, line, line_max });
        (self.sexps.len() - 1) as SexpId
    }

    /// Records that `value`, a `class`, `module`, `defn` or `defs` sexp, is
    /// for the node whose keyword starts at byte offset `start`.
    pub fn add_definition_start(&mut self, value: &Value, start: u32) {
        if let Some(id) = value.as_sexp() {
            self.definition_starts.push((id, start));
        }
    }

    /// The sexps recorded by [`Tree::add_definition_start`], with their
    /// keyword offsets.
    pub fn definition_starts(&self) -> &[(SexpId, u32)] {
        &self.definition_starts
    }

    /// Interns a Symbol from the source.
    pub fn intern(&mut self, bytes: &[u8], encoding: Encoding) -> Value {
        if bytes.is_ascii() {
            if let Some(index) = STATIC_SYMBOLS.iter().position(|name| name.as_bytes() == bytes) {
                return Value::Symbol(index as SymbolId);
            }
        }
        let key = (bytes.to_vec(), encoding);
        if let Some(id) = self.symbol_index.get(&key) {
            return Value::Symbol(*id);
        }
        let id = (STATIC_SYMBOLS.len() + self.symbols.len()) as SymbolId;
        self.symbols.push(RubyString::new(bytes, encoding));
        self.symbol_index.insert(key, id);
        Value::Symbol(id)
    }

    /// The bytes and encoding of a Symbol.
    pub fn symbol(&self, id: SymbolId) -> (&[u8], Encoding) {
        match STATIC_SYMBOLS.get(id as usize) {
            Some(name) => (name.as_bytes(), UTF_8),
            None => {
                let string = &self.symbols[id as usize - STATIC_SYMBOLS.len()];
                (&string.bytes, string.encoding)
            }
        }
    }

    /// Whether `value` is the Symbol `name`.
    pub fn is_symbol(&self, value: &Value, name: &str) -> bool {
        matches!(value, Value::Symbol(id) if self.symbol(*id).0 == name.as_bytes())
    }

    pub fn get(&self, id: SexpId) -> &Sexp {
        &self.sexps[id as usize]
    }

    pub fn get_mut(&mut self, id: SexpId) -> &mut Sexp {
        &mut self.sexps[id as usize]
    }

    /// `sexp_type`: the first element.
    pub fn sexp_type(&self, id: SexpId) -> Option<&Value> {
        self.get(id).elements.first()
    }

    /// The sexp type's name, for a sexp whose first element is a Symbol.
    pub fn type_name(&self, id: SexpId) -> &[u8] {
        match self.sexp_type(id) {
            Some(Value::Symbol(symbol)) => self.symbol(*symbol).0,
            _ => b"",
        }
    }

    pub fn line(&self, id: SexpId) -> i32 {
        self.get(id).line
    }

    /// The sexp children of a sexp, in order (`each_sexp`).
    pub fn each_sexp(&self, id: SexpId) -> impl Iterator<Item = SexpId> + '_ {
        self.get(id).elements.iter().filter_map(Value::as_sexp)
    }

    /// Computes every sexp's `mass` and `structural_hash`. The tree must not
    /// change afterwards (Flay caches both).
    pub fn finish(&mut self) {
        self.symbol_index = Default::default();
        self.sexps.shrink_to_fit();
        for sexp in &mut self.sexps {
            sexp.elements.shrink_to_fit();
        }
        let count = self.sexps.len();
        self.masses = vec![0; count];
        self.structural_hashes = vec![0; count];
        let mut done = vec![false; count];
        for root in 0..count as SexpId {
            if done[root as usize] {
                continue;
            }
            // Post-order without recursion: deep trees must not overflow the stack.
            let mut stack: Vec<(SexpId, bool)> = vec![(root, false)];
            while let Some((id, children_done)) = stack.pop() {
                if done[id as usize] {
                    continue;
                }
                if !children_done {
                    stack.push((id, true));
                    for child in self.each_sexp(id).collect::<Vec<_>>() {
                        if !done[child as usize] {
                            stack.push((child, false));
                        }
                    }
                    continue;
                }
                let mass = 1 + self.each_sexp(id).map(|child| self.masses[child as usize]).sum::<u64>();
                let hash = self.pure_ruby_hash(id);
                self.masses[id as usize] = mass;
                self.structural_hashes[id as usize] = hash;
                done[id as usize] = true;
            }
        }
    }

    /// `Sexp#mass`: 1 plus the mass of each sexp child.
    pub fn mass(&self, id: SexpId) -> u64 {
        self.masses[id as usize]
    }

    /// `Sexp#mass` of a sexp with the given elements, whose sexp elements
    /// are sexps of this tree.
    pub fn elements_mass(&self, elements: &[Value]) -> u64 {
        1 + elements.iter().filter_map(Value::as_sexp).map(|child| self.mass(child)).sum::<u64>()
    }

    /// `Sexp#structural_hash`.
    pub fn structural_hash(&self, id: SexpId) -> u32 {
        self.structural_hashes[id as usize]
    }

    /// `Sexp#pure_ruby_hash` from flay.rb, once the children's are known:
    ///
    /// ```ruby
    /// hash += n          & MAX_INT32
    /// hash += hash << 10 & MAX_INT32
    /// hash ^= hash >>  6 & MAX_INT32
    /// each { |o| next unless Sexp === o
    ///   hash = hash + o.pure_ruby_hash  & MAX_INT32
    ///   hash = (hash + (hash << 10)) & MAX_INT32
    ///   hash = (hash ^ (hash >>  6)) & MAX_INT32 }
    /// hash = (hash + (hash <<  3)) & MAX_INT32
    /// hash = (hash ^ (hash >> 11)) & MAX_INT32
    /// hash = (hash + (hash << 15)) & MAX_INT32
    /// ```
    ///
    /// The `&` binds tighter than `+=` but looser than `<<` and `+`, so the
    /// first three steps are not reduced to 32 bits.
    fn pure_ruby_hash(&self, id: SexpId) -> u32 {
        self.elements_structural_hash(&self.get(id).elements)
    }

    /// `Sexp#structural_hash` of a sexp with the given elements, whose sexp
    /// elements are sexps of this tree (see [`Tree::pure_ruby_hash`]).
    pub fn elements_structural_hash(&self, elements: &[Value]) -> u32 {
        const MAX_INT32: u64 = (1 << 32) - 1;
        let name = match elements.first() {
            Some(value) => self.type_name_text(value),
            None => b"".to_vec(),
        };
        // NODE_NAMES[sexp_type] is Zlib.crc32(sexp_type.to_s).
        let n = u64::from(crc32fast::hash(&name));
        let mut hash: u64 = 0;
        hash += n & MAX_INT32;
        hash += (hash << 10) & MAX_INT32;
        hash ^= (hash >> 6) & MAX_INT32;
        for child in elements.iter().filter_map(Value::as_sexp) {
            hash = (hash + u64::from(self.structural_hashes[child as usize])) & MAX_INT32;
            hash = (hash + (hash << 10)) & MAX_INT32;
            hash = (hash ^ (hash >> 6)) & MAX_INT32;
        }
        hash = (hash + (hash << 3)) & MAX_INT32;
        hash = (hash ^ (hash >> 11)) & MAX_INT32;
        hash = (hash + (hash << 15)) & MAX_INT32;
        hash as u32
    }

    /// `Sexp#deep_each`: every sexp below `id` in pre-order, not `id`
    /// itself. `visit` returns `false` to skip a sexp's children (`:skip`).
    pub fn deep_each(&self, id: SexpId, mut visit: impl FnMut(SexpId) -> bool) {
        let mut stack: Vec<SexpId> = self.each_sexp(id).collect();
        stack.reverse();
        while let Some(current) = stack.pop() {
            if visit(current) {
                let start = stack.len();
                stack.extend(self.each_sexp(current));
                stack[start..].reverse();
            }
        }
    }
}

impl Tree {
    /// `sexp_type.to_s` for the type values the translator produces.
    fn type_name_text(&self, value: &Value) -> Vec<u8> {
        match value {
            Value::Symbol(id) => self.symbol(*id).0.to_vec(),
            Value::String(string) => string.bytes.clone(),
            Value::Nil => Vec::new(),
            other => dump(self, other).into_bytes(),
        }
    }
}

/// `a == b` between sexps of two trees: `Sexp#==` (same class, then
/// `Array#==`, which compares elements with `==`).
pub fn sexp_eq(tree_a: &Tree, a: SexpId, tree_b: &Tree, b: SexpId) -> bool {
    elements_eq(tree_a, &tree_a.get(a).elements, tree_b, &tree_b.get(b).elements)
}

/// `a == b` between sexps given by their elements (see [`sexp_eq`]).
pub fn elements_eq(tree_a: &Tree, elements_a: &[Value], tree_b: &Tree, elements_b: &[Value]) -> bool {
    elements_a.len() == elements_b.len()
        && elements_a.iter().zip(elements_b).all(|(x, y)| value_eq(tree_a, x, tree_b, y))
}

/// Ruby's `==` for the values a translated tree holds.
pub fn value_eq(tree_a: &Tree, a: &Value, tree_b: &Tree, b: &Value) -> bool {
    use Value::*;
    match (a, b) {
        (Sexp(x), Sexp(y)) => sexp_eq(tree_a, *x, tree_b, *y),
        (Nil, Nil) | (True, True) | (False, False) => true,
        (Symbol(x), Symbol(y)) => {
            let ((bytes_x, encoding_x), (bytes_y, encoding_y)) = (tree_a.symbol(*x), tree_b.symbol(*y));
            bytes_x == bytes_y && (encoding_x == encoding_y || bytes_x.is_ascii())
        }
        (String(x), String(y)) => x.ruby_eq(y),
        (Regexp(x), Regexp(y)) => {
            // rb_reg_equal: same source bytes, options and encoding. It
            // ignores `Regexp::NOENCODING` (32): `/a/ == /a/n`.
            const NOENCODING: u32 = 32;
            x.source == y.source
                && x.options & !NOENCODING == y.options & !NOENCODING
                && (x.encoding == y.encoding || x.source.is_ascii())
        }
        (Range(x), Range(y)) => x == y,
        (Array(x), Array(y)) => {
            x.len() == y.len() && x.iter().zip(y.iter()).all(|(p, q)| value_eq(tree_a, p, tree_b, q))
        }
        _ => numeric_eq(a, b).unwrap_or(false),
    }
}

/// `==` between numbers of any of Ruby's numeric classes, or `None` when
/// either value is not a number.
fn numeric_eq(a: &Value, b: &Value) -> Option<bool> {
    use Value::*;
    let result = match (a, b) {
        (Integer(x), Integer(y)) => x == y,
        (Float(x), Float(y)) => x == y,
        (Integer(x), Float(y)) | (Float(y), Integer(x)) => {
            crate::sexp::Integer::from_integral_f64(*y).is_some_and(|integral| integral == **x)
        }
        (Rational(x), Rational(y)) => x == y,
        (Rational(rational), Integer(x)) | (Integer(x), Rational(rational)) => {
            rational.1.is_one() && rational.0 == **x
        }
        // Rational#== converts itself to a Float.
        (Rational(rational), Float(x)) | (Float(x), Rational(rational)) => {
            rational.0.to_f64() / rational.1.to_f64() == *x
        }
        (Complex(x), Complex(y)) => numeric_eq(&x.0, &y.0)? && numeric_eq(&x.1, &y.1)?,
        // Complex#== with a real number: the imaginary part is zero and the
        // real parts are equal.
        (Complex(complex), other) | (other, Complex(complex)) => {
            is_numeric(other) && is_zero(&complex.1) && numeric_eq(&complex.0, other)?
        }
        _ => return None,
    };
    Some(result)
}

fn is_numeric(value: &Value) -> bool {
    matches!(value, Value::Integer(_) | Value::Float(_) | Value::Rational(..) | Value::Complex(..))
}

fn is_zero(value: &Value) -> bool {
    match value {
        Value::Integer(integer) => integer.is_zero(),
        Value::Float(float) => *float == 0.0,
        Value::Rational(rational) => rational.0.is_zero(),
        _ => false,
    }
}

/// The tree as text, in the format `parity/oracle.rb` writes for a Ruby
/// `Sexp`, so the two compare as strings. See `parity/README` in
/// `parity/oracle.rb` for the format.
pub fn dump(tree: &Tree, value: &Value) -> String {
    let mut out = String::new();
    dump_value(tree, value, &mut out);
    out
}

fn dump_value(tree: &Tree, value: &Value, out: &mut String) {
    match value {
        Value::Sexp(id) => {
            let sexp = tree.get(*id);
            out.push_str(&format!("(@{}", sexp.line));
            for element in &sexp.elements {
                out.push(' ');
                dump_value(tree, element, out);
            }
            out.push(')');
        }
        Value::Nil => out.push_str("nil"),
        Value::True => out.push_str("true"),
        Value::False => out.push_str("false"),
        Value::Symbol(id) => {
            let (bytes, encoding) = tree.symbol(*id);
            out.push(':');
            push_escaped(out, bytes, encoding);
        }
        Value::String(string) => {
            out.push('"');
            push_escaped(out, &string.bytes, string.encoding);
        }
        Value::Integer(integer) => out.push_str(&integer.to_s()),
        Value::Float(float) => {
            out.push('f');
            out.push_str(&float_to_s(*float));
        }
        Value::Rational(rational) => {
            out.push_str(&format!("r({}/{})", rational.0.to_s(), rational.1.to_s()));
        }
        Value::Complex(complex) => {
            out.push_str("c(");
            dump_value(tree, &complex.0, out);
            out.push(',');
            dump_value(tree, &complex.1, out);
            out.push(')');
        }
        Value::Range(range) => {
            let (first, last, exclusive) = &**range;
            let bound = |bound: &Option<Integer>| bound.as_ref().map_or("nil".to_string(), Integer::to_s);
            let operator = if *exclusive { "..." } else { ".." };
            out.push_str(&format!("rng({}{}{})", bound(first), operator, bound(last)));
        }
        Value::Regexp(regexp) => {
            out.push_str("re(");
            push_escaped(out, &regexp.source, regexp.encoding);
            out.push_str(&format!("|{})", regexp.options));
        }
        Value::Array(elements) => {
            out.push('[');
            for (index, element) in elements.iter().enumerate() {
                if index > 0 {
                    out.push(' ');
                }
                dump_value(tree, element, out);
            }
            out.push(']');
        }
    }
}

/// Bytes as text: ASCII letters, digits and `_` as they are, every other
/// byte as `\xHH`; then `%` and the encoding name when a byte is not ASCII.
fn push_escaped(out: &mut String, bytes: &[u8], encoding: Encoding) {
    for byte in bytes {
        if byte.is_ascii_alphanumeric() || *byte == b'_' {
            out.push(*byte as char);
        } else {
            out.push_str(&format!("\\x{byte:02X}"));
        }
    }
    if !bytes.is_ascii() {
        out.push('%');
        out.push_str(encoding);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn integral_floats_convert_exactly() {
        assert_eq!(Integer::from_integral_f64(3.0), Some(Integer::from_i64(3)));
        assert_eq!(Integer::from_integral_f64(-1.0), Some(Integer::from_i64(-1)));
        assert_eq!(Integer::from_integral_f64(0.5), None);
        assert_eq!(Integer::from_integral_f64(4294967296.0), Some(Integer::new(false, &[0, 1])));
        assert_eq!(Integer::from_integral_f64(1e20).map(|integer| integer.to_s()), Some("100000000000000000000".to_string()));
    }

    #[test]
    fn value_is_sixteen_bytes() {
        assert_eq!(std::mem::size_of::<Value>(), 16);
    }

    #[test]
    fn numbers_compare_as_ruby_does() {
        let int = |value| Value::integer(Integer::from_i64(value));
        assert_eq!(numeric_eq(&int(1), &Value::Float(1.0)), Some(true));
        let two = Value::Rational(Box::new((Integer::from_i64(2), Integer::from_i64(1))));
        assert_eq!(numeric_eq(&two, &int(2)), Some(true));
        let zero_i = Value::Complex(Box::new((int(0), int(0))));
        assert_eq!(numeric_eq(&zero_i, &int(0)), Some(true));
        let two_i = Value::Complex(Box::new((int(0), int(2))));
        assert_eq!(numeric_eq(&two_i, &int(0)), Some(false));
    }

    #[test]
    fn structural_hash_matches_flay() {
        // s(:lit, 1).structural_hash and s(:call, nil, :a).structural_hash in Ruby.
        let mut tree = Tree::default();
        let lit = tree.add(vec![Value::static_symbol("lit"), Value::integer(Integer::from_i64(1))], 1, 1);
        let a = tree.intern(b"a", UTF_8);
        let call = tree.add(vec![Value::static_symbol("call"), Value::Nil, a], 1, 1);
        let array = tree.add(vec![Value::static_symbol("array"), Value::Sexp(lit), Value::Sexp(call)], 1, 1);
        tree.finish();
        assert_eq!(tree.mass(array), 3);
        assert_eq!(tree.structural_hash(lit), 1_518_675_050);
        assert_eq!(tree.structural_hash(call), 4_245_643_647);
        assert_eq!(tree.structural_hash(array), 2_031_342_527);
    }
}
