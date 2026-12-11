# CLAUDE.md — cona

Token-efficient code-navigation CLI for AI agents. Rust + tree-sitter + SQLite.

**Dogfooding rule:** in THIS repo, cona misbehaving is a bug to fix (or a
task to raise with the user), not friction to report. Do NOT append to
`~/.claude/cona-feedback.md` from here — that log is for other projects.

**Depth lives in `docs/architecture.md`** — read a module's entry before you
change it. Its "Subsystem notes" section holds the full behavior detail for
lookup, MCP, plugin, setup, grep/limits and stats. This file keeps the map and
the rules.

## Build & Test

```sh
cargo build --release        # → target/release/cona
cargo test                   # 411 tests: unit + integration (tests/basic/, incl. MCP handshake)
cd src/resolve-helper && cargo build --release   # → cona-resolve-helper (separate crate, own tree-sitter runtime)
```

`AR=/usr/bin/ar` if Homebrew binutils' GNU ar is on PATH — it breaks the
build.rs archives. rustc 1.95.

**Deps:** caret ranges in `Cargo.toml`, no `=` pins. Held back:
- tree-sitter 0.27: tree-sitter-perl 1.1.2 hard-depends on runtime 0.26 (`links`).
- Helper tree-sitter-rust at 0.23: 0.24 renames nodes `rust.tsg` matches, and
  every request fails "no TSG rules for language".

**Supply-chain rule:** `Cargo.lock` avoids releases <7 days old. After
`cargo update` (root AND `src/resolve-helper`), roll back via
`cargo update -p <crate> --precise <older>`, then `cargo test` and
`cargo audit` (+ `--file src/resolve-helper/Cargo.lock`). Exceptions: the older
version is yanked, or a RUSTSEC advisory needs the newer one.

## Commits & Releases

Conventional Commits mandatory (`feat:`/`fix:`/`refactor:`/`build:`/`ci:`/`chore:`;
`!` or `BREAKING CHANGE:` = major). release-plz, no release PR:
green CI on main → release-plz.yml (`workflow_run`) → `release-plz update`
commits bump + CHANGELOG.md (`chore: release vX.Y.Z`) → `release-plz release`
tags + GitHub release → dispatches release.yml (binaries + `cargo publish`, env
`crates-io`). Red CI = no release. GITHUB_TOKEN pushes trigger no workflows
(no loop; hence the explicit dispatch). Optional secret `RELEASE_PLZ_TOKEN`
(PAT) overrides.

## Architecture map

Diagrams: `docs/diagrams/*.yu` (yuhwa, `cona` theme) → `scripts/diagrams.sh`.

```
src/lib.rs       Module root (binary uses the lib; tests import cona::*)
src/main.rs      Dispatch to commands/* + setup. 6 groups nav/inspect/code/
                 history/project/maint. Answers PreCompact.
src/cli.rs       Clap surface: args live ONCE in *Args structs, shared by
                 group AND hidden flat alias.
src/commands/    cmd_* impls. mod.rs: shared helpers, `defaults` = THE limits,
                 the `--path` policy, locate_fresh. query/: one file per read
                 command (rev.rs = `--rev` from git blobs, index untouched).
                 mutate.rs (edit/insert/note/rename/replace + write_verified),
                 insight, history, callgraph, stats, mcp_server, learn,
                 discover, dead.
src/lang/        Detection + tree-sitter extraction, 30+ langs. detect_src /
                 detect_file (shebang) over detect_lang (extension table).
                 Fail-open textual fallback lives ONLY here.
src/indexer.rs   walk → parallel parse → one write txn. SessionStart run is
                 unattended (refuses $HOME/fs-root, IndexLock = one walk for N
                 sessions); PostToolUse refreshes only the named file.
src/editing.rs   Pure splice logic for edit/rename (CRLF-preserving)
src/graph.rs     In-memory call graph; narrow_by_scope = THE scope policy
src/gitmap.rs    Git mining (churn/co-change/blame)
src/deps.rs      extract_imports + resolve_import
src/entries.rs   Entry/test heuristics
src/fuzzy.rs     find's fallback ranking
src/search.rs    Lexical ranking for `search`
src/diffmap.rs   Pure diff helpers
src/receiver.rs  Receiver-type hint; narrows `refs T.m` fallback
src/resolve.rs   Optional stack-graphs tier (fail-open), helper binary
src/hook/        Pre/PostToolUse hooks. mod.rs decide_*, shell.rs
                 classify_shell (Codex reads arrive as Bash), intercept.rs
                 (redirects), markers.rs (session cadence)
src/dashboard.rs `cona ui` ratatui TUI
src/ui.rs        ANSI styling + select/multiselect
src/mcp.rs       MCP framing (stdio JSON-RPC 2.0, pure)
src/install/     install/upgrade/uninstall/agents/doctor, mcp_config.rs
src/db/          Per-project DB + global.db. mod.rs, usage.rs, stats.rs, maint.rs
```

