/// Replace lines [start, end] (1-based, inclusive) of `src` with `replacement`.
/// A CRLF source stays CRLF (the replacement is normalized to match).
pub fn splice_lines(src: &str, start: usize, end: usize, replacement: &str) -> String {
    let crlf = src.contains("\r\n");
    // A source with no final newline keeps that state after the edit — avoids a
    // spurious "\ No newline at end of file" flip in every diff.
    let had_trailing_nl = src.is_empty() || src.ends_with('\n');
    let replacement = replacement.replace("\r\n", "\n");
    let lines: Vec<&str> = src.lines().collect();
    let start_idx = start.saturating_sub(1);
    let end_idx = end.min(lines.len());
    let mut pieces: Vec<&str> = Vec::new();
    pieces.extend(lines[..start_idx.min(lines.len())].iter().copied());
    pieces.push(replacement.trim_end_matches('\n'));
    pieces.extend(lines[end_idx..].iter().copied());
    join_lines(pieces, had_trailing_nl, crlf)
}

/// Join lines with `\n`, appending a trailing newline only when `trailing_nl`.
/// CRLF sources are re-expanded at the end.
fn join_lines(lines: Vec<&str>, trailing_nl: bool, crlf: bool) -> String {
    let mut out = lines.join("\n");
    if trailing_nl && !out.is_empty() {
        out.push('\n');
    }
    if crlf {
        out.replace('\n', "\r\n")
    } else {
        out
    }
}

/// Insert `code` after the first `at` lines of `src` (0 = prepend; out of range
/// appends). Works on an empty source. CRLF is preserved.
pub fn splice_insert(src: &str, at: usize, code: &str) -> String {
    let crlf = src.contains("\r\n");
    let had_trailing_nl = src.is_empty() || src.ends_with('\n');
    let code = code.replace("\r\n", "\n");
    let lines: Vec<&str> = src.lines().collect();
    let at = at.min(lines.len());
    let mut pieces: Vec<&str> = Vec::new();
    pieces.extend(lines[..at].iter().copied());
    pieces.push(code.trim_end_matches('\n'));
    pieces.extend(lines[at..].iter().copied());
    join_lines(pieces, had_trailing_nl, crlf)
}

/// The splice logic for `rename`: replace `old` with `new` at the given
/// identifier positions ((1-based line, byte col), any order). CRLF and the
/// trailing newline are preserved exactly.
pub fn apply_renames(src: &str, positions: &[(usize, usize)], old_len: usize, new: &str) -> String {
    let crlf = src.contains("\r\n");
    let had_trailing_nl = src.ends_with('\n');
    let mut lines: Vec<String> = src.lines().map(str::to_string).collect();
    // one global sort, right-to-left within each line keeps cols valid
    let mut positions: Vec<(usize, usize)> = positions.to_vec();
    positions.sort_unstable_by(|a, b| b.cmp(a));
    for (ln, col) in positions {
        let Some(line) = lines.get_mut(ln - 1) else {
            continue;
        };
        if col + old_len <= line.len() {
            line.replace_range(col..col + old_len, new);
        }
    }
    let sep = if crlf { "\r\n" } else { "\n" };
    let mut out = lines.join(sep);
    if had_trailing_nl {
        out.push_str(sep);
    }
    out
}

/// `splice_insert` for a SYMBOL-anchored insert: one blank line separates the
/// new code from each neighbour, else `insert --after f` glues onto `f`'s `}`.
/// No blank against a blank line, an opener (`{`/`(`/`[`/`:`) or a closer
/// (`}`/`)`/`]`). Blank edges of `code` are dropped so spacing is stable.
/// `--at <file> <line>` bypasses this: the caller gets exactly what it sent.
pub fn splice_insert_spaced(src: &str, at: usize, code: &str) -> String {
    let lines: Vec<&str> = src.lines().collect();
    let at = at.min(lines.len());
    let code = code.replace("\r\n", "\n");
    let body = code.trim_matches('\n');
    let blank = |l: &str| l.trim().is_empty();
    let lead = at > 0
        && !blank(lines[at - 1])
        && !lines[at - 1].trim_end().ends_with(['{', '(', '[', ':']);
    let trail = at < lines.len()
        && !blank(lines[at])
        && !lines[at].trim_start().starts_with(['}', ')', ']']);
    // An empty piece is one blank line; join_lines restores CRLF + final EOL.
    let mut pieces: Vec<&str> = lines[..at].to_vec();
    pieces.extend(lead.then_some(""));
    pieces.extend(body.lines());
    pieces.extend(trail.then_some(""));
    pieces.extend_from_slice(&lines[at..]);
    let had_trailing_nl = src.is_empty() || src.ends_with('\n');
    join_lines(pieces, had_trailing_nl, src.contains("\r\n"))
}

