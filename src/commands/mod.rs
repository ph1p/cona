//! CLI command implementations; `main.rs` only parses and dispatches here.
//! Shared plumbing (DB open, usage logging, symbol lookup, output budgeting)
//! lives in this module root.

pub mod callgraph;
mod dead;
mod discover;
pub mod history;
pub mod insight;
mod learn;
pub mod mcp_server;
pub mod mutate;
pub mod query;
pub mod stats;
pub mod test_selection;

pub use callgraph::*;
pub use dead::cmd_dead;
pub use discover::cmd_discover;
pub use history::*;
pub use insight::*;
pub use learn::{clip_str, cmd_learn, hot_symbols, learned_hints, suggest_fixes};
pub use mcp_server::*;
pub use mutate::*;
pub use query::*;
pub use stats::*;

use crate::{db, indexer, lang};
use anyhow::{anyhow, bail, Result};
use rusqlite::{Connection, OptionalExtension};
use std::path::Path;
use std::time::Instant;

/// Innermost indexed symbol enclosing a (file, line) — the ONE definition of
/// "which symbol is this line in" (context/grep/tests).
/// Columns: qualified, kind, definition start, definition end.
pub(crate) const ENCLOSING_SYMBOL_SQL: &str = "SELECT s.qualified, s.kind, s.start_line, s.end_line
     FROM symbols s JOIN files f ON f.id = s.file_id
     WHERE f.path = ?1 AND s.start_line <= ?2 AND s.end_line >= ?2
     ORDER BY s.start_line DESC LIMIT 1";

/// Snapshot identity, not a display name or an opaque database row ID.
/// Without an enclosing definition, an explicit reference-line range is used.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(crate) struct DefinitionIdentity {
    pub file: String,
    pub qualified: String,
    pub kind: String,
    pub start: i64,
    pub end: i64,
}

impl From<&crate::graph::SymNode> for DefinitionIdentity {
    fn from(node: &crate::graph::SymNode) -> Self {
        Self {
            file: node.file.clone(),
            qualified: node.qualified.clone(),
            kind: node.kind.clone(),
            start: node.start,
            end: node.end,
        }
    }
}

impl DefinitionIdentity {
    pub fn selector(&self, conn: &Connection) -> Result<String> {
        let count: i64 = conn.query_row(
            "SELECT count(*) FROM symbols s JOIN files f ON f.id=s.file_id
             WHERE f.path=?1 AND (s.qualified=?2 OR s.name=?2)",
            rusqlite::params![self.file, self.qualified],
            |r| r.get(0),
        )?;
        Ok(if self.qualified.is_empty() || count > 1 {
            format!("{}:{}-{}", self.file, self.start, self.end)
        } else {
            format!("{}:{}", self.file, self.qualified)
        })
    }
}

/// Shared remedy for both read-only dead ends (missing index / empty index).
const READ_ONLY_INDEX_HINT: &str = "in read-only mode — run `cona index` from a \
     writable environment first (if one exists elsewhere, point CONA_DATA_DIR \
     at the directory that holds it)";

pub fn open_indexed(root: &Path) -> Result<Connection> {
    let conn = if db::is_read_only() {
        db::open_existing_project_db(root).map_err(|_| {
            anyhow!(
                "no existing index for {} {READ_ONLY_INDEX_HINT}",
                root.display()
            )
        })?
    } else {
        db::open_project_db(root)?
    };
    // Indexes built before paths were stored with `/` hold `sub\b.rs` rows that
    // per-file refresh never prunes (the path still resolves). `\` cannot occur
    // in a Windows filename, so any such row is legacy: one full walk heals it.
    if cfg!(windows) && !db::is_read_only() {
        let legacy = conn
            .query_row(
                "SELECT 1 FROM files WHERE instr(path, '\\') > 0 LIMIT 1",
                [],
                |_| Ok(()),
            )
            .is_ok();
        if legacy {
            indexer::index_project(root, &conn)?;
        }
    }
    let n: i64 = conn.query_row("SELECT COUNT(*) FROM files", [], |r| r.get(0))?;
    if n == 0 {
        if db::is_read_only() {
            bail!(
                "the index for {} is empty {READ_ONLY_INDEX_HINT}",
                root.display()
            );
        }
        // never silently index the whole home dir / filesystem root
        if db::is_home_or_fs_root(root) {
            bail!(
                "refusing to auto-index {} (home/filesystem root) — cd into a project, \
                 or run `cona index` there explicitly",
                root.display()
            );
        }
        // auto-index on first use
        indexer::index_project(root, &conn)?;
        let indexed: i64 = conn.query_row("SELECT COUNT(*) FROM files", [], |r| r.get(0))?;
        if indexed == 0 {
            // nothing here — don't leave a junk DB registered globally
            drop(conn);
            let _ = db::remove_project_data(root, true);
            bail!(
                "nothing to index in {} — cd into a project with code files",
                root.display()
            );
        }
    }
    Ok(conn)
}

pub fn finish(root: &Path, cmd: &str, t0: Instant, out: &str, baseline_tokens: i64, detail: &str) {
    if db::is_read_only() {
        return;
    }
    let ms = t0.elapsed().as_millis() as i64;
    let tokens_out = db::est_tokens(out.len());
    // Baseline = reading only the files the results live in, so a query can
    // never claim to have "saved" more than those files cost.
    let saved = (baseline_tokens - tokens_out).max(0);
    let results = out.lines().count() as i64;
    let outcome = db::outcome_of_output(out);
    db::log_usage_outcome(root, cmd, ms, results, tokens_out, saved, detail, outcome);
}

/// Log a query that errored (unknown symbol, ambiguity, bad args). Without
/// it a failed lookup leaves no trace and `cona learn` has nothing to mine.
pub fn finish_err(root: &Path, cmd: &str, t0: Instant, detail: &str, err: &anyhow::Error) {
    if db::is_read_only() {
        return;
    }
    let ms = t0.elapsed().as_millis() as i64;
    let outcome = db::outcome_of_error(&err.to_string());
    db::log_usage_outcome(root, cmd, ms, 0, 0, 0, detail, outcome);
}

/// Shared `--json` return shape: one JSON line + the savings baseline.
pub(crate) fn jout<T: serde::Serialize>(value: &T, baseline: i64) -> Result<(String, i64)> {
    Ok((format!("{}\n", serde_json::to_string(value)?), baseline))
}

/// Trailer for a list clipped by `--limit` — ONE string so every clipped list
/// names the same escape hatch (budget clipping: [`BudgetOut::finish`]).
pub(crate) const LIMIT_TRAILER: &str = "… truncated (raise --limit)\n";

/// Clip `v` to `limit`; on `true` callers append [`LIMIT_TRAILER`], since
/// exactly `limit` rows can't otherwise be told apart from "there was more".
pub(crate) fn clip<T>(v: &mut Vec<T>, limit: usize) -> bool {
    let clipped = v.len() > limit;
    v.truncate(limit);
    clipped
}

/// Token-budget accumulator for tree/context/shape: appends chunks while they
/// fit; `finish` adds the truncation trailer.
pub(crate) struct BudgetOut {
    out: String,
    used: i64,
    budget: i64,
    truncated: bool,
}

impl BudgetOut {
    fn new(seed: String, budget: i64) -> Self {
        let used = db::est_tokens(seed.len());
        BudgetOut {
            out: seed,
            used,
            budget,
            truncated: false,
        }
    }
    /// Append if it fits; on overflow flips `truncated` and refuses.
    fn try_push(&mut self, chunk: &str) -> bool {
        let cost = db::est_tokens(chunk.len());
        if self.used + cost > self.budget {
            self.truncated = true;
            return false;
        }
        self.used += cost;
        self.out.push_str(chunk);
        true
    }
    /// Append regardless of budget (still counted) — for headers/footers that
    /// must always show.
    fn push_always(&mut self, chunk: &str) {
        self.used += db::est_tokens(chunk.len());
        self.out.push_str(chunk);
    }
    fn finish(mut self, trailer: &str) -> String {
        if self.truncated {
            self.out.push_str(trailer);
        }
        self.out
    }
}

