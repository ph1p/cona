//! `refs`: semantic usage sites of a name.

use crate::commands::{
    jout, render_context_blocks, rewalk_if_vanished, scan_ref_sites, LIMIT_TRAILER, STALE_NOTE,
};
use crate::db;
use crate::entries;
use anyhow::Result;
use rusqlite::Connection;
use std::collections::HashSet;
use std::path::Path;

/// `-C n` lines around one site: (line number, text).
type Window = Vec<(usize, String)>;

/// How `refs` renders its sites: every line, every line with `n` lines of
/// context around it (`-C n`, grep's block format), or one row per file
/// (`-l`/`-c`).
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum RefsShape {
    Lines,
    Context(usize),
    Files,
    Counts,
}

impl RefsShape {
    /// One row per site (limited) — as opposed to one row per file.
    fn per_site(self) -> bool {
        matches!(self, RefsShape::Lines | RefsShape::Context(_))
    }
}

/// Site filter: (file, line, line text, enclosing symbol, file source) → keep.
type Keep<'a> = &'a dyn Fn(&str, usize, &str, &str, &str) -> bool;

#[allow(clippy::too_many_arguments)]
pub fn cmd_refs(
    root: &Path,
    conn: &Connection,
    name: &str,
    limit: usize,
    path_filter: Option<&str>,
    tests: bool,
    shape: RefsShape,
    json: bool,
) -> Result<(String, i64)> {
    let all = |_: &str, _: usize, _: &str, _: &str, _: &str| true;
    refs_where(
        root,
        conn,
        name,
        limit,
        path_filter,
        tests,
        shape,
        json,
        &all,
    )
}

/// The types (last segment of the parent) that define a member `method`.
fn types_defining(conn: &Connection, method: &str) -> Result<HashSet<String>> {
    let mut st =
        conn.prepare("SELECT DISTINCT parent FROM symbols WHERE name = ?1 AND parent IS NOT NULL")?;
    let rows = st.query_map([method], |r| r.get::<_, String>(0))?;
    Ok(rows
        .filter_map(|r| r.ok())
        .map(|p| crate::receiver::last_segment(&p).to_string())
        .collect())
}

