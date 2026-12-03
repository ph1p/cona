//! `--rev`: `outline` and `grep` against a git revision instead of the
//! working tree. The index describes the working tree only, so these read the
//! blobs straight from git (`ls-tree` + one `cat-file --batch`) and parse them
//! on the spot — nothing is written to the index, and no line number of the
//! index is used (invariant 2 does not apply: the rows never existed there).

use super::grep::{
    count_lines, hit_items, regex_intent, regex_note, render_counts, render_hits, retry_regex,
    scan_hits, Matcher,
};
use super::outline::{render_rows, OutlineRow};
use crate::commands::{jout, GrepOpts, PathFilter};
use crate::gitmap::run_git;
use crate::indexer::{path_skip_reason, MAX_FILE_BYTES};
use crate::lang::{detect_lang, extract_symbols, Sym};
use crate::{db, entries};
use anyhow::{bail, Result};
use std::io::{Read, Write};
use std::path::Path;
use std::process::{Command, Stdio};

/// `rev` as a short commit id, or an error naming the bad revision.
fn resolve(root: &Path, rev: &str) -> Result<String> {
    let commit = format!("{rev}^{{commit}}");
    match run_git(
        root,
        &["rev-parse", "--verify", "--quiet", "--short", &commit],
    ) {
        Ok(id) if !id.trim().is_empty() => Ok(id.trim().to_string()),
        _ => bail!(
            "unknown revision '{rev}' — any `git rev-parse` form works (HEAD~1, a branch, a sha)"
        ),
    }
}

/// Tracked files at `rev`, relative to `root` (which may be a subdir of the
/// repo), limited to what the walk would index (language + path rules).
fn tracked(root: &Path, rev: &str) -> Result<Vec<String>> {
    let out = run_git(root, &["ls-tree", "-r", "-z", "--name-only", rev])?;
    Ok(out
        .split('\0')
        .filter(|p| !p.is_empty() && detect_lang(p).is_some() && path_skip_reason(p).is_none())
        .map(str::to_string)
        .collect())
}

/// The text of each path at `rev`, in one `git cat-file --batch` round trip.
/// Missing, binary and oversized blobs are left out.
fn blobs(root: &Path, rev: &str, paths: &[String]) -> Result<Vec<(String, String)>> {
    let mut child = Command::new("git")
        .args(["cat-file", "--batch"])
        .current_dir(root)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    // `./` keeps the path relative to `root` when it is a subdir of the repo.
    let request: String = paths.iter().map(|p| format!("{rev}:./{p}\n")).collect();
    let mut stdin = child.stdin.take().expect("piped stdin");
    // written from a thread: git answers while it reads, and a full stdout
    // pipe would block both sides
    let writer = std::thread::spawn(move || stdin.write_all(request.as_bytes()));
    let mut raw = Vec::new();
    child
        .stdout
        .take()
        .expect("piped stdout")
        .read_to_end(&mut raw)?;
    let _ = writer.join();
    child.wait()?;
    Ok(parse_batch(&raw, paths))
}

/// `git cat-file --batch` output: per request `<sha> <type> <size>\n<body>\n`,
/// or `<name> missing\n` with no body.
fn parse_batch(raw: &[u8], paths: &[String]) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut i = 0;
    for path in paths {
        let Some(nl) = raw[i..].iter().position(|&b| b == b'\n') else {
            break;
        };
        let header = String::from_utf8_lossy(&raw[i..i + nl]).into_owned();
        i += nl + 1;
        let mut parts = header.split(' ');
        let (Some(_), Some(kind), Some(size)) = (parts.next(), parts.next(), parts.next()) else {
            continue; // "missing": no body follows
        };
        let Ok(size) = size.parse::<usize>() else {
            continue;
        };
        let body = &raw[i..(i + size).min(raw.len())];
        i += size + 1;
        if kind == "blob" && size as u64 <= MAX_FILE_BYTES {
            if let Ok(text) = std::str::from_utf8(body) {
                out.push((path.clone(), text.to_string()));
            }
        }
    }
    out
}

fn symbols(path: &str, src: &str) -> Vec<Sym> {
    detect_lang(path)
        .and_then(|lang| extract_symbols(lang, src).ok())
        .unwrap_or_default()
}

/// The innermost symbol whose span holds `line` — grep's `(in sym)` label.
fn enclosing(syms: &[Sym], line: usize) -> String {
    syms.iter()
        .filter(|s| s.start_line <= line && line <= s.end_line)
        .min_by_key(|s| s.end_line - s.start_line)
        .map(|s| s.qualified.clone())
        .unwrap_or_default()
}