## Invariants — DO NOT break

1. `db::project_hash` is FNV-1a and MUST stay stable (test pins
   `07d64e07b49caeb2` for `/x`). Changing it orphans all project DBs.
2. Never use index line numbers blindly: symbol lookups before line access go
   through `locate_fresh`. New commands use it, never rebuild the steps.
3. `edit` refuses to write on syntax errors except with `--force`; on error the
   file stays unchanged. Measured against the original (`verify_source`):
   refused when the error count grows or an error lands in the edited lines.
4. `locate_symbol` throws on ambiguity with a candidate list — never silently
   picks. `show` may render small ambiguities (all candidates, banner);
   `edit`/`rename` always demand a narrowed name.
5. Keep output compact: the tool exists to save agent tokens.
6. `agents install/uninstall` is idempotent and marker-based
   (`<!-- cona:begin/end -->`) — NEVER touch foreign file content; invalid
   settings.json → warning, don't overwrite.
7. Fail-open everywhere a hook or optional tier runs: an unrecognised shell
   segment passes the whole line; resolve.rs errors → empty, never a failure.

## Rules by subsystem

- **Hooks:** the PreToolUse redirect is the ONLY `permissionDecision` (deny,
  prefixed `DENY_PREFIX`); every other path is `additionalContext`. Hook stdout
  is model context: install output goes to stderr. Matcher has ONE source,
  `hook::PRETOOL_MATCHER`; `plugin/hooks/hooks.json` is the pinned hand copy.
- **MCP:** gated tools are disclosed ONLY via tools/list (`more` →
  `list_changed`), never named in prose. `more` runs before the index opens.
  No outputSchema/structuredContent (doubles tokens). `SUPPORTED_PROTOCOLS`
  stays newest-first. CLI/MCP parity is pinned in `tests/basic/mcp.rs`.
- **Plugin (Codex):** a `local` source is COPIED into the plugin cache;
  checkout edits do nothing until `codex plugin add` runs again.
- **Setup:** non-interactive (`-y`, explicit scope, non-TTY) never removes
  anything. Plugin-enabled Claude installs never write hooks/skill/MCP.
  Every user-facing command prints its OWN title. Keep `print_next_steps()`
  and install.sh's heredoc in sync.
- **grep:** literal by default. `regex_intent` and `bre_branches` are the ONE
  regex-intent test and the ONE splitter. Never answer a false "no matches":
  vanished files trigger a re-walk.
- **Stats:** hook rows log `tokens_saved = 0` (credit goes to the follow-up
  query). `find` claims 0. Set `CONA_NO_STATS` for benchmarks.

## Adding a new language

1. Grammar crate in Cargo.toml (e.g. `tree-sitter-go`)
2. `lang/mod.rs`: extension in `detect_lang`, language in `language_for`, node
   kinds in `lang/classify.rs` (label, is_container, name_field)
3. Test case in `tests/basic/langs.rs`
4. Language list in README.md ("Languages")
5. If it indexes no symbols (prose/markup/data, or parse-only like
   nix/svelte/vue/r), add it to the `has_callable_symbols` deny-list;
   `non_callable_languages_are_reachable` guards the reverse mistake.

## Known limits

Name-based, not type-resolved: `refs`/`context`/`tree --rank`/`rename`/`dead`
work on identifier names; narrow_by_scope (arity, receiver hints) and the
stack-graphs tier cover common cases, the rest stays `·ambiguous`. Real
resolution = LSP; upstream stack-graphs is archived (2025-09), so weigh an LSP
tier before investing there. Full list: architecture.md "Known limits / roadmap".
