# Flay and translator behavior that FlayRs matches on purpose

These look like bugs or surprises, but Flay 2.14.5 on prism 2.1.0 does them,
so FlayRs does too. Each has a fixture in `parity/fixtures/`.

| Behavior | Cause | Fixture |
| --- | --- | --- |
| The root sexp of a file is never a candidate: a file holding one method, duplicated in another file, reports the method's body parts, not the `defn`. | `process_sexp` calls `deep_each`, which yields the root's descendants only. | `flay_root_a`, `flay_root_b` |
| `x * 1 + 2r - 0i` and `x * 1.0 + 2 - 0` are identical. | `identical` uses `Sexp#==`, which compares literals with Ruby's `==`: `1 == 1.0`, `2r == 2`, `0i == 0`. | `flay_numeric_equality` |
| `in [b,]` gives an `array_pat` on line 666. | The translator copies this from ruby_parser: `result.line(666)` for an implicit rest. | `flay_translator_quirks` |
| `@@x = 1` in a method's parameter defaults is `cvdecl`; in the body it is `cvasgn`. | Parameters are visited by the enclosing compiler, whose `in_def` is false. | `flay_translator_quirks` |
| `_1` is `s(:lvar, :_1)`, not a call. | Flay's `TweakIt` replaces `visit_local_variable_read_node`. | `flay_translator_quirks`, `block_numbered` |
| `next *rest` wraps the splat in `svalue`; `break 1, *rest` puts it in an `array`, on the arguments' line. | `visit_next_node` and `visit_break_node` differ. | `flay_translator_quirks` |
| `a&.b = 1, 2` keeps `1, 2` as an `array` argument; `a.c = 1, 2` makes it the written value in `svalue`. | `visit_call_node` pops the write value only for `:attrasgn`, not `:safe_attrasgn`. | `flay_translator_quirks` |
| `/\x80/n` has options 48 and `/\p{Word}/` has 16; `/\xef\xbb\xbf/` in a US-ASCII source has 0. | `Regexp.new` fixes the encoding for non-ASCII characters, escaped or not, and for properties, except for escapes in a US-ASCII regexp (`rb_reg_preprocess`). | `flay_regexp_options`, `flay_us_ascii_source` |
| Strings, symbols and regexps are in the source's encoding even when an escape forced another (`"\u{1E956}"` in a US-ASCII file is a US-ASCII string). Only forced binary changes a string's encoding. | Prism's Ruby API builds every `unescaped` in the source's encoding; the translator forces binary itself. | `flay_us_ascii_source` |
| A comment before a `class`, `module` or `def` in some multibyte sources makes the translator raise, and Flay skips the file. | `attach_comments` slices the source with byte offsets as character indexes (see `flog_rs/parity/QUIRKS.md`). | `raise_comment_*` |
