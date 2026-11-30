//! `find`: exact / LIKE / fuzzy symbol lookup.

use crate::commands::{
    clip, closest_rows, jout, rewalk_if_vanished, Closest, PathFilter, LIMIT_TRAILER, STALE_NOTE,
};
use anyhow::Result;
use rusqlite::Connection;
use std::path::Path;

pub fn cmd_find(
    root: &Path,
    conn: &Connection,
    name: &str,
    kind: Option<&str>,
    limit: usize,
    path_filter: Option<&str>,
    json: bool,
) -> Result<(String, i64)> {
    let pf = PathFilter::new(root, path_filter);
    let kind_clause = kind.map(|_| "AND s.kind = ?4").unwrap_or("");
    let sql = format!(
        "SELECT f.path, s.kind, s.qualified, s.start_line, s.end_line, s.signature,
                CASE WHEN s.name = ?1 OR s.qualified = ?1 THEN 0 ELSE 1 END AS rank
         FROM symbols s JOIN files f ON f.id = s.file_id
         WHERE (s.name = ?1 OR s.qualified = ?1 OR s.name LIKE ?2 OR s.qualified LIKE ?2)
         {kind_clause}
         ORDER BY rank, s.kind = 'test', length(s.qualified), f.path LIMIT ?3"
    );
    // `test` rows (describe/it titles) sort after definitions: a title that
    // merely mentions the name must not push the def past --limit.
    let like = format!("%{name}%");
    // `--path` is applied in Rust below, so the SQL LIMIT must not clip
    // in-scope rows first: over-fetch when scoped, truncate afterwards. Clamped
    // both ways — a floor so a small --limit sees enough rows, a ceiling so a
    // large one can't grow the fetch without bound.
    let sql_limit = if pf.is_scoped() {
        limit.saturating_mul(20).clamp(1000, 5000)
    } else {
        // one extra row so clip() can tell "exactly limit" from "more exist"
        limit.saturating_add(1)
    } as i64;
    let mut stmt = conn.prepare(&sql)?;
    let mapper =
        |r: &rusqlite::Row| -> rusqlite::Result<(String, String, String, i64, i64, String)> {
            Ok((
                r.get(0)?,
                r.get(1)?,
                r.get(2)?,
                r.get(3)?,
                r.get(4)?,
                r.get(5)?,
            ))
        };
    let mut rows: Vec<(String, String, String, i64, i64, String)> = if let Some(k) = kind {
        stmt.query_map(rusqlite::params![name, like, sql_limit, k], mapper)?
            .flatten()
            .collect()
    } else {
        stmt.query_map(rusqlite::params![name, like, sql_limit], mapper)?
            .flatten()
            .collect()
    };
    if pf.is_scoped() {
        let had_rows = !rows.is_empty();
        rows.retain(|(p, ..)| pf.ok(p));
        // Distinguish "name exists, just not here" from "no such name" — the
        // fuzzy fallback would misleadingly answer the second question.
        if rows.is_empty() && had_rows {
            let scope = pf.as_str();
            return Ok((
                format!(
                    "no '{name}' under '{scope}' — it exists elsewhere; retry without --path\n"
                ),
                0,
            ));
        }
    }
    if rows.is_empty() {
        // the symbol may live in a file that replaced a vanished one
        if rewalk_if_vanished(root, conn) {
            let (body, b) = cmd_find(root, conn, name, kind, limit, path_filter, json)?;
            return Ok(if json {
                (body, b)
            } else {
                (format!("{STALE_NOTE}{body}"), b)
            });
        }
        // `find openai-oauth` names a FILE (kebab stem), not a symbol: point
        // at matching files before the fuzzy symbol guess. Skipped under
        // --kind, which asks for a symbol kind no file has.
        if kind.is_none() {
            if let Some(found) = find_files(conn, name, &pf, limit, json)? {
                return Ok(found);
            }
        }
        return cmd_find_fuzzy(conn, name, kind, json);
    }
    let truncated = clip(&mut rows, limit);
    // Baseline 0: a find replaces only the grep pass (≈ free in the
    // grep-then-Read model); the Read it avoids is credited to the follow-up
    // show, so counting it here too would double-count.
    let baseline = 0;
    if json {
        let items: Vec<_> = rows
            .iter()
            .map(|(p, k, q, s, e, sig)| {
                serde_json::json!({"file": p, "kind": k, "symbol": q, "start": s, "end": e, "sig": sig})
            })
            .collect();
        return jout(&items, baseline);
    }
    let mut out = String::new();
    for (path, kind, q, s, e, sig) in rows {
        out.push_str(&format!("{kind} {q}  {path}:{s}-{e}  {sig}\n"));
    }
    if truncated {
        out.push_str(LIMIT_TRAILER);
    }
    Ok((out, baseline))
}

