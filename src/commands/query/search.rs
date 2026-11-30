//! Indexed-symbol lexical discovery; intentionally not semantic identity.
use crate::commands::{jout, par_map, PathFilter};
use crate::{db, indexer, search};
use anyhow::{bail, Result};
use rusqlite::Connection;
use serde_json::json;
use std::cmp::{Ordering, Reverse};
use std::collections::{BTreeMap, BinaryHeap};
use std::path::Path;
use std::rc::Rc;

#[derive(Clone)]
struct Symbol {
    name: String,
    qualified: String,
    kind: String,
    start: usize,
    end: usize,
    sig: String,
}

struct Hit {
    file: String,
    selector: String,
    symbol: Symbol,
    matched: search::Match,
    line: usize,
    excerpt: String,
    // Shared only by retained hits from this file (and the active scan).
    lengths: Rc<Vec<usize>>,
    ordinal: usize,
}

/// The original full-sort order. An ordinal preserves stable encounter order
/// even for symbols whose complete ranking keys are identical.
fn rank<'a>(
    score: usize,
    file: &'a str,
    symbol: &'a Symbol,
    ordinal: usize,
) -> (Reverse<usize>, &'a str, usize, &'a str, usize, usize) {
    (
        Reverse(score),
        file,
        symbol.start,
        &symbol.qualified,
        symbol.end,
        ordinal,
    )
}

impl Ord for Hit {
    fn cmp(&self, other: &Self) -> Ordering {
        rank(self.matched.score, &self.file, &self.symbol, self.ordinal).cmp(&rank(
            other.matched.score,
            &other.file,
            &other.symbol,
            other.ordinal,
        ))
    }
}

impl PartialOrd for Hit {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl PartialEq for Hit {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other) == Ordering::Equal
    }
}

impl Eq for Hit {}

/// Max-heap: the worst retained candidate is the first to be displaced.
struct TopHits {
    heap: BinaryHeap<Hit>,
    limit: usize,
    seen: usize,
}

impl TopHits {
    fn new(limit: usize) -> Self {
        Self {
            heap: BinaryHeap::new(),
            limit: limit.min(100),
            seen: 0,
        }
    }

    /// Count every match, including at capacity zero, before building display
    /// evidence or retaining file lengths. The returned ordinal is scan order.
    fn consider(&mut self, score: usize, file: &str, symbol: &Symbol) -> Option<usize> {
        let ordinal = self.seen;
        self.seen += 1;
        if self.limit == 0 {
            return None;
        }
        if self.heap.len() < self.limit
            || self.heap.peek().is_some_and(|worst| {
                rank(score, file, symbol, ordinal)
                    < rank(
                        worst.matched.score,
                        &worst.file,
                        &worst.symbol,
                        worst.ordinal,
                    )
            })
        {
            Some(ordinal)
        } else {
            None
        }
    }

    fn push(&mut self, hit: Hit) {
        if self.heap.len() == self.limit {
            self.heap.pop();
        }
        self.heap.push(hit);
    }

    fn finish(self) -> (Vec<Hit>, bool) {
        let truncated = self.seen > self.limit;
        (self.heap.into_sorted_vec(), truncated)
    }
}