/// Apply `(old, new)` text replacements to `src` in order, each against the
/// result of the previous one. Without `all`, every `old` must occur exactly
/// once — zero or several hits fail the whole batch with the pair's number, so
/// a replace never lands somewhere unintended. A CRLF source matches and
/// writes `\n` in a pair as `\r\n`. Returns the new text and the hit count of
/// each pair.
pub fn replace_pairs(
    src: &str,
    pairs: &[(String, String)],
    all: bool,
) -> Result<(String, usize), String> {
    let crlf = src.contains("\r\n");
    let fix = |s: &str| {
        if crlf && !s.contains('\r') {
            s.replace('\n', "\r\n")
        } else {
            s.to_string()
        }
    };
    let mut out = src.to_string();
    let mut sites = 0;
    for (i, (old, new)) in pairs.iter().enumerate() {
        if old.is_empty() {
            return Err(format!("pair {}: empty search text", i + 1));
        }
        let (old, new) = (fix(old), fix(new));
        let n = out.matches(old.as_str()).count();
        let shown: String = old.trim().chars().take(60).collect();
        match n {
            0 => return Err(format!("pair {}: '{shown}' not found", i + 1)),
            n if n > 1 && !all => {
                return Err(format!(
                "pair {}: '{shown}' occurs {n}× — add surrounding text to make it unique, or --all",
                i + 1
            ))
            }
            _ => {}
        }
        out = out.replace(old.as_str(), &new);
        sites += n;
    }
    Ok((out, sites))
}