/// `outline <file> --rev <rev>`: the file's symbols as they were at `rev`.
/// `file` is a path or a `/`-guarded path suffix, like the indexed outline.
pub fn cmd_outline_rev(
    root: &Path,
    file: &str,
    rev: &str,
    show_sig: bool,
    json: bool,
) -> Result<(String, i64)> {
    let id = resolve(root, rev)?;
    let files = tracked(root, rev)?;
    let suffix = format!("/{file}");
    let hits: Vec<&String> = match files.iter().find(|f| *f == file) {
        Some(exact) => vec![exact],
        None => files.iter().filter(|f| f.ends_with(&suffix)).collect(),
    };
    let path = match hits.as_slice() {
        [one] => (*one).clone(),
        [] => bail!("no file '{file}' at {rev} ({id})"),
        many => bail!(
            "'{file}' is ambiguous at {rev} — name one:\n{}",
            many.iter()
                .map(|f| format!("  {f}"))
                .collect::<Vec<_>>()
                .join("\n")
        ),
    };
    let Some((_, src)) = blobs(root, rev, std::slice::from_ref(&path))?.pop() else {
        bail!(
            "'{path}' at {rev} is binary or larger than {} KB",
            MAX_FILE_BYTES / 1024
        );
    };
    let mut syms = symbols(&path, &src);
    syms.sort_by_key(|s| s.start_line);
    let size = src.len() as i64;
    let rows: Vec<OutlineRow> = syms
        .into_iter()
        .map(|s| {
            (
                path.clone(),
                s.kind.to_string(),
                s.qualified,
                s.start_line as i64,
                s.end_line as i64,
                s.signature,
                size,
            )
        })
        .collect();
    let baseline = db::est_tokens(src.len());
    if json {
        let items: Vec<_> = rows
            .iter()
            .map(|(p, k, q, s, e, sig, _)| {
                serde_json::json!({"file": p, "rev": id, "kind": k, "symbol": q, "start": s, "end": e, "sig": sig})
            })
            .collect();
        return jout(&items, baseline);
    }
    if rows.is_empty() {
        bail!("'{path}' at {rev} has no extractable symbols — `cona grep <pattern> --path {path} --rev {rev}` searches it");
    }
    let out = render_rows(rows, &[], show_sig);
    // the header names the revision: line numbers here are NOT the working tree's
    Ok((
        out.replacen('\n', &format!("  @ {rev} ({id})\n"), 1),
        baseline,
    ))
}

/// `grep <pattern> --rev <rev>`: the same search over the tree at `rev`.
/// Honors the scope filters (`--path`, `--exclude-path`, `--no-tests`) and the
/// output shapes (`-l`, `-c`, `-o`, `-A/-B/-C`, `--json`); hits are labeled
/// with the enclosing symbol parsed from the blob.
pub fn cmd_grep_rev(
    root: &Path,
    pattern: &str,
    opts: GrepOpts<'_>,
    rev: &str,
    json: bool,
) -> Result<(String, i64)> {
    if opts.include_deps {
        bail!("--rev searches tracked files at that revision; --include-deps does not apply");
    }
    let id = resolve(root, rev)?;
    let pf = PathFilter::new(root, opts.path);
    let skip = crate::commands::path_filters(root, opts.exclude);
    let files: Vec<String> = tracked(root, rev)?
        .into_iter()
        .filter(|f| pf.ok(f))
        .filter(|f| !opts.no_tests || !entries::is_test_path(f))
        .filter(|f| !skip.iter().any(|x| x.ok(f)))
        .collect();
    let blobs = blobs(root, rev, &files)?;
    let mut matcher = Matcher::build(pattern, opts.ignore_case, opts.regex, opts.word)?;
    let mut note = String::new();
    let any = |m: &Matcher| {
        blobs
            .iter()
            .any(|(_, src)| src.lines().any(|l| m.is_match(l)))
    };
    // same zero-hit retry as the indexed grep: `\bfoo\b` typed for a regex
    if !opts.regex && regex_intent(pattern) && !any(&matcher) {
        if let Some(re) = retry_regex(pattern, opts.ignore_case, opts.word) {
            if any(&re) {
                note = regex_note(&re, pattern);
                matcher = re;
            }
        }
    }
    let mut out = if json {
        String::new()
    } else {
        format!("@ {rev} ({id})\n{note}")
    };
    let miss = || {
        let scope = opts
            .path
            .map(|p| format!(" under '{p}'"))
            .unwrap_or_default();
        format!("no matches for '{pattern}'{scope} at {rev} ({id})\n")
    };
    let tag = |mut items: Vec<serde_json::Value>| {
        for item in &mut items {
            item["rev"] = id.clone().into();
        }
        items
    };

    if opts.files_only || opts.count {
        let found = count_lines(&matcher, blobs);
        if json {
            let items = found
                .iter()
                .map(|(f, n)| serde_json::json!({"file": f, "count": n}))
                .collect();
            return jout(&tag(items), 0);
        }
        out.push_str(&render_counts(&found, opts.count));
        if found.is_empty() {
            out.push_str(&miss());
        }
        return Ok((out, 0));
    }

    // parsed once per file, and only once a hit in it is shown
    let mut parsed: Option<(String, Vec<Sym>)> = None;
    let scan = scan_hits(&matcher, blobs, opts, |rel, src, ln| {
        if parsed.as_ref().is_none_or(|(p, _)| p != rel) {
            parsed = Some((rel.to_string(), symbols(rel, src)));
        }
        enclosing(&parsed.as_ref().expect("just set").1, ln)
    });
    if json {
        return jout(&tag(hit_items(&scan.hits)), scan.baseline);
    }
    render_hits(&mut out, &scan, &matcher);
    if scan.hits.is_empty() {
        out.push_str(&miss());
    }
    Ok((out, scan.baseline))
}

#[cfg(test)]
mod tests {
    use super::parse_batch;

    #[test]
    fn batch_output_splits_per_request_and_skips_missing() {
        let raw = b"aaa blob 3\nfoo\nHEAD:./gone missing\nbbb blob 0\n\n";
        let paths = [
            "a.rs".to_string(),
            "gone.rs".to_string(),
            "e.rs".to_string(),
        ];
        let got = parse_batch(raw, &paths);
        assert_eq!(
            got,
            vec![
                ("a.rs".to_string(), "foo".to_string()),
                ("e.rs".to_string(), String::new())
            ]
        );
    }
}
