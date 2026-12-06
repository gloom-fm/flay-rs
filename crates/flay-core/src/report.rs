//! Flay's report: the items `Flay#analyze` returns, `Flay#summary` and the
//! lines `Flay#report` prints, including the `--diff` output
//! (`Flay#n_way_diff`).

use std::cmp::Ordering;

use indexmap::IndexMap;

use crate::ruby_sort::ruby_qsort;
use crate::sexp::{RubyString, SexpId, Tree, Value, ASCII_8BIT, UTF_8};
use crate::{Flay, NodeRef, RubyException};

/// `Flay::Item`: one bucket in the report.
#[derive(Clone, Debug, PartialEq)]
pub struct Item {
    pub structural_hash: u32,
    /// `name`: the first node's `sexp_type`, a Symbol's bytes.
    pub name: Vec<u8>,
    /// `bonus`: `"*N"` for N identical nodes, `None` otherwise
    /// (`identical?` is `bonus`).
    pub bonus: Option<String>,
    pub mass: u64,
    pub locations: Vec<Location>,
}

/// `Flay::Location`.
#[derive(Clone, Debug, PartialEq)]
pub struct Location {
    pub file: String,
    pub line: i32,
    /// `fuzzy`: `:fuzzy` for a node the `fuzzy` option made.
    pub fuzzy: bool,
}

/// The `filter` argument of `Flay#analyze`: the items whose first node's
/// `sexp_type` equals it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TypeFilter {
    /// `nil` or `false`: every item.
    All,
    /// A Symbol: the items of that type.
    Only(Vec<u8>),
    /// Any other value, which no `sexp_type` equals: no items.
    Nothing,
}

/// The options `Flay#report` reads.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReportOptions {
    /// `option[:only]`.
    pub only: TypeFilter,
    /// `option[:summary]`: print each file's score instead of the items.
    pub summary: bool,
    /// `option[:number]`: number the items.
    pub number: bool,
    /// `option[:diff]`: print an n-way diff of each item's nodes.
    pub diff: bool,
    /// `option[:liberal]`, which `analyze` prunes with.
    pub liberal: bool,
}

impl Flay {
    /// `Flay#analyze(filter)`: prunes, checks for identical nodes, updates
    /// masses, then returns the items from the highest mass down (then by
    /// the first node's file, line and type), each with its nodes' locations
    /// sorted by file and line.
    pub fn analyze_items(&mut self, liberal: bool, filter: &TypeFilter) -> Vec<Item> {
        self.analyze(liberal);

        let mut sorted: Vec<(u32, u64)> = self.masses.iter().map(|(hash, mass)| (*hash, *mass)).collect();
        ruby_qsort(&mut sorted, |(hash_a, mass_a), (hash_b, mass_b)| {
            let (a, b) = (self.node(self.hashes[hash_a][0]), self.node(self.hashes[hash_b][0]));
            mass_b
                .cmp(mass_a)
                .then_with(|| a.file.as_bytes().cmp(b.file.as_bytes()))
                .then_with(|| a.line.cmp(&b.line))
                .then_with(|| a.sexp_type.cmp(b.sexp_type))
        });

        sorted
            .into_iter()
            .filter_map(|(hash, mass)| {
                let nodes = &self.hashes[&hash];
                let first = self.node(nodes[0]);
                let wanted = match filter {
                    TypeFilter::All => true,
                    TypeFilter::Only(sexp_type) => first.sexp_type == sexp_type.as_slice(),
                    TypeFilter::Nothing => false,
                };
                if !wanted {
                    return None;
                }
                let identical = self.identical.get(&hash).copied().unwrap_or(false);
                Some(Item {
                    structural_hash: hash,
                    name: first.sexp_type.to_vec(),
                    bonus: identical.then(|| format!("*{}", nodes.len())),
                    mass,
                    locations: self.locations(nodes),
                })
            })
            .collect()
    }

