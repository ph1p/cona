//! `grep`: literal/regex line search over indexed files, hits mapped to their
//! enclosing symbol. `Matcher` is THE line-matching rule; `prefilter_indexed`
//! narrows indexed files in-process, `grep_prefilter` (rg/grep, same mode)
//! only serves `--include-deps`, which searches outside the index.

use crate::commands::{
    defaults, jout, path_filters, render_context_blocks, rewalk_if_vanished, shell_quote, GrepOpts,
    PathFilter, ENCLOSING_SYMBOL_SQL, STALE_NOTE,
};
use crate::{db, entries, indexer};
use anyhow::{anyhow, Result};
use rusqlite::Connection;
use std::collections::HashSet;
use std::path::Path;

/// Substring search over indexed code files. Each hit carries its enclosing
/// symbol so the agent can jump straight to `show <Symbol>`.
///
/// A zero-hit answer is only trusted from a current index: after `git mv` /
/// a branch switch the index still lists paths that are gone and misses the
/// ones that replaced them, so "no matches" would be a lie about the code.
/// That case re-walks once and answers again.
pub fn cmd_grep(
    root: &Path,
    conn: &Connection,
    pattern: &str,
    opts: GrepOpts<'_>,
    json: bool,
) -> Result<(String, i64)> {
    let first = grep_once(root, conn, pattern, opts, json)?;
    if first.hits > 0 || opts.include_deps || !rewalk_if_vanished(root, conn) {
        return Ok((first.out, first.baseline));
    }
    let again = grep_once(root, conn, pattern, opts, json)?;
    if json {
        return Ok((again.out, again.baseline));
    }
    Ok((format!("{STALE_NOTE}{}", again.out), again.baseline))
}

/// One search's rendered answer plus how many hits it holds (`-l`/`-c`:
/// matching files). "Empty" is read off the count, never off the text.
struct Answer {
    out: String,
    baseline: i64,
    hits: usize,
}

/// The matcher that produced the candidates (the regex one after a literal
/// miss), the files that may hold a hit, and the `note:` lines saying how the
/// list came about (always empty under `json`).
struct Selected {
    matcher: Matcher,
    files: Vec<String>,
    note: String,
}

/// Which files to scan and with which matcher: scope, prefilter, the
/// literal→regex retry, `--no-tests` and the generated-file fold.
fn select_files(
    root: &Path,
    conn: &Connection,
    pattern: &str,
    opts: GrepOpts<'_>,
    json: bool,
) -> Result<Selected> {
    let GrepOpts {
        ignore_case,
        regex,
        path: path_filter,
        include_deps,
        word,
        no_tests,
        exclude,
        ..
    } = opts;
    let mut matcher = Matcher::build(pattern, ignore_case, regex, word)?;
    let pf = PathFilter::new(root, path_filter);
    let mut fell_back = false;
    let mut scope_note = String::new();
    let mut stmt = conn.prepare("SELECT path FROM files ORDER BY path")?;
    let mut files: Vec<String> = stmt.query_map([], |r| r.get(0))?.flatten().collect();
    if include_deps {
        // --include-deps searches OUTSIDE the index by design: dependency trees
        // are never indexed, so intersecting with the index would make the flag
        // a no-op. rg/grep's list becomes the file list (hits there just carry
        // no enclosing symbol), sorted for deterministic output. A directory
        // scope becomes rg's search root, so a scoped query walks only that.
        let Some(candidates) = grep_prefilter(
            root,
            matcher.source(pattern),
            &matcher,
            ignore_case,
            pf.search_root(),
            true,
        ) else {
            // No rg and no grep: the index is all we have, so the flag cannot
            // widen the search. Say so rather than silently returning repo-only hits.
            return Err(anyhow::anyhow!(
                "--include-deps needs `rg` or `grep` on PATH — dependency dirs are not indexed, so there is nothing to search without one"
            ));
        };
        files = candidates.into_iter().collect();
        files.sort();
        files.retain(|f| pf.ok(f));
    } else {
        files.retain(|f| pf.ok(f));
        if files.is_empty() && pf.is_scoped() {
            // A scope holding no indexed file is the real answer — searching
            // on would report "no matches", which reads as "the code isn't
            // there". A file created since the walk is indexed on the spot.
            match unseen_scope(root, conn, pf.as_str()) {
                Ok(f) => files = f,
                Err(e) => {
                    let p = pf.as_str();
                    if root.join(p).exists() {
                        return Err(e);
                    }
                    let Some(f) = crate::commands::sole_file_named(conn, p) else {
                        return Err(e);
                    };
                    scope_note =
                        format!("note: no file '{p}' — searched {f}, the only file of that name\n");
                    files = vec![f];
                }
            }
        }
        // `\bstate\b`, `\.alarm`, `a|b`: grep habits that match nothing
        // verbatim. Agents rarely retry an empty answer — they conclude the code
        // doesn't exist — so a zero-hit literal that compiles as a regex is
        // answered as one, with a note saying which reading produced the hits.
        let retry = !regex && regex_intent(pattern);
        // the retry's file list; only a regex-looking literal pays for the copy
        let all = if retry { files.clone() } else { Vec::new() };
        files = prefilter_indexed(root, files, &matcher);
        if files.is_empty() && retry {
            if let Some(re) = retry_regex(pattern, ignore_case, word) {
                let hits = prefilter_indexed(root, all, &re);
                if !hits.is_empty() {
                    matcher = re;
                    files = hits;
                    fell_back = true;
                }
            }
        }
    }
    if no_tests {
        files.retain(|f| !entries::is_test_path(f));
    }
    let skip = path_filters(root, exclude);
    files.retain(|f| !skip.iter().any(|x| x.ok(f)));
    let mut note = if fell_back && !json {
        regex_note(&matcher, pattern)
    } else {
        String::new()
    };
    if !json {
        note.insert_str(0, &scope_note);
        // the retry's own note already prints the salvaged source
        if regex && !fell_back && salvaged_regex(pattern) {
            note.push_str(&format!(
                "note: invalid regex — branches that do not parse were matched literally: '{}'\n",
                matcher.source(pattern)
            ));
        }
    }
    // Codegen/lockfile hits bury hand-written ones (`routeTree.gen.ts` lists
    // every route). Fold them into one line — but only when something else
    // matched, so a search that only generated code answers still answers.
    if !include_deps && files.iter().any(|f| !entries::is_generated_path(f)) {
        let (generated, kept): (Vec<String>, Vec<String>) = files
            .into_iter()
            .partition(|f| entries::is_generated_path(f));
        files = kept;
        if !generated.is_empty() && !json {
            let shown: Vec<&str> = generated.iter().take(3).map(String::as_str).collect();
            let more = if generated.len() > 3 { ", …" } else { "" };
            note.push_str(&format!(
                "note: skipped {} generated file(s): {}{more} — --path <file> searches one\n",
                generated.len(),
                shown.join(", ")
            ));
        }
    }
    Ok(Selected {
        matcher,
        files,
        note,
    })
}