/// Path fallback when no symbol name matches: files whose path contains
/// `name`, with `-`/`_` interchangeable (LIKE's `_` matches any one char, so
/// `mcp-server` finds `mcp_server.rs` and `mcp-server.ts` alike) and ASCII case
/// ignored. Basename hits rank before directory hits. `None` = no file either.
fn find_files(
    conn: &Connection,
    name: &str,
    pf: &PathFilter,
    limit: usize,
    json: bool,
) -> Result<Option<(String, i64)>> {
    let needle = name.trim_matches('/');
    if needle.len() < 3 || needle.contains(['%', '\\']) {
        return Ok(None);
    }
    let like = format!("%{}%", needle.replace('-', "_"));
    let mut stmt = conn.prepare(
        "SELECT f.path, (SELECT count(*) FROM symbols s WHERE s.file_id = f.id)
         FROM files f WHERE f.path LIKE ?1 ORDER BY length(f.path), f.path",
    )?;
    let mut rows: Vec<(String, i64)> = stmt
        .query_map([&like], |r| Ok((r.get(0)?, r.get(1)?)))?
        .flatten()
        .filter(|(p, _): &(String, i64)| pf.ok(p))
        .collect();
    if rows.is_empty() {
        return Ok(None);
    }
    let norm = |s: &str| s.to_ascii_lowercase().replace('-', "_");
    let key = norm(needle);
    // stable: keeps the length order within each group
    rows.sort_by_key(|(p, _)| !norm(p.rsplit('/').next().unwrap_or(p)).contains(&key));
    let truncated = clip(&mut rows, limit);
    if json {
        let items: Vec<_> = rows
            .iter()
            .map(|(p, n)| serde_json::json!({"file": p, "kind": "file", "symbols": n}))
            .collect();
        return jout(&items, 0).map(Some);
    }
    let mut out = format!("no symbol '{name}' — files matching:\n");
    for (p, n) in &rows {
        out.push_str(&format!("file {p}  ({n} symbols)\n"));
    }
    if truncated {
        out.push_str(LIMIT_TRAILER);
    }
    out.push_str("→ cona outline <file>\n");
    Ok(Some((out, 0)))
}

/// Fallback when exact + LIKE found nothing: the shared miss ranking
/// (`closest_rows`), so a half-remembered name still lands — fuzzy name hits
/// with their full row, word-overlap hits with the field they matched in.
pub fn cmd_find_fuzzy(
    conn: &Connection,
    name: &str,
    kind: Option<&str>,
    json: bool,
) -> Result<(String, i64)> {
    let root = crate::db::project_root().ok();
    let rows = closest_rows(
        conn,
        Some(name),
        root.as_deref().map(|r| (r, name)),
        kind,
        10,
    );
    if rows.is_empty() {
        return Ok((format!("no match for '{name}'\n"), 0));
    }
    let baseline = 0; // same as cmd_find: the follow-up show earns the saving
    if json {
        let items: Vec<_> = rows
            .iter()
            .map(|row| match row {
                Closest::Fuzzy(h) => serde_json::json!({"file": h.path, "kind": h.kind,
                    "symbol": h.qualified, "start": h.start, "end": h.end, "sig": h.sig,
                    "fuzzy": true}),
                Closest::Lexical { qualified, at, why } => {
                    let (file, start) = at.rsplit_once(':').unwrap_or((at, ""));
                    serde_json::json!({"file": file, "symbol": qualified,
                        "start": start.parse::<i64>().ok(), "lexical": why})
                }
            })
            .collect();
        return jout(&items, baseline);
    }
    let mut out = format!("no exact match for '{name}' — closest:\n");
    for row in rows {
        out.push_str(&match row {
            Closest::Fuzzy(h) => format!(
                "{} {}  {}:{}-{}  {}\n",
                h.kind, h.qualified, h.path, h.start, h.end, h.sig
            ),
            Closest::Lexical { qualified, at, why } => format!("{qualified}  {at}  ({why})\n"),
        });
    }
    Ok((out, baseline))
}