/// Append a symbol body as `── header ──` + notes + numbered lines — the one
/// renderer behind context/shape.
pub(crate) fn render_symbol_body(
    out: &mut String,
    q: &str,
    path: &str,
    s: i64,
    e: i64,
    lines: &[&str],
    notes: &[(i64, String, i64)],
) {
    // clamp start too: a stale index can point past EOF, and start > end panics
    let end = (e as usize).min(lines.len());
    let start = (s as usize).saturating_sub(1).min(end);
    out.push_str(&format!("── {q}  {path}:{s}-{e} ──\n"));
    for (_, n, _) in notes {
        out.push_str(&format!("  ⚑ {n}\n"));
    }
    push_numbered_lines(out, lines, start, end);
}

/// Numbered source lines, gutter sized to the largest line number in range
/// (not a fixed 5, saving chars on small files). THE one gutter policy
/// (render_symbol_body AND cmd_show).
pub(crate) fn push_numbered_lines(out: &mut String, lines: &[&str], start: usize, end: usize) {
    let w = end.to_string().len();
    for (i, line) in lines[start..end].iter().enumerate() {
        out.push_str(&format!("{:>w$} {}\n", start + i + 1, line, w = w));
    }
}

/// `items.iter().map(f)` across all cores, order preserved. Items are handed
/// out one at a time, so one large file cannot stall a whole fixed chunk.
/// Below `min` items it stays serial — thread spawn costs more than the work.
pub(crate) fn par_map<T: Sync, R: Send>(
    items: &[T],
    min: usize,
    f: impl Fn(&T) -> R + Sync,
) -> Vec<R> {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let threads = std::thread::available_parallelism()
        .map_or(1, |n| n.get())
        .min(items.len());
    if threads <= 1 || items.len() < min {
        return items.iter().map(f).collect();
    }
    let next = AtomicUsize::new(0);
    let mut tagged: Vec<(usize, R)> = std::thread::scope(|s| {
        let handles: Vec<_> = (0..threads)
            .map(|_| {
                s.spawn(|| {
                    let mut got = Vec::new();
                    loop {
                        let i = next.fetch_add(1, Ordering::Relaxed);
                        let Some(item) = items.get(i) else { break };
                        got.push((i, f(item)));
                    }
                    got
                })
            })
            .collect();
        handles
            .into_iter()
            .flat_map(|h| h.join().unwrap_or_else(|e| std::panic::resume_unwind(e)))
            .collect()
    });
    tagged.sort_unstable_by_key(|(i, _)| *i);
    tagged.into_iter().map(|(_, r)| r).collect()
}

/// Per-command default limits/budgets — the single source for the clap
/// `default_value_t`s AND the MCP dispatch fallbacks, so they can't drift.
pub mod defaults {
    pub const TREE_BUDGET: i64 = 2000;
    pub const FIND_LIMIT: usize = 25;
    pub const SEARCH_LIMIT: usize = 10;
    pub const SHOW_CONTEXT: usize = 0;
    pub const REFS_LIMIT: usize = 100;
    pub const CONTEXT_BUDGET: i64 = 3000;
    pub const DIFF_BUDGET: usize = 3000;
    pub const TESTS_DEPTH: usize = 1;
    pub const GREP_LIMIT: usize = 50;
    /// Hits shown from the rest of the repo when a `--path` grep finds none.
    pub const GREP_ELSEWHERE: usize = 3;
    /// Symbols a missed grep suggests by shared words (`search::guess_terms`).
    pub const GREP_CLOSEST: usize = 3;
    /// A hit line longer than this (chars) prints as a window around the
    /// match: one base64 data-URI or minified line otherwise costs 30 KB.
    pub const GREP_LINE_MAX: usize = 240;
    pub const CALLS_DEPTH: usize = 2;
    pub const SHAPE_BUDGET: i64 = 2000;
    pub const ENTRIES_LIMIT: usize = 40;
    pub const DEAD_LIMIT: usize = 60;
    pub const BLAME_LIMIT: usize = 10;
    pub const HOT_LIMIT: usize = 20;
    pub const COUPLING_LIMIT: usize = 15;
    pub const PATH_DEPTH: usize = 8;
    /// `show` auto-expands an ambiguous name when the pool has at most this
    /// many candidates …
    pub const AUTO_ALL_MAX_CANDIDATES: usize = 3;
    /// … and their bodies sum to at most this many lines; past either, the
    /// guided ambiguity error is cheaper.
    pub const AUTO_ALL_MAX_LINES: i64 = 400;
}

/// How `show` renders a resolved symbol.
///
/// One value through every `show` path (CLI, MCP, `cmd_show` → `show_one`), so
/// a new knob is added here, not threaded through three signatures.
/// `disclose_others` is deliberately NOT here — `cmd_show` sets it per call.
#[derive(Clone, Copy)]
pub struct ShowOpts<'a> {
    /// Extra lines above and below the symbol body.
    pub context: usize,
    /// Narrow to a kind (`fn`, `struct`, …) — the same-name escape hatch.
    pub kind: Option<&'a str>,
    /// Signature only, no body read.
    pub sig: bool,
    /// On an ambiguous name, render every candidate instead of erroring.
    pub all: bool,
    /// `--path`: also narrows a bare file name (`webhook.ts:10-40`,
    /// `webhook.ts`) that several indexed files end with.
    pub path: Option<&'a str>,
    /// Source text only: no header, no line-number gutter.
    pub raw: bool,
}

/// How `grep` matches lines — read by both `Matcher` and `grep_prefilter`, so
/// they never get different readings of one pattern (a disagreeing prefilter
/// silently drops files holding real matches).
#[derive(Clone, Copy)]
pub struct GrepOpts<'a> {
    /// Case-insensitive match.
    pub ignore_case: bool,
    /// Treat the pattern as a Rust regex instead of a literal.
    pub regex: bool,
    /// Max hits reported.
    pub limit: usize,
    /// Restrict the search to this path prefix or directory.
    pub path: Option<&'a str>,
    /// Also search dependency dirs (`node_modules`, `vendor`, `target`, …).
    /// Off by default: they aren't the agent's code and bury repo hits.
    pub include_deps: bool,
    /// Context lines before / after each hit (`-B`/`-A`; `-C` sets both).
    /// 0 = one line per hit.
    pub before: usize,
    pub after: usize,
    /// `-l`/`-c`: one line per matching file (with its hit count under `count`)
    /// instead of one per hit.
    pub files_only: bool,
    pub count: bool,
    /// `-w`: the match must not sit inside a longer word.
    pub word: bool,
    /// `-o`: print each match, not its line.
    pub only_matching: bool,
    /// Print hit lines whole instead of clipping past `GREP_LINE_MAX`.
    pub full_lines: bool,
    /// Skip test files.
    pub no_tests: bool,
    /// Skip files under any of these path prefixes (`--exclude-path`).
    pub exclude: &'a [String],
    /// On a scoped miss, do not report where else the pattern matches.
    pub strict_path: bool,
}

/// THE `--path` policy for every query command (tree/find/refs/grep/…).
///
/// A filter matches the file itself, a parent directory, or a literal prefix.
/// Directory and prefix readings conflict: `--path src/commands` must EXCLUDE
/// `src/commands_old.rs`, while `--path src/comm` must INCLUDE
/// `src/commands/query.rs`. No string rule separates them, so the caller says
/// via `dir_filter` whether the filter is a real directory: if so, only the
/// `/`-boundary reading applies; otherwise the prefix reading does.
pub(crate) fn path_matches_dir(rel: &str, filter: &str, dir_filter: bool) -> bool {
    let f = filter.trim_end_matches('/');
    if rel == f {
        return true;
    }
    // `/`-boundary reading: `rel` sits under the directory `f`.
    if rel
        .strip_prefix(f)
        .is_some_and(|rest| rest.starts_with('/'))
    {
        return true;
    }
    // A trailing slash or a real directory means directory-only.
    if dir_filter || filter.ends_with('/') {
        return false;
    }
    rel.starts_with(filter)
}