fn grep_once(
    root: &Path,
    conn: &Connection,
    pattern: &str,
    opts: GrepOpts<'_>,
    json: bool,
) -> Result<Answer> {
    let GrepOpts {
        include_deps,
        files_only,
        count,
        ..
    } = opts;
    let Selected {
        matcher,
        files,
        note,
    } = select_files(root, conn, pattern, opts, json)?;
    let sources = read_sources(root, files);
    if files_only || count {
        let found = count_lines(&matcher, sources);
        let mut answer = grep_files(root, conn, pattern, &found, opts, json)?;
        answer.out.insert_str(0, &note);
        return Ok(answer);
    }
    let mut enclosing = conn.prepare(ENCLOSING_SYMBOL_SQL)?;
    let mut fresh = String::new();
    let scan = scan_hits(&matcher, sources, opts, |rel, _, ln| {
        // Symbol ranges come from the index — refresh before labeling, once
        // per file. Skipped under --include-deps: most dep hits have no
        // `files` row, and is_stale() treats that as stale, so each would pay
        // a full parse + write txn for symbols the indexer never creates.
        if fresh != rel && !include_deps {
            indexer::ensure_fresh(root, conn, rel);
            fresh = rel.to_string();
        }
        enclosing
            .query_row(rusqlite::params![rel, ln as i64], |r| r.get(0))
            .unwrap_or_default()
    });
    if json {
        let (out, baseline) = jout(&hit_items(&scan.hits), scan.baseline)?;
        return Ok(Answer {
            out,
            baseline,
            hits: scan.hits.len(),
        });
    }
    let mut out = note;
    render_hits(&mut out, &scan, &matcher);
    if scan.hits.is_empty() {
        out.push_str(&no_matches(root, conn, pattern, opts)?);
    }
    Ok(Answer {
        out,
        baseline: scan.baseline,
        hits: scan.hits.len(),
    })
}

/// One grep hit: file, line, enclosing symbol, shown text.
pub(super) type Hit = (String, usize, String, String);

/// What one pass over `(path, source)` pairs found — shared by the indexed
/// grep and `--rev`, which differ only in where sources and labels come from.
pub(super) struct Scan {
    pub hits: Vec<Hit>,
    /// per hit, the surrounding lines asked for with -A/-B/-C (empty otherwise)
    pub ctx: Vec<Vec<(usize, String)>>,
    /// every match, shown or not — the truncation line names what --limit hides
    pub total: usize,
    /// per hit file, a grep pass + a Read window around each shown match —
    /// what this search costs without cona, NOT the whole file
    pub baseline: i64,
}

/// Scan `sources` line by line. `label(path, source, line)` names the
/// enclosing symbol; it runs only for hits that are shown.
pub(super) fn scan_hits(
    matcher: &Matcher,
    sources: impl IntoIterator<Item = (String, String)>,
    opts: GrepOpts<'_>,
    mut label: impl FnMut(&str, &str, usize) -> String,
) -> Scan {
    let GrepOpts {
        limit,
        only_matching,
        full_lines,
        ..
    } = opts;
    // -o prints the match itself, so context lines have nothing to attach to
    let (before, after) = if only_matching {
        (0, 0)
    } else {
        (opts.before, opts.after)
    };
    let clip = |line: &str| {
        if full_lines {
            line.to_string()
        } else {
            matcher.clip(line)
        }
    };
    let mut scan = Scan {
        hits: Vec::new(),
        ctx: Vec::new(),
        total: 0,
        baseline: 0,
    };
    for (rel, src) in sources {
        let mut match_lines: Vec<usize> = Vec::new();
        let lines: Vec<&str> = if before + after > 0 {
            src.lines().collect()
        } else {
            Vec::new()
        };
        for (ln, line) in src.lines().enumerate() {
            if !matcher.is_match(line) {
                continue;
            }
            if scan.hits.len() >= limit && !only_matching {
                scan.total += 1;
                continue;
            }
            let parts = if only_matching {
                matcher.matches(line)
            } else {
                vec![clip(line.trim())]
            };
            scan.total += parts.len();
            if scan.hits.len() >= limit {
                continue;
            }
            match_lines.push(ln + 1);
            let sym = label(&rel, &src, ln + 1);
            for part in parts {
                if scan.hits.len() < limit {
                    scan.hits.push((rel.clone(), ln + 1, sym.clone(), part));
                }
            }
            if !lines.is_empty() {
                let lo = ln.saturating_sub(before);
                let hi = (ln + after).min(lines.len() - 1);
                scan.ctx.push(
                    (lo..=hi)
                        .map(|i| (i + 1, clip(lines[i].trim_end())))
                        .collect(),
                );
            }
        }
        if !match_lines.is_empty() {
            // full line lengths, so the ±READ_PAD_LINES window isn't clamped
            // near the file's end or when the limit truncates mid-scan
            let line_lens: Vec<usize> = src.lines().map(str::len).collect();
            scan.baseline += db::baseline_tokens(&line_lens, &match_lines);
        }
    }
    scan
}

pub(super) fn hit_items(hits: &[Hit]) -> Vec<serde_json::Value> {
    hits.iter()
        .map(|(f, l, sym, t)| serde_json::json!({"file": f, "line": l, "symbol": sym, "text": t}))
        .collect()
}

/// Hits as text (context blocks under -A/-B/-C) plus the truncation line.
pub(super) fn render_hits(out: &mut String, scan: &Scan, matcher: &Matcher) {
    if !scan.ctx.is_empty() {
        let blocks = scan
            .hits
            .iter()
            .zip(&scan.ctx)
            .map(|((f, l, sym, _), w)| (f.as_str(), *l, sym.as_str(), w.as_slice()));
        render_context_blocks(out, blocks, |_, _, t| matcher.is_match(t));
    } else {
        for (f, l, sym, t) in &scan.hits {
            if sym.is_empty() {
                out.push_str(&format!("{f}:{l}: {t}\n"));
            } else {
                out.push_str(&format!("{f}:{l} (in {sym}): {t}\n"));
            }
        }
    }
    if scan.total > scan.hits.len() {
        out.push_str(&format!(
            "… truncated: {} of {} hits shown (raise --limit)\n",
            scan.hits.len(),
            scan.total
        ));
    }
}

/// The note on a zero-hit literal answered as a regex.
pub(super) fn regex_note(matcher: &Matcher, pattern: &str) -> String {
    format!(
        "note: no literal match — searched '{}' as a regex (literal is the default; --regex skips this)\n",
        matcher.source(pattern)
    )
}

/// Matching-line count per file, files without a match dropped. Never
/// truncated: a file list or a count that stops at --limit answers
/// "where / how many" wrongly, and a line per file is already compact.
/// Working-tree sources of `files`; an unreadable one is skipped.
fn read_sources(root: &Path, files: Vec<String>) -> impl Iterator<Item = (String, String)> + '_ {
    files.into_iter().filter_map(|rel| {
        let src = std::fs::read_to_string(root.join(&rel)).ok()?;
        Some((rel, src))
    })
}