    /// The nodes' locations, sorted with `sort_by { |x| [x.file, x.line] }`.
    fn locations(&self, nodes: &[NodeRef]) -> Vec<Location> {
        let mut locations: Vec<Location> = nodes
            .iter()
            .map(|node| {
                let info = self.node(*node);
                Location { file: info.file.to_string(), line: info.line, fuzzy: info.modified }
            })
            .collect();
        // Sort indexes: Ruby sorts 16-byte `[key, value]` entries.
        let mut order: Vec<(usize, usize)> = (0..locations.len()).map(|index| (index, 0)).collect();
        ruby_qsort(&mut order, |(a, _), (b, _)| {
            let (a, b) = (&locations[*a], &locations[*b]);
            a.file.as_bytes().cmp(b.file.as_bytes()).then_with(|| a.line.cmp(&b.line))
        });
        let mut sorted = Vec::with_capacity(locations.len());
        for (index, _) in order {
            sorted.push(std::mem::replace(&mut locations[index], Location { file: String::new(), line: 0, fuzzy: false }));
        }
        sorted
    }

    /// `Flay#summary`: each file's share of every bucket's mass, the mass
    /// split evenly between the bucket's nodes.
    pub fn summary(&self) -> IndexMap<String, f64> {
        let mut score: IndexMap<String, f64> = IndexMap::new();
        for (hash, mass) in &self.masses {
            let nodes = &self.hashes[hash];
            let mass_per_file = *mass as f64 / nodes.len() as f64;
            for node in nodes {
                *score.entry(self.node(*node).file.to_string()).or_insert(0.0) += mass_per_file;
            }
        }
        score
    }

    /// `Flay#report`: pushes onto `lines` the Strings Flay prints, one per
    /// `io.puts`, up to the exception Flay raises, if any. Calls `analyze`
    /// first. `sexp_to_rb` is `Flay#sexp_to_rb`, which turns a node back
    /// into Ruby for the `diff` option; it gets the node's file, tree, sexp
    /// (the original of a fuzzy node) and elements. File names are taken to
    /// be UTF-8.
    pub fn report(
        &mut self,
        options: &ReportOptions,
        mut sexp_to_rb: impl FnMut(&str, &Tree, SexpId, &[Value]) -> Result<RubyString, RubyException>,
        lines: &mut Vec<RubyString>,
    ) -> Result<(), RubyException> {
        let data = self.analyze_items(options.liberal, &options.only);
        lines.push(utf8(format!("Total score (lower is better) = {}", self.total)));

        if options.summary {
            lines.push(utf8(String::new()));
            let mut summary: Vec<(String, f64)> = self.summary().into_iter().collect();
            ruby_qsort(&mut summary, |(file_a, score_a), (file_b, score_b)| {
                score_b.partial_cmp(score_a).unwrap_or(Ordering::Equal).then_with(|| file_a.as_bytes().cmp(file_b.as_bytes()))
            });
            for (file, score) in summary {
                lines.push(utf8(format!("{:>8}: {}", format_fixed(score, 2), file)));
            }
            return Ok(());
        }

        for (count, item) in data.iter().enumerate() {
            let prefix = if options.number { format!("{}) ", count + 1) } else { String::new() };
            let matched = if item.bonus.is_some() { "IDENTICAL" } else { "Similar" };
            lines.push(utf8(String::new()));
            lines.push(utf8(format!(
                "{prefix}{matched} code found in {} (mass{} = {})",
                symbol_inspect(&item.name),
                item.bonus.as_deref().unwrap_or(""),
                item.mass
            )));

            for (index, location) in item.locations.iter().enumerate() {
                // `"  %s%s:%d%s" % [loc_prefix, loc.file, loc.line, extra]`
                let mut line = utf8("  ".to_string());
                if options.diff {
                    // `"%s: " % (?A.ord + i).chr`
                    let mut location_prefix = utf8(String::new());
                    append(&mut location_prefix, &group_letter(index)?)?;
                    append(&mut location_prefix, &utf8(": ".to_string()))?;
                    append(&mut line, &location_prefix)?;
                }
                append(&mut line, &utf8(location.file.clone()))?;
                let extra = if location.fuzzy { " (FUZZY)" } else { "" };
                append(&mut line, &utf8(format!(":{}{extra}", location.line)))?;
                lines.push(line);
            }

            if options.diff {
                lines.push(utf8(String::new()));
                let mut sources = Vec::new();
                for node in &self.hashes[&item.structural_hash] {
                    let (tree, elements) = self.node_sexp(*node);
                    sources.push(sexp_to_rb(self.node(*node).file, tree, node.sexp, elements)?);
                }
                lines.push(n_way_diff(&sources)?);
            }
        }
        Ok(())
    }
}