/// Quote a word for pasting into a POSIX shell, so a suggested command runs
/// as printed (an unquoted `a|b` would be a pipe); bare when nothing needs it.
pub(crate) fn shell_quote(s: &str) -> String {
    if !s.is_empty()
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || "-_./:=@%+,".contains(c))
    {
        return s.to_string();
    }
    format!("'{}'", s.replace('\'', r"'\''"))
}

/// `f` with LIKE metacharacters escaped (for `ESCAPE '\'`), so `_`/`%` in
/// names stay literal.
pub(crate) fn like_escape(f: &str) -> String {
    f.replace('\\', "\\\\")
        .replace('%', "\\%")
        .replace('_', "\\_")
}

/// `%/{f}` for LIKE: a `/`-guarded suffix (`db.rs` must not pull in `gitdb.rs`).
pub(crate) fn suffix_like(f: &str) -> String {
    format!("%/{}", like_escape(f))
}

/// Indexed paths `f` names: the exact path when indexed, else every
/// `/`-guarded suffix match (`deploy.ts` → `src/cli/commands/deploy.ts`).
pub(crate) fn files_named(conn: &Connection, f: &str) -> Vec<String> {
    let Ok(mut stmt) = conn.prepare(
        "SELECT path FROM files WHERE path = ?1 OR path LIKE ?2 ESCAPE '\\' ORDER BY path",
    ) else {
        return Vec::new();
    };
    let rows: Vec<String> = stmt
        .query_map(rusqlite::params![f, suffix_like(f)], |r| r.get(0))
        .map(|it| it.flatten().collect())
        .unwrap_or_default();
    if rows.iter().any(|p| p == f) {
        return vec![f.to_string()];
    }
    rows
}

/// The "did you mean" for a path that isn't indexed: `" — did you mean a, b?"`
/// naming up to 3 indexed files with the same file name
/// (`src/cli/commands/tunnel.ts` → `src/core/tunnel.ts`), or empty. Agents
/// misremember the directory far more often than the name.
pub(crate) fn did_you_mean_file(conn: &Connection, f: &str) -> String {
    let mut hits = base_name_hits(conn, f).unwrap_or_default();
    if hits.is_empty() {
        return String::new();
    }
    hits.truncate(3);
    format!(" — did you mean {}?", hits.join(", "))
}

/// The ONE indexed file sharing `f`'s file name, when `f` itself names
/// nothing — `crates/x/src/chrome/host.rs` typed for `crates/x/src/host.rs`.
/// Read-only commands answer from it (with a note) instead of erroring with
/// a did-you-mean the agent then retypes: a turn per slip in session logs.
/// Two or more candidates → `None` (that stays a did-you-mean: never pick).
pub(crate) fn sole_file_named(conn: &Connection, f: &str) -> Option<String> {
    if !f.rsplit('/').next().unwrap_or(f).contains('.') {
        return None;
    }
    let mut hits = base_name_hits(conn, f)?;
    (hits.len() == 1).then(|| hits.remove(0))
}

/// Indexed files sharing `f`'s basename (`suffix_like` anchors at `/`).
/// `None` for a bare name: it already missed `files_named`, the same query.
fn base_name_hits(conn: &Connection, f: &str) -> Option<Vec<String>> {
    let base = f.rsplit('/').next().unwrap_or(f);
    (base != f).then(|| files_named(conn, base))
}

/// `files_named` narrowed to `scope` (`--path`). Nothing left under it → the
/// unscoped list, so an ambiguity error still names every candidate.
pub(crate) fn files_named_in(conn: &Connection, f: &str, scope: &PathFilter) -> Vec<String> {
    let named = files_named(conn, f);
    if !scope.is_scoped() || named.len() < 2 {
        return named;
    }
    let inside: Vec<String> = named.iter().filter(|p| scope.ok(p)).cloned().collect();
    if inside.is_empty() {
        named
    } else {
        inside
    }
}

/// Does any indexed path start with `prefix`? The index probe behind "is
/// this a directory / does this scope name anything" — it also catches an
/// indexed dir since removed from disk.
pub(crate) fn indexed_prefix(conn: &Connection, prefix: &str) -> bool {
    conn.query_row(
        "SELECT 1 FROM files WHERE path LIKE ?1 ESCAPE '\\' LIMIT 1",
        [format!("{}%", like_escape(prefix))],
        |_| Ok(()),
    )
    .is_ok()
}

/// `-C` output (grep and refs): one header per block (`file:line`, plus
/// ` (in sym)` when `sym` is set), then numbered lines with `>` where `is_hit`
/// says so. Overlapping or adjacent windows in one file merge into a single
/// block, so no line is printed twice.
pub(crate) fn render_context_blocks<'a>(
    out: &mut String,
    blocks: impl IntoIterator<Item = (&'a str, usize, &'a str, &'a [(usize, String)])>,
    is_hit: impl Fn(&str, usize, &str) -> bool,
) {
    use std::fmt::Write;
    let mut last: Option<(&str, usize)> = None;
    for (f, l, sym, window) in blocks {
        let first = window.first().map_or(l, |w| w.0);
        let joined = matches!(last, Some((lf, ll)) if lf == f && first <= ll + 1);
        if !joined {
            if last.is_some() {
                out.push_str("--\n");
            }
            let _ = if sym.is_empty() {
                writeln!(out, "{f}:{l}")
            } else {
                writeln!(out, "{f}:{l} (in {sym})")
            };
        }
        let done = if joined { last.map_or(0, |x| x.1) } else { 0 };
        for (n, text) in window.iter().filter(|(n, _)| *n > done) {
            let mark = if is_hit(f, *n, text) { '>' } else { ' ' };
            let _ = writeln!(out, "{n:>5}{mark} {text}");
        }
        let end = window.last().map_or(l, |w| w.0);
        last = Some((f, end.max(done)));
    }
}

/// A filter naming the repo root (`.`, `./`, empty) is no filter at all —
/// `--path .` must widen, not match nothing.
pub(crate) fn unscope_root(filter: Option<&str>) -> Option<&str> {
    filter.filter(|f| !matches!(f.trim_end_matches('/'), "" | "."))
}

/// `--path` as typed (relative to the CWD, like every shell path) → the
/// repo-relative form the index stores. Run once at the CLI boundary; MCP
/// paths are already root-relative (the server runs at the root).
pub fn repo_relative(raw: &str) -> String {
    let Ok(cwd) = std::env::current_dir() else {
        return raw.to_string();
    };
    let root = crate::db::git_root_from(&cwd);
    repo_relative_from(raw, &cwd, &root, |p| p.exists())
}

/// Pure core of [`repo_relative`]. From a subdirectory, the CWD reading wins
/// when it exists; a path that only exists from the root (agents habitually
/// type root-relative paths) keeps that reading; neither existing (a prefix
/// like `src/comm`) → the CWD reading. Paths outside the repo pass through.
pub(crate) fn repo_relative_from(
    raw: &str,
    cwd: &Path,
    root: &Path,
    exists: impl Fn(&Path) -> bool,
) -> String {
    let raw_norm = raw.replace('\\', "/");
    let trailing = raw_norm.ends_with('/') && !raw_norm.trim_end_matches('/').is_empty();
    // `abs` is already lexically normalized (no `.`/`..` left).
    let rel_of = |abs: &Path| -> Option<String> {
        let mut s = abs
            .strip_prefix(root)
            .ok()?
            .to_string_lossy()
            .replace('\\', "/");
        if trailing && !s.is_empty() {
            s.push('/');
        }
        Some(if s.is_empty() { ".".into() } else { s })
    };
    let lexical = |base: &Path| -> std::path::PathBuf {
        let mut out = base.to_path_buf();
        for c in Path::new(&raw_norm).components() {
            match c {
                std::path::Component::CurDir => {}
                std::path::Component::ParentDir => {
                    out.pop();
                }
                c => out.push(c),
            }
        }
        out
    };
    // CWD reading first; then each ancestor up to the root, nearest first,
    // only when that reading exists. An agent in `rust/crates/x/src` writing
    // `crates/x/src/f.rs` means the path from an ancestor, not cwd + path.
    let abs = if Path::new(&raw_norm).is_absolute() {
        lexical(Path::new("/"))
    } else {
        let from_cwd = lexical(cwd);
        if cwd == root || exists(&from_cwd) {
            from_cwd
        } else {
            cwd.ancestors()
                .skip(1)
                .take_while(|a| a.starts_with(root) && *a != root)
                .chain(std::iter::once(root))
                .map(lexical)
                .find(|p| exists(p))
                .unwrap_or(from_cwd)
        }
    };
    rel_of(&abs).unwrap_or_else(|| raw.to_string())
}