pub(super) fn count_lines(
    matcher: &Matcher,
    sources: impl IntoIterator<Item = (String, String)>,
) -> Vec<(String, usize)> {
    sources
        .into_iter()
        .filter_map(|(rel, src)| {
            let n = src.lines().filter(|l| matcher.is_match(l)).count();
            (n > 0).then_some((rel, n))
        })
        .collect()
}

/// `-l` / `-c` lines, plus the `total:` line when counting over several files.
pub(super) fn render_counts(found: &[(String, usize)], count: bool) -> String {
    let mut out = String::new();
    for (f, n) in found {
        if count {
            out.push_str(&format!("{f}:{n}\n"));
        } else {
            out.push_str(&format!("{f}\n"));
        }
    }
    if count && found.len() > 1 {
        let sum: usize = found.iter().map(|(_, n)| n).sum();
        out.push_str(&format!("total: {sum} in {} files\n", found.len()));
    }
    out
}

/// `-l`/`-c`: one line per matching file. Nothing to label, so no index
/// lookups; the baseline is 0 — `grep -l` costs the same without cona.
fn grep_files(
    root: &Path,
    conn: &Connection,
    pattern: &str,
    found: &[(String, usize)],
    opts: GrepOpts<'_>,
    json: bool,
) -> Result<Answer> {
    let hits = found.len();
    if json {
        let items: Vec<_> = found
            .iter()
            .map(|(f, n)| serde_json::json!({"file": f, "count": n}))
            .collect();
        let (out, baseline) = jout(&items, 0)?;
        return Ok(Answer {
            out,
            baseline,
            hits,
        });
    }
    let mut out = render_counts(found, opts.count);
    if found.is_empty() {
        out.push_str(&no_matches(root, conn, pattern, opts)?);
    }
    Ok(Answer {
        out,
        baseline: 0,
        hits,
    })
}

/// The zero-hit message. Under `--path` it searches the rest of the repo
/// itself and shows what is there — a "try without --path" hint only costs the
/// agent a second call to learn the same thing.
fn no_matches(root: &Path, conn: &Connection, pattern: &str, opts: GrepOpts<'_>) -> Result<String> {
    let mut out = String::new();
    let path_filter = opts.path;
    out.push_str(&format!("no matches for '{pattern}'"));
    // A regex-looking pattern with zero hits is the worst failure mode — the
    // agent concludes the code doesn't exist. cmd_grep already retried it as a
    // regex, so say both readings came up empty and offer the plain word in it.
    // Only for an index-wide search: under --path the elsewhere-search below
    // answers more than a hint could.
    let literal = regexish_literal(pattern).filter(|_| !opts.regex && path_filter.is_none());
    if let Some(literal) = literal {
        let tried = if !regex_intent(pattern) {
            "verbatim (--regex for a pattern)"
        } else if retry_regex(pattern, opts.ignore_case, false).is_some() {
            "verbatim or as a regex"
        } else if Matcher::new(pattern, opts.ignore_case, true).is_ok() {
            "verbatim (as a regex it matches every line)"
        } else {
            "verbatim (it is not a valid regex)"
        };
        out.push_str(&format!(" — searched {tried}"));
        if !literal.is_empty() && literal != pattern {
            out.push_str(&format!(
                "\n  try the plain part: `cona grep {}`",
                shell_quote(&literal)
            ));
        }
    } else if let Some(scope) = path_filter {
        out.push_str(&format!(" under '{scope}'"));
        // One line on where the pattern does live: enough to spot a wrong
        // scope, without burying the "no" under unrelated hits.
        if !opts.strict_path && !opts.include_deps {
            let wide = GrepOpts { path: None, ..opts };
            let Selected { matcher, files, .. } = select_files(root, conn, pattern, wide, true)?;
            let rows = count_lines(&matcher, read_sources(root, files));
            if rows.is_empty() {
                out.push_str(" — none anywhere in the repo");
            } else {
                let hits: usize = rows.iter().map(|(_, n)| n).sum();
                let names: Vec<&str> = rows
                    .iter()
                    .map(|(f, _)| f.as_str())
                    .take(defaults::GREP_ELSEWHERE)
                    .collect();
                let more = if rows.len() > names.len() {
                    ", …"
                } else {
                    ""
                };
                out.push_str(&format!(
                    " — elsewhere: {hits} hit(s) in {} file(s): {}{more}",
                    rows.len(),
                    names.join(", ")
                ));
            }
        }
    } else if !looks_like_name(pattern) {
        out.push_str(" anywhere in the repo");
    }
    out.push('\n');
    // Guessed names (`drawCountBadge`, `fn rel_\|fn to_rel`) are the
    // commonest miss: list the nearest symbols, so the next call is a `show`,
    // not another guess. Index-wide misses only — a scoped one already says
    // where the pattern lives.
    if path_filter.is_none() && !opts.include_deps {
        let name = looks_like_name(pattern).then_some(pattern);
        let words = name.map_or_else(|| guess_terms(pattern), str::to_string);
        let rows = crate::commands::closest_symbols(
            conn,
            name,
            Some((root, &words)),
            None,
            defaults::GREP_CLOSEST,
        );
        if !rows.is_empty() {
            out.push_str("  closest symbols:\n");
            for row in rows {
                out.push_str(&format!("    {row}\n"));
            }
        } else if looks_like_name(pattern) {
            out.push_str(&format!(
                "  try `cona find {pattern}` — symbol search with a typo-tolerant fallback\n"
            ));
        }
    }
    Ok(out)
}

/// The file list for a `--path` scope that holds no indexed file. A file on
/// disk the walk has not seen yet is indexed now and searched; anything else
/// is an error naming the cause, never a silent repo-wide or empty search.
fn unseen_scope(root: &Path, conn: &Connection, scope: &str) -> Result<Vec<String>> {
    let rel = scope.trim_start_matches("./").trim_end_matches('/');
    let on_disk = root.join(rel);
    if on_disk.is_file() {
        return match crate::commands::index_if_unseen(root, conn, rel) {
            Ok(_) => Ok(vec![rel.to_string()]),
            Err(why) => Err(anyhow!(
                "'{scope}' is not indexed ({why}) — search it with plain grep/rg"
            )),
        };
    }
    if on_disk.is_dir() {
        return Err(anyhow!(
            "no indexed files under '{scope}' — new files need `cona index`; \
             dependency/build dirs need --include-deps"
        ));
    }
    Err(anyhow!(
        "--path '{scope}' names no indexed file or directory{}",
        crate::commands::did_you_mean_file(conn, scope)
    ))
}

