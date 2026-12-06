//! `show`: render one symbol (or every candidate with `--all`).

use super::outline::cmd_outline;
use crate::commands::{defaults, jout, locate_fresh, push_numbered_lines, ShowOpts};
use crate::{db, indexer};
use anyhow::Result;
use rusqlite::Connection;
use std::path::Path;

/// `show` for one symbol. With `all` and an ambiguous name, every candidate is
/// rendered instead of erroring, saving the agent a round-trip.
pub fn cmd_show(
    root: &Path,
    conn: &Connection,
    symbol: &str,
    opts: ShowOpts<'_>,
    json: bool,
) -> Result<(String, i64)> {
    // `context` is not read here — it is `show_one`'s to apply, per candidate.
    let ShowOpts { kind, sig, all, .. } = opts;
    // `file:120-160` / `file:120` — a line range, for the code between symbols
    // (file headers, one block of a long body) that `sed -n` would otherwise read
    let scope = crate::commands::PathFilter::new(root, opts.path);
    if let Some((file, start, end)) = line_range(root, conn, symbol, &scope)? {
        return show_lines(root, &file, start, end, opts, json);
    }
    if let Some((name, start, end)) = symbol_range(symbol) {
        return show_symbol_range(root, conn, name, start, end, opts, json);
    }
    // A path means "map this file" → outline (directories reach its
    // `tree --path` redirect). The filesystem decides; `split_locator` only
    // keeps a `file.rs:Name` locator from being mistaken for a path.
    if crate::commands::split_locator(symbol).is_none() {
        if root.join(symbol).exists() {
            return cmd_outline(root, conn, symbol, sig, json);
        }
        // A bare file name (`MainWindowController+Tmux.swift`, `query/grep.rs`)
        // resolves like `file:N-M` does: one indexed path ending in it → outline.
        // No symbol name holds a `/`-guarded file suffix, so this cannot shadow
        // one. Gated on a known extension: `Type.method` must not pay the
        // unindexed `LIKE '%/…'` scan.
        if crate::lang::detect_lang(symbol).is_some() {
            match crate::commands::files_named_in(conn, symbol, &scope).as_slice() {
                [] => {}
                [one] => return cmd_outline(root, conn, one, sig, json),
                many => return Err(ambiguous_file(symbol, many, "")),
            }
        }
    }
    // Without --all, a SMALL ambiguity pool is auto-expanded: 2–3 short
    // definitions beat a retry round-trip. Big pools (or bodies) still raise
    // `locate_symbol`'s guided error via `show_one` — printing them all is the
    // token sink this tool exists to avoid. `locate_all` only reports >1 when
    // locate erred on ambiguity.
    // candidates from deleted files must not fake an ambiguity (one stat each)
    crate::commands::prune_vanished(root, conn, symbol, kind);
    if !all {
        if let Some(out) = show_sole_non_test(root, conn, symbol, opts, json)? {
            return Ok(out);
        }
    }
    let cands = if all {
        Some(crate::commands::locate_all(conn, symbol, kind)?)
    } else {
        // a lookup error here falls through to show_one's guided error
        crate::commands::locate_all(conn, symbol, kind)
            .ok()
            .filter(|cands| {
                cands.len() > 1
                    && cands.len() <= defaults::AUTO_ALL_MAX_CANDIDATES
                    && cands.iter().map(|c| c.2 - c.1 + 1).sum::<i64>()
                        <= defaults::AUTO_ALL_MAX_LINES
            })
    };
    let auto_all = !all && cands.is_some();
    if let Some(cands) = cands {
        if cands.len() > 1 {
            // Render from the rows locate_all resolved — re-resolving by
            // `file:Name` re-hits the ambiguity when candidates share a file
            // (enum + impl). Refresh stale candidate files first (invariant 2)
            // and re-run the ONE lookup if anything moved.
            let refreshed =
                indexer::refresh_files(root, conn, cands.iter().map(|(p, ..)| p.as_str()));
            let cands = if refreshed.any_refreshed {
                crate::commands::locate_all(conn, symbol, kind)?
            } else {
                cands
            };
            let mut out = String::new();
            if auto_all {
                out.push_str(&format!(
                    "· '{symbol}' is ambiguous — showing all {} (narrow with \
                     Parent.Name, file.rs:Name, or --kind):\n",
                    cands.len()
                ));
                // where each one lives, before the bodies push it off-screen
                for c in &cands {
                    out.push_str(&format!("  {}:{}-{}  {}\n", c.0, c.1, c.2, c.3));
                }
            }
            let mut baseline = 0;
            for c in &cands {
                match show_located(root, conn, c, opts, false, false) {
                    Ok((body, b)) => {
                        out.push_str(&body);
                        out.push('\n');
                        baseline += b;
                    }
                    Err(e) => out.push_str(&format!("{}:{}: {e}\n", c.0, db::name_tail(&c.3))),
                }
            }
            if json {
                return jout(
                    &serde_json::json!({"symbol": symbol, "matches": cands.len(), "text": out}),
                    baseline,
                );
            }
            return Ok((out, baseline));
        }
    }
    show_one(root, conn, symbol, opts, json, true)
}