/// Repeatable path scopes (`--exclude-path`, `dead --path`); an unscoped one
/// (`.`) is dropped — it would hold every path anyway.
pub(crate) fn path_filters<'a>(root: &Path, paths: &'a [String]) -> Vec<PathFilter<'a>> {
    paths
        .iter()
        .map(|x| PathFilter::new(root, Some(x.as_str())))
        .filter(PathFilter::is_scoped)
        .collect()
}

/// A `--path` filter with the directory question answered ONCE.
///
/// The dir-vs-prefix reading is loop-invariant, but the filter runs per row
/// (up to thousands); resolving it up front keeps the hot path a pure string
/// compare. A struct, not a closure, so it doesn't pin a caller's scope alive.
pub(crate) struct PathFilter<'a> {
    filter: Option<&'a str>,
    dir_filter: bool,
}

impl<'a> PathFilter<'a> {
    /// Resolve `filter` against the filesystem — THE one stat.
    pub(crate) fn new(root: &Path, filter: Option<&'a str>) -> Self {
        let filter = unscope_root(filter);
        let dir_filter = filter.is_some_and(|f| root.join(f.trim_end_matches('/')).is_dir());
        PathFilter { filter, dir_filter }
    }
    /// Does this repo-relative path pass? A `None` filter matches everything.
    pub(crate) fn ok(&self, rel: &str) -> bool {
        self.filter
            .is_none_or(|f| path_matches_dir(rel, f, self.dir_filter))
    }
    /// True when a filter is set at all (scoped-vs-global messaging).
    pub(crate) fn is_scoped(&self) -> bool {
        self.filter.is_some()
    }
    /// The raw filter, for error messages that quote what the user typed.
    pub(crate) fn as_str(&self) -> &'a str {
        self.filter.unwrap_or("")
    }
    /// Search root for rg/grep, so a scoped query WALKS less, not just reports
    /// less. Only a real directory — a partial name is not a path.
    pub(crate) fn search_root(&self) -> Option<&'a str> {
        self.filter
            .filter(|_| self.dir_filter)
            .map(|f| f.trim_end_matches('/'))
    }
}

/// Every indexed file with the language the index recorded for it. Loops over
/// the whole index take the language from here — the walk already decided it
/// (shebang included), so nothing re-detects per file.
pub(crate) fn indexed_files(conn: &Connection) -> Result<Vec<(String, String)>> {
    let mut stmt = conn.prepare("SELECT path, lang FROM files ORDER BY path")?;
    let files = stmt
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?;
    Ok(files)
}

/// Prefix of an answer given after `rewalk_if_vanished` re-indexed.
pub(crate) const STALE_NOTE: &str =
    "note: the index listed files that no longer exist — re-indexed\n";

/// An indexed path missing on disk means the walk predates a move/delete
/// (`git mv`, a branch switch): the index still lists what is gone and misses
/// what replaced it. Re-walks once; `true` = the index changed, answer again.
/// Reindex every indexed file whose mtime/size changed on disk — one stat
/// per file, so cheap enough for a miss path. True if any was refreshed.
pub(crate) fn refresh_stale(root: &Path, conn: &Connection) -> bool {
    let paths: Vec<String> = indexed_files(conn)
        .unwrap_or_default()
        .into_iter()
        .map(|(p, _)| p)
        .collect();
    indexer::refresh_files(root, conn, paths.iter().map(String::as_str)).any_refreshed
}

pub(crate) fn rewalk_if_vanished(root: &Path, conn: &Connection) -> bool {
    let vanished = || -> rusqlite::Result<bool> {
        let mut stmt = conn.prepare("SELECT path FROM files")?;
        let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
        let any = rows.flatten().any(|p| !root.join(p).exists());
        Ok(any)
    };
    vanished().unwrap_or(false) && indexer::index_project(root, conn).is_ok()
}

/// Refresh the complete candidate set before computing relationships or
/// ambiguity. Filtering by a name first would miss deleted/renamed definitions.
/// Writable queries forget confirmed missing files; read-only queries refuse
/// stale evidence and never mutate the index.
pub(crate) fn refresh_candidate_files(root: &Path, conn: &Connection) -> Result<()> {
    let mut stmt = conn.prepare("SELECT path FROM files ORDER BY path")?;
    let files = stmt
        .query_map([], |r| r.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for rel in files {
        let missing = std::fs::metadata(root.join(&rel))
            .is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound);
        if missing && !db::is_read_only() {
            let tx = rusqlite::Transaction::new_unchecked(
                conn,
                rusqlite::TransactionBehavior::Immediate,
            )?;
            tx.execute(
                "DELETE FROM symbols WHERE file_id IN (SELECT id FROM files WHERE path = ?1)",
                [&rel],
            )?;
            tx.execute("DELETE FROM files WHERE path = ?1", [&rel])?;
            tx.commit()?;
            continue;
        }
        indexer::ensure_fresh(root, conn, &rel);
        if indexer::is_stale(root, conn, &rel) {
            bail!(
                "{rel} changed since it was indexed; cannot refresh indexed candidates (run `cona index` from a writable environment)"
            );
        }
    }
    Ok(())
}

/// Walk every indexed file, find semantic references to `name` and hand each
/// site (with its innermost enclosing symbol) to `visit(rel, line, enclosing,
/// kind, file_src)` — the one scanner behind context's callers and `tests`.
/// Each file is refreshed before its lines are mapped (invariant 2).
/// `preloaded` is the defining file, already in memory and refreshed. `visit`
/// returns false to stop the scan.
pub(crate) fn scan_ref_sites(
    root: &Path,
    conn: &Connection,
    name: &str,
    preloaded: Option<(&str, &str)>,
    path_filter: Option<&str>,
    mut visit: impl FnMut(&str, i64, &str, &str, &str) -> bool,
) -> Result<()> {
    scan_ref_sites_identified(
        root,
        conn,
        name,
        preloaded,
        path_filter,
        |identity, line, src| {
            Ok(visit(
                &identity.file,
                line,
                &identity.qualified,
                &identity.kind,
                src,
            ))
        },
    )
}

/// Identity-preserving variant; keeps the same innermost-symbol ordering.
pub(crate) fn scan_ref_sites_identified(
    root: &Path,
    conn: &Connection,
    name: &str,
    preloaded: Option<(&str, &str)>,
    path_filter: Option<&str>,
    mut visit: impl FnMut(DefinitionIdentity, i64, &str) -> Result<bool>,
) -> Result<()> {
    let pf = PathFilter::new(root, path_filter);
    let indexed = indexed_files(conn)?;
    let langs: std::collections::HashMap<&str, &str> = indexed
        .iter()
        .map(|(p, l)| (p.as_str(), l.as_str()))
        .collect();
    let mut files: Vec<String> = indexed.iter().map(|(p, _)| p.clone()).collect();
    // `--path` overrides the preloaded exemption: an explicit scope excludes
    // even the defining file. Then keep files literally containing the name,
    // plus the preloaded one (already in memory, never re-read).
    files.retain(|f| pf.ok(f));
    let pre = preloaded.map(|(p, _)| p);
    let (kept, rest): (Vec<String>, Vec<String>) =
        files.into_iter().partition(|f| Some(f.as_str()) == pre);
    let mut files = query::prefilter_indexed(root, rest, &query::Matcher::literal(name));
    if !kept.is_empty() {
        files.extend(kept);
        files.sort();
    }
    let mut enclosing = conn.prepare(ENCLOSING_SYMBOL_SQL)?;
    'files: for rel in &files {
        let owned;
        let fsrc: &str = match preloaded {
            Some((p, s)) if p == rel => s,
            _ => match std::fs::read_to_string(root.join(rel)) {
                Ok(f) => {
                    owned = f;
                    &owned
                }
                Err(_) => continue,
            },
        };
        let ref_lns = lang::ref_lines(langs.get(rel.as_str()).copied(), fsrc, name);
        if ref_lns.is_empty() {
            continue;
        }
        if preloaded.map(|(p, _)| p != rel).unwrap_or(true) {
            indexer::ensure_fresh(root, conn, rel);
        }
        for ln in ref_lns {
            let identity = enclosing
                .query_row(rusqlite::params![rel, ln as i64], |r| {
                    Ok(DefinitionIdentity {
                        file: rel.clone(),
                        qualified: r.get(0)?,
                        kind: r.get(1)?,
                        start: r.get(2)?,
                        end: r.get(3)?,
                    })
                })
                .optional()?
                .unwrap_or_else(|| DefinitionIdentity {
                    file: rel.clone(),
                    qualified: String::new(),
                    kind: String::new(),
                    start: ln as i64,
                    end: ln as i64,
                });
            if !visit(identity, ln as i64, fsrc)? {
                break 'files;
            }
        }
    }
    Ok(())
}