/// Was the pattern WRITTEN as a regex? Gates the zero-hit regex retry: `\b`,
/// `\.`, `.*`, `a|b`, `[a-z]`, `^x`/`x$` are regex habits, while `?`, `*`,
/// `(` and `||` are ordinary code — retrying `.error ??` or `a || b` as a
/// regex matches nearly every line and answers a question nobody asked.
pub(super) fn regex_intent(pattern: &str) -> bool {
    let b = pattern.as_bytes();
    for (i, c) in b.iter().enumerate() {
        let next = b.get(i + 1).copied();
        let prev = i.checked_sub(1).map(|j| b[j]);
        let hit = match c {
            b'\\' => next.is_some_and(|n| b"bBsSwWdD.()[]{}+*?^$|".contains(&n)),
            b'.' => matches!(next, Some(b'*' | b'+')),
            // `a|b`, not `a || b` or the union type `A | B`
            b'|' => {
                let plain = |x: Option<u8>| x.is_some_and(|x| x != b'|' && x != b' ');
                plain(prev) && plain(next)
            }
            b'[' => {
                let class = pattern[i + 1..].split(']').next().unwrap_or("");
                pattern[i + 1..].contains(']')
                    && (class.starts_with('^')
                        || class.as_bytes().windows(3).any(|w| {
                            w[1] == b'-'
                                && w[0].is_ascii_alphanumeric()
                                && w[2].is_ascii_alphanumeric()
                        }))
            }
            _ => false,
        };
        if hit {
            return true;
        }
    }
    pattern.len() > 1 && (pattern.starts_with('^') || pattern.ends_with('$'))
}

/// The regex a zero-hit literal is retried as — `None` when the pattern can
/// match the empty string. `labels || \[\]` trips `regex_intent` on `\[` but
/// reads `||` as an empty branch: the retry would answer with every line of
/// the repo. Tested before `-w` wraps it in `\b…\b`, which hides the
/// empty branch from an `""` probe while still matching nearly every line.
/// Top-level `|` branches of a regex (unescaped, outside `[...]`); invalid
/// branches escaped. None when there is one branch or none was invalid.
pub(super) fn salvage_branches(src: &str) -> Option<String> {
    let (mut branches, mut cur, mut esc, mut class) = (Vec::new(), String::new(), false, false);
    for c in src.chars() {
        match c {
            _ if esc => esc = false,
            '\\' => esc = true,
            '[' => class = true,
            ']' => class = false,
            '|' if !class => {
                branches.push(std::mem::take(&mut cur));
                continue;
            }
            _ => {}
        }
        cur.push(c);
    }
    branches.push(cur);
    if branches.len() < 2 || branches.iter().any(|b| b.is_empty()) {
        return None;
    }
    if branches.iter().all(|b| regex::Regex::new(b).is_ok()) {
        return None;
    }
    let out: Vec<String> = branches
        .iter()
        .map(|b| match regex::Regex::new(b) {
            Ok(_) => b.clone(),
            Err(_) => regex::escape(b),
        })
        .collect();
    Some(out.join("|"))
}

/// The branches of a grep BRE alternation `a\|b`, or `None` when there is
/// none. Only a `\|` whose backslash is itself unescaped splits:
/// `contains("\\|")` is an escaped backslash followed by a plain `|`. An
/// empty branch (`\|x`, `a\|\|b`, `x\|`) would match every line, so that
/// `\|` was never alternation but the literal pipe a Rust regex reads it as
/// (`\| *tee`): `None` too.
pub(super) fn bre_branches(pattern: &str) -> Option<Vec<&str>> {
    let (bytes, mut out, mut start, mut i) = (pattern.as_bytes(), Vec::new(), 0, 0);
    while i < bytes.len() {
        if bytes[i] == b'\\' {
            if bytes.get(i + 1) == Some(&b'|') {
                out.push(&pattern[start..i]);
                start = i + 2;
            }
            i += 2;
        } else {
            i += 1;
        }
    }
    if out.is_empty() {
        return None;
    }
    out.push(&pattern[start..]);
    (!out.iter().any(|b| b.is_empty())).then_some(out)
}

/// Did `Matcher::new(pattern, _, true)` only compile through `salvage_branches`?
pub(super) fn salvaged_regex(pattern: &str) -> bool {
    let src = bre_branches(pattern).map_or_else(|| pattern.to_string(), |b| b.join("|"));
    regex::Regex::new(&src).is_err() && salvage_branches(&src).is_some()
}

pub(super) fn retry_regex(pattern: &str, ignore_case: bool, word: bool) -> Option<Matcher> {
    let bare = Matcher::new(pattern, ignore_case, true).ok()?;
    if bare.is_match("") {
        return None;
    }
    if !word {
        return Some(bare);
    }
    Matcher::build(pattern, ignore_case, true, word).ok()
}

/// Split `grep A B…` positionals into real paths and extra patterns. Agents
/// write `cona grep onCommandEnd onCommandStart` meaning EITHER name; read as a
/// path, B scoped the search to a directory that does not exist. A positional
/// that is a bare identifier (no `/`, no `.`) AND names nothing on disk — under
/// the cwd or the root — is a pattern; everything else stays a path, so a
/// prefix filter like `src/comm` keeps working.
pub fn split_positionals<'a>(root: &Path, args: &'a [String]) -> (Vec<&'a str>, Vec<&'a str>) {
    args.iter().map(String::as_str).partition(|a| {
        !a.is_empty()
            && a.chars().all(crate::lang::is_ident_char)
            && !Path::new(a).exists()
            && !root.join(a).exists()
    })
}

/// One identifier (or a dotted path) — something `find` could resolve. Text
/// with spaces, quotes or punctuation never names a symbol.
fn looks_like_name(pattern: &str) -> bool {
    !pattern.is_empty()
        && pattern
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '_' | '$' | '.' | ':'))
}

/// THE line-matching rule behind `grep`, in one place so the mode can't drift
/// between the in-process scan and the rg/grep prefilter.
///
/// Literal is the default: `foo.bar` or `Vec<T>` are ordinary code and must not
/// be reinterpreted. `--regex` opts in.
pub(crate) enum Matcher {
    /// Pre-lowercased when `ignore_case`, so the needle isn't rebuilt per line.
    Literal {
        needle: String,
        ignore_case: bool,
    },
    Regex(regex::Regex),
}

impl Matcher {
    /// Case-sensitive literal for identifier patterns — a name holding `$` or
    /// `.` must match itself.
    pub(crate) fn literal(pattern: &str) -> Self {
        Matcher::Literal {
            needle: pattern.to_string(),
            ignore_case: false,
        }
    }