/// A UTF-8 String.
fn utf8(text: String) -> RubyString {
    RubyString::new(text, UTF_8)
}

/// `string << other` (and `"#{string}#{other}"`, `format` and
/// `Array#join`, which append the same way): the bytes joined. Two Strings
/// in different encodings, both with non-ASCII bytes, raise
/// `Encoding::CompatibilityError`; otherwise the result is in the encoding
/// of the one with non-ASCII bytes, or `string`'s.
fn append(string: &mut RubyString, other: &RubyString) -> Result<(), RubyException> {
    if string.encoding != other.encoding && !other.bytes.is_ascii() {
        if !string.bytes.is_ascii() {
            return Err(RubyException {
                class: "Encoding::CompatibilityError",
                message: format!("incompatible character encodings: {} and {}", string.encoding, other.encoding),
            });
        }
        string.encoding = other.encoding;
    }
    string.bytes.extend_from_slice(&other.bytes);
    Ok(())
}

/// `(?A.ord + index).chr`: the character that labels a node in the diff,
/// "A" to "Z" and on through the ASCII table. From the 64th node it is a
/// single byte above 127, in ASCII-8BIT; from the 192nd, `Integer#chr`
/// raises RangeError.
fn group_letter(index: usize) -> Result<RubyString, RubyException> {
    let code = 'A' as usize + index;
    match u8::try_from(code) {
        Ok(byte) if byte.is_ascii() => Ok(RubyString::new([byte], "US-ASCII")),
        Ok(byte) => Ok(RubyString::new([byte], ASCII_8BIT)),
        Err(_) => Err(RubyException { class: "RangeError", message: format!("{code} out of char range") }),
    }
}

/// `Flay#n_way_diff(*data)`: each source split into lines, leading comment
/// lines and code compared separately; lines all sources share are printed
/// once, indented, and the others once per source, labeled with its
/// letter.
pub fn n_way_diff(sources: &[RubyString]) -> Result<RubyString, RubyException> {
    let mut comments = Vec::new();
    let mut codes = Vec::new();
    for lines in split_and_group(sources)? {
        let Some(code_start) = lines.iter().position(|(_, line)| !line.bytes.starts_with(b"#")) else {
            // `subdata[0..n-1]` with `n` nil.
            return Err(RubyException { class: "NoMethodError", message: "undefined method `-' for nil".into() });
        };
        let (comment, code) = lines.split_at(code_start);
        comments.push(comment.to_vec());
        codes.push(code.to_vec());
    }
    let mut output = collapse_and_label(pad_with_empty_strings(comments))?;
    output.extend(collapse_and_label(pad_with_empty_strings(codes))?);
    // `(comments + codes).flatten.join("\n")`
    let Some(first) = output.first() else {
        return Ok(RubyString::new("", "US-ASCII"));
    };
    let mut joined = RubyString::new("", first.encoding);
    for (index, line) in output.iter().enumerate() {
        if index > 0 {
            append(&mut joined, &utf8("\n".to_string()))?;
        }
        append(&mut joined, line)?;
    }
    Ok(joined)
}