/// A located symbol: `(path, start_line, end_line, qualified)` — the ONE shape
/// every resolver here returns.
pub(crate) type Located = (String, i64, i64, String);

pub(crate) fn locate_symbol(conn: &Connection, symbol: &str) -> Result<Located> {
    locate_symbol_kind(conn, symbol, None)
}

/// Locate + freshness in one step — the ONLY correct way to get line numbers
/// you are about to read from disk (invariant 2): reindexes a stale defining
/// file and re-locates.
pub(crate) fn locate_fresh(
    root: &Path,
    conn: &Connection,
    symbol: &str,
    kind: Option<&str>,
) -> Result<Located> {
    // retries work on the candidate pool; the miss / ambiguity error (a
    // miss scans every file for locals) is built once, at the end
    let mut pool = locate_candidates(conn, symbol, kind)?;
    // a deleted file can still hold a candidate until the next full index;
    // drop those and retry before calling it ambiguous
    if pool.len() > 1 && prune_vanished(root, conn, symbol, kind) {
        pool = locate_candidates(conn, symbol, kind)?;
    }
    // `new_file.ts:Name` on a file created since the last walk: index it
    // and retry (a file the walk excludes keeps the miss)
    if pool.is_empty() && index_unseen_locator(root, conn, symbol) {
        pool = locate_candidates(conn, symbol, kind)?;
    }
    // a file edited outside cona (no PostToolUse refresh) can define the
    // name since the walk: refresh stale files before the miss error calls
    // it "a local" or "not found"
    if pool.is_empty() && refresh_stale(root, conn) {
        pool = locate_candidates(conn, symbol, kind)?;
    }
    let located = pick_located(conn, symbol, kind, pool)?;
    if indexer::is_stale(root, conn, &located.0) {
        indexer::reindex_file(root, conn, &located.0)?;
        return locate_symbol_kind(conn, symbol, kind);
    }
    Ok(located)
}

/// `locate_fresh` for WRITE paths (edit/insert): always reindex the defining
/// file, no staleness heuristic. A write splices by these lines, so "probably
/// fresh" is not enough — one reindex is cheap next to a mis-spliced edit.
pub(crate) fn locate_for_write(root: &Path, conn: &Connection, symbol: &str) -> Result<Located> {
    let (path0, ..) = locate_symbol(conn, symbol)?;
    mutate::project_path(root, &path0)?;
    indexer::reindex_file(root, conn, &path0)?;
    locate_symbol(conn, symbol)
}

/// Forget indexed files among `symbol`'s candidates that no longer exist on
/// disk. True when anything was dropped (the caller re-resolves).
pub(crate) fn prune_vanished(
    root: &Path,
    conn: &Connection,
    symbol: &str,
    kind: Option<&str>,
) -> bool {
    let Ok(cands) = locate_candidates(conn, symbol, kind) else {
        return false;
    };
    let mut gone: Vec<&str> = cands
        .iter()
        .map(|(p, ..)| p.as_str())
        .filter(|p| !root.join(p).exists())
        .collect();
    gone.dedup();
    for p in &gone {
        let _ = conn.execute(
            "DELETE FROM symbols WHERE file_id IN (SELECT id FROM files WHERE path = ?1)",
            [p],
        );
        let _ = conn.execute("DELETE FROM files WHERE path = ?1", [p]);
    }
    !gone.is_empty()
}

/// Every candidate for `symbol`, in ambiguity-error order. Does NOT pick a
/// winner — `show --all` renders them all, so invariant 4 holds: the ambiguity
/// is answered in full instead of costing a round-trip.
pub(crate) fn locate_all(
    conn: &Connection,
    symbol: &str,
    kind: Option<&str>,
) -> Result<Vec<Located>> {
    match locate_symbol_kind(conn, symbol, kind) {
        Ok(one) => Ok(vec![one]),
        Err(e) => {
            let cands = locate_candidates(conn, symbol, kind)?;
            if cands.len() > 1 {
                Ok(cands)
            } else {
                Err(e) // genuinely not found — keep the original message
            }
        }
    }
}

/// The candidate pool for `symbol` in priority order (exact-qualified first),
/// after `path:Name` and `--kind` narrowing — empty on a miss (the error text
/// is `locate_symbol_kind`'s). Shared by the single-result
/// resolver and `locate_all` so they can't disagree about the candidates.
/// True when `symbol` is a `file:Name` locator whose file exists on disk, is
/// absent from the index, and was indexed just now.
fn index_unseen_locator(root: &Path, conn: &Connection, symbol: &str) -> bool {
    let Some((file, _)) = split_locator(strip_call_suffix(symbol)) else {
        return false;
    };
    index_if_unseen(root, conn, file) == Ok(true)
}

/// Index ONE file the walk has not seen yet. `Ok(true)` = indexed just now;
/// `Ok(false)` = nothing to do (already indexed, or no such file on disk);
/// `Err(why)` = the walk excludes it for good — callers name `why` instead of
/// sending the agent to `cona index`.
pub(crate) fn index_if_unseen(root: &Path, conn: &Connection, file: &str) -> Result<bool, String> {
    let rel = file.trim_start_matches("./");
    if !root.join(rel).is_file() || !files_named(conn, rel).is_empty() {
        return Ok(false);
    }
    indexer::index_unseen(root, conn, rel).map(|_| true)
}

fn locate_candidates(conn: &Connection, symbol: &str, kind: Option<&str>) -> Result<Vec<Located>> {
    let (rows, symbol) = locate_rows(conn, symbol, kind)?;
    let exact: Vec<Located> = rows.iter().filter(|r| r.3 == symbol).cloned().collect();
    let mut pool = if exact.is_empty() { rows } else { exact };
    // Ambiguity stays an error (inv. 4), but real code lists before test
    // helpers: the wanted definition is rarely the 10th `run` in a test file,
    // and the ambiguity error's `file:Name` example then names it.
    pool.sort_by_key(|(p, ..)| crate::entries::is_test_path(p));
    Ok(pool)
}

/// `run()`, `theme(named:)` (Swift selector), `f(a, b)` → the bare name.
/// Agents write symbols the way they are called; no indexed name holds a `(`,
/// and left in, the selector's `:` split it as `path:Name` and looked up `)`.
pub(crate) fn strip_call_suffix(symbol: &str) -> &str {
    match symbol.split_once('(') {
        Some((name, _)) if symbol.ends_with(')') && !name.is_empty() => name,
        _ => symbol,
    }
}

/// THE `file.rs:Name` locator grammar: `Some((path, name))` for a
/// path-qualified symbol, `None` for a plain one. Shared so the resolver and
/// `show`'s path sniffing can't disagree.
pub(crate) fn split_locator(arg: &str) -> Option<(&str, &str)> {
    match arg.rsplit_once(':') {
        Some((f, n))
            if (f.contains('.')
                || f.contains('/')
                || crate::lang::named_build_file(f).is_some())
                && !n.is_empty()
                && !n.contains('/') =>
        {
            Some((f, n))
        }
        _ => None,
    }
}