/// `path:N-M` or `path:N` → (path, N, M). The path is a file on disk or —
/// like `file.rs:Name` — an indexed path suffix (`deploy.ts:300-325`). A range
/// on a path that names nothing is an error, not a symbol lookup for `300-325`.
/// `scope` (`--path`) narrows several same-named files.
fn line_range(
    root: &Path,
    conn: &Connection,
    arg: &str,
    scope: &crate::commands::PathFilter,
) -> Result<Option<(String, usize, usize)>> {
    let Some((file, start, end)) = split_range(arg) else {
        return Ok(None);
    };
    // `Name:13-30` — no `.`/`/`, so a symbol, not a file: `symbol_range`'s
    if !file.contains('.') && !file.contains('/') && !root.join(file).exists() {
        return Ok(None);
    }
    if root.join(file).is_file() {
        return Ok(Some((file.to_string(), start, end)));
    }
    match crate::commands::files_named_in(conn, file, scope).as_slice() {
        [one] => Ok(Some((one.clone(), start, end))),
        [] => {
            // `lib/b.rs:10` when the repo's only `b.rs` is `sub/b.rs`: one dir
            // off, not a different file. The header prints the real path.
            if let Some(only) = crate::commands::sole_file_named(conn, file) {
                eprintln!("note: no file '{file}' — showing {only}, the only file of that name");
                return Ok(Some((only, start, end)));
            }
            let near = crate::commands::did_you_mean_file(conn, file);
            anyhow::bail!("no file '{file}'{near}")
        }
        many => {
            // `browser.ts:225-275` against a 398-line `browser.ts` and a 17-line
            // `lsp/browser.ts`: only one file holds line 225, so the range
            // itself names the file — no candidate is picked over a valid one.
            let fits: Vec<&String> = many
                .iter()
                .filter(|f| reaches_line(&root.join(f), start))
                .collect();
            match fits.as_slice() {
                [one] => Ok(Some(((*one).clone(), start, end))),
                _ => Err(ambiguous_file(file, many, &arg[file.len()..])),
            }
        }
    }
}

/// Whether the file has at least `line` lines (1-based). Unreadable = no.
fn reaches_line(path: &Path, line: usize) -> bool {
    std::fs::read_to_string(path).is_ok_and(|s| s.lines().count() >= line)
}

/// `'f' is ambiguous` + up to 8 candidate paths, each with `suffix` appended
/// (the `:N-M` of a line range) so it can be copied back as a fix.
fn ambiguous_file(name: &str, many: &[String], suffix: &str) -> anyhow::Error {
    anyhow::anyhow!(
        "'{name}' is ambiguous — {} files end with it:\n{}",
        many.len(),
        many.iter()
            .take(8)
            .map(|p| format!("  {p}{suffix}"))
            .collect::<Vec<_>>()
            .join("\n")
    )
}