/// A line of one source, with that source's letter (`String#group`); the
/// padding lines have none.
type GroupedLine = (Option<RubyString>, RubyString);

/// `Flay#split_and_group`: each source's lines (`s.scan(/^.*/)`), labeled
/// A, B, C... by source.
fn split_and_group(sources: &[RubyString]) -> Result<Vec<Vec<GroupedLine>>, RubyException> {
    let mut groups = Vec::with_capacity(sources.len());
    for (index, source) in sources.iter().enumerate() {
        let group = group_letter(index)?;
        // `scan(/^.*/)` finds no line after a final newline.
        let bytes = source.bytes.strip_suffix(b"\n").unwrap_or(&source.bytes);
        let lines = bytes
            .split(|byte| *byte == b'\n')
            .map(|line| (Some(group.clone()), RubyString::new(line, source.encoding)))
            .collect();
        groups.push(lines);
    }
    Ok(groups)
}

/// `Flay#pad_with_empty_strings`: every list as long as the longest.
fn pad_with_empty_strings(mut lists: Vec<Vec<GroupedLine>>) -> Vec<Vec<GroupedLine>> {
    let max = lists.iter().map(Vec::len).max().unwrap_or(0);
    for list in &mut lists {
        list.resize(max, (None, utf8(String::new())));
    }
    lists
}

/// `Flay#collapse_and_label`: for each line number, the line indented by
/// three spaces when every source has the same line (`lines.uniq.size ==
/// 1`), otherwise each non-empty line prefixed with its source's letter.
fn collapse_and_label(lists: Vec<Vec<GroupedLine>>) -> Result<Vec<RubyString>, RubyException> {
    let length = lists.first().map_or(0, Vec::len);
    let mut output = Vec::new();
    for index in 0..length {
        let lines: Vec<&GroupedLine> = lists.iter().map(|list| &list[index]).collect();
        if lines.iter().all(|(_, line)| line.ruby_eq(&lines[0].1)) {
            // `"   #{lines.first}"`
            let mut collapsed = utf8("   ".to_string());
            append(&mut collapsed, &lines[0].1)?;
            output.push(collapsed);
        } else {
            for (group, line) in lines.into_iter().filter(|(_, line)| !line.bytes.is_empty()) {
                // `"#{l.group}: #{l}"`
                let mut labeled = utf8(String::new());
                if let Some(group) = group {
                    append(&mut labeled, group)?;
                }
                append(&mut labeled, &utf8(": ".to_string()))?;
                append(&mut labeled, line)?;
                output.push(labeled);
            }
        }
    }
    Ok(output)
}

/// `Symbol#inspect` for a sexp type: `:name` for a plain identifier,
/// otherwise the name quoted.
fn symbol_inspect(name: &[u8]) -> String {
    let text = String::from_utf8_lossy(name);
    let mut chars = text.chars();
    let plain = chars.next().is_some_and(|first| first == '_' || first.is_ascii_alphabetic())
        && text.trim_end_matches(['?', '!']).chars().all(|c| c == '_' || c.is_ascii_alphanumeric())
        && text.matches(['?', '!']).count() <= 1;
    if plain {
        format!(":{text}")
    } else {
        format!(":{:?}", text)
    }
}