/// `show --path P Name` → `P:Name`, so a scope reaches the one resolver, not a
/// parallel filter. An existing locator wins (it is the narrower address).
pub fn scoped_locator(path: Option<&str>, symbol: &str) -> String {
    match unscope_root(path).map(|p| p.trim_end_matches('/')) {
        // A bare dir name (`src`) has no `.`/`/`, so `split_locator` would not
        // read `src:Name` as a locator — the trailing `/` makes it one.
        Some(p) if split_locator(symbol).is_none() => {
            if p.contains('.') || p.contains('/') {
                format!("{p}:{symbol}")
            } else {
                format!("{p}/:{symbol}")
            }
        }
        _ => symbol.to_string(),
    }
}

/// Raw candidate rows plus the bare name after stripping a `path:` prefix.
/// A `::` path the index has no row for (`db::file_indexed`,
/// `crate::Foo::bar`) retries the way cona names things: `Foo.bar` first,
/// then the bare name in files the module path names (`db` → `src/db/…`),
/// then the bare name anywhere — ambiguity still errors (inv. 4).
fn locate_rows(
    conn: &Connection,
    symbol: &str,
    kind: Option<&str>,
) -> Result<(Vec<Located>, String)> {
    let found = locate_rows_exact(conn, symbol, kind)?;
    let symbol = strip_call_suffix(symbol);
    if !found.0.is_empty() || !symbol.contains("::") || split_locator(symbol).is_some() {
        return Ok(found);
    }
    let segs: Vec<&str> = symbol
        .split("::")
        .filter(|s| !s.is_empty() && !matches!(*s, "crate" | "self" | "super"))
        .collect();
    let Some((name, mods)) = segs.split_last() else {
        return Ok(found);
    };
    // `A::B::m` → `A.B.m`, then `B.m`: the qualified forms cona indexes
    for start in 0..mods.len() {
        let dotted = segs[start..].join(".");
        let rows = locate_rows_exact(conn, &dotted, kind)?;
        if !rows.0.is_empty() {
            return Ok(rows);
        }
    }
    let (rows, bare) = locate_rows_exact(conn, name, kind)?;
    let in_module = |path: &str| {
        let parts: Vec<&str> = path
            .split('/')
            .map(|p| p.rsplit_once('.').map_or(p, |(stem, _)| stem))
            .collect();
        mods.iter().all(|m| parts.contains(m))
    };
    let scoped: Vec<Located> = rows.iter().filter(|r| in_module(&r.0)).cloned().collect();
    Ok((if scoped.is_empty() { rows } else { scoped }, bare))
}

fn locate_rows_exact(
    conn: &Connection,
    symbol: &str,
    kind: Option<&str>,
) -> Result<(Vec<Located>, String)> {
    let symbol = strip_call_suffix(symbol);
    // `path:Name` narrows to that file (exact path or `/`-guarded suffix) —
    // exactly the shape the ambiguity listing prints.
    let (file_filter, symbol) = match split_locator(symbol) {
        Some((f, n)) => (Some(f.to_string()), n),
        None => (None, symbol),
    };
    let mut stmt = conn.prepare(
        "SELECT f.path, s.start_line, s.end_line, s.qualified,
                s.kind IN ('test', 'impl', 'extension')
         FROM symbols s JOIN files f ON f.id = s.file_id
         WHERE (s.qualified = ?1 OR s.name = ?1) AND (?2 IS NULL OR s.kind = ?2)
         ORDER BY CASE WHEN s.qualified = ?1 THEN 0 ELSE 1 END, length(s.qualified)",
    )?;
    let tagged: Vec<(Located, bool)> = stmt
        .query_map(rusqlite::params![symbol, kind], |r| {
            Ok(((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?), r.get(4)?))
        })?
        .flatten()
        .collect();
    // A test block (`describe("foo", …)`, kind `test`) is a label, not a
    // definition: it must not make `foo` ambiguous next to `function foo`.
    // Same for a block that only extends a type (Rust `impl Length`, Swift
    // `extension Foo`): `Length` means the enum, not its 3 impl blocks.
    // They stay reachable on their own, via `--kind`, and in `outline`.
    let has_def = tagged.iter().any(|(_, is_block)| !is_block);
    let mut rows: Vec<Located> = tagged
        .into_iter()
        .filter(|(_, is_block)| !(has_def && *is_block))
        .map(|(row, _)| row)
        .collect();
    if let Some(f) = &file_filter {
        // An exact path wins outright — else `src/main.rs` also suffix-matches
        // `src/resolve-helper/src/main.rs`, defeating the escape hatch (inv. 4).
        if rows.iter().any(|(p, ..)| p == f) {
            rows.retain(|(p, ..)| p == f);
        } else {
            // suffix (`views/Plan.tsx:Name`) or directory scope (`web/src:Name`)
            let suffix = format!("/{f}");
            rows.retain(|(p, ..)| p.ends_with(&suffix) || path_matches_dir(p, f, true));
        }
    }
    Ok((rows, symbol.to_string()))
}

/// Up to `n` fuzzy-closest symbols as `  qualified  path:line` rows — the
/// same ranking `find` falls back to, so a miss names its likely target.
/// One fuzzy `find` hit — shared by `find`'s fallback and the miss error.
#[derive(Clone)]
pub(crate) struct FuzzyHit {
    pub path: String,
    pub kind: String,
    pub qualified: String,
    pub start: i64,
    pub end: i64,
    pub sig: String,
}

/// The `n` symbols closest to `name` (fuzzy::rank), optionally of one kind.
pub(crate) fn fuzzy_symbols(
    conn: &Connection,
    name: &str,
    kind: Option<&str>,
    n: usize,
) -> Result<Vec<FuzzyHit>> {
    let mut stmt = conn.prepare(
        "SELECT f.path, s.kind, s.qualified, s.start_line, s.end_line, s.signature, s.name
         FROM symbols s JOIN files f ON f.id = s.file_id
         WHERE (?1 IS NULL OR s.kind = ?1)",
    )?;
    let cands: Vec<(FuzzyHit, String)> = stmt
        .query_map(rusqlite::params![kind], |r| {
            let hit = FuzzyHit {
                path: r.get(0)?,
                kind: r.get(1)?,
                qualified: r.get(2)?,
                start: r.get(3)?,
                end: r.get(4)?,
                sig: r.get(5)?,
            };
            Ok((hit, r.get(6)?))
        })?
        .flatten()
        .collect();
    Ok(crate::fuzzy::rank(
        name,
        cands
            .iter()
            .enumerate()
            .map(|(i, (h, bare))| (i, bare.as_str(), h.qualified.as_str())),
        n,
    )
    .into_iter()
    .map(|(_, i)| cands[i].0.clone())
    .collect())
}

/// The error for a lookup with no candidates. Built only here, on the
/// user-facing path: `locate_candidates` callers that just probe (SessionStart
/// hints, `note` dangling checks) must not pay a full fuzzy scan per miss.
/// The symbols nearest a lookup that found nothing, as display rows
/// (`qualified  path:start`, plus `  (reason)` for a lexical row), best first:
/// typo-tolerant matches for `name`, then symbols whose names, docs or bodies
/// share `words` (lexical; needs the root to read sources, skipped under a
/// kind filter). One helper so show/refs/grep misses answer alike; `learn`
/// keeps a bare `fuzzy::rank` because it needs the name itself, not a row.
/// One "did you mean" row: a fuzzy name hit (full symbol row) or a lexical
/// word-overlap hit (`path:start` + the field it matched in).
pub(crate) enum Closest {
    Fuzzy(FuzzyHit),
    Lexical {
        qualified: String,
        at: String,
        why: String,
    },
}

impl Closest {
    fn at(&self) -> String {
        match self {
            Closest::Fuzzy(h) => format!("{}:{}", h.path, h.start),
            Closest::Lexical { at, .. } => at.clone(),
        }
    }
}