/// Search only indexed files, refreshing before accessing stored line ranges.
/// Scores are lexical evidence, never confidence or resolved symbol identity.
pub fn cmd_search(
    conn: &Connection,
    root: &Path,
    query: &str,
    limit: usize,
    path: Option<&str>,
    json_output: bool,
) -> Result<(String, i64)> {
    let q = weighted_query(conn, query)?;
    let (mut hits, mut truncated) = scan(conn, root, query, &q, limit, path, true)?;
    // Keep selectors intact (truncating them makes the next show unusable).
    // Bound their aggregate size instead; fixed allowances cover escaped
    // excerpts/signatures/reasons and JSON keys, including control characters.
    let mut bytes = 0usize;
    let keep = hits
        .iter()
        .take_while(|h| {
            bytes = bytes.saturating_add(
                (h.file.len() + h.symbol.qualified.len() + h.symbol.kind.len())
                    .saturating_mul(12)
                    .saturating_add(16_000),
            );
            bytes <= 512_000
        })
        .count();
    truncated |= keep < hits.len();
    hits.truncate(keep);
    let mut sites: BTreeMap<&str, (&[usize], Vec<usize>)> = BTreeMap::new();
    for hit in &hits {
        sites
            .entry(&hit.file)
            .or_insert_with(|| (&hit.lengths, Vec::new()))
            .1
            .push(hit.line);
    }
    let baseline = sites
        .values()
        .map(|(lengths, lines)| db::baseline_tokens(lengths, lines))
        .sum();
    if json_output {
        let results: Vec<_> = hits
            .iter()
            .map(|h| {
                json!({
                    "file": h.file, "kind": h.symbol.kind, "symbol": h.symbol.qualified,
                    "selector": h.selector,
                    "start": h.symbol.start, "end": h.symbol.end,
                    "sig": search::excerpt(&h.symbol.sig, 240),
                    "score": h.matched.score, "reasons": h.matched.reasons.iter()
                        .map(|r| search::excerpt(r, 240)).collect::<Vec<_>>(),
                    "excerpt": {"line": h.line, "text": h.excerpt},
                })
            })
            .collect();
        return jout(
            &json!({"query": search::excerpt(query, 512), "lexical": true,
            "truncated": truncated, "results": results}),
            baseline,
        );
    }
    let mut out = String::from("Lexical matches only — not semantic identity.\n");
    for h in &hits {
        out.push_str(&format!(
            "{} {} ({})  {}-{}  score {}\n  {}\n  {}: {}\n",
            h.symbol.kind,
            h.selector,
            h.symbol.qualified,
            h.symbol.start,
            h.symbol.end,
            h.matched.score,
            h.matched
                .reasons
                .iter()
                .map(|r| search::excerpt(r, 240))
                .collect::<Vec<_>>()
                .join("; "),
            h.line,
            h.excerpt
        ));
    }
    if hits.is_empty() {
        out.push_str("No lexical matches.\n");
    }
    if truncated {
        out.push_str("(more matches; narrow --path or raise --limit, maximum 100)\n");
    }
    Ok((out, baseline))
}

/// The symbols whose names, docs or bodies share the words of `query`, for a
/// lookup that found nothing: `(qualified, path:start, strongest reason)`,
/// best first. Fail-open: a stale or unreadable file yields fewer rows, never
/// an error on top of the miss.
pub fn lexical_closest(
    conn: &Connection,
    root: &Path,
    query: &str,
    limit: usize,
) -> Vec<(String, String, String)> {
    let Ok(q) = weighted_query(conn, query) else {
        return Vec::new();
    };
    // An identifier pays coverage by field (`Query::is_ident`): a symbol
    // NAMED after its words outranks body hits, so when names alone fill the
    // rows, skip reading every file that mentions a common word (`load`,
    // `file`: thousands on a large repo — ~1s → ~0.2s on 114k symbols).
    let named = if q.is_ident() {
        name_pass(conn, &q, limit).unwrap_or_default()
    } else {
        Vec::new()
    };
    let hits = if named.len() >= limit {
        named
    } else {
        match scan(conn, root, query, &q, limit, None, false) {
            Ok((hits, _)) => hits,
            Err(_) => return Vec::new(),
        }
    };
    hits.into_iter()
        // The first reason is the strongest field (name, then signature, docs,
        // body) — enough to judge the row without the full breakdown.
        .map(|h| {
            (
                h.symbol.qualified,
                format!("{}:{}", h.file, h.symbol.start),
                h.matched.reasons.into_iter().next().unwrap_or_default(),
            )
        })
        .collect()
}

/// `query`'s terms weighted by how rare they are among indexed symbol names
/// (substring count, so a prefix like `can` also counts `canvas`).
fn weighted_query(conn: &Connection, query: &str) -> Result<search::Query> {
    let total: i64 = conn.query_row("SELECT count(*) FROM symbols", [], |r| r.get(0))?;
    let mut df = conn.prepare("SELECT count(*) FROM symbols WHERE name LIKE '%' || ?1 || '%'")?;
    Ok(
        search::Query::new(query).with_rarity(total as usize, |term| {
            df.query_row([term], |r| r.get::<_, i64>(0)).unwrap_or(0) as usize
        }),
    )
}

/// Assign each line to the smallest symbol span holding it, so container
/// bodies do not repeat evidence from nested methods/functions.
fn line_owners(symbols: &[Symbol], lines: usize) -> Vec<Option<usize>> {
    let mut owner = vec![None; lines];
    for (i, sym) in symbols.iter().enumerate() {
        for slot in owner
            .iter_mut()
            .take(sym.end)
            .skip(sym.start.saturating_sub(1))
        {
            if slot.is_none_or(|old: usize| {
                sym.end.saturating_sub(sym.start)
                    < symbols[old].end.saturating_sub(symbols[old].start)
            }) {
                *slot = Some(i);
            }
        }
    }
    owner
}