/// `format("%.<precision>f", value)` as Ruby prints it. Ruby's `BSD__dtoa`
/// (mode 3, `missing/dtoa.c`) first estimates the digits with
/// floating-point arithmetic; when that estimate cannot tell whether the
/// rest is above or below half a unit in the last place, Ruby rounds half
/// to even on the estimated digits (its `half` flag), so 2.675 prints as
/// "2.68" though it is below 2.675. Otherwise the result is the correctly
/// rounded one.
pub fn format_fixed(value: f64, precision: usize) -> String {
    if !value.is_finite() {
        return if value.is_nan() { "NaN".into() } else if value > 0.0 { "Inf".into() } else { "-Inf".into() };
    }
    let sign = if value.is_sign_negative() { "-" } else { "" };
    let value = value.abs();
    if !in_half_band(value, precision as i32) {
        return format!("{sign}{value:.precision$}");
    }
    // Truncate (the exact expansion has at most 1074 fraction digits), then
    // round up when the last digit is odd.
    let exact = format!("{value:.1100}");
    let (integer, fraction) = exact.split_once('.').expect("fixed notation has a point");
    let mut digits: Vec<u8> = integer.bytes().chain(fraction.bytes().take(precision)).map(|b| b - b'0').collect();
    if digits.last().is_some_and(|digit| digit % 2 == 1) {
        round_up(&mut digits);
    }
    let point = digits.len() - precision;
    let text = |digits: &[u8]| digits.iter().map(|digit| char::from(b'0' + digit)).collect::<String>();
    let integer = text(&digits[..point]);
    if precision == 0 {
        format!("{sign}{integer}")
    } else {
        format!("{sign}{integer}.{}", text(&digits[point..]))
    }
}

/// Adds one unit in the last place of `digits`, carrying left.
fn round_up(digits: &mut Vec<u8>) {
    for digit in digits.iter_mut().rev() {
        if *digit == 9 {
            *digit = 0;
        } else {
            *digit += 1;
            return;
        }
    }
    digits.insert(0, 1);
}

/// `tens` in `missing/dtoa.c`: 1e0 to 1e22.
const TENS: [f64; 23] = [
    1e0, 1e1, 1e2, 1e3, 1e4, 1e5, 1e6, 1e7, 1e8, 1e9, 1e10, 1e11, 1e12, 1e13, 1e14, 1e15, 1e16, 1e17, 1e18, 1e19,
    1e20, 1e21, 1e22,
];

/// `bigtens` in `missing/dtoa.c`.
const BIG_TENS: [f64; 5] = [1e16, 1e32, 1e64, 1e128, 1e256];