/// THE miss ranking (show/refs/grep/find): fuzzy hits that contain `name`,
/// then lexical hits for `words`, then the remaining fuzzy hits — at most `n`,
/// deduped by location.
pub(crate) fn closest_rows(
    conn: &Connection,
    name: Option<&str>,
    words: Option<(&Path, &str)>,
    kind: Option<&str>,
    n: usize,
) -> Vec<Closest> {
    let mut rows: Vec<Closest> = Vec::new();
    let push = |rows: &mut Vec<Closest>, row: Closest| {
        let at = row.at();
        if rows.len() < n && !rows.iter().any(|r| r.at() == at) {
            rows.push(row);
        }
    };
    let name = name.filter(|s| !s.trim().is_empty());
    let fuzzy = name
        .and_then(|name| fuzzy_symbols(conn, name, kind, n).ok())
        .unwrap_or_default();
    // A fuzzy hit that CONTAINS the name (`renderCel` → `renderCelFast`) beats
    // word overlap; a bare subsequence (`loadPaletteFile` threading through
    // `LoadPaletteCommand::onGetFriendlyName`) is noise on a large index and
    // only fills the slots word overlap left empty.
    let lower = name.map(str::to_lowercase).unwrap_or_default();
    let (strong, weak): (Vec<_>, Vec<_>) = fuzzy
        .into_iter()
        .partition(|h| h.qualified.to_lowercase().contains(&lower));
    for h in strong {
        push(&mut rows, Closest::Fuzzy(h));
    }
    if let Some((root, words)) =
        words.filter(|(_, w)| kind.is_none() && rows.len() < n && !w.trim().is_empty())
    {
        for (qualified, at, why) in query::lexical_closest(conn, root, words, n) {
            push(&mut rows, Closest::Lexical { qualified, at, why });
        }
    }
    for h in weak {
        push(&mut rows, Closest::Fuzzy(h));
    }
    rows
}

/// `closest_rows` as compact `qualified  path:start[  (why)]` lines.
pub(crate) fn closest_symbols(
    conn: &Connection,
    name: Option<&str>,
    words: Option<(&Path, &str)>,
    kind: Option<&str>,
    n: usize,
) -> Vec<String> {
    closest_rows(conn, name, words, kind, n)
        .into_iter()
        .map(|row| match row {
            Closest::Fuzzy(h) => format!("{}  {}:{}", h.qualified, h.path, h.start),
            Closest::Lexical { qualified, at, why } => format!("{qualified}  {at}  ({why})"),
        })
        .collect()
}

/// A local the index holds no symbol for (`const onJumpTo = useCallback(…)`
/// inside a component, `let x` in a fn): the lines that declare `name`, as
/// `path:line: code`, at most 3. Only for a bare identifier.
fn local_declarations(root: &Path, conn: &Connection, name: &str) -> Vec<String> {
    if name.is_empty()
        || !name
            .chars()
            .all(|c| c.is_alphanumeric() || c == '_' || c == '$')
    {
        return Vec::new();
    }
    let Ok(re) = regex::Regex::new(&format!(
        r"\b(?:const|let|var|val|fn|def|func|local|my)\s+(?:mut\s+)?{}\b",
        regex::escape(name)
    )) else {
        return Vec::new();
    };
    let files: Vec<String> = indexed_files(conn)
        .unwrap_or_default()
        .into_iter()
        .map(|(p, _)| p)
        .collect();
    // only 3 are shown: once they are found, the remaining files go unread
    let found = std::sync::atomic::AtomicUsize::new(0);
    let per_file = par_map(&files, 64, |rel| {
        if found.load(std::sync::atomic::Ordering::Relaxed) >= 3 {
            return Vec::new();
        }
        let Ok(src) = std::fs::read_to_string(root.join(rel)) else {
            return Vec::new();
        };
        if !re.is_match(&src) {
            return Vec::new();
        }
        found.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        src.lines()
            .enumerate()
            .filter(|(_, l)| re.is_match(l))
            .map(|(i, l)| {
                let l: String = l.trim().chars().take(100).collect();
                format!("  {rel}:{}: {l}", i + 1)
            })
            .collect::<Vec<_>>()
    });
    per_file.into_iter().flatten().take(3).collect::<Vec<_>>()
}

fn miss_error(conn: &Connection, symbol: &str, kind: Option<&str>) -> anyhow::Error {
    let hint = kind
        .map(|k| format!(" with kind '{k}'"))
        .unwrap_or_default();
    // same normalization as locate_rows, or `a.swift:f(x:)` splits at `x:`
    let symbol = strip_call_suffix(symbol);
    let (file_filter, symbol) = match split_locator(symbol) {
        Some((f, n)) => (Some(f), n),
        None => (None, symbol),
    };
    if let Some(f) = file_filter {
        // `file:Name` for a name the file only imports or uses: say where
        // it IS defined rather than send the agent to `find` for it.
        let at: Vec<String> = locate_rows(conn, symbol, kind)
            .map(|(rows, _)| rows)
            .unwrap_or_default()
            .iter()
            .take(8)
            .map(|(p, s, _, q)| format!("  {q}  {p}:{s}"))
            .collect();
        if !at.is_empty() {
            return anyhow::anyhow!(
                "'{symbol}'{hint} is not defined in '{f}' — defined at:\n{}",
                at.join("\n")
            );
        }
    }
    let root = crate::db::project_root().ok();
    let closest = |name: &str| -> Vec<String> {
        closest_symbols(
            conn,
            Some(name),
            root.as_deref().map(|r| (r, name)),
            kind,
            3,
        )
        .into_iter()
        .map(|row| format!("  {row}"))
        .collect()
    };
    // From inside a nested repo the enclosing repo's symbols are another
    // project: say where the name IS indexed instead of a bare miss.
    if let Some((dir, at)) = root
        .as_deref()
        .and_then(|r| crate::db::enclosing_index_with(r, symbol))
    {
        return anyhow::anyhow!(
            "symbol '{symbol}'{hint} not found in this nested repo — the enclosing \
             repo has it at {at}: run cona from {}",
            dir.display()
        );
    }
    if kind.is_none() {
        let locals = root
            .as_deref()
            .map(|r| local_declarations(r, conn, symbol))
            .unwrap_or_default();
        if let Some(first) = locals.first() {
            let file = first.trim_start().split(':').next().unwrap_or_default();
            return anyhow::anyhow!(
                "'{symbol}' is a local, not an indexed symbol — declared at:\n{}\n  \
                 read it in place: `cona grep {symbol} --path {file} -C 5`",
                locals.join("\n")
            );
        }
    }
    let mut near = closest(symbol);
    if near.is_empty() {
        // `Parent.Name` whose parent the index lost or never had (Swift
        // members after an `#if`, free fns guessed as methods): list the
        // bare name's definitions instead of a dead end.
        if let Some(tail) =
            Some(crate::receiver::last_segment(symbol)).filter(|t| *t != symbol && !t.is_empty())
        {
            near = closest(tail);
        }
    }
    if near.is_empty() {
        return anyhow::anyhow!("symbol '{symbol}'{hint} not found — try `cona find {symbol}`");
    }
    // Inline the fuzzy top hits: agents rarely run the suggested `find`
    // after a miss, but they do retry with a name they can see.
    anyhow::anyhow!(
        "symbol '{symbol}'{hint} not found — closest:\n{}",
        near.join("\n")
    )
}

/// Like `locate_symbol`, optionally narrowed to a kind (`--kind struct` splits
/// the classic struct/impl pair). Still errors on ambiguity WITHIN the narrowed
/// pool — invariant 4 stands.
fn locate_symbol_kind(conn: &Connection, symbol: &str, kind: Option<&str>) -> Result<Located> {
    pick_located(conn, symbol, kind, locate_candidates(conn, symbol, kind)?)
}