    /// `Err` only for an invalid regex — the caller surfaces it verbatim, since
    /// a silent fallback to literal would answer a different question.
    pub(super) fn new(pattern: &str, ignore_case: bool, regex: bool) -> Result<Self> {
        // `a\|b` is grep's (BRE) alternation, typed out of habit in both modes.
        // Verbatim it matches nothing ("the code doesn't exist"), so it means
        // either branch: literals stay literal; under --regex it becomes `|`
        // (a literal pipe there is `[|]`).
        // An empty branch never is (`bre_branches`); the pattern then goes
        // through verbatim.
        if let Some(branches) = bre_branches(pattern) {
            // A branch holding another escape (`run\b\|\.alarm`) is grep BRE
            // through and through — escaping it again would hunt for a literal
            // backslash. Read the whole pattern as the regex it was written as.
            // If it doesn't compile that way, the branches stay literal.
            let bre = branches.iter().any(|b| b.contains('\\'));
            let literal = crate::search::any_of(branches.iter().copied());
            let joined = branches.join("|");
            if bre && !regex {
                // Either reading may be the one meant (`\(` is a regex escape
                // AND Swift interpolation), so match both rather than guess.
                let both = format!("(?:{joined})|{literal}");
                if let Ok(m) = Self::compile(&both, ignore_case) {
                    return Ok(m);
                }
            }
            // Compiled directly, never through `new` again: an escaped branch
            // holds `\|` itself (`regex::escape("||")`), which a second pass
            // would split into an empty branch that matches every line. An
            // escaped literal always compiles, so salvage only touches --regex.
            return Self::compile_salvaged(if regex { &joined } else { &literal }, ignore_case);
        }
        if !regex {
            let needle = if ignore_case {
                pattern.to_lowercase()
            } else {
                pattern.to_string()
            };
            return Ok(Matcher::Literal {
                needle,
                ignore_case,
            });
        }
        Self::compile_salvaged(pattern, ignore_case)
    }

    /// `compile`, but an alternation whose branches do not all parse
    /// (`fn frame(|fn match_row`: grep habit, `(` meant literally) keeps the
    /// branches that do and escapes the rest. A single invalid branch stays
    /// an error — there is no reading to salvage. `salvaged_regex` names it.
    fn compile_salvaged(pattern: &str, ignore_case: bool) -> Result<Self> {
        Self::compile(pattern, ignore_case).or_else(|e| {
            salvage_branches(pattern)
                .and_then(|s| Self::compile(&s, ignore_case).ok())
                .ok_or(e)
        })
    }

    fn compile(pattern: &str, ignore_case: bool) -> Result<Self> {
        regex::RegexBuilder::new(pattern)
            .case_insensitive(ignore_case)
            .build()
            .map(Matcher::Regex)
            .map_err(|e| {
                anyhow!("invalid regex '{pattern}': {e}\n  drop --regex to search it literally")
            })
    }

    /// `new`, plus `-w`: the match must not sit inside a longer word. A word
    /// boundary is only asked for on a side where the pattern itself ends in
    /// a word character — `\b` next to `.` or `(` could never match.
    pub(super) fn build(pattern: &str, ignore_case: bool, regex: bool, word: bool) -> Result<Self> {
        let m = Self::new(pattern, ignore_case, regex)?;
        if !word {
            return Ok(m);
        }
        let is_word = |c: Option<char>| c.is_some_and(crate::lang::is_ident_char);
        let (src, lead, trail) = match &m {
            Matcher::Regex(re) => (re.as_str().to_string(), true, true),
            Matcher::Literal { .. } => (
                regex::escape(pattern),
                is_word(pattern.chars().next()),
                is_word(pattern.chars().last()),
            ),
        };
        let b = |on: bool| if on { "\\b" } else { "" };
        Self::compile(&format!("{}(?:{src}){}", b(lead), b(trail)), ignore_case)
    }

    /// Every match on `line`, for `-o`.
    pub(super) fn matches(&self, line: &str) -> Vec<String> {
        match self {
            Matcher::Regex(re) => re.find_iter(line).map(|m| m.as_str().to_string()).collect(),
            Matcher::Literal {
                needle,
                ignore_case: true,
            } => {
                let low = line.to_lowercase();
                // offsets only carry over when case-folding kept byte lengths
                let src = if low.len() == line.len() { line } else { &low };
                low.match_indices(needle.as_str())
                    .filter_map(|(i, m)| src.get(i..i + m.len()))
                    .map(str::to_string)
                    .collect()
            }
            Matcher::Literal { needle, .. } => {
                line.matches(needle.as_str()).map(str::to_string).collect()
            }
        }
    }

    /// The pattern as this matcher reads it, for the prefilter — differs from
    /// the user's text only when `\|` alternation was rewritten into a regex.
    pub(super) fn source<'a>(&'a self, pattern: &'a str) -> &'a str {
        match self {
            Matcher::Regex(re) => re.as_str(),
            Matcher::Literal { .. } => pattern,
        }
    }

    /// Could any line of `text` match? A superset test over the whole buffer —
    /// one substring search per file instead of one per line. Regex goes line
    /// by line so `^`/`$` keep their per-line meaning.
    pub(crate) fn matches_text(&self, text: &str) -> bool {
        match self {
            Matcher::Literal {
                needle,
                ignore_case: true,
            } => text.to_lowercase().contains(needle.as_str()),
            Matcher::Literal { needle, .. } => text.contains(needle.as_str()),
            Matcher::Regex(re) => text.lines().any(|l| re.is_match(l)),
        }
    }

    /// Byte offset of the first match in `line` (0 when unknown — a
    /// case-folded line whose byte length changed).
    fn match_start(&self, line: &str) -> usize {
        match self {
            Matcher::Literal {
                needle,
                ignore_case: true,
            } => {
                let low = line.to_lowercase();
                if low.len() == line.len() {
                    low.find(needle.as_str()).unwrap_or(0)
                } else {
                    0
                }
            }
            Matcher::Literal { needle, .. } => line.find(needle.as_str()).unwrap_or(0),
            Matcher::Regex(re) => re.find(line).map_or(0, |m| m.start()),
        }
    }

    /// `line` itself, or — past `defaults::GREP_LINE_MAX` chars — a window
    /// around the first match with `…` marking each cut and the full length.
    pub(super) fn clip(&self, line: &str) -> String {
        let max = defaults::GREP_LINE_MAX;
        let total = line.chars().count();
        if total <= max {
            return line.to_string();
        }
        let at = line[..self.match_start(line)].chars().count();
        let lo = at.saturating_sub(max / 3).min(total - max);
        let body: String = line.chars().skip(lo).take(max).collect();
        let head = if lo > 0 { "…" } else { "" };
        let tail = if lo + max < total { "…" } else { "" };
        format!("{head}{body}{tail} [{total} chars]")
    }

    pub(super) fn is_match(&self, line: &str) -> bool {
        match self {
            Matcher::Literal {
                needle,
                ignore_case: true,
            } => line.to_lowercase().contains(needle),
            Matcher::Literal { needle, .. } => line.contains(needle),
            Matcher::Regex(re) => re.is_match(line),
        }
    }