#[allow(clippy::too_many_arguments)]
fn refs_where(
    root: &Path,
    conn: &Connection,
    name: &str,
    limit: usize,
    path_filter: Option<&str>,
    tests: bool,
    shape: RefsShape,
    json: bool,
    keep: Keep,
) -> Result<(String, i64)> {
    // -l/-c summarize every site: a limit would make the counts lie.
    let limit = if shape.per_site() { limit } else { usize::MAX };
    // Test sites are kept apart: on a hot symbol they outnumber production
    // sites ~5:1 and eat the limit. They are folded into one count line unless
    // asked for (`tests`), the caller scoped with --path, or they are all there is.
    let mut prod: Vec<(String, usize, String)> = Vec::new();
    let mut test: Vec<(String, usize, String)> = Vec::new();
    // Honest baseline: per hit file, a grep pass + a Read window per ref line.
    // Kept per side so folded test sites claim nothing.
    let (mut base_prod, mut base_test): (i64, i64) = (0, 0);
    let mut truncated = false;
    let mut cur_file = String::new();
    let mut cur_test = false;
    let mut cur_lens: Vec<usize> = Vec::new();
    // Line-start byte offsets for O(1) hit-text access; unlike a Vec<&str>
    // they don't borrow fsrc, so they outlive each visit call.
    let mut cur_offsets: Vec<usize> = Vec::new();
    let mut cur_lns: Vec<usize> = Vec::new();
    let ctx = match shape {
        RefsShape::Context(n) => n,
        _ => 0,
    };
    // `-C n`: the window around each site, cut while the source is in hand —
    // parallel to `prod`/`test`, and only for sites that can still be shown.
    let (mut prod_w, mut test_w): (Vec<Window>, Vec<Window>) = (Vec::new(), Vec::new());
    let fold = !tests && path_filter.is_none();
    let mut flush = |lens: &[usize], lns: &[usize], is_test: bool| {
        if !lns.is_empty() {
            let b = db::baseline_tokens(lens, lns);
            if is_test {
                base_test += b
            } else {
                base_prod += b
            }
        }
    };
    scan_ref_sites(
        root,
        conn,
        name,
        None,
        path_filter,
        |rel, ln, enclosing, _, fsrc| {
            if rel != cur_file {
                flush(&cur_lens, &cur_lns, cur_test);
                cur_file = rel.to_string();
                cur_test = fold && entries::is_test_path(rel);
                cur_lens = fsrc.lines().map(|l| l.len()).collect();
                cur_offsets = std::iter::once(0)
                    .chain(fsrc.match_indices('\n').map(|(i, _)| i + 1))
                    .collect();
                cur_lns.clear();
            }
            let ln = ln as usize;
            let text = cur_offsets
                .get(ln - 1)
                .and_then(|&st| fsrc[st..].lines().next())
                .unwrap_or("")
                .trim();
            if !keep(rel, ln, text, enclosing, fsrc) {
                return true;
            }
            cur_lns.push(ln);
            let wins = if cur_test { &mut test_w } else { &mut prod_w };
            if ctx > 0 && wins.len() < limit {
                let lo = ln.saturating_sub(ctx).max(1);
                let hi = (ln + ctx).min(cur_offsets.len());
                wins.push(
                    (lo..=hi)
                        .filter_map(|n| {
                            let st = *cur_offsets.get(n - 1)?;
                            Some((n, fsrc[st..].lines().next().unwrap_or("").to_string()))
                        })
                        .collect(),
                );
            }
            let side = if cur_test { &mut test } else { &mut prod };
            side.push((rel.to_string(), ln, text.to_string()));
            // Test sites never truncate while folded — only the shown side counts.
            if prod.len() >= limit || (!fold && test.len() >= limit) {
                truncated = true;
                return false;
            }
            true
        },
    )?;
    flush(&cur_lens, &cur_lns, cur_test);
    // Nothing but test sites: they ARE the answer, show them (up to limit).
    let folded = (!prod.is_empty() && !test.is_empty()).then(|| (test.len(), hits_files(&test)));
    // `Type.method` with no resolved site: receivers are untyped here, so
    // `Type.shared.method(…)`, `x?.method(…)` and an unqualified call inside
    // the type all miss. "No references" then reads as "dead code" — answer
    // with the method name's sites instead, and say they are name-based.
    if prod.is_empty() && test.is_empty() {
        // zero sites from an index that lists vanished files is no answer:
        // the files that replaced them were never scanned
        if rewalk_if_vanished(root, conn) {
            let (body, b) = refs_where(
                root,
                conn,
                name,
                limit,
                path_filter,
                tests,
                shape,
                json,
                keep,
            )?;
            return Ok(if json {
                (body, b)
            } else {
                (format!("{STALE_NOTE}{body}"), b)
            });
        }
        let tail = db::name_tail(name);
        if tail != name && !tail.is_empty() {
            // Drop the sites whose receiver provably has ANOTHER type that
            // defines its own `tail` (`o.prune()` with `let o = Other()`);
            // an unprovable receiver stays. Hint, not resolution (receiver.rs).
            let owner = name[..name.len() - tail.len()].trim_end_matches(['.', ':']);
            let owner = crate::receiver::last_segment(owner);
            let definers = types_defining(conn, tail)?;
            let dropped = std::cell::Cell::new(0usize);
            let receivers = std::cell::RefCell::new(crate::receiver::Receivers::default());
            let other_type = |file: &str, ln: usize, text: &str, enclosing: &str, fsrc: &str| {
                let t = receivers
                    .borrow_mut()
                    .site_type(file, text, tail, fsrc, ln, enclosing);
                let other = t.is_some_and(|t| t != owner && definers.contains(&t));
                dropped.set(dropped.get() + usize::from(other));
                !other
            };
            let (body, b) = refs_where(
                root,
                conn,
                tail,
                limit,
                path_filter,
                tests,
                shape,
                json,
                &other_type,
            )?;
            if json || body.starts_with("no references") {
                return Ok((body, b));
            }
            let skipped = match dropped.get() {
                0 => String::new(),
                n => format!(", {n} on another receiver type left out"),
            };
            return Ok((
                format!(
                    "no site resolved to '{name}' — sites of '{tail}' by name{skipped} (·ambiguous: untyped receivers):\n{body}"
                ),
                b,
            ));
        }
    }
    let only_tests = fold && prod.is_empty() && !test.is_empty();
    let (hits, wins, baseline) = if prod.is_empty() {
        test.truncate(limit);
        truncated |= test.len() >= limit;
        (test, test_w, base_test)
    } else {
        (prod, prod_w, base_prod)
    };
    if json {
        let items: Vec<_> = hits
            .iter()
            .map(|(f, l, t)| serde_json::json!({"file": f, "line": l, "text": t}))
            .collect();
        return jout(&items, baseline);
    }
    let mut out = String::new();
    if ctx > 0 {
        let sites: HashSet<(&str, usize)> = hits.iter().map(|(f, l, _)| (f.as_str(), *l)).collect();
        let blocks = hits
            .iter()
            .zip(&wins)
            .map(|((f, l, _), w)| (f.as_str(), *l, "", w.as_slice()));
        render_context_blocks(&mut out, blocks, |f, n, _| sites.contains(&(f, n)));
    } else if shape.per_site() {
        let mut current = "";
        for (f, l, t) in &hits {
            if f.as_str() != current {
                out.push_str(&format!("{f}\n"));
                current = f;
            }
            out.push_str(&format!("  {l}: {t}\n"));
        }
    } else {
        // Same rows as grep -l/-c. Folded test sites stay folded (their count
        // line below), so `refs -c` still answers "who uses this in prod".
        let mut per_file: Vec<(&str, usize)> = Vec::new();
        for (f, _, _) in &hits {
            match per_file.last_mut() {
                Some((pf, n)) if *pf == f.as_str() => *n += 1,
                _ => per_file.push((f, 1)),
            }
        }
        let files = per_file.len();
        for (f, n) in per_file {
            out.push_str(&if shape == RefsShape::Counts {
                format!("{f}:{n}\n")
            } else {
                format!("{f}\n")
            });
        }
        if shape == RefsShape::Counts && files > 1 {
            out.push_str(&format!("total: {} in {files} files\n", hits.len()));
        }
    }
    if truncated {
        out.push_str(LIMIT_TRAILER);
    }
    if only_tests {
        out.push_str("prod refs: 0 — test sites only\n");
    }
    if let Some((n, files)) = folded {
        let at_least = if truncated { "≥" } else { "" };
        out.push_str(&format!(
            "+ {at_least}{n} test site{} in {files} file{} folded (--tests lists them)\n",
            if n == 1 { "" } else { "s" },
            if files == 1 { "" } else { "s" }
        ));
    }
    if hits.is_empty() {
        // An empty result is a dead end unless it names the next move: in-scope
        // misses are usually a too-narrow --path, global misses a wrong name.
        out.push_str(&match path_filter {
            Some(pf) => format!(
                "no references to '{name}' under '{pf}' — try without --path, or `cona find {name}`\n"
            ),
            None => {
                let near =
                    crate::commands::closest_symbols(conn, Some(name), Some((root, name)), None, crate::commands::defaults::GREP_CLOSEST);
                if near.is_empty() {
                    format!("no references to '{name}' — try `cona find {name}` or `cona grep {name}`\n")
                } else {
                    let rows: String = near.iter().map(|r| format!("  {r}\n")).collect();
                    format!("no references to '{name}' — closest symbols:\n{rows}")
                }
            }
        });
    }
    Ok((out, baseline))
}

/// Distinct files among sorted-by-file hits.
fn hits_files(hits: &[(String, usize, String)]) -> usize {
    hits.windows(2).filter(|w| w[0].0 != w[1].0).count() + usize::from(!hits.is_empty())
}
