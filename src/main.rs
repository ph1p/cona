use cona::commands::*;
use cona::{dashboard, db, hook, indexer, install};

use anyhow::Result;
use clap::Parser;
use cona::ui;
use std::path::Path;
use std::time::Instant;

mod cli;
use cli::*;

fn main() {
    if let Err(e) = run() {
        eprintln!("error: {e}");
        std::process::exit(1);
    }
}

/// `cona grep -webkit` reaches clap as the flag cluster `-w -e -b …`, and
/// clap's own tip names only `-w`. Name the whole token and the fix instead.
fn dash_pattern_hint(err: &clap::Error) -> Option<String> {
    let args: Vec<String> = std::env::args().collect();
    let at = args.iter().position(|a| a == "grep")?;
    // `grep -e a -e b`: here -e is the --regex switch, not a pattern option
    if err.kind() == clap::error::ErrorKind::ArgumentConflict
        && args[at + 1..].iter().filter(|a| *a == "-e").count() > 1
    {
        return Some(
            "error: -e is the --regex switch here and takes no pattern — \
             for several patterns: cona grep 'a\\|b'"
                .into(),
        );
    }
    // `grep -e '--regex'`: a pattern that IS a flag name reads as that flag twice
    if err.kind() == clap::error::ErrorKind::ArgumentConflict {
        let token = args[at + 1..]
            .iter()
            .take_while(|a| *a != "--")
            .filter(|a| a.starts_with("--") && a.len() > 2)
            .last()?;
        return Some(format!(
            "error: '{token}' was read as a flag, twice — a pattern starting with '-' goes after `--`: \
             cona grep [flags] -- '{token}'"
        ));
    }
    if err.kind() != clap::error::ErrorKind::UnknownArgument {
        return None;
    }
    // grep's short flags, read off the clap surface so a new one cannot be
    // forgotten here; digits are the count glued to -C/-A/-B
    let grep = <cli::GrepArgs as clap::Args>::augment_args(clap::Command::new("grep"));
    let shorts: Vec<char> = grep.get_arguments().filter_map(|a| a.get_short()).collect();
    let known = |c: char| shorts.contains(&c) || c.is_ascii_digit();
    let token = args[at + 1..]
        .iter()
        .take_while(|a| *a != "--")
        .find(|a| a.len() > 2 && a.starts_with('-') && !a.starts_with("--"))
        .filter(|a| !a[1..].chars().all(known))?;
    Some(format!(
        "error: '{token}' was read as flags — a pattern starting with '-' goes after `--`: \
         cona grep [flags] -- {token}"
    ))
}

/// `replace`'s OLD/NEW pairs accept a leading `-` (`- item` Markdown bullets),
/// so clap takes every token after the first pair as a pair — `--force`, or
/// `--read-only`, would be written into the file as text. replace's flags move
/// to just after `replace`, where clap reads them as flags: the same reading
/// clap gave them before pairs took hyphens. After a `--` nothing moves.
/// `cona grep -- '-> bool' --path src -c`: `--` guards a dash pattern, but
/// clap reads every later token as a positional too, so `--path` became a
/// second pattern. Grep's own flags (and the globals) after the pattern move
/// back in front of `--`, a value-taking one with its value.
fn hoist_grep_flags(mut args: Vec<String>) -> Vec<String> {
    let Some(at) = args.iter().position(|a| a == "grep") else {
        return args;
    };
    if !args[1..at].iter().all(|a| a.starts_with('-') || a == "nav") {
        return args;
    }
    let Some(dd) = args[at..].iter().position(|a| a == "--").map(|i| at + i) else {
        return args;
    };
    use clap::Args;
    let known = clap_flags(cli::GrepArgs::augment_args(clap::Command::new("grep")));
    let (mut moved, mut kept) = (Vec::new(), Vec::new());
    let mut rest = args.split_off(dd + 1).into_iter();
    kept.extend(rest.next()); // the pattern itself stays behind `--`
    while let Some(a) = rest.next() {
        let name = a.split_once('=').map_or(a.as_str(), |(n, _)| n);
        match known.iter().find(|(f, _)| f == name) {
            Some((_, takes)) => {
                let inline = a.contains('=');
                moved.push(a);
                if *takes && !inline {
                    moved.extend(rest.next());
                }
            }
            None => kept.push(a),
        }
    }
    let tail = args.pop(); // the `--`
    args.extend(moved);
    args.extend(tail);
    args.extend(kept);
    args
}

/// `sub`'s flags plus the globals, read off the clap surface so a new flag
/// cannot drift out of a hand-kept list: (`--long` / `-s` spelling, whether it
/// takes a value). Hidden short aliases count — `grep -E` is one.
fn clap_flags(sub: clap::Command) -> Vec<(String, bool)> {
    use clap::CommandFactory;
    let cli = cli::Cli::command();
    sub.get_arguments()
        .chain(cli.get_arguments().filter(|a| a.is_global_set()))
        .flat_map(|a| {
            let v = a.get_action().takes_values();
            let long = a.get_long().map(|l| format!("--{l}"));
            let shorts = a
                .get_short()
                .into_iter()
                .chain(a.get_all_short_aliases().unwrap_or_default());
            long.into_iter()
                .chain(shorts.map(|c| format!("-{c}")))
                .map(|f| (f, v))
                .collect::<Vec<_>>()
        })
        .collect()
}

fn hoist_replace_flags(mut args: Vec<String>) -> Vec<String> {
    let Some(at) = args
        .iter()
        .skip(1)
        .position(|a| !a.starts_with('-'))
        .map(|i| i + 1)
    else {
        return args;
    };
    let at = match args[at].as_str() {
        "replace" => at,
        "edit" if args.get(at + 1).is_some_and(|a| a == "replace") => at + 1,
        _ => return args,
    };
    let end = args[at..]
        .iter()
        .position(|a| a == "--")
        .map_or(args.len(), |i| at + i);
    // value-taking flags would lose their value when moved
    use clap::Args;
    let mut flags: Vec<String> = clap_flags(cli::ReplaceArgs::augment_args(clap::Command::new(
        "replace",
    )))
    .into_iter()
    .filter_map(|(f, takes)| (!takes).then_some(f))
    .collect();
    flags.extend(["--help".into(), "-h".into()]);
    // stable: flags first, pairs keep their order
    args[at + 1..end].sort_by_key(|a| !flags.contains(a));
    args
}