/// `Name:N-M` / `Name:N` where `Name` is no path → (Name, N, M).
fn symbol_range(arg: &str) -> Option<(&str, usize, usize)> {
    split_range(arg).filter(|(name, ..)| !name.is_empty() && !name.ends_with(':'))
}

/// `head:13-30` / `head:13` → `(head, 13, 30)`: THE trailing-range parse for
/// both the file and the symbol form. `None` unless 1 ≤ start ≤ end.
fn split_range(arg: &str) -> Option<(&str, usize, usize)> {
    let (head, range) = arg.rsplit_once(':')?;
    let (a, b) = range.split_once('-').unwrap_or((range, range));
    let (start, end): (usize, usize) = (a.trim().parse().ok()?, b.trim().parse().ok()?);
    (start >= 1 && end >= start).then_some((head, start, end))
}

/// `Sym:13-30`: lines of the file that defines `Sym`. Agents write this with
/// file line numbers (from an outline) or counting from the symbol's first
/// line; a range lying wholly above the symbol can only be the latter. The
/// header line says which file and lines were read, so neither is a guess
/// the reader cannot see.
fn show_symbol_range(
    root: &Path,
    conn: &Connection,
    name: &str,
    start: usize,
    end: usize,
    opts: ShowOpts<'_>,
    json: bool,
) -> Result<(String, i64)> {
    let (file, s, e, q) = locate_fresh(root, conn, name, opts.kind)?;
    let (s, e) = (s as usize, e as usize);
    let relative = end < s;
    let (from, to) = if relative {
        (s + start - 1, (s + end - 1).min(e))
    } else {
        (start, end)
    };
    if from > to {
        anyhow::bail!(
            "'{name}' spans {file}:{s}-{e} ({} lines) — {start} is past its end",
            e - s + 1
        );
    }
    let (body, baseline) = show_lines(root, &file, from, to, opts, json)?;
    if json || opts.raw {
        return Ok((body, baseline));
    }
    let how = if relative {
        format!("lines {start}-{end} of {q}")
    } else {
        format!("file lines of {q}'s file ({q} is {s}-{e})")
    };
    Ok((format!("· {how}\n{body}"), baseline))
}

fn show_lines(
    root: &Path,
    file: &str,
    start: usize,
    end: usize,
    opts: ShowOpts<'_>,
    json: bool,
) -> Result<(String, i64)> {
    let context = opts.context;
    let src = std::fs::read_to_string(root.join(file))?;
    let lines: Vec<&str> = src.lines().collect();
    if start > lines.len() {
        anyhow::bail!("{file} has {} lines — {start} is past the end", lines.len());
    }
    let from = (start - 1).saturating_sub(context);
    let to = (end + context).min(lines.len());
    let line_lens: Vec<usize> = lines.iter().map(|l| l.len()).collect();
    let baseline = db::baseline_tokens(&line_lens, &[start, end.min(lines.len())]);
    if json {
        let obj = serde_json::json!({"file": file, "start": from + 1, "end": to,
            "code": lines[from..to].join("\n")});
        return jout(&obj, baseline);
    }
    if opts.raw {
        return Ok((raw_lines(&lines[from..to]), baseline));
    }
    let mut out = format!("{file}:{}-{to}\n", from + 1);
    push_numbered_lines(&mut out, &lines, from, to);
    Ok((out, baseline))
}

/// True for a candidate that lives in test code: a test file, or a Rust
/// inline `mod tests`.
fn is_test_candidate(c: &crate::commands::Located) -> bool {
    crate::entries::is_test_path(&c.0) || crate::entries::is_test_symbol(&c.3)
}