/// Rank every indexed symbol under `path` against `query`. `strict` refuses
/// a file that changed since indexing and builds display evidence; otherwise
/// such a file is skipped and hits carry only symbol + score.
/// Score every symbol on its name and signature alone — index only, no file
/// reads. The fast tier of `lexical_closest`.
fn name_pass(conn: &Connection, q: &search::Query, limit: usize) -> Result<Vec<Hit>> {
    let mut hits = TopHits::new(limit);
    let mut stmt = conn.prepare(
        "SELECT f.path,s.name,s.qualified,s.kind,s.start_line,s.end_line,s.signature
         FROM symbols s JOIN files f ON f.id=s.file_id
         ORDER BY f.path,s.start_line,s.end_line,s.qualified",
    )?;
    let rows = stmt.query_map([], |r| {
        Ok((
            r.get::<_, String>(0)?,
            Symbol {
                name: r.get(1)?,
                qualified: r.get(2)?,
                kind: r.get(3)?,
                start: r.get::<_, u32>(4)? as usize,
                end: r.get::<_, u32>(5)? as usize,
                sig: r.get(6)?,
            },
        ))
    })?;
    for row in rows {
        let (file, sym) = row?;
        if !(q.needles.any(&sym.qualified) || q.needles.any(&sym.sig)) {
            continue;
        }
        let fields = search::Fields {
            name: &sym.name,
            qualified: &sym.qualified,
            signature: &sym.sig,
            docs: "",
            body: "",
        };
        let Some(matched) = search::score(q, &fields) else {
            continue;
        };
        if let Some(ordinal) = hits.consider(matched.score, &file, &sym) {
            hits.push(Hit {
                line: sym.start,
                file,
                selector: String::new(),
                symbol: sym,
                matched,
                excerpt: String::new(),
                lengths: Rc::new(Vec::new()),
                ordinal,
            });
        }
    }
    Ok(hits.finish().0)
}