fn run() -> Result<()> {
    let cli = Cli::try_parse_from(hoist_grep_flags(hoist_replace_flags(
        std::env::args().collect(),
    )))
    .unwrap_or_else(|e| match dash_pattern_hint(&e) {
        Some(hint) => {
            eprintln!("{hint}");
            std::process::exit(2);
        }
        None => e.exit(),
    });
    if cli.read_only {
        db::set_read_only(true);
        if !read_only_command(&cli.cmd) {
            anyhow::bail!(
                "`--read-only` only permits navigation and inspection commands; run without it to modify code, indexes, configuration, or statistics"
            );
        }
    }
    let root = db::project_root()?;
    let t0 = Instant::now();

    // Auto-update/tidy runs before every command except the install-lifecycle
    // ones (they manage the binary themselves) and the hook (latency-sensitive).
    if !cli.read_only
        && !matches!(
            &cli.cmd,
            Cmd::Maint(
                Maint::Install(_) | Maint::Upgrade(_) | Maint::Uninstall(_) | Maint::Hook(_)
            ) | Cmd::InstallFlat(_)
                | Cmd::UpgradeFlat(_)
                | Cmd::UninstallFlat(_)
                | Cmd::HookFlat(_)
        )
    {
        install::maybe_auto_update(&root);
        db::auto_tidy();
    }

    // Each operation has one body, shared by its grouped spelling (`nav show`)
    // and its flat alias (`show`) via an or-pattern — no separate dispatch enum.
    match &cli.cmd {
        Cmd::Project(Project::Index(a)) | Cmd::IndexFlat(a) => {
            let IndexArgs {
                quiet,
                watch,
                session_start,
                from_hook,
            } = a;
            // PostToolUse after Edit/Write: the payload names the one file that
            // changed. A whole-tree walk there cost ~0.4 s per edit on a 2.5k
            // file repo (seconds on a cold cache) and blocks the agent.
            let refreshed = if *from_hook {
                indexer::refresh_from_hook(&root, std::io::stdin())
            } else {
                None
            };
            if let Some(done) = refreshed {
                if let Ok(n @ 1..) = done {
                    let ms = t0.elapsed().as_millis() as i64;
                    db::log_usage(&root, "index", ms, n as i64, 0, 0);
                }
                return Ok(());
            }
            if db::is_home_or_fs_root(&root) {
                // A typed `cona index` in $HOME is deliberate: warn, then do
                // it. The SessionStart hook fires unattended in whatever cwd
                // the harness has — an agent app launched from $HOME made every
                // session walk the home tree. Refuse quietly with success: a
                // session must never break over a missing index.
                if *session_start {
                    return Ok(());
                }
                if !quiet {
                    eprintln!(
                        "warning: indexing {} (home/filesystem root) walks a huge tree — \
                         consider running inside a project (or `git init`) instead",
                        root.display()
                    );
                }
            }
            let conn = db::open_project_db(&root)?;
            // Sessions opening together fire this hook on the same tree; only
            // one walk is useful. The loser reads the winner's counts and still
            // emits its orientation block. Only the hook dedupes — a typed
            // `cona index` always walks, because the user asked for one.
            let lock = session_start.then(|| db::IndexLock::acquire(&root));
            let skipped = matches!(lock, Some(None));
            let r = if skipped {
                indexer::counts(&conn).unwrap_or_default()
            } else {
                indexer::index_project(&root, &conn)?
            };
            let ms = t0.elapsed().as_millis() as i64;
            if !quiet {
                println!(
                    "indexed {} in {}ms — files: {} ({} parsed, {} removed), symbols: {}",
                    root.display(),
                    ms,
                    r.total_files,
                    r.parsed,
                    r.removed,
                    r.total_symbols
                );
            }
            if !skipped {
                db::log_usage(&root, "index", ms, r.total_symbols, 0, 0);
            }
            if *session_start {
                // SessionStart hook: besides keeping the index warm, hand the
                // agent repo-specific orientation up front (the static guide
                // was too easy to skim). Fail-open: error → no context block.
                print!("{}", session_start_context(&root, &conn, &r));
            }
            if *watch {
                indexer::watch_project(&root, &conn)?;
            }
        }
        Cmd::Nav(Nav::Tree(a)) | Cmd::Tree(a) => {
            let TreeArgs { budget, path, rank } = a;
            queried(&root, t0, "tree", path.as_deref().unwrap_or(""), |conn| {
                if *rank {
                    cmd_tree_rank(&root, conn, *budget, path.as_deref(), cli.json)
                } else {
                    cmd_tree(&root, conn, *budget, path.as_deref(), cli.json)
                }
            })?;
        }
        Cmd::Nav(Nav::Outline(a)) | Cmd::Outline(a) => {
            let OutlineArgs { files, sig, rev } = a;
            queried(&root, t0, "outline", &files.join(" "), |conn| {
                each(&root, "outline", files, cli.json, |f| match rev {
                    Some(r) => cona::commands::cmd_outline_rev(&root, f, r, *sig, cli.json),
                    None => cmd_outline(&root, conn, f, *sig, cli.json),
                })
            })?;
        }
        Cmd::Nav(Nav::Find(a)) | Cmd::Find(a) => {
            let FindArgs {
                names,
                kind,
                limit,
                path,
            } = a;
            queried(&root, t0, "find", &names.join(" "), |conn| {
                each(&root, "find", names, cli.json, |name| {
                    cmd_find(
                        &root,
                        conn,
                        name,
                        kind.as_deref(),
                        *limit,
                        path.as_deref(),
                        cli.json,
                    )
                })
            })?;
        }
        Cmd::Nav(Nav::Search(a)) | Cmd::Search(a) => {
            let SearchArgs { query, limit, path } = a;
            queried(&root, t0, "search", query, |conn| {
                cmd_search(conn, &root, query, *limit, path.as_deref(), cli.json)
            })?;
        }
        Cmd::Nav(Nav::Show(a)) | Cmd::Show(a) => {
            let ShowArgs {
                symbols,
                all,
                context,
                kind,
                sig,
                path,
                raw,
            } = a;
            let conn = open_indexed(&root)?;
            let mut out = String::new();
            let mut baseline = 0i64;
            let mut resolved: Vec<&str> = Vec::new();
            // `show a,b` is the MCP list form typed at the CLI (seen in logs);
            // no symbol name holds a comma, a call/selector `f(a,b)` aside.
            let symbols: Vec<&str> = symbols
                .iter()
                .flat_map(|s| {
                    let parts: Vec<&str> = if s.contains('(') {
                        vec![s.as_str()]
                    } else {
                        s.split(',')
                            .map(str::trim)
                            .filter(|t| !t.is_empty())
                            .collect()
                    };
                    parts
                })
                .collect();
            for (i, symbol) in symbols.iter().enumerate() {
                let scoped = scoped_locator(path.as_deref(), symbol);
                match cmd_show(
                    &root,
                    &conn,
                    &scoped,
                    ShowOpts {
                        context: *context,
                        kind: kind.as_deref(),
                        sig: *sig,
                        all: *all,
                        path: path.as_deref(),
                        raw: *raw,
                    },
                    cli.json,
                ) {
                    Ok((o, b)) => {
                        if i > 0 && !cli.json && !*raw {
                            out.push('\n');
                        }
                        out.push_str(&o);
                        baseline += b;
                        resolved.push(symbol);
                    }
                    // one bad name must not abort the batch — flag it and continue
                    Err(e) => {
                        finish_err(&root, "show", t0, symbol, &e);
                        out.push_str(&format!("error: {symbol}: {e}\n"))
                    }
                }
            }
            print!("{out}");
            // log only resolved names as stats targets — failed probes are not
            // "top targets"; and scripts checking $? must see batch failures
            if !resolved.is_empty() {
                finish(&root, "show", t0, &out, baseline, &resolved.join(","));
            }
            if resolved.len() < symbols.len() {
                std::process::exit(1);
            }
        }
        Cmd::Nav(Nav::Refs(a)) | Cmd::Refs(a) => {
            let RefsArgs {
                names,
                limit,
                path,
                tests,
                files_with_matches,
                count,
                context,
            } = a;
            let shape = match (*files_with_matches, *count, *context) {
                (true, ..) => RefsShape::Files,
                (_, true, _) => RefsShape::Counts,
                (.., Some(n)) if n > 0 => RefsShape::Context(n),
                _ => RefsShape::Lines,
            };
            queried(&root, t0, "refs", &names.join(" "), |conn| {
                // a batch of bare site lists can't tell whose sites they are
                let label = names.len() > 1 && !cli.json;
                each(&root, "refs", names, cli.json, |name| {
                    let (o, b) = cmd_refs(
                        &root,
                        conn,
                        name,
                        *limit,
                        path.as_deref(),
                        *tests,
                        shape,
                        cli.json,
                    )?;
                    Ok((
                        if label {
                            format!("── {name}\n{o}")
                        } else {
                            o
                        },
                        b,
                    ))
                })
            })?;
        }
        Cmd::Inspect(Inspect::Context(a)) | Cmd::ContextFlat(a) => {
            let ContextArgs {
                symbol,
                budget,
                no_tests,
                edit,
                path,
            } = a;
            let symbol = &scoped_locator(path.as_deref(), symbol);
            queried(&root, t0, "context", symbol, |conn| {
                if *edit {
                    cmd_context_edit(&root, conn, symbol, *budget, *no_tests, cli.json)
                } else {
                    cmd_context(&root, conn, symbol, *budget, *no_tests, cli.json)
                }
            })?;
        }
        Cmd::Inspect(Inspect::Diff(a)) | Cmd::DiffFlat(a) => {
            let DiffArgs {
                r#ref,
                impact,
                budget,
            } = a;
            queried(&root, t0, "diff", r#ref, |conn| {
                if *impact {
                    cmd_diff_impact(&root, conn, r#ref, *budget, cli.json)
                } else {
                    cmd_diff(&root, conn, r#ref, cli.json)
                }
            })?;
        }
        Cmd::Nav(Nav::Grep(a)) | Cmd::Grep(a) => {
            let GrepArgs {
                pattern,
                ignore_case,
                regex,
                limit,
                path,
                include_deps,
                context,
                after,
                before,
                files_with_matches,
                count,
                paths,
                line_number: _,
                word,
                only_matching,
                full_lines,
                no_tests,
                exclude_path,
                strict_path,
                rev,
            } = a;
            // `grep a b` where b is no path: search either name (`a\|b`).
            let (extra, paths) = split_positionals(&root, paths);
            // positional paths are shell paths too: CWD-relative like --path
            let paths: Vec<String> = paths
                .into_iter()
                .map(cona::commands::repo_relative)
                .collect();
            let pattern = &std::iter::once(pattern.as_str())
                .chain(extra.iter().copied())
                .collect::<Vec<_>>()
                .join("\\|");
            // `grep pat dir1 dir2` and repeated --path: one search per scope,
            // concatenated like a batch, each with its own limit.
            let scopes: Vec<Option<&str>> = if path.is_empty() && paths.is_empty() {
                vec![None]
            } else {
                path.iter()
                    .chain(&paths)
                    .map(String::as_str)
                    .map(Some)
                    .collect()
            };
            let opts = GrepOpts {
                ignore_case: *ignore_case,
                regex: *regex,
                limit: *limit,
                path: None,
                include_deps: *include_deps,
                before: before.or(*context).unwrap_or(0),
                after: after.or(*context).unwrap_or(0),
                files_only: *files_with_matches,
                count: *count,
                word: *word,
                only_matching: *only_matching,
                full_lines: *full_lines,
                no_tests: *no_tests,
                exclude: exclude_path,
                // Several scopes: a miss in one is a single line. Its
                // "elsewhere" search would list the hits of the sibling scopes,
                // printed again right beside it.
                strict_path: *strict_path || scopes.len() > 1,
            };
            queried(&root, t0, "grep", pattern, |conn| {
                let mut out = String::new();
                let mut baseline = 0i64;
                for scope in &scopes {
                    let scoped = GrepOpts {
                        path: *scope,
                        ..opts
                    };
                    let (o, b) = match rev {
                        Some(r) => {
                            cona::commands::cmd_grep_rev(&root, pattern, scoped, r, cli.json)?
                        }
                        None => cmd_grep(&root, conn, pattern, scoped, cli.json)?,
                    };
                    if cli.json && scopes.len() > 1 {
                        // one JSON array per scope → merge into one array
                        let o = o.trim();
                        let items = o.strip_prefix('[').and_then(|o| o.strip_suffix(']'));
                        let items = items.unwrap_or(o).trim();
                        if !items.is_empty() {
                            out.push_str(if out.is_empty() { "[" } else { "," });
                            out.push_str(items);
                        }
                    } else {
                        out.push_str(&o);
                    }
                    baseline += b;
                }
                if cli.json && scopes.len() > 1 {
                    out.push_str(if out.is_empty() { "[]\n" } else { "]\n" });
                }
                if !extra.is_empty() && !cli.json {
                    out.push_str(&format!(
                        "note: {} not a path — searched as `{pattern}`\n",
                        extra.join(", ")
                    ));
                }
                Ok((out, baseline))
            })?;
        }
        Cmd::Edit(EditCmd::Edit(a)) | Cmd::EditFlat(a) => {
            let EditArgs {
                symbol,
                file,
                range,
                force,
            } = a;
            queried(&root, t0, "edit", symbol, |conn| {
                let out = match range {
                    Some(r) => {
                        let (s, e) = parse_range(r)?;
                        let code = read_replacement(file.as_deref())?;
                        // with --range, `symbol` is the file path
                        cmd_edit_range(&root, conn, symbol, s, e, &code, *force)?
                    }
                    None => cmd_edit(&root, conn, symbol, file.as_deref(), *force)?,
                };
                Ok((out, 0))
            })?;
        }
        Cmd::Edit(EditCmd::Insert(a)) | Cmd::InsertFlat(a) => {
            let InsertArgs {
                symbol,
                after,
                at,
                file,
                force,
            } = a;
            let code = read_replacement(file.as_deref())?;
            let at_pos = match at {
                Some(v) => {
                    let line: usize = v[1].parse().map_err(|_| {
                        anyhow::anyhow!("--at LINE must be a number, got '{}'", v[1])
                    })?;
                    Some((v[0].clone(), line))
                }
                None => None,
            };
            let target = symbol.as_deref().unwrap_or("--at");
            queried(&root, t0, "edit", target, |conn| {
                Ok((
                    cmd_insert(
                        &root,
                        conn,
                        symbol.as_deref(),
                        *after,
                        at_pos,
                        &code,
                        *force,
                    )?,
                    0,
                ))
            })?;
        }
        Cmd::Edit(EditCmd::Check(a)) | Cmd::CheckFlat(a) => {
            let CheckArgs { file } = a;
            queried(&root, t0, "check", file.as_deref().unwrap_or("*"), |conn| {
                cmd_check(&root, conn, file.as_deref(), cli.json)
            })?;
        }
        Cmd::Inspect(Inspect::Impact(a)) | Cmd::ImpactFlat(a) => {
            let ImpactArgs { symbol } = a;
            queried(&root, t0, "impact", symbol, |conn| {
                cmd_impact(&root, conn, symbol, cli.json)
            })?;
        }
        Cmd::Inspect(Inspect::Entries(a)) | Cmd::EntriesFlat(a) => {
            let EntriesArgs { path, limit } = a;
            queried(
                &root,
                t0,
                "entries",
                path.as_deref().unwrap_or(""),
                |conn| cmd_entries(conn, path.as_deref(), *limit, cli.json),
            )?;
        }
        Cmd::Inspect(Inspect::Dead(a)) | Cmd::DeadFlat(a) => {
            let DeadArgs { path, limit } = a;
            queried(&root, t0, "dead", &path.join(" "), |conn| {
                cmd_dead(&root, conn, path, *limit, cli.json)
            })?;
        }
        Cmd::Inspect(Inspect::Tests(a)) | Cmd::TestsFlat(a) => {
            let TestsArgs {
                symbol,
                depth,
                explain,
            } = a;
            queried(&root, t0, "tests", symbol, |conn| {
                cmd_tests_options(&root, conn, symbol, *depth, *explain, cli.json)
            })?;
        }
        Cmd::History(History::Blame(a)) | Cmd::BlameFlat(a) => {
            let BlameArgs { symbol, limit } = a;
            queried(&root, t0, "blame", symbol, |conn| {
                cmd_blame(&root, conn, symbol, *limit, cli.json)
            })?;
        }
        Cmd::History(History::Hot(a)) | Cmd::HotFlat(a) => {
            let HotArgs { since, limit } = a;
            queried(&root, t0, "hot", "", |conn| {
                cmd_hot(&root, conn, since, *limit, cli.json)
            })?;
        }
        Cmd::History(History::Coupling(a)) | Cmd::CouplingFlat(a) => {
            let CouplingArgs { file, since, limit } = a;
            queried(&root, t0, "coupling", file, |conn| {
                cmd_coupling(&root, conn, file, since, *limit, cli.json)
            })?;
        }
        Cmd::Inspect(Inspect::Callers(a)) | Cmd::CallersFlat(a) => {
            let CallsArgs { symbol, depth } = a;
            queried(&root, t0, "callers", symbol, |conn| {
                cmd_calls(&root, conn, symbol, *depth, true, cli.json)
            })?;
        }
        Cmd::Inspect(Inspect::Callees(a)) | Cmd::CalleesFlat(a) => {
            let CallsArgs { symbol, depth } = a;
            queried(&root, t0, "callees", symbol, |conn| {
                cmd_calls(&root, conn, symbol, *depth, false, cli.json)
            })?;
        }
        Cmd::Inspect(Inspect::Path(a)) | Cmd::PathFlat(a) => {
            let PathArgs {
                from,
                to,
                max_depth,
            } = a;
            queried(&root, t0, "path", &format!("{from}→{to}"), |conn| {
                cmd_path(&root, conn, from, to, *max_depth, cli.json)
            })?;
        }
        Cmd::Edit(EditCmd::Note(a)) | Cmd::NoteFlat(a) => {
            let NoteArgs { symbol, text, rm } = a;
            queried(&root, t0, "note", symbol.as_deref().unwrap_or(""), |conn| {
                Ok((cmd_note(conn, symbol.as_deref(), text, *rm)?, 0))
            })?;
        }
        Cmd::Inspect(Inspect::Shape(a)) | Cmd::ShapeFlat(a) => {
            let ShapeArgs {
                symbol,
                budget,
                kind,
            } = a;
            queried(&root, t0, "shape", symbol, |conn| {
                cmd_shape(&root, conn, symbol, *budget, kind.as_deref(), cli.json)
            })?;
        }
        Cmd::Inspect(Inspect::Deps(a)) | Cmd::DepsFlat(a) => {
            let DepsArgs { path, path_pos } = a;
            let path = path.as_deref().or(path_pos.as_deref());
            queried(&root, t0, "deps", path.unwrap_or(""), |conn| {
                cmd_deps(&root, conn, path, cli.json)
            })?;
        }
        Cmd::Edit(EditCmd::Rename(a)) | Cmd::RenameFlat(a) => {
            let RenameArgs {
                symbol,
                new_name,
                force,
            } = a;
            queried(&root, t0, "rename", symbol, |conn| {
                Ok((cmd_rename(&root, conn, symbol, new_name, *force)?, 0))
            })?;
        }
        Cmd::Edit(EditCmd::Replace(a)) | Cmd::ReplaceFlat(a) => {
            let ReplaceArgs {
                file,
                pairs,
                all,
                force,
            } = a;
            let pairs = replace_pairs_arg(pairs)?;
            let file = cona::commands::repo_relative(file);
            queried(&root, t0, "replace", &file, |conn| {
                Ok((cmd_replace(&root, conn, &file, &pairs, *all, *force)?, 0))
            })?;
        }
        Cmd::Project(Project::Stats(a)) | Cmd::StatsFlat(a) => {
            let StatsArgs {
                project,
                daily,
                weekly,
            } = a;
            let bucket = match (daily, weekly) {
                (true, _) => Some(db::Bucket::Day),
                (_, true) => Some(db::Bucket::Week),
                _ => None,
            };
            let out = if let Some(b) = bucket {
                cmd_stats_series(&root, *project, b, cli.json)?
            } else if cli.json {
                cmd_stats_json(&root, *project)?
            } else {
                cmd_stats(&root, *project)?
            };
            print!("{out}");
        }
        Cmd::Project(Project::Learn(a)) | Cmd::LearnFlat(a) => {
            let LearnArgs { days, all, limit } = a;
            let conn = if *all {
                None
            } else {
                Some(open_indexed(&root)?)
            };
            print!(
                "{}",
                cmd_learn(&root, conn.as_ref(), *days, *limit, cli.json)?
            );
        }
        Cmd::Project(Project::Discover(a)) | Cmd::DiscoverFlat(a) => {
            let DiscoverArgs { days, limit } = a;
            let conn = open_indexed(&root)?;
            print!("{}", cmd_discover(&root, &conn, *days, *limit, cli.json)?);
        }
        Cmd::Project(Project::Ui) | Cmd::UiFlat => {
            dashboard::run(&root)?;
        }
        Cmd::Maint(Maint::Doctor) | Cmd::DoctorFlat => {
            // Non-zero on issues so `cona doctor` works as a CI/script check.
            if install::cmd_doctor(&root, cli.json)? > 0 {
                std::process::exit(1);
            }
        }
        Cmd::Project(Project::Tidy(a)) | Cmd::TidyFlat(a) => {
            let TidyArgs { orphans } = a;
            let before = db::total_storage_bytes();
            let r = db::tidy(*orphans, true)?;
            println!(
                "tidy: pruned {} usage rows{}, storage {} → {} (reclaimed {})",
                r.usage_deleted,
                if *orphans {
                    format!(", removed {} orphaned index(es)", r.orphans_removed)
                } else {
                    String::new()
                },
                db::human_bytes(before),
                db::human_bytes(r.bytes_after),
                db::human_bytes(r.bytes_reclaimed()),
            );
            if !*orphans {
                println!("(pass --orphans to also drop indexes for projects whose folder is gone)");
            }
        }
        Cmd::Project(Project::Forget(a)) | Cmd::ForgetFlat(a) => {
            let ForgetArgs { path } = a;
            let target = match path {
                Some(p) => std::fs::canonicalize(p).unwrap_or_else(|_| std::path::PathBuf::from(p)),
                None => root.clone(),
            };
            let freed = db::forget_project(&target)?;
            println!(
                "forgot {} — reclaimed {}",
                target.display(),
                db::human_bytes(freed)
            );
        }
        Cmd::Project(Project::Reset(a)) | Cmd::ResetFlat(a) => {
            let ResetArgs { keep_stats } = a;
            let freed = db::remove_project_data(&root, *keep_stats)?;
            let conn = db::open_project_db(&root)?;
            let r = indexer::index_project(&root, &conn)?;
            println!(
                "reset {} — dropped {} of old data{}, reindexed {} files, {} symbols",
                root.display(),
                db::human_bytes(freed),
                if *keep_stats { " (stats kept)" } else { "" },
                r.total_files,
                r.total_symbols
            );
        }
        Cmd::Maint(Maint::Hook(a)) | Cmd::HookFlat(a) => {
            let HookArgs { event } = a;
            hook::run(event)?;
        }
        Cmd::Maint(Maint::Mcp) | Cmd::McpFlat => {
            cmd_mcp(&root)?;
        }
        Cmd::Project(Project::Projects) | Cmd::ProjectsFlat => {
            let g = db::open_global_db()?;
            let mut stmt = g.prepare(
                "SELECT path, files, symbols, last_indexed FROM projects ORDER BY last_indexed DESC",
            )?;
            let rows: Vec<(String, i64, i64, Option<i64>)> = stmt
                .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?
                .flatten()
                .collect();
            if cli.json {
                let items: Vec<serde_json::Value> = rows
                    .iter()
                    .map(|(p, f, s, li)| {
                        serde_json::json!({
                            "path": p,
                            "files": f,
                            "symbols": s,
                            "last_indexed": li,
                        })
                    })
                    .collect();
                println!("{}", serde_json::Value::Array(items));
            } else {
                if rows.is_empty() {
                    println!("no projects indexed yet — run `cona index` inside a project");
                }
                for (p, f, s, li) in rows {
                    let when = li.map(db::ago).unwrap_or_else(|| "never".into());
                    println!("{p}  ({f} files, {s} symbols, indexed {when})");
                }
            }
        }
        Cmd::Maint(Maint::Hooks(a)) | Cmd::HooksFlat(a) => {
            let HooksArgs { action } = a;
            install::cmd_hooks(&root, action.as_str())?;
        }
        Cmd::Maint(Maint::Skill) | Cmd::SkillFlat => {
            print!("{}", install::SKILL_MD);
        }
        Cmd::Maint(Maint::Setup(a)) | Cmd::SetupFlat(a) => {
            let SetupArgs { target, yes } = a;
            cmd_setup(&root, *target, *yes)?;
        }
        Cmd::Maint(Maint::Install(a)) | Cmd::InstallFlat(a) => {
            let InstallArgs { bin_dir } = a;
            install::cmd_install(bin_dir.as_deref())?;
        }
        Cmd::Maint(Maint::Upgrade(a)) | Cmd::UpgradeFlat(a) => {
            let UpgradeArgs { quiet } = a;
            install::cmd_upgrade(*quiet)?;
        }
        Cmd::Maint(Maint::Uninstall(a)) | Cmd::UninstallFlat(a) => {
            let UninstallArgs { purge, yes } = a;
            install::cmd_uninstall(*purge, *yes)?;
        }
        Cmd::Maint(Maint::Agents(a)) | Cmd::AgentsFlat(a) => {
            use std::io::IsTerminal;
            let AgentsArgs {
                action,
                names,
                all,
                global,
            } = a;
            match action {
                Some(AgentAction::Status) => install::cmd_agents_status(&root)?,
                Some(AgentAction::Install) => {
                    install::cmd_agents(&root, "install", names, *all, *global)?;
                }
                Some(AgentAction::Uninstall) => {
                    install::cmd_agents(&root, "uninstall", names, *all, *global)?;
                }
                // Bare `cona agents`: checklist on a TTY, else status. (clap
                // requires an ACTION before any AGENT, so names never get here.)
                None if std::io::stdin().is_terminal() && std::io::stdout().is_terminal() => {
                    install::cmd_agents_interactive(&root, *global)?;
                }
                None => install::cmd_agents_status(&root)?,
            }
        }
    }
    Ok(())
}

/// Run a one-target query over several targets — agents batch them
/// (`outline a.ts b.ts`). One target keeps its exact output; several are
/// concatenated (text) or wrapped in a JSON array, and one bad target is
/// flagged without aborting the rest.
fn each(
    root: &Path,
    cmd: &str,
    targets: &[String],
    json: bool,
    mut one: impl FnMut(&str) -> Result<(String, i64)>,
) -> Result<(String, i64)> {
    if let [t] = targets {
        return one(t);
    }
    let (mut parts, mut baseline) = (Vec::new(), 0i64);
    let t0 = Instant::now();
    for t in targets {
        let r = one(t);
        if let Err(e) = &r {
            finish_err(root, cmd, t0, t, e);
        }
        match r {
            Ok((o, b)) => {
                parts.push(o.trim_end().to_string());
                baseline += b;
            }
            Err(e) if json => {
                parts.push(serde_json::json!({"target": t, "error": e.to_string()}).to_string())
            }
            Err(e) => parts.push(format!("error: {t}: {e}")),
        }
    }
    let out = if json {
        format!("[{}]\n", parts.join(","))
    } else {
        format!("{}\n", parts.join("\n\n"))
    };
    Ok((out, baseline))
}

/// The one shape shared by every query arm in `run()`: open the index, run the
/// body, print, log via `finish`. `target` is the stats detail; a failed body
/// logs nothing. Mutations reuse it with a baseline of 0.
fn queried(
    root: &Path,
    t0: Instant,
    cmd: &'static str,
    target: &str,
    body: impl FnOnce(&rusqlite::Connection) -> Result<(String, i64)>,
) -> Result<()> {
    let conn = open_indexed(root)?;
    let (out, baseline) = body(&conn).inspect_err(|e| finish_err(root, cmd, t0, target, e))?;
    print!("{out}");
    finish(root, cmd, t0, &out, baseline, target);
    Ok(())
}

/// The command-level guard for `--read-only`. The database layer independently
/// opens SQLite read-only and suppresses telemetry, while this protects source
/// files and integration configuration from write-capable subcommands.
fn read_only_command(cmd: &Cmd) -> bool {
    matches!(
        cmd,
        Cmd::Nav(_)
            | Cmd::Inspect(_)
            | Cmd::History(_)
            | Cmd::Edit(EditCmd::Check(_))
            | Cmd::Tree(_)
            | Cmd::Outline(_)
            | Cmd::Find(_)
            | Cmd::Search(_)
            | Cmd::Show(_)
            | Cmd::Refs(_)
            | Cmd::Grep(_)
            | Cmd::ContextFlat(_)
            | Cmd::DiffFlat(_)
            | Cmd::ImpactFlat(_)
            | Cmd::ShapeFlat(_)
            | Cmd::DepsFlat(_)
            | Cmd::EntriesFlat(_)
            | Cmd::DeadFlat(_)
            | Cmd::TestsFlat(_)
            | Cmd::CallersFlat(_)
            | Cmd::CalleesFlat(_)
            | Cmd::PathFlat(_)
            | Cmd::CheckFlat(_)
            | Cmd::BlameFlat(_)
            | Cmd::HotFlat(_)
            | Cmd::CouplingFlat(_)
            // stats/projects only read (telemetry is suppressed by the read-only
            // DB layer); SKILL.md sells --read-only as safe for all inspection
            | Cmd::Project(Project::Stats(_))
            | Cmd::Project(Project::Projects)
            | Cmd::StatsFlat(_)
            | Cmd::ProjectsFlat
            | Cmd::Project(Project::Learn(_))
            | Cmd::LearnFlat(_)
            | Cmd::Project(Project::Discover(_))
            | Cmd::DiscoverFlat(_)
    )
}

/// Parse an "S-E" line range (1-based, inclusive) for `edit --range`.
fn parse_range(s: &str) -> Result<(usize, usize)> {
    let bad = || anyhow::anyhow!("--range must be S-E with 1-based S ≤ E, e.g. 42-48");
    let (a, b) = s.split_once('-').ok_or_else(bad)?;
    let start: usize = a.trim().parse().map_err(|_| bad())?;
    let end: usize = b.trim().parse().map_err(|_| bad())?;
    if start == 0 || end < start {
        return Err(bad());
    }
    Ok((start, end))
}

/// `replace`'s pairs: positional OLD NEW … , or (none given) a JSON array of
/// `{"old", "new"}` on stdin — the form for multi-line text.
fn replace_pairs_arg(args: &[String]) -> Result<Vec<(String, String)>> {
    if !args.is_empty() {
        if args.len() % 2 == 1 {
            anyhow::bail!(
                "odd number of arguments after the file ({}) — replace takes OLD NEW pairs (`--` before an OLD that starts with '-')",
                args.len()
            );
        }
        return Ok(args
            .chunks(2)
            .map(|c| (c[0].clone(), c[1].clone()))
            .collect());
    }
    #[derive(serde::Deserialize)]
    struct Pair {
        old: String,
        new: String,
    }
    if std::io::IsTerminal::is_terminal(&std::io::stdin()) {
        return Ok(Vec::new()); // cmd_replace names the missing pairs
    }
    let raw = read_replacement(None)?;
    let pairs: Vec<Pair> = serde_json::from_str(&raw).map_err(|e| {
        anyhow::anyhow!("stdin is not a JSON array of {{\"old\": …, \"new\": …}}: {e}")
    })?;
    Ok(pairs.into_iter().map(|p| (p.old, p.new)).collect())
}

/// Read replacement/insert source from a file, or stdin when no file is given.
fn read_replacement(file: Option<&str>) -> Result<String> {
    use std::io::Read;
    match file {
        Some(f) => Ok(std::fs::read_to_string(f)?),
        None => {
            let mut buf = String::new();
            std::io::stdin().read_to_string(&mut buf)?;
            Ok(buf)
        }
    }
}

/// Thousands-separated count for human-facing tallies (e.g. `1234567` → `1,234,567`).
fn fmt_count(n: i64) -> String {
    let s = n.abs().to_string();
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    for (i, ch) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    if n < 0 {
        format!("-{out}")
    } else {
        out
    }
}

/// Build the SessionStart context block the agent sees at the top of a session.
///
/// A short reference-ranked symbol map plus the one-line habit; a failed map
/// degrades to the habit line, never an error. Emitted as `additionalContext`
/// so the text lands in context without a user-visible message.
fn session_start_context(
    root: &Path,
    conn: &rusqlite::Connection,
    report: &indexer::IndexReport,
) -> String {
    // A tight budget: enough to orient, not so much it floods the session.
    let map = cmd_tree_rank(root, conn, 900, None, false)
        .map(|(out, _)| out)
        .unwrap_or_default();
    let mut ctx = String::new();
    ctx.push_str(&format!(
        "cona has this project indexed ({} files, {} symbols). Before you Read a \
         whole code file or Grep for a name, reach for cona: `cona outline <file>` \
         \u{2192} `cona show <Symbol>` reads one symbol, `cona grep`/`refs <Name>` \
         searches code semantically.\n",
        report.total_files, report.total_symbols
    ));
    // One statement is enough for current models; the PreToolUse redirect is
    // the backstop for an actual wrong Read/Grep.
    // One global.db open serves the tally and both usage miners. Fail-open:
    // no db, no lines.
    let g = db::open_global_db().ok();
    // Social proof: what the habit already saved here.
    if let Some(saved) = g
        .as_ref()
        .and_then(|g| db::totals(g, root.to_str()).ok())
        .map(|t| t.tokens_saved)
        .filter(|s| *s > 0)
    {
        ctx.push_str(&format!(
            "So far cona has saved ~{} tokens on this project (`cona stats` for the breakdown).\n",
            fmt_count(saved)
        ));
    }
    if let Some(g) = &g {
        // Names that kept failing here, with what resolves them — saves the
        // retry the last sessions paid for. Usually empty.
        push_list(
            &mut ctx,
            "Lookups that failed here before:",
            learned_hints(g, root, conn, 3),
        );
        // What agents actually worked on here, across sessions — fan-in says
        // what the code leans on, this says what the work touches.
        push_list(
            &mut ctx,
            "Symbols recent sessions kept coming back to:",
            hot_symbols(g, root, conn, 5),
        );
    }
    // Notes are the one thing here a human/agent wrote on purpose; they only
    // pay off if the next session knows they exist.
    let notes = db::notes_recent(conn, 3).unwrap_or_default();
    if notes.is_empty() {
        // the skill alone produced zero notes across every project — ask
        // where it is read, and only until the first one exists
        ctx.push_str(
            "Learn something the code doesn't say (invariant, gotcha, why)? \
             `cona note <Sym> <text>` — the next session starts with it.\n",
        );
    }
    push_list(
        &mut ctx,
        "Notes left on this project (`cona note` for all):",
        notes
            .into_iter()
            .map(|(sym, note)| format!("{sym}: {}", clip_str(&note, 160))),
    );
    ctx.push_str("\nMost-referenced symbols (your orientation map):\n\n");
    ctx.push_str(&map);

    hook::additional_context("SessionStart", &ctx)
}

/// A `heading` + one `- item` line each; nothing at all when `items` is empty.
fn push_list(ctx: &mut String, heading: &str, items: impl IntoIterator<Item = String>) {
    let mut items = items.into_iter().peekable();
    if items.peek().is_none() {
        return;
    }
    ctx.push_str(heading);
    ctx.push('\n');
    for i in items {
        ctx.push_str(&format!("- {i}\n"));
    }
}

/// One-shot setup: index, then wire agents for the project and/or home
/// configs. No scope → interactive chooser on a terminal, both otherwise.
fn cmd_setup(root: &Path, scope: Option<SetupScope>, yes: bool) -> Result<()> {
    use std::io::IsTerminal;
    println!("{}", ui::banner("cona setup"));

    // An explicit scope arg or `--yes` forces a non-interactive run; otherwise
    // a terminal gets the checklist. Scope decides which sections are in play.
    let explicit = scope.is_some();
    let scope = scope.unwrap_or(SetupScope::All);
    let do_project = scope != SetupScope::Global;
    let do_global = scope != SetupScope::Project;
    let interactive =
        !yes && !explicit && std::io::stdin().is_terminal() && std::io::stdout().is_terminal();

    // Record the binary path if `install` never did (curl/wget installs), or
    // `cona upgrade` / auto-update have no target to replace.
    if db::meta_get("install_path")?.is_none() {
        if let Ok(exe) = std::env::current_exe() {
            db::meta_set("install_path", &exe.to_string_lossy())?;
        }
    }

    // --- 1. index (always, except $HOME / fs-root) --------------------------
    // install.sh chains into `setup global` from wherever `curl | sh` ran —
    // usually $HOME. Wiring home configs must not walk the home tree.
    println!("{}", ui::heading("index"));
    if db::is_home_or_fs_root(root) {
        println!(
            "{}",
            ui::dim("skipped — home/filesystem root; run `cona setup` inside a project")
        );
    } else {
        let conn = db::open_project_db(root)?;
        let r = indexer::index_project(root, &conn)?;
        println!(
            "{}",
            ui::ok(&format!(
                "indexed {} files, {} symbols",
                r.total_files, r.total_symbols
            ))
        );
    }

    // --- 2. git hooks (project scope only) ---------------------------------
    if do_project {
        println!();
        if root.join(".git").exists() {
            install::cmd_hooks(root, "install")?;
        } else {
            println!("{}", ui::heading("git hooks"));
            println!(
                "{}",
                ui::warn("no .git — skipped git hooks (run `cona hooks install` later)")
            );
        }
    }

    // --- 3. agents — pick per scope (interactive) or take every detected ---
    // `(project_agents, global_agents)`.
    let (proj_plan, glob_plan) = if interactive {
        match install::pick_agents(root, do_project, do_global)? {
            Some(p) => p,
            None => {
                println!("{}", ui::dim("setup cancelled — nothing changed"));
                return Ok(());
            }
        }
    } else {
        // non-interactive: install every detected agent; never remove any.
        let home = dirs::home_dir().unwrap_or_default();
        let detected = |on: bool, global: bool| install::ScopePlan {
            add: if on {
                install::detected_agents(root, &home, global)
            } else {
                Vec::new()
            },
            remove: Vec::new(),
        };
        (detected(do_project, false), detected(do_global, true))
    };

    // Distinct agents, not agent×scope: Claude in project AND home is one.
    let (mut configured, mut removed) = (Vec::new(), Vec::new());
    for (global, plan, label) in [
        (false, &proj_plan, "project"),
        (true, &glob_plan, "home configs"),
    ] {
        if plan.add.is_empty() && plan.remove.is_empty() {
            continue;
        }
        println!("\n{}", ui::heading(&format!("agents — {label}")));
        // Remove before install keeps the printed order readable.
        if !plan.remove.is_empty() {
            install::cmd_agents(root, "uninstall", &plan.remove, false, global)?;
            removed.extend(plan.remove.iter().copied());
        }
        if !plan.add.is_empty() {
            install::cmd_agents(root, "install", &plan.add, false, global)?;
            configured.extend(plan.add.iter().copied());
        }
    }

    // --- 4. summary --------------------------------------------------------
    for v in [&mut configured, &mut removed] {
        v.sort_by_key(|a| a.slug());
        v.dedup();
    }
    let (configured, removed) = (configured.len(), removed.len());
    let mut summary = format!(
        "setup complete — {configured} agent{} configured",
        if configured == 1 { "" } else { "s" }
    );
    if removed > 0 {
        summary.push_str(&format!(", {removed} removed"));
    }
    println!("\n{}", ui::ok(&ui::bold(&summary)));

    // What to DO now, then how to manage it — same shape as `install`'s
    // next-steps block.
    println!("\n{}", ui::heading("try it"));
    print!(
        "{}",
        ui::cmd_table(&[
            (
                "cona tree --rank",
                "orient — symbols by how often referenced"
            ),
            ("cona show <Symbol>", "read one symbol, not the whole file"),
            ("cona agents status", "what's configured, per scope"),
            ("cona agents", "interactive checklist — toggle any agent"),
            ("cona doctor", "verify the installation any time"),
        ])
    );
    Ok(())
}

#[cfg(test)]
mod hoist_tests {
    use super::hoist_replace_flags;

    fn v(s: &[&str]) -> Vec<String> {
        s.iter().map(|x| x.to_string()).collect()
    }

    #[test]
    fn trailing_replace_flags_move_before_the_pairs() {
        assert_eq!(
            hoist_replace_flags(v(&[
                "cona",
                "replace",
                "f.md",
                "- a",
                "- b",
                "--all",
                "--read-only"
            ])),
            v(&[
                "cona",
                "replace",
                "--all",
                "--read-only",
                "f.md",
                "- a",
                "- b"
            ])
        );
        assert_eq!(
            hoist_replace_flags(v(&[
                "cona", "--json", "edit", "replace", "f", "a", "b", "--force"
            ])),
            v(&["cona", "--json", "edit", "replace", "--force", "f", "a", "b"])
        );
        // between pairs too (as clap read them before); after `--`, never
        assert_eq!(
            hoist_replace_flags(v(&[
                "cona", "replace", "f", "a", "--all", "- b", "--", "--force", "x"
            ])),
            v(&["cona", "replace", "--all", "f", "a", "- b", "--", "--force", "x"])
        );
        let grep = v(&["cona", "grep", "x", "--json"]);
        assert_eq!(hoist_replace_flags(grep.clone()), grep);
    }

    #[test]
    fn grep_flags_after_a_guarded_pattern_move_before_the_guard() {
        use super::hoist_grep_flags;
        assert_eq!(
            hoist_grep_flags(v(&[
                "cona", "grep", "--", "-> bool", "--path", "src", "-c", "other", "--json"
            ])),
            v(&["cona", "grep", "--path", "src", "-c", "--json", "--", "-> bool", "other"])
        );
        assert_eq!(
            hoist_grep_flags(v(&["cona", "nav", "grep", "--", "-x", "--path=src"])),
            v(&["cona", "nav", "grep", "--path=src", "--", "-x"])
        );
        // hidden short alias (`-E` = --regex) is a grep flag too
        assert_eq!(
            hoist_grep_flags(v(&["cona", "grep", "--", "-a|-b", "-E"])),
            v(&["cona", "grep", "-E", "--", "-a|-b"])
        );
        // no guard, or not grep: untouched
        let plain = v(&["cona", "grep", "x", "--path", "src"]);
        assert_eq!(hoist_grep_flags(plain.clone()), plain);
        let show = v(&["cona", "show", "--", "grep", "--path", "x"]);
        assert_eq!(hoist_grep_flags(show.clone()), show);
    }
}