/// The one non-test definition of an ambiguous name whose other candidates
/// all live in test code (a mock, a fixture helper), or None.
fn sole_non_test(
    conn: &Connection,
    symbol: &str,
    kind: Option<&str>,
) -> Option<(crate::commands::Located, usize)> {
    let pool = crate::commands::locate_all(conn, symbol, kind).ok()?;
    if pool.len() < 2 {
        return None;
    }
    let mut real = pool.iter().filter(|c| !is_test_candidate(c));
    match (real.next(), real.next()) {
        (Some(one), None) => Some((one.clone(), pool.len() - 1)),
        _ => None,
    }
}

/// `show` of a name defined once in real code and again only in tests renders
/// the real one instead of erroring: every candidate still surfaces, via the
/// banner and the `also matched` trailer, so nothing is silently picked
/// (inv. 4). `edit`/`rename` never take this path — they still demand a
/// qualified name.
fn show_sole_non_test(
    root: &Path,
    conn: &Connection,
    symbol: &str,
    opts: ShowOpts<'_>,
    json: bool,
) -> Result<Option<(String, i64)>> {
    let Some((mut one, mut tests)) = sole_non_test(conn, symbol, opts.kind) else {
        return Ok(None);
    };
    // invariant 2: line numbers only after the candidate's file is fresh
    if indexer::refresh_files(root, conn, [one.0.as_str()]).any_refreshed {
        match sole_non_test(conn, symbol, opts.kind) {
            Some(again) => (one, tests) = again,
            None => return Ok(None),
        }
    }
    let (body, baseline) = show_located(root, conn, &one, opts, json, !json)?;
    if json {
        return Ok(Some((body, baseline)));
    }
    let banner = format!(
        "· '{symbol}': showing the one non-test definition — {tests} more in tests \
         (--all prints them)\n"
    );
    Ok(Some((banner + &body, baseline)))
}

/// `--raw`: the source text alone — no header, no line-number gutter — for
/// piping into a file or pasting back as an `edit` replacement.
fn raw_lines(lines: &[&str]) -> String {
    let mut out = lines.join("\n");
    out.push('\n');
    out
}

fn show_one(
    root: &Path,
    conn: &Connection,
    symbol: &str,
    opts: ShowOpts<'_>,
    json: bool,
    disclose_others: bool,
) -> Result<(String, i64)> {
    let located = locate_fresh(root, conn, symbol, opts.kind)?;
    // `file:Name` / `Parent.Name` / `mod::Name` that resolved already says which
    // one — same-named symbols elsewhere are noise, not a disclosure.
    let narrowed = crate::commands::split_locator(symbol).is_some()
        || symbol.contains("::")
        || (located.3 == crate::commands::strip_call_suffix(symbol)
            && db::name_tail(&located.3) != located.3);
    show_located(
        root,
        conn,
        &located,
        opts,
        json,
        disclose_others && !narrowed,
    )
}