fn scan(
    conn: &Connection,
    root: &Path,
    query: &str,
    q: &search::Query,
    limit: usize,
    path: Option<&str>,
    strict: bool,
) -> Result<(Vec<Hit>, bool)> {
    let mut hits = TopHits::new(limit);
    // Even stopword-only input has a useful exact-name interpretation.
    if query.trim().is_empty() {
        return Ok(hits.finish());
    }
    let pf = PathFilter::new(root, path);
    let mut stmt = conn.prepare("SELECT path, mtime, size FROM files ORDER BY path")?;
    let files = stmt
        .query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, i64>(2)?,
            ))
        })?
        .filter(|f| f.as_ref().is_ok_and(|(f, ..)| pf.ok(f)))
        .collect::<rusqlite::Result<Vec<_>>>()?;
    drop(stmt);
    // Reads dominate on a large repo: stat + read + prefilter in parallel. A
    // file holding none of the query words cannot score, so it is dropped
    // before any freshness work or symbol query.
    let sources = par_map(&files, 64, |(f, mtime, size)| {
        let path = root.join(f);
        let fresh =
            std::fs::metadata(&path).is_ok_and(|m| indexer::meta_matches(&m, *mtime, *size));
        std::fs::read_to_string(&path).map(|src| q.needles.any(&src).then_some((src, fresh)))
    });
    let no_lengths = Rc::new(Vec::new());
    for ((file, ..), source) in files.into_iter().zip(sources) {
        let (source, fresh) = match source {
            Ok(Some(read)) => read,
            Ok(None) => continue,
            Err(_) if strict && root.join(&file).is_file() => bail!("cannot read {file}"),
            Err(_) => continue,
        };
        // Stale: reindex from disk — the content just read.
        if !fresh && indexer::reindex_file(root, conn, &file).is_err() {
            if !strict {
                continue;
            }
            bail!("{file} changed since it was indexed; run `cona index` before searching");
        }
        let lines: Vec<_> = source.lines().collect();
        // Byte offset of each line, so a symbol's span is one slice of `source`.
        let offsets: Vec<usize> = source
            .split_inclusive('\n')
            .scan(0, |pos, l| {
                let at = *pos;
                *pos += l.len();
                Some(at)
            })
            .collect();
        let span = |a: usize, b: usize| {
            &source[offsets.get(a).map_or(source.len(), |&o| o)
                ..offsets.get(b).map_or(source.len(), |&o| o)]
        };
        let mut stmt = conn.prepare_cached(
            "SELECT s.name,s.qualified,s.kind,s.start_line,s.end_line,s.signature
             FROM symbols s JOIN files f ON f.id=s.file_id WHERE f.path=?1
             ORDER BY s.start_line,s.end_line,s.qualified",
        )?;
        let symbols = stmt
            .query_map([&file], |r| {
                Ok(Symbol {
                    name: r.get(0)?,
                    qualified: r.get(1)?,
                    kind: r.get(2)?,
                    start: r.get::<_, u32>(3)? as usize,
                    end: r.get::<_, u32>(4)? as usize,
                    sig: r.get(5)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        // Built on the first symbol that can score / be retained.
        let mut owner = None;
        let mut name_counts = None;
        let mut lengths = None;
        for (i, sym) in symbols.iter().enumerate() {
            let start = sym.start.saturating_sub(1).min(lines.len());
            let end = sym.end.min(lines.len()).max(start);
            let mut doc_start = start;
            while doc_start > 0 && start - doc_start < 24 {
                let prev = lines[doc_start - 1].trim();
                if prev.starts_with("//")
                    || prev.starts_with('#')
                    || prev.starts_with('*')
                    || prev.starts_with("/*")
                    || prev.starts_with("--")
                {
                    doc_start -= 1;
                } else {
                    break;
                }
            }
            // Every scored field lies in these texts: none holding a query
            // word means no score, so skip the docs/body assembly.
            if !(q.needles.any(&sym.name)
                || q.needles.any(&sym.qualified)
                || q.needles.any(&sym.sig)
                || q.needles.any(span(doc_start, end)))
            {
                continue;
            }
            let owner = owner.get_or_insert_with(|| line_owners(&symbols, lines.len()));
            let docs = lines[doc_start..start].join("\n");
            let owned: Vec<_> = (start..end)
                .filter(|n| owner[*n] == Some(i))
                .map(|n| (n, lines[n]))
                .collect();
            let body = owned.iter().map(|(_, l)| *l).collect::<Vec<_>>().join("\n");
            let Some(matched) = search::score(
                q,
                &search::Fields {
                    name: &sym.name,
                    qualified: &sym.qualified,
                    signature: &sym.sig,
                    docs: &docs,
                    body: &body,
                },
            ) else {
                continue;
            };
            let Some(ordinal) = hits.consider(matched.score, &file, sym) else {
                continue;
            };
            if !strict {
                hits.push(Hit {
                    file: file.clone(),
                    selector: String::new(),
                    symbol: sym.clone(),
                    matched,
                    line: sym.start,
                    excerpt: String::new(),
                    lengths: Rc::clone(&no_lengths),
                    ordinal,
                });
                continue;
            }
            // Prefer a line exhibiting the most query terms; ties retain
            // source order. Include leading docs in excerpt selection.
            let evidence = (doc_start..start)
                .map(|n| (n, lines[n]))
                .chain(owned.iter().copied());
            let mut best = (start, lines.get(start).copied().unwrap_or(""), 0);
            for (n, text) in evidence {
                let count = q.terms.intersection(&search::tokens(text)).count();
                if count > best.2 {
                    best = (n, text, count);
                }
            }
            // A file-qualified name can still be ambiguous (overloads, or a
            // type and its impl). Count every indexed candidate, not just the
            // ranked hits, so filtering/limits cannot hide that ambiguity.
            let name_counts = name_counts.get_or_insert_with(|| {
                let mut counts = BTreeMap::<&str, usize>::new();
                for sym in &symbols {
                    *counts.entry(&sym.qualified).or_default() += 1;
                    if sym.name != sym.qualified {
                        *counts.entry(&sym.name).or_default() += 1;
                    }
                }
                counts
            });
            let selector = if name_counts[sym.qualified.as_str()] > 1 {
                format!("{file}:{}-{}", sym.start, sym.end)
            } else {
                format!("{file}:{}", sym.qualified)
            };
            hits.push(Hit {
                file: file.clone(),
                selector,
                symbol: sym.clone(),
                matched,
                line: best.0 + 1,
                excerpt: search::excerpt(best.1.trim(), 240),
                lengths: Rc::clone(
                    lengths.get_or_insert_with(|| Rc::new(lines.iter().map(|l| l.len()).collect())),
                ),
                ordinal,
            });
        }
    }
    Ok(hits.finish())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hit(n: usize, ordinal: usize, lengths: Rc<Vec<usize>>) -> Hit {
        Hit {
            file: format!("f{:02}.rs", n % 11),
            selector: format!("candidate-{n}"),
            symbol: Symbol {
                name: "candidate".into(),
                qualified: ["café", "alpha", "λ", "z"][n % 4].into(),
                kind: "function".into(),
                start: n % 7 + 1,
                end: n % 7 + 2,
                sig: String::new(),
            },
            matched: search::Match {
                score: n % 5,
                reasons: vec![],
            },
            line: n % lengths.len() + 1,
            excerpt: String::new(),
            lengths,
            ordinal,
        }
    }

    /// Full stable sort is deliberately retained as the ordering oracle, not
    /// used in production. Zero ordinal compares only the original keys.
    fn full_sort(mut hits: Vec<Hit>, limit: usize) -> (Vec<Hit>, bool) {
        hits.sort_by(|a, b| {
            rank(a.matched.score, &a.file, &a.symbol, 0).cmp(&rank(
                b.matched.score,
                &b.file,
                &b.symbol,
                0,
            ))
        });
        let truncated = hits.len() > limit.min(100);
        hits.truncate(limit.min(100));
        (hits, truncated)
    }

    #[test]
    fn search_bounded_selection_matches_stable_full_sort() {
        // Repeated n values have identical complete ranking keys, but distinct
        // encounter ordinals. Reverse insertion also exercises replacement.
        for reverse in [false, true] {
            for count in [0, 1, 10, 100, 800] {
                for limit in [0, 1, 10, 100, 101, usize::MAX] {
                    let lengths = Rc::new(vec![3; 20]);
                    let numbers: Vec<_> = (0..count)
                        .map(|i| if reverse { count - i - 1 } else { i })
                        .map(|i| i % 133)
                        .collect();
                    let (expected, truncated) = full_sort(
                        numbers
                            .iter()
                            .enumerate()
                            .map(|(i, &n)| hit(n, i, Rc::clone(&lengths)))
                            .collect(),
                        limit,
                    );
                    let mut bounded = TopHits::new(limit);
                    for n in numbers {
                        let mut h = hit(n, 0, Rc::clone(&lengths));
                        if let Some(ordinal) = bounded.consider(h.matched.score, &h.file, &h.symbol)
                        {
                            h.ordinal = ordinal;
                            bounded.push(h);
                        }
                        assert!(bounded.heap.len() <= limit.min(100));
                    }
                    let (actual, actual_truncated) = bounded.finish();
                    assert_eq!(actual_truncated, truncated);
                    assert_eq!(
                        actual.iter().map(|h| h.ordinal).collect::<Vec<_>>(),
                        expected.iter().map(|h| h.ordinal).collect::<Vec<_>>(),
                        "reverse={reverse} count={count} limit={limit}"
                    );
                }
            }
        }
    }

    #[test]
    fn search_lengths_are_shared_and_evicted_with_last_hit() {
        for limit in [0, 1, 10, 100, 200] {
            let mut bounded = TopHits::new(limit);
            let mut caches = Vec::new();
            for file in 0..400 {
                let file_name = format!("{file}.rs");
                let lengths = Rc::new(vec![file + 1; 120]);
                caches.push(Rc::downgrade(&lengths));
                for n in 0..5 {
                    let mut h = hit(n, 0, Rc::clone(&lengths));
                    h.file = file_name.clone();
                    h.matched.score = file; // Later files displace earlier ones.
                    if let Some(ordinal) = bounded.consider(h.matched.score, &h.file, &h.symbol) {
                        h.ordinal = ordinal;
                        bounded.push(h);
                    }
                    assert!(bounded.heap.len() <= limit.min(100));
                    let represented: std::collections::BTreeSet<_> =
                        bounded.heap.iter().map(|h| &h.file).collect();
                    assert_eq!(
                        caches.iter().filter(|c| c.strong_count() > 0).count(),
                        represented.len() + usize::from(!represented.contains(&file_name)),
                    );
                }
            }
            let (hits, _) = bounded.finish();
            let mut sites: BTreeMap<&str, Vec<usize>> = BTreeMap::new();
            for h in &hits {
                sites.entry(&h.file).or_default().push(h.line);
            }
            // Same baseline as the old all-files length cache, including
            // overlapping windows and multiple results in one file.
            let old: i64 = sites
                .iter()
                .map(|(file, lines)| {
                    let n: usize = file.trim_end_matches(".rs").parse().unwrap();
                    db::baseline_tokens(&vec![n + 1; 120], lines)
                })
                .sum();
            let new: i64 = sites
                .iter()
                .map(|(file, lines)| {
                    let h = hits.iter().find(|h| h.file == *file).unwrap();
                    db::baseline_tokens(&h.lengths, lines)
                })
                .sum();
            assert_eq!(old, new);
            drop(hits);
            assert!(caches.iter().all(|c| c.strong_count() == 0));
        }
    }
}