/// Whether `BSD__dtoa(value, 3, ndigits)` (value positive) ends its
/// floating-point estimate with the rest within `eps` of one half and sets
/// `half`: the "Try to get by with floating-point arithmetic" block, with
/// the decimal exponent `k` estimated as `BSD__dtoa` does.
fn in_half_band(value: f64, ndigits: i32) -> bool {
    let bits = value.to_bits();
    let exponent_field = ((bits >> 52) & 0x7ff) as i32;
    if value == 0.0 || exponent_field == 0 {
        // Zero and subnormal numbers have no digits at two places.
        return false;
    }
    let mantissa = f64::from_bits((bits & ((1 << 52) - 1)) | (1023 << 52));
    // dtoa.c's own constants: log10(2) and its series for log10(1.5).
    #[allow(clippy::approx_constant)]
    let estimate = (mantissa - 1.5) * 0.289529654602168 + 0.1760912590558 + f64::from(exponent_field - 1023) * 0.301029995663981;
    let mut k = estimate as i32;
    if estimate < 0.0 && estimate != f64::from(k) {
        k -= 1;
    }
    let mut k_check = true;
    if (0..=22).contains(&k) {
        if value < TENS[k as usize] {
            k -= 1;
        }
        k_check = false;
    }

    // Mode 3: `i = ndigits + k + 1; ilim = i; ilim1 = i - 1`; Quick_max is 14.
    let mut ilim = ndigits + k + 1;
    let ilim1 = ilim - 1;
    if !(0..=14).contains(&ilim) {
        return false;
    }

    let mut d = value;
    let mut ieps = 2;
    let mut big = 0;
    if k > 0 {
        let mut ds = TENS[(k & 0xf) as usize];
        let mut j = k >> 4;
        if j & 0x10 != 0 {
            j &= 0x10 - 1;
            d /= BIG_TENS[4];
            ieps += 1;
        }
        while j != 0 {
            if j & 1 != 0 {
                ieps += 1;
                ds *= BIG_TENS[big];
            }
            j >>= 1;
            big += 1;
        }
        d /= ds;
    } else if k < 0 {
        let j1 = -k;
        d *= TENS[(j1 & 0xf) as usize];
        let mut j = j1 >> 4;
        while j != 0 {
            if j & 1 != 0 {
                ieps += 1;
                d *= BIG_TENS[big];
            }
            j >>= 1;
            big += 1;
        }
    }
    if k_check && d < 1.0 && ilim > 0 {
        if ilim1 <= 0 {
            return false;
        }
        ilim = ilim1;
        d *= 10.0;
        ieps += 1;
    }
    // `eps = ieps*d + 7`, then `word0(eps) -= (P-1)*Exp_msk1`: divided by 2**52.
    let mut eps = f64::from(ieps) * d + 7.0;
    eps = f64::from_bits(eps.to_bits() - (52 << 52));
    if ilim == 0 {
        // Undecided here goes to the exact path without `half`.
        return false;
    }
    eps *= TENS[(ilim - 1) as usize];
    let mut i = 1;
    loop {
        let digit = d as i64;
        d -= digit as f64;
        if d == 0.0 {
            ilim = i;
        }
        if i == ilim {
            // Neither `d > 0.5 + eps` (bump up) nor `d < 0.5 - eps` (round
            // down); `d` is never NaN.
            return d <= 0.5 + eps && d >= 0.5 - eps;
        }
        i += 1;
        d *= 10.0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_fixed_rounds_as_ruby() {
        // `"%.2f" % v` in Ruby 3.3.
        let cases = [
            (0.125, "0.12"),
            (0.375, "0.38"),
            (2.675, "2.68"),
            (1.005, "1.00"),
            (123456.785, "123456.78"),
            (0.5, "0.50"),
            (99.995, "100.00"),
            (0.004, "0.00"),
            (0.005, "0.01"),
            (0.0051, "0.01"),
            (1e22, "10000000000000000000000.00"),
            (32.0 / 3.0, "10.67"),
            (0.0, "0.00"),
        ];
        for (value, expected) in cases {
            assert_eq!(format_fixed(value, 2), expected, "{value}");
        }
    }

    #[test]
    fn n_way_diff_collapses_shared_lines() {
        let sources = [utf8("# a\ndef x\n  1\nend\n".to_string()), utf8("def x\n  2\nend".to_string())];
        let diff = n_way_diff(&sources).unwrap();
        assert_eq!(diff.bytes, b"A: # a\n   def x\nA:   1\nB:   2\n   end");
    }

    #[test]
    fn group_letters_follow_integer_chr() {
        assert_eq!(group_letter(0).unwrap().bytes, b"A");
        let byte = group_letter(63).unwrap();
        assert_eq!((byte.bytes.as_slice(), byte.encoding), (&[128u8][..], ASCII_8BIT));
        assert_eq!(group_letter(191).unwrap_err().message, "256 out of char range");
    }

    #[test]
    fn appending_follows_ruby_encoding_compatibility() {
        let mut binary = RubyString::new([200u8], ASCII_8BIT);
        append(&mut binary, &utf8("ascii".to_string())).unwrap();
        assert_eq!(binary.encoding, ASCII_8BIT);
        let error = append(&mut binary, &utf8("é".to_string())).unwrap_err();
        assert_eq!(error.message, "incompatible character encodings: ASCII-8BIT and UTF-8");
        let mut ascii = utf8("a".to_string());
        append(&mut ascii, &RubyString::new([200u8], ASCII_8BIT)).unwrap();
        assert_eq!(ascii.encoding, ASCII_8BIT);
    }

    #[test]
    fn symbols_inspect_as_ruby() {
        assert_eq!(symbol_inspect(b"defn"), ":defn");
        assert_eq!(symbol_inspect(b"op_asgn1"), ":op_asgn1");
    }
}