/// Render one already-located symbol, so `--all` can print candidates without
/// re-resolving (and re-raising the ambiguity) by name. Callers own freshness:
/// the line range is used as-is (invariant 2).
fn show_located(
    root: &Path,
    conn: &Connection,
    located: &crate::commands::Located,
    opts: ShowOpts<'_>,
    json: bool,
    disclose_others: bool,
) -> Result<(String, i64)> {
    let ShowOpts { context, sig, .. } = opts;
    let (path, s, e, q) = located.clone();
    // --sig: print the indexed signature without reading the file body
    if sig {
        let signature: String = conn
            .query_row(
                "SELECT s.signature FROM symbols s JOIN files f ON f.id = s.file_id
                 WHERE f.path = ?1 AND s.qualified = ?2 AND s.start_line = ?3",
                rusqlite::params![path, q, s],
                |r| r.get(0),
            )
            .unwrap_or_default();
        // Baseline: the whole span, at a per-line width estimated from the
        // index (file size / last symbol end line) — no file read.
        let span_lines = ((e - s + 1).max(1)) as usize;
        let avg_len: usize = conn
            .query_row(
                "SELECT f.size, MAX(s.end_line) FROM files f
                 JOIN symbols s ON s.file_id = f.id WHERE f.path = ?1",
                [&path],
                |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?)),
            )
            .map(|(size, max_line)| (size / max_line.max(1)) as usize)
            .unwrap_or(40);
        let baseline = db::baseline_tokens(&vec![avg_len; span_lines], &[1, span_lines]);
        if json {
            let obj = serde_json::json!({"file": path, "symbol": q, "start": s, "end": e, "sig": signature});
            return jout(&obj, baseline);
        }
        let sig_txt = if signature.is_empty() {
            q.clone()
        } else {
            signature
        };
        return Ok((format!("{path}:{s}-{e}  {sig_txt}\n"), baseline));
    }
    let abs = root.join(&path);
    let src = std::fs::read_to_string(&abs)?;
    let lines: Vec<&str> = src.lines().collect();
    // baseline: Read windows anchored on the symbol's first and last line
    let line_lens: Vec<usize> = lines.iter().map(|l| l.len()).collect();
    let baseline = db::baseline_tokens(&line_lens, &[s as usize, e as usize]);
    let end = ((e as usize) + context).min(lines.len());
    // clamp start to end: a stale index can point past EOF (panic guard)
    let start = (s as usize)
        .saturating_sub(1)
        .saturating_sub(context)
        .min(end);
    let notes = db::notes_for(conn, &q).unwrap_or_default();
    if json {
        let code = lines[start..end].join("\n");
        let obj = serde_json::json!({
            "file": path, "symbol": q, "start": start + 1, "end": end, "code": code,
            "notes": notes.iter().map(|(_, n, _)| n.clone()).collect::<Vec<_>>(),
        });
        return jout(&obj, baseline);
    }
    if opts.raw {
        return Ok((raw_lines(&lines[start..end]), baseline));
    }
    let mut out = format!("{path}:{s}-{e}  ({q})\n");
    for (_, n, _) in &notes {
        out.push_str(&format!("  ⚑ {n}\n"));
    }
    push_numbered_lines(&mut out, &lines, start, end);
    // exact-name preference may have hidden same-named candidates — disclose
    // them in one trailer line (skipped under `--all`, which prints them all)
    if !disclose_others {
        return Ok((out, baseline));
    }
    let others: Vec<String> = conn
        .prepare(
            "SELECT s.qualified, f.path, s.start_line
             FROM symbols s JOIN files f ON f.id = s.file_id
             WHERE s.name = ?1 AND NOT (f.path = ?2 AND s.start_line = ?3)
               AND s.kind != 'test'
             ORDER BY (lower(f.path) LIKE 'vendor/%' OR lower(f.path) LIKE '%/vendor/%'
                       OR lower(f.path) LIKE 'third_party/%' OR lower(f.path) LIKE '%/third_party/%'),
                      f.path
             LIMIT 3",
        )?
        .query_map(rusqlite::params![db::name_tail(&q), path, s], |r| {
            Ok(format!(
                "{} {}:{}",
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, i64>(2)?
            ))
        })?
        .flatten()
        .collect();
    if !others.is_empty() {
        out.push_str(&format!("also matched: {}\n", others.join(", ")));
    }
    Ok((out, baseline))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn symbol_range_splits_only_a_trailing_line_range() {
        assert_eq!(symbol_range("beta:1-2"), Some(("beta", 1, 2)));
        assert_eq!(symbol_range("Parent.run:7"), Some(("Parent.run", 7, 7)));
        assert_eq!(
            symbol_range("src/a.rs:beta:3-9"),
            Some(("src/a.rs:beta", 3, 9))
        );
        for not in [
            "beta",
            "src/a.rs:beta",
            "beta:0-2",
            "beta:5-2",
            ":1-2",
            "a::1-2",
            "beta:x-y",
        ] {
            assert_eq!(symbol_range(not), None, "{not}");
        }
    }
}