    /// The flag rg/grep needs to read the pattern as we do, if any. rg already
    /// speaks our Rust-regex dialect; system grep needs ERE to come close. A
    /// disagreeing prefilter would drop files holding real matches.
    fn prefilter_flag(&self, bin: &str) -> Option<&'static str> {
        match self {
            Matcher::Literal { .. } if bin == "rg" => Some("--fixed-strings"),
            Matcher::Literal { .. } => Some("-F"),
            Matcher::Regex(_) if bin == "rg" => None,
            Matcher::Regex(_) => Some("-E"),
        }
    }
}

/// Some(longest plain run) when the pattern *looks* like a regex. Only explains
/// a zero-hit literal search — never changes matching.
fn regexish_literal(pattern: &str) -> Option<String> {
    const META: [char; 11] = ['(', ')', '[', ']', '|', '+', '*', '?', '^', '$', '\\'];
    if !pattern.contains(|c| META.contains(&c)) {
        return None;
    }
    // e.g. `tokens_(out|saved)` → `tokens_`.
    Some(
        regex_fragments(pattern)
            .into_iter()
            .max_by_key(|s| s.len())
            .unwrap_or_default(),
    )
}

/// The plain runs of a pattern, split at regex syntax, `.`, braces and
/// spaces. An escape like `\b` or `\s` is one separator, not a `\` plus the
/// word it prefixes (`\bstate` → `state`). May hold empty runs.
fn regex_fragments(pattern: &str) -> Vec<String> {
    let mut plain = String::with_capacity(pattern.len());
    let mut chars = pattern.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            chars.next();
            plain.push('\0');
        } else if "()[]|+*?^$.{} ".contains(c) {
            plain.push('\0');
        } else {
            plain.push(c);
        }
    }
    plain.split('\0').map(str::to_string).collect()
}

/// The words of a pattern that found nothing, as a lexical search query:
/// regex syntax, stopwords and declaration keywords dropped, deduped (order
/// is irrelevant to scoring). Empty when nothing name-like remains (`"  + `).
fn guess_terms(pattern: &str) -> String {
    crate::search::query_tokens(&regex_fragments(pattern).join(" "))
        .into_iter()
        .filter(|t| t.chars().count() >= 2 && !t.chars().all(|c| c.is_ascii_digit()))
        .collect::<Vec<_>>()
        .join(" ")
}

/// The indexed `files` that could hold a match, order kept. Replaces the rg
/// subprocess for index-scoped searches: the index already names every file, so
/// spawning rg to walk the tree again cost more than reading them (≈25ms vs a
/// few ms on a mid-size repo) — and rg's paths needed per-OS normalizing.
/// Unreadable files drop out; every caller skips them anyway.
pub(crate) fn prefilter_indexed(root: &Path, files: Vec<String>, matcher: &Matcher) -> Vec<String> {
    let keep = crate::commands::par_map(&files, 64, |rel| {
        std::fs::read_to_string(root.join(rel)).is_ok_and(|src| matcher.matches_text(&src))
    });
    files
        .into_iter()
        .zip(keep)
        .filter_map(|(f, k)| k.then_some(f))
        .collect()
}