/// The 1-based line spans an edit touched, as (in `old`, in `new`): the lines
/// between the common prefix and suffix. Never empty — a pure deletion or
/// insertion still names the line where the cut is, so an error the cut
/// leaves there is inside the span.
pub fn changed_lines(
    old: &str,
    new: &str,
) -> (
    std::ops::RangeInclusive<usize>,
    std::ops::RangeInclusive<usize>,
) {
    let a: Vec<&str> = old.split('\n').collect();
    let b: Vec<&str> = new.split('\n').collect();
    let prefix = a.iter().zip(&b).take_while(|(x, y)| x == y).count();
    let room = a.len().min(b.len()) - prefix;
    let suffix = a
        .iter()
        .rev()
        .zip(b.iter().rev())
        .take(room)
        .take_while(|(x, y)| x == y)
        .count();
    let span = |len: usize| prefix + 1..=(len - suffix).max(prefix + 1);
    (span(a.len()), span(b.len()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
        pairs
            .iter()
            .map(|(a, b)| (a.to_string(), b.to_string()))
            .collect()
    }

    #[test]
    fn changed_lines_spans_the_edit_on_both_sides() {
        assert_eq!(changed_lines("a\nb\nc\n", "a\nB\nc\n"), (2..=2, 2..=2));
        assert_eq!(
            changed_lines("a\nb\nc\n", "a\nb\nx\ny\nc\n"),
            (3..=3, 3..=4)
        );
        // a deletion still names the line where the cut is
        assert_eq!(changed_lines("a\nb\nc\n", "a\nc\n"), (2..=2, 2..=2));
    }

    #[test]
    fn replace_pairs_apply_in_order() {
        let (s, n) = replace_pairs("a b c", &p(&[("a", "x"), ("x b", "y")]), false).unwrap();
        assert_eq!((s.as_str(), n), ("y c", 2));
    }

    #[test]
    fn replace_pairs_refuse_missing_and_duplicate_unless_all() {
        assert!(replace_pairs("a a", &p(&[("a", "b")]), false)
            .unwrap_err()
            .contains("occurs 2×"));
        assert!(replace_pairs("a", &p(&[("a", "b"), ("z", "y")]), false)
            .unwrap_err()
            .starts_with("pair 2"));
        assert!(replace_pairs("a", &p(&[("", "y")]), false).is_err());
        let (s, n) = replace_pairs("a a", &p(&[("a", "b")]), true).unwrap();
        assert_eq!((s.as_str(), n), ("b b", 2));
    }

    #[test]
    fn replace_pairs_match_lf_text_in_a_crlf_source() {
        let (s, _) = replace_pairs("x\r\ny\r\n", &p(&[("x\ny", "a\nb")]), false).unwrap();
        assert_eq!(s, "a\r\nb\r\n");
    }

    #[test]
    fn replaces_middle() {
        let src = "a\nb\nc\nd\n";
        assert_eq!(splice_lines(src, 2, 3, "X\nY"), "a\nX\nY\nd\n");
    }

    #[test]
    fn replaces_first_and_last() {
        assert_eq!(splice_lines("a\nb\n", 1, 1, "Z"), "Z\nb\n");
        assert_eq!(splice_lines("a\nb\n", 2, 2, "Z"), "a\nZ\n");
    }

    #[test]
    fn whole_file() {
        assert_eq!(splice_lines("a\nb\n", 1, 2, "only"), "only\n");
    }

    #[test]
    fn out_of_range_end_is_clamped() {
        assert_eq!(splice_lines("a\nb\n", 2, 99, "Z"), "a\nZ\n");
    }

    #[test]
    fn crlf_source_stays_crlf() {
        let src = "a\r\nb\r\nc\r\n";
        assert_eq!(splice_lines(src, 2, 2, "X\nY"), "a\r\nX\r\nY\r\nc\r\n");
        // CRLF replacement into CRLF source: no double-\r
        assert_eq!(
            splice_lines(src, 2, 2, "X\r\nY\r\n"),
            "a\r\nX\r\nY\r\nc\r\n"
        );
    }

    #[test]
    fn lf_source_stays_lf_even_with_crlf_replacement() {
        assert_eq!(splice_lines("a\nb\n", 2, 2, "X\r\nY"), "a\nX\nY\n");
    }

    #[test]
    fn insert_prepend_middle_append() {
        assert_eq!(splice_insert("a\nb\n", 0, "Z"), "Z\na\nb\n"); // prepend
        assert_eq!(splice_insert("a\nb\n", 1, "Z"), "a\nZ\nb\n"); // after line 1
        assert_eq!(splice_insert("a\nb\n", 99, "Z"), "a\nb\nZ\n"); // clamp → append
    }

    #[test]
    fn splice_preserves_missing_trailing_newline() {
        // last line has no EOL → edit must not add one
        assert_eq!(splice_lines("a\nb", 2, 2, "Z"), "a\nZ");
        assert_eq!(splice_lines("a\nb", 1, 1, "Z"), "Z\nb");
        // editing a non-final line still leaves the (absent) final EOL absent
        assert_eq!(splice_lines("a\nb\nc", 1, 1, "Z"), "Z\nb\nc");
    }

    #[test]
    fn insert_preserves_missing_trailing_newline() {
        assert_eq!(splice_insert("a\nb", 2, "Z"), "a\nb\nZ");
        assert_eq!(splice_insert("a\nb", 0, "Z"), "Z\na\nb");
    }

    #[test]
    fn insert_into_empty_source() {
        assert_eq!(splice_insert("", 0, "fn main() {}"), "fn main() {}\n");
    }

    #[test]
    fn insert_preserves_crlf() {
        assert_eq!(
            splice_insert("a\r\nb\r\n", 1, "X\nY"),
            "a\r\nX\r\nY\r\nb\r\n"
        );
    }

    #[test]
    fn rename_multiple_hits_same_line_right_to_left() {
        let src = "foo(foo, foo)\nbar()\n";
        let pos = vec![(1, 0), (1, 4), (1, 9)];
        assert_eq!(
            apply_renames(src, &pos, 3, "longer"),
            "longer(longer, longer)\nbar()\n"
        );
    }

    #[test]
    fn rename_preserves_crlf_and_trailing_newline() {
        let src = "foo()\r\nfoo()\r\n";
        let out = apply_renames(src, &[(1, 0), (2, 0)], 3, "x");
        assert_eq!(out, "x()\r\nx()\r\n");
        let no_nl = apply_renames("foo", &[(1, 0)], 3, "yy");
        assert_eq!(no_nl, "yy");
    }

    #[test]
    fn spaced_insert_separates_top_level_items() {
        let src = "fn a() {\n}\n\nfn main() {}\n";
        // after `a` (line 2): blank before the new fn, existing blank after
        assert_eq!(
            splice_insert_spaced(src, 2, "fn b() {}\n"),
            "fn a() {\n}\n\nfn b() {}\n\nfn main() {}\n"
        );
        // before `main` (line 4 → at 3): existing blank above, new blank below
        assert_eq!(
            splice_insert_spaced(src, 3, "fn b() {}"),
            "fn a() {\n}\n\nfn b() {}\n\nfn main() {}\n"
        );
        // glued neighbours on both sides get a blank each
        assert_eq!(splice_insert_spaced("x\ny\n", 1, "Z"), "x\n\nZ\n\ny\n");
    }

    #[test]
    fn spaced_insert_hugs_block_edges() {
        // first/last item in a block: no blank against `{` or `}`
        let src = "impl T {\n    fn a() {}\n}\n";
        assert_eq!(
            splice_insert_spaced(src, 2, "    fn b() {}"),
            "impl T {\n    fn a() {}\n\n    fn b() {}\n}\n"
        );
        assert_eq!(
            splice_insert_spaced(src, 1, "    fn z() {}"),
            "impl T {\n    fn z() {}\n\n    fn a() {}\n}\n"
        );
    }

    #[test]
    fn spaced_insert_keeps_crlf_and_edges() {
        assert_eq!(
            splice_insert_spaced("a\r\nb\r\n", 1, "\nX\n\n"),
            "a\r\n\r\nX\r\n\r\nb\r\n"
        );
        assert_eq!(splice_insert_spaced("", 0, "fn m() {}"), "fn m() {}\n");
        assert_eq!(splice_insert_spaced("a\n", 1, "b"), "a\n\nb\n");
    }
}