/// The one candidate, or the guided miss / ambiguity error.
fn pick_located(
    conn: &Connection,
    symbol: &str,
    kind: Option<&str>,
    pool: Vec<Located>,
) -> Result<Located> {
    if pool.is_empty() {
        return Err(miss_error(conn, symbol, kind));
    }
    let symbol = symbol.rsplit_once(':').map_or(symbol, |(_, n)| n);
    if let [one] = pool.as_slice() {
        return Ok(one.clone());
    }
    let opts: Vec<String> = pool
        .iter()
        .take(8)
        .map(|(p, s, _, q)| format!("  {q}  {p}:{s}"))
        .collect();
    // Suggest only hatches that can separate THIS pool: a same-file enum + impl
    // pair shares path and qualified name, so `file:Name`/`Parent.Name` would
    // be dead ends before `--kind`.
    let mut hatches = Vec::new();
    if pool.windows(2).any(|w| w[0].3 != w[1].3) {
        hatches.push("Parent.Name".to_string());
    }
    if pool.windows(2).any(|w| w[0].0 != w[1].0) {
        let example = pool
            .first()
            .map(|(p, _, _, q)| format!("{p}:{}", db::name_tail(q)))
            .unwrap_or_default();
        hatches.push(format!("file (`{example}`)"));
    }
    hatches.push("--kind".to_string());
    bail!(
        "ambiguous '{symbol}' ({} matches) — qualify with {}, or show them all with --all:\n{}",
        pool.len(),
        hatches.join(", "),
        opts.join("\n")
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scoped_locator_prefixes_unless_already_located() {
        assert_eq!(scoped_locator(Some("web/src/"), "day"), "web/src:day");
        assert_eq!(scoped_locator(Some("a.ts"), "x.ts:day"), "x.ts:day");
        assert_eq!(scoped_locator(None, "day"), "day");
        // a bare directory name still scopes (`src:day` is no locator)
        assert_eq!(scoped_locator(Some("src"), "day"), "src/:day");
        assert_eq!(split_locator("src/:day"), Some(("src/", "day")));
        // a directory locator is a locator too
        assert_eq!(split_locator("web/src:day"), Some(("web/src", "day")));
        assert_eq!(split_locator("Parent.Name"), None);
        // extension-less build files are files too (`Makefile:release`)
        assert_eq!(
            split_locator("Makefile:release"),
            Some(("Makefile", "release"))
        );
        assert_eq!(split_locator("Parent:Name"), None);
        assert_eq!(
            strip_call_suffix("AppSettings.theme(named:)"),
            "AppSettings.theme"
        );
        assert_eq!(strip_call_suffix("run()"), "run");
        assert_eq!(strip_call_suffix("a.swift:f(x:y:)"), "a.swift:f");
        assert_eq!(strip_call_suffix("Name"), "Name");
        assert_eq!(strip_call_suffix("(x)"), "(x)");
    }

    #[test]
    fn path_filter_matches_file_dir_and_prefix() {
        // exact file
        assert!(path_matches_dir("src/db.rs", "src/db.rs", false));
        // real directory, with and without a trailing slash
        assert!(path_matches_dir(
            "src/commands/query.rs",
            "src/commands",
            true
        ));
        assert!(path_matches_dir(
            "src/commands/query.rs",
            "src/commands/",
            true
        ));
        // the directory itself
        assert!(path_matches_dir("src/commands", "src/commands", true));
        // a half-typed path is not a directory → prefix reading applies
        assert!(path_matches_dir("src/commands/query.rs", "src/comm", false));
        assert!(path_matches_dir("src/db.rs", "src/d", false));
    }

    #[test]
    fn path_filter_respects_directory_boundary() {
        // THE bug this policy prevents: a real-directory filter must not leak
        // into a same-prefixed sibling. Only this no-slash form pins the
        // `dir_filter` rule (the trailing-slash form is rejected lexically).
        assert!(!path_matches_dir(
            "src/commands_old.rs",
            "src/commands",
            true
        ));
        assert!(!path_matches_dir(
            "src/commands_old.rs",
            "src/commands/",
            false
        ));
        assert!(!path_matches_dir(
            "src/other/query.rs",
            "src/commands",
            true
        ));
        // …while as a partial name it matches — hence `dir_filter`.
        assert!(path_matches_dir(
            "src/commands_old.rs",
            "src/commands",
            false
        ));
    }

    #[test]
    fn root_filter_is_no_filter() {
        let root = Path::new("/nonexistent-root");
        for f in [".", "./", ""] {
            assert!(PathFilter::new(root, Some(f)).ok("src/db.rs"));
            assert!(!PathFilter::new(root, Some(f)).is_scoped());
        }
        assert_eq!(scoped_locator(Some("."), "run"), "run");
        assert!(PathFilter::new(root, None).ok("anything/at/all.rs"));
        assert!(!PathFilter::new(root, Some("tests")).ok("src/db.rs"));
    }

    #[test]
    #[cfg(unix)] // `/r` is not absolute on Windows
    fn repo_relative_reads_the_cwd_first() {
        let root = Path::new("/r");
        let sub = Path::new("/r/src");
        let on_disk = |p: &Path| {
            [
                "/r/src/commands/mod.rs",
                "/r/src/commands",
                "/r/src",
                "/r/docs",
            ]
            .iter()
            .any(|e| Path::new(e) == p)
        };
        // from a subdir: cwd reading
        assert_eq!(
            repo_relative_from("commands/mod.rs", sub, root, on_disk),
            "src/commands/mod.rs"
        );
        // `.` from a subdir = that subdir; from the root = the root
        assert_eq!(repo_relative_from(".", sub, root, on_disk), "src");
        assert_eq!(repo_relative_from(".", root, root, on_disk), ".");
        assert_eq!(repo_relative_from("./", root, root, on_disk), ".");
        // root-relative habit from a subdir still works
        assert_eq!(repo_relative_from("docs", sub, root, on_disk), "docs");
        assert_eq!(
            repo_relative_from("src/commands", sub, root, on_disk),
            "src/commands"
        );
        // path written from an intermediate ancestor, not cwd or root
        let deep = Path::new("/r/rust/crates/x/src");
        let in_crates = |p: &Path| p == Path::new("/r/rust/crates/x/src/f.rs") || on_disk(p);
        assert_eq!(
            repo_relative_from("crates/x/src/f.rs", deep, root, in_crates),
            "rust/crates/x/src/f.rs"
        );
        assert_eq!(repo_relative_from("docs", deep, root, in_crates), "docs");
        // prefix that exists nowhere → cwd reading
        assert_eq!(repo_relative_from("comm", sub, root, on_disk), "src/comm");
        // trailing slash kept (directory-only reading), `..` resolved
        assert_eq!(
            repo_relative_from("commands/", sub, root, on_disk),
            "src/commands/"
        );
        assert_eq!(repo_relative_from("../docs", sub, root, on_disk), "docs");
        // absolute inside / outside the repo
        assert_eq!(
            repo_relative_from("/r/src/commands", root, root, on_disk),
            "src/commands"
        );
        assert_eq!(
            repo_relative_from("/elsewhere/x", root, root, on_disk),
            "/elsewhere/x"
        );
        // from the root nothing changes
        assert_eq!(
            repo_relative_from("src/comm", root, root, on_disk),
            "src/comm"
        );
    }

    #[test]
    fn ambiguous_candidates_list_real_code_before_tests() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE files(id INTEGER PRIMARY KEY, path TEXT);
             CREATE TABLE symbols(file_id INTEGER, kind TEXT, name TEXT,
                 qualified TEXT, start_line INTEGER, end_line INTEGER);
             INSERT INTO files VALUES (1, 'a_test.ts'), (2, 'm.ts');
             INSERT INTO symbols VALUES (1, 'fn', 'step', 'step', 1, 1),
                                        (2, 'fn', 'step', 'step', 1, 1);",
        )
        .unwrap();
        let paths: Vec<String> = locate_all(&conn, "step", None)
            .unwrap()
            .into_iter()
            .map(|(p, ..)| p)
            .collect();
        assert_eq!(paths, ["m.ts", "a_test.ts"]);
        let err = locate_symbol(&conn, "step").unwrap_err().to_string();
        assert!(err.contains("file (`m.ts:step`)"), "{err}");
    }
}