/// Files containing `pattern`, via ripgrep, else system grep. `None` = no
/// prefilter (tool missing or errored) — caller scans everything, fail-open.
/// `scope` (a repo-relative dir) becomes the search root, so rg walks only
/// that subtree; it is prefixed back so every path stays repo-relative.
pub(crate) fn grep_prefilter(
    root: &Path,
    pattern: &str,
    matcher: &Matcher,
    ignore_case: bool,
    scope: Option<&str>,
    include_deps: bool,
) -> Option<HashSet<String>> {
    let attempts: [(&str, Vec<&str>); 2] = [
        ("rg", vec!["--files-with-matches", "--no-messages"]),
        ("grep", vec!["-r", "-l", "-I", "-s"]),
    ];
    for (bin, mut args) in attempts {
        // rg honours .gitignore, which usually hides node_modules, so widening
        // means --no-ignore. It also needs --follow: a pnpm `node_modules` is a
        // symlink farm into the store, and unfollowed the flag finds NOTHING.
        // `grep -r` ignores nothing and follows nothing, so `-R` is its match.
        if include_deps {
            if bin == "rg" {
                args.extend(["--no-ignore", "--follow"]);
            } else {
                // -R = -r plus symlinks; swap rather than add, since both is a
                // conflicting-flag error on some greps.
                args.retain(|a| *a != "-r");
                args.push("-R");
            }
        }
        args.extend(matcher.prefilter_flag(bin));
        if ignore_case {
            args.push("-i");
        }
        let search_dir = scope.unwrap_or(".");
        args.extend(["--", pattern, search_dir]);
        let out = match std::process::Command::new(bin)
            .args(&args)
            .current_dir(root)
            .output()
        {
            Ok(o) => o,
            Err(_) => continue, // not installed
        };
        // 0 = matches, 1 = no matches; anything else = error → next attempt
        match out.status.code() {
            Some(0) | Some(1) => {}
            _ => continue,
        }
        // Windows rg/grep print `./sub\b.rs`; the index stores `/`, so an
        // unnormalized path never matches and the file is silently dropped.
        // Only there: on Unix `\` is a legal filename byte.
        return Some(
            String::from_utf8_lossy(&out.stdout)
                .lines()
                .map(|l| {
                    let l = if cfg!(windows) {
                        l.replace('\\', "/")
                    } else {
                        l.to_string()
                    };
                    l.trim_start_matches("./").to_string()
                })
                .collect(),
        );
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn literal_pipes_inside_an_alternation_stay_literal() {
        let m = Matcher::new("o.traefik || o.adopted\\|zzz", false, false).unwrap();
        assert!(m.is_match("const x = o.traefik || o.adopted;"));
        assert!(m.is_match("zzz"));
        assert!(!m.is_match("export function hero() {}"));
    }

    #[test]
    fn word_match_keeps_a_literal_pipe_literal() {
        let m = Matcher::build("a|b", false, false, true).unwrap();
        assert!(m.is_match("x a|b y"));
        assert!(!m.is_match("unrelated line"));
    }

    #[test]
    fn literal_is_the_default_reading() {
        // Regex metachars are ordinary code — `foo.bar` must not match `fooXbar`.
        let m = Matcher::new("foo.bar", false, false).unwrap();
        assert!(m.is_match("let x = foo.bar;"));
        assert!(!m.is_match("let x = fooXbar;"));
    }

    #[test]
    fn regex_mode_applies_the_pattern() {
        let m = Matcher::new(r"tokens_(out|saved)", false, true).unwrap();
        assert!(m.is_match("let tokens_out = 1;"));
        assert!(m.is_match("let tokens_saved = 1;"));
        assert!(!m.is_match("let tokens_total = 1;"));
    }

    #[test]
    fn ignore_case_applies_in_both_modes() {
        assert!(Matcher::new("FooBar", true, false)
            .unwrap()
            .is_match("let foobar = 1;"));
        assert!(Matcher::new("^foo.ar$", true, true)
            .unwrap()
            .is_match("FooBar"));
    }

    #[test]
    fn literal_ctor_never_reads_the_name_as_a_regex() {
        // scan_ref_sites prefilters by identifier; a name holding metachars
        // (`$crate`, `x.y`) must match itself, not act as a pattern.
        let m = Matcher::literal("$crate");
        assert!(m.is_match("$crate::foo()"));
        assert!(!m.is_match("Xcrate::foo()"));
    }

    #[test]
    fn invalid_regex_is_an_error_not_a_literal_fallback() {
        // Silently searching `foo(` verbatim would answer a different question.
        assert!(Matcher::new("foo(", false, true).is_err());
        // an alternation keeps its valid branches, escapes the broken ones
        let m = Matcher::new(r"fn frame(|fn search\(|fn x\b", false, true).unwrap();
        assert!(m.is_match("fn frame(a)") && m.is_match("fn search(") && m.is_match("fn x()"));
        assert!(!m.is_match("fn framed"));
        let b = Matcher::new(r"fn show\b\|fn show(", false, true).unwrap();
        assert!(b.is_match("fn show(x)") && b.is_match("fn show ") && !b.is_match("fn shown"));
        assert!(salvaged_regex(r"a(|b") && !salvaged_regex("a|b") && !salvaged_regex("a("));
        // brackets: a `|` inside a class is not a branch
        assert!(salvage_branches(r"[|(]x").is_none());
        assert!(Matcher::new("foo(", false, false).is_ok());
    }

    /// The prefilter MUST read the pattern as the in-process matcher does, or it
    /// drops files that hold real matches.
    #[test]
    fn prefilter_flag_matches_the_matcher_mode() {
        let lit = Matcher::new("a.b", false, false).unwrap();
        assert_eq!(lit.prefilter_flag("rg"), Some("--fixed-strings"));
        assert_eq!(lit.prefilter_flag("grep"), Some("-F"));
        let re = Matcher::new("a.b", false, true).unwrap();
        // rg is already Rust-regex by default — our exact dialect.
        assert_eq!(re.prefilter_flag("rg"), None);
        assert_eq!(re.prefilter_flag("grep"), Some("-E"));
    }

    #[test]
    fn logged_feedback_patterns_match_literally() {
        // patterns agents wrote in the feedback log, pinned so they keep working
        let m = Matcher::new(r#"a\|b\|category: "trigger""#, false, false).unwrap();
        assert!(m.is_match(r#"  category: "trigger","#));
        let m = Matcher::new(r#"on_menu_event\|listen("menu"#, false, false).unwrap();
        assert!(m.is_match(r#"app.listen("menu-open", f)"#));
        assert!(Matcher::new(r#""cd \("#, false, false)
            .unwrap()
            .is_match(r#"send("cd \(path)")"#));
        assert!(Matcher::new("data/site'", false, false)
            .unwrap()
            .is_match("p = 'data/site'"));
    }

    #[test]
    fn bre_alternation_matches_either_branch() {
        // literal mode: each branch stays literal — `.` is not a wildcard
        let m = Matcher::new(r"foo.bar\|baz", false, false).unwrap();
        assert!(m.is_match("x = foo.bar"));
        assert!(m.is_match("baz()"));
        assert!(!m.is_match("fooXbar"));
        assert_eq!(m.source("ignored"), r"foo\.bar|baz");
        // regex mode: `\|` is grep's alternation, not a literal pipe
        let r = Matcher::new(r"tok_(out\|saved)", false, true).unwrap();
        assert!(r.is_match("tok_saved"));
        assert!(Matcher::new(r"A\|b", true, false).unwrap().is_match("a"));
        // escapes beyond `\|` mean the whole pattern was written as BRE
        let b = Matcher::new(r"run\.alarm\b\|\.stage", false, false).unwrap();
        assert!(b.is_match("x.stage = 1"));
        assert!(b.is_match("run.alarm;"));
        assert!(!b.is_match("run.alarms"));
        // ...unless it doesn't compile as one: then each branch stays literal
        assert!(Matcher::new(r"f(\|\.x", false, false)
            .unwrap()
            .is_match("f("));
        // an escaped backslash before `|` is no alternation: one literal
        let e = Matcher::new(r#"contains("\\|")"#, false, false).unwrap();
        assert!(e.is_match(r#"if p.contains("\\|") {"#));
        assert!(!e.is_match(r#"")"#));
    }

    #[test]
    fn empty_alternation_branch_is_a_literal_pipe() {
        // `\| *tee` split on `\|` leaves an empty branch that matched EVERY line
        let r = Matcher::new(r"\| *(sudo )?tee [^-]", false, true).unwrap();
        assert!(r.is_match("echo x | sudo tee /etc/f"));
        assert!(!r.is_match("tee /etc/f"));
        assert!(!r.is_match("unrelated line"));
        // literal mode: `\\|` is the three characters it says, not `\` OR ``
        let l = Matcher::new(r"\\|", false, false).unwrap();
        assert!(l.is_match(r"a \\| b"));
        assert!(!l.is_match("plain"));
        assert!(!Matcher::new(r"a\|\|b", false, false)
            .unwrap()
            .is_match("zzz"));
    }

    #[test]
    fn context_blocks_merge_and_mark_hits() {
        let m = Matcher::new("hit", false, false).unwrap();
        let h = |l: usize| ("f.rs".to_string(), l, "S".to_string(), "hit".to_string());
        let w = |a: usize, b: usize| -> Vec<(usize, String)> {
            (a..=b)
                .map(|n| {
                    (
                        n,
                        if n == 3 || n == 5 || n == 20 {
                            "hit"
                        } else {
                            "x"
                        }
                        .to_string(),
                    )
                })
                .collect()
        };
        let mut out = String::new();
        let (hits, wins) = ([h(3), h(5), h(20)], [w(2, 4), w(4, 6), w(19, 21)]);
        let blocks = hits
            .iter()
            .zip(&wins)
            .map(|((f, l, sym, _), w)| (f.as_str(), *l, sym.as_str(), w.as_slice()));
        render_context_blocks(&mut out, blocks, |_, _, t| m.is_match(t));
        assert_eq!(
            out,
            "f.rs:3 (in S)\n    2  x\n    3> hit\n    4  x\n    5> hit\n    6  x\n--\nf.rs:20 (in S)\n   19  x\n   20> hit\n   21  x\n"
        );
    }

    /// The per-file prefilter must never drop a file the per-line scan would
    /// hit — `^` anchors per line, not per buffer.
    #[test]
    fn matches_text_is_a_superset_of_line_matching() {
        let text = "fn a() {}\nfoo bar\n";
        let anchored = Matcher::new("^foo", false, true).unwrap();
        assert!(anchored.matches_text(text));
        let ci = Matcher::new("FOO", true, false).unwrap();
        assert!(ci.matches_text(text));
        assert!(!Matcher::literal("baz").matches_text(text));
    }

    #[test]
    fn long_lines_clip_to_a_window_around_the_match() {
        let m = Matcher::literal("bpb");
        let line = format!("const big = \"{}bpb{}\";", "A".repeat(500), "B".repeat(500));
        let out = m.clip(&line);
        assert!(out.contains("bpb"), "{out}");
        assert!(out.starts_with('…') && out.contains("… ["), "{out}");
        assert!(out.chars().count() < defaults::GREP_LINE_MAX + 20, "{out}");
        // short lines are untouched
        assert_eq!(m.clip("let bpb = 1;"), "let bpb = 1;");
        // multibyte text never splits a char
        let wide = "ä".repeat(400) + "bpb";
        assert!(m.clip(&wide).ends_with("bpb [403 chars]"));
    }

    #[test]
    fn regexish_literal_only_fires_on_metachars() {
        assert_eq!(regexish_literal("plain_name"), None);
        assert_eq!(
            regexish_literal("tokens_(out|saved)").as_deref(),
            Some("tokens_")
        );
        // `\b` is one escape, not `\` + a `b` glued onto the word
        assert_eq!(regexish_literal(r"\bstate\b").as_deref(), Some("state"));
        assert_eq!(regexish_literal(r"\.alarm").as_deref(), Some("alarm"));
    }

    #[test]
    fn bare_names_that_are_not_paths_become_patterns() {
        let dir = std::env::temp_dir().join(format!("cona-split-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("src")).unwrap();
        let args: Vec<String> = ["onCommandStart", "src", "lib/x", "a.rs"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        let (patterns, paths) = split_positionals(&dir, &args);
        assert_eq!(patterns, ["onCommandStart"]);
        assert_eq!(paths, ["src", "lib/x", "a.rs"]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn shell_quote_keeps_suggestions_runnable() {
        assert_eq!(shell_quote("state"), "state");
        assert_eq!(shell_quote("a|b"), "'a|b'");
        assert_eq!(shell_quote("it's"), r"'it'\''s'");
    }
}

#[cfg(test)]
mod include_deps_tests {
    use super::*;
    use std::fs;

    /// `--include-deps` can silently find nothing two ways: rg's .gitignore
    /// filter, and rg not following symlinks. A pnpm `node_modules` is a
    /// symlink farm, so BOTH must be defeated.
    ///
    /// Asserted against rg only: plain `grep` has no .gitignore concept and
    /// reports symlink targets by their REAL path, so under the grep fallback
    /// the flag is a no-op and there is nothing to assert.
    #[test]
    #[cfg(unix)] // symlink farm is the point of the test; std::os::unix builds it
    fn include_deps_reaches_gitignored_and_symlinked_files() {
        if std::process::Command::new("rg")
            .arg("--version")
            .output()
            .is_err()
        {
            return; // no rg on this host — the fallback makes no such promise
        }
        // No tempfile dev-dependency (lean dep set): unique dir by hand.
        let root = std::env::temp_dir().join(format!("cona-deps-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        fs::write(root.join(".gitignore"), "node_modules/\n").unwrap();
        fs::write(root.join("app.rs"), "let x = NEEDLE_TOKEN;\n").unwrap();
        // rg only applies .gitignore inside a repo, so make this one
        fs::create_dir_all(root.join(".git")).unwrap();
        // the real payload lives outside node_modules; node_modules only links to it
        let store = root.join(".store/pkg");
        fs::create_dir_all(&store).unwrap();
        fs::write(store.join("lib.js"), "export const NEEDLE_TOKEN = 1;\n").unwrap();
        fs::create_dir_all(root.join("node_modules")).unwrap();
        let linked = std::os::unix::fs::symlink(&store, root.join("node_modules/pkg")).is_ok();

        let matcher = Matcher::literal("NEEDLE_TOKEN");
        let hit = |include_deps| {
            grep_prefilter(&root, "NEEDLE_TOKEN", &matcher, false, None, include_deps)
                .map(|c| c.iter().any(|f| f.contains("node_modules")))
        };
        let (base, deep) = (hit(false), hit(true));
        let _ = fs::remove_dir_all(&root);

        if !linked {
            return; // no symlink privileges — nothing to prove
        }
        assert_eq!(base, Some(false), "default must not enter node_modules");
        assert_eq!(deep, Some(true), "--include-deps must reach it");
    }
}

#[cfg(test)]
mod intent_tests {
    use super::*;

    #[test]
    fn regex_intent_separates_patterns_from_ordinary_code() {
        for p in [
            r"\bfoo\b",
            r"foo\.bar",
            "a.*b",
            "x.+y",
            "foo|bar",
            "[a-z]+",
            "[^,]",
            "^use ",
            "end;$",
        ] {
            assert!(regex_intent(p), "{p} was written as a regex");
        }
        // code that merely contains metacharacters stays literal
        for p in [
            "foo.bar",
            "Vec<T>",
            "a || b",
            "A | B",
            "arr[0]",
            "x[i]",
            "f(a, b)",
            ".alpha ??",
            "$",
            "^",
        ] {
            assert!(!regex_intent(p), "{p} is ordinary code");
        }
    }

    #[test]
    fn word_mode_bounds_only_the_word_edges() {
        let m = Matcher::build("id", false, false, true).unwrap();
        assert_eq!(m.matches("id = uid + id_x; (id)"), ["id", "id"]);
        // a pattern ending in punctuation gets no trailing `\b` (it could never match)
        let m = Matcher::build("run(", false, false, true).unwrap();
        assert_eq!(m.matches("run(); rerun(); run (x)"), ["run("]);
        // regex + word, case-insensitive
        let m = Matcher::build("get|set", true, true, true).unwrap();
        assert_eq!(m.matches("Get getter SET reset"), ["Get", "SET"]);
        // word off = plain substring
        let m = Matcher::build("id", false, false, false).unwrap();
        assert_eq!(m.matches("uid id").len(), 2);
    }

    #[test]
    fn matches_returns_the_matched_text_for_only_matching() {
        let m = Matcher::build(r"v\d+", false, true, false).unwrap();
        assert_eq!(m.matches("v1 and v22"), ["v1", "v22"]);
        let m = Matcher::build("Foo", true, false, false).unwrap();
        assert_eq!(m.matches("foo FOO"), ["foo", "FOO"]);
    }

    #[test]
    fn grep_guesses_become_search_terms() {
        assert_eq!(
            guess_terms(r"fn rel_\|fn to_rel\|fn relpath"),
            "rel relpath"
        );
        assert_eq!(
            guess_terms(r"drawCountBadge\|func drawBadge\|countBadge"),
            "badge count draw"
        );
        assert_eq!(guess_terms(r"fn \w*vendor\w*"), "vendor");
        assert_eq!(guess_terms("^import"), "import");
        assert_eq!(guess_terms(r#""  + "#), "");
        assert_eq!(guess_terms("512"), "");
    }
}
