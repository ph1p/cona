# CLAUDE.md — cona

Token-efficient code-navigation CLI for AI agents. Rust + tree-sitter + SQLite.

**Dogfooding rule:** in THIS repo, cona misbehaving is a bug to fix (or a
task to raise with the user), not friction to report. Do NOT append to
`~/.claude/cona-feedback.md` from here — that log is for other projects.

## Build & Test

```sh
cargo build --release        # → target/release/cona
cargo test                   # 411 tests (AR=/usr/bin/ar if Homebrew binutils' GNU ar is on PATH — it breaks the build.rs archives): unit (db, deps, diffmap, editing, entries, fuzzy, gitmap, graph, hook, install, lang, mcp, receiver, resolve, ui) + integration (tests/basic/, incl. MCP handshake)
cd src/resolve-helper && cargo build --release   # → cona-resolve-helper (separate crate, own tree-sitter 0.24 runtime)
```

Deps current (clap 4.6, rusqlite 0.43, tree-sitter 0.26 + grammars 0.24–0.26,
ratatui 0.30, dirs 7, sha2 0.11, ignore 0.4, notify 9; tree-sitter 0.27 blocked:
tree-sitter-perl 1.1.2 hard-depends on runtime 0.26 (`links`), cc held at 1.2 by
tree-sitter-sequel `~1.2`), caret ranges in `Cargo.toml` (no `=` pins),
rustc 1.95. Helper: tree-sitter-rust held at 0.23 — 0.24 renames nodes
`rust.tsg` matches, and every request fails "no TSG rules for language". Supply-chain rule: `Cargo.lock` avoids releases <7 days old — after
`cargo update`, roll back via `cargo update -p <crate> --precise <older>` + `cargo test`.

## Commits & Releases

Conventional Commits mandatory (`feat:`/`fix:`/`refactor:`/`build:`/`ci:`/`chore:`;
`!` or `BREAKING CHANGE:` = major). release-plz, no release PR:
release-plz.yml runs via `workflow_run` only after green CI on main (red CI = no
release; bump commit fires no workflows → no loop) → `release-plz update` commits
bump + CHANGELOG.md to main (`chore: release vX.Y.Z`) → `release-plz release` tags +
GitHub release → explicitly dispatches release.yml (binaries + `cargo publish`, env
`crates-io`) — GITHUB_TOKEN-pushed tags/commits trigger no workflows;
workflow_dispatch is exempt. Optional secret `RELEASE_PLZ_TOKEN` (PAT) overrides.

## Architecture

Full per-module rationale: **`docs/architecture.md`** — read the entry for a
module before you change it. Diagrams: `docs/diagrams/*.yu` (yuhwa, shared
`cona` theme) → `scripts/diagrams.sh` re-renders the SVGs. Map only:

```
src/lib.rs       Module root (binary uses the lib; tests import cona::*)
src/main.rs      Dispatch to commands/* + setup. 6 command groups
                 (nav/inspect/code/history/project/maint).
src/cli.rs       Clap surface (binary-only module): args live ONCE in
                 *Args structs, shared by group AND hidden flat alias.
src/commands/    cmd_* impls: mod.rs (shared helpers + `defaults` = THE limits +
                 the `--path` policy), query/ (one file per read command:
                 tree/outline/find/show/refs/context/diff/grep; rev.rs = outline/grep
                 `--rev`: blobs from git, parsed on the spot, index untouched), mutate.rs
                 (edit/insert/note/rename/replace + write_verified), insight.rs,
                 history.rs, callgraph.rs, stats.rs, mcp_server.rs,
                 learn.rs (failed lookups → fix; feeds SessionStart hints),
                 discover.rs (Claude transcripts → missed cona chances),
                 dead.rs (name-based dead-code candidates)
src/lang/        Language detection + tree-sitter symbol extraction. 30+ langs
                 with symbols, incl. markup (XML/HTML elements named
                 `tag#identity`); refs/grep-only for JSON/Svelte/Astro/Vue/SCSS/…
                 An extension-less script takes its language from the `#!`
                 line (`shebang_lang`): callers use `detect_src` (source in
                 hand, pure) or `detect_file` (reads 128 bytes, extension-less
                 paths only) — bare `detect_lang` is the extension table.
                 mod.rs (detect/parse/extract), classify.rs, names.rs,
                 walk.rs, idents.rs. Semantic identifier search lives here;
                 fail-open textual fallback is ONLY here — never rebuild it
                 elsewhere.
src/indexer.rs   3-phase: walk → parallel parse → one write transaction.
                 EXCLUDED_DIRS + MAX_FILE_BYTES; dot-dirs skipped
                 except SOURCE_DOT_DIRS (.vitepress, .storybook); registered git submodules are
                 walked back in (parse_gitmodules). The SessionStart hook
                 (`index --quiet --session-start`) is UNATTENDED: it refuses
                 $HOME/fs-root outright (exit 0, no context) and takes
                 db::IndexLock so N sessions opening together produce ONE walk,
                 not N. A typed `cona index` still warns-and-indexes and never
                 dedupes — the user asked for a walk. PostToolUse runs
                 `index --quiet --from-hook` (`refresh_from_hook`): reads the
                 payload's tool_input.file_path and refreshes THAT file only
                 (~10ms vs a ~300ms+ walk on every Edit/Write); no named file →
                 full walk. Installer marker stays "index --quiet" (self-heals).
                 `index_unseen` indexes ONE file created since the walk on
                 demand (outline / `file:Sym`), or names why the walk skips it
                 (`skip_reason`) instead of sending the agent to `cona index`.
src/editing.rs   Pure, tested splice logic for edit/rename (CRLF-preserving)
src/graph.rs     In-memory call graph; narrow_by_scope = THE scope policy
src/gitmap.rs    Git mining (churn/co-change/blame), pure parsers + run_git
src/deps.rs      extract_imports + resolve_import; internal import → edge
src/entries.rs   Pure heuristics for entries/tests
src/fuzzy.rs     fuzzy_score — find's fallback ranking
src/search.rs    Pure lexical ranking for `search` (behavior → symbols)
src/diffmap.rs   Pure diff helpers (parse_unified/overlaps/has_uncovered)
src/receiver.rs  Pure receiver-type hint (`x: T`, `T(…)`, `self`) — narrows the
                 `refs T.m` by-name fallback; drops only provably-other types
src/resolve.rs   Optional stack-graphs tier (fail-open), separate helper binary
src/hook/        PreToolUse/PostToolUse/PreCompact hooks (PreCompact answered in
                 main.rs — needs index counts, emits context not a decision;
                 restates the rule because compaction drops the SessionStart
                 block mid-session). PreToolUse redirect = the ONLY
                 permissionDecision (deny); every hint path is additionalContext.
                 Reads arrive in TWO shapes: native Read/Grep, and a shell
                 command line (Codex has no Read/Grep — `cat f`/`sed -n`/`rg`
                 come through as tool_name "Bash"), normalized by classify_shell
                 into the SAME try_read/try_grep. Fail-open: one unrecognised
                 segment passes the whole line. mod.rs (decide_*), shell.rs
                 (classify_shell), intercept.rs (redirected queries),
                 markers.rs (session cadence state)
src/dashboard.rs `cona ui` — ratatui live TUI; tabs overview/index/failures,
                 in-TUI background reindex (`i`, `a` auto)
src/ui.rs        ANSI styling (zero deps) + select/multiselect primitives
src/mcp.rs       MCP framing (stdio JSON-RPC 2.0, pure, tested)
src/install/     install/upgrade/uninstall/agents/doctor; marker-based,
                 idempotent. agents/ (registry.rs roster, select.rs picker,
                 apply.rs install/uninstall), upgrade/ (mod.rs upgrade +
                 auto-update, hooks.rs, binary.rs, install.rs, uninstall.rs),
                 mcp_config.rs, doctor.rs
src/db/          SQLite: per-project DB + global.db (registry/usage/meta).
                 mod.rs (paths/open/meta/IndexLock), usage.rs (logging +
                 savings baseline), stats.rs (aggregates), maint.rs (tidy)
```
## Invariants — DO NOT break

1. `db::project_hash` is FNV-1a and MUST stay stable (test pins
   `07d64e07b49caeb2` for `/x`). Changing it orphans all existing project DBs.
2. Index line numbers are never used blindly. Symbol lookups before line access
   go through `locate_fresh` (locate + is_stale + reindex + re-locate in ONE
   helper) — new commands use it, never rebuild the steps. `context` also
   refreshes caller files, `shape` the files of referenced types.
3. `edit` refuses to write on syntax errors (tree-sitter re-parse) except with
   `--force`. On error the file stays unchanged. Measured against the
   original (`verify_source`): a file the grammar already cannot parse
   (Tailwind v4 CSS) takes an edit that adds no error — refused when the error
   count grows or an error lands in the edited lines (`editing::changed_lines`)
   where there was none. `rename` keeps no baseline (unparsable = `--force`).
4. `locate_symbol` throws on ambiguity with a candidate list — never silently
   picks. Call/selector syntax (`run()`, Swift `theme(named:)`) is stripped
   first (`strip_call_suffix`) — no indexed name holds a `(`. A `::` path
   with no row (`db::file_indexed`, `crate::T::m`) retries as `T.m`, then the
   bare name in files the module path names, then anywhere (`locate_rows`).
   A miss refreshes stale files first (`refresh_stale`) — an edit made
   outside cona must not read as "a local". Escape
   hatches: `Parent.Name`, `--kind`, `file.rs:Name` (path or
   `/`-guarded path suffix — the exact shape the candidate list prints).
   `cmd_show` auto-renders SMALL ambiguities (≤3 candidates, ≤400 total lines,
   `defaults::AUTO_ALL_*`) with an ambiguity banner — showing every candidate
   is not picking one; larger sets still error with the list.
   Test-block labels (kind `test`, `describe("foo")`) and type-extending
   blocks (Rust `impl`, Swift `extension`) never count as a candidate beside a
   real definition (`locate_rows`; they show in `also matched`, `--kind` reaches
   them). `file:Name` also takes extension-less build files (`Makefile:release`,
   `lang::named_build_file`). A total miss names a local declaring the name
   (`local_declarations`) or an enclosing repo's index that has it
   (`db::enclosing_index_with`) before the fuzzy list, and `show` of a name
   defined once outside tests renders that one with a banner + `also matched`
   (`show_sole_non_test`) — every candidate still surfaces; `edit`/`rename`
   keep demanding a narrowed name.
5. Keep output compact: the tool exists to save agent tokens.
6. `agents install/uninstall` is idempotent and marker-based
   (`<!-- cona:begin/end -->`) — NEVER touch foreign file content; invalid
   settings.json → warning, don't overwrite.

## Adding a new language

1. Grammar crate in Cargo.toml (e.g. `tree-sitter-go`)
2. `lang/mod.rs`: extension in `detect_lang`, language in `language_for`, node
   kinds in `lang/classify.rs` (label, is_container, name_field)
3. Test case in `tests/basic/langs.rs`
4. Language lists in README.md ("Languages") and CLAUDE.md (src/lang/ entry)
5. If it indexes no symbols — prose/markup/data, OR a parse-only code language
   with no `classify` arms (nix/svelte/vue/r) — add it to the
   `has_callable_symbols` deny-list in `lang/mod.rs`; otherwise the read-advisory
   hook tells the agent to `cona show <Symbol>` on a file that has no such
   symbols. `non_callable_languages_are_reachable` guards the reverse mistake
   (a deny-list entry `detect_lang` can never return).

## MCP server (`cona mcp`)

Framing in src/mcp.rs (pure, unit-tested); src/commands/mcp_server.rs = tool
schemas (mcp_tools) + dispatch (mcp_call → cmd_*) over ONE connection per
session (WAL makes external reindexes visible; freshness via locate_fresh).
**Progressive disclosure.** tools/list carries only `CORE_TOOLS`
(find/show/refs/outline/tree/grep/context/edit) plus a `more` gate; the other 14
(search/insert/batch_edit/check/impact/callers/callees/path/deps/shape/entries/tests/
note/diff) are disclosed by calling `more`. Schemas are re-sent on EVERY request,
so the full 22 cost ~2.6k tokens per turn whether or not one is called — the
whole set is ~1.7k this way. `all_tools()` is the single source both tiers
filter, so they cannot disagree about a schema. **Disclosure MUST go through
tools/list.** A client can only call what tools/list returned — naming a gated
tool in prose leaves it unreachable ("No such tool available"). So `more` returns
`ToolOut::expanding()`, `serve` flips the connection and emits
`notifications/tools/list_changed` (hence `capabilities.tools.listChanged`), and
tools/list then returns everything with the spent `more` retired. `mcp_call`
still dispatches on name alone, so a client that never re-lists is not broken,
just unable to discover the tail. `more` short-circuits BEFORE the lazy
index open — reflecting over static schemas must not build an index or fail in an
unindexed tree.

Query tools expose optional `limit`/`budget`/`max_depth` knobs (find/refs/grep/
entries: limit; tree/context/shape: budget; path: max_depth) defaulting to the
`defaults` module — same numbers as the CLI flags.

**No outputSchema / structuredContent.** Every tool answers in text only.
Claude Code feeds the model `structuredContent` INSTEAD of the text, and the
JSON rows repeat the file per hit — `refs` measured ~2× the tokens of its text
render (idlegame A/B, 2026-10-20). `tests/basic/mcp.rs` pins its absence.

Tool parity with CLI: find/search/show/refs/outline/tree/grep/context/diff/edit +
batch_edit/insert/check/impact/callers/callees/path/deps/shape/entries/tests/
note (tests/basic/mcp.rs handshake pins parity across BOTH tiers). batch_edit = multiple symbol edits
in ONE call, each syntax-verified; stops at first error (applied edits remain,
progress reported — no silent partial state). edit runs through cmd_edit_code
(replacement as &str — stdin belongs to the protocol). Usage logged `mcp:<tool>`.
SUPPORTED_PROTOCOLS is newest-first and MUST stay so (negotiate_protocol answers
with `[0]` on an unknown request); newest = 2025-11-25, whose additions (`_meta`,
`icons`, `outputSchema`) are all optional, so existing payloads stay valid.
Registration into harness configs is NOT here — it is install-time
(src/install/mcp_config.rs), run by `agents install`/`setup`.

## Plugin (`plugin/`)

ONE directory, TWO harness manifests: `.claude-plugin/plugin.json` (Claude Code)
and `.codex-plugin/plugin.json` (Codex) over a SHARED payload (`skills/`,
`.mcp.json`, `hooks/hooks.json`) — nothing to keep in sync. Marketplace manifests
sit where each CLI looks: `.claude-plugin/marketplace.json` and
`.agents/plugins/marketplace.json`, both at the repo root.
Hook payloads are wire-compatible across both harnesses, so hook/ has NO
per-harness branch; what differs is the tool (Codex ships only a shell — see the
hook/ entry). **The PreToolUse matcher has ONE source**: `hook::PRETOOL_MATCHER`,
joined from `NATIVE_TOOLS` + `SHELL_TOOLS` — the same `SHELL_TOOLS` the
dispatcher matches on, so matcher and dispatcher cannot disagree. The installer
(`specs` in install/agents/apply.rs `claude_hooks`) reads it; `plugin/hooks/hooks.json`
is the one hand-written copy, pinned by
`plugin_hook_matcher_matches_the_installer`. Reinstall reconciles a drifted
matcher, so widening it self-heals existing installs.
**The plugin installs the binary itself**: SessionStart and the `.mcp.json`
`sh -c` launcher both run install.sh (`CONA_NO_SETUP=1` — a hook must never
prompt; output to stderr — stdout is model context / JSON-RPC) when `cona` is
missing, unless `CONA_NO_AUTO_INSTALL`; every hook appends `~/.local/bin` to
PATH. Pinned by `plugin_bootstraps_the_binary`. install.sh on a TTY chains into
`cona setup` (repo) / `setup global` (elsewhere); setup skips indexing $HOME.
Codex specifics that bite: a `local` source is COPIED into
`~/.codex/plugins/cache/<mkt>/<plugin>/<version>/`, so editing the checkout does
nothing until `codex plugin add` runs again (silent — old hooks keep firing);
hooks are hash-trusted (`--dangerously-bypass-hook-trust` skips the prompt once).
Details: docs/architecture.md, user-facing docs: plugin/README.md.

## Setup / uninstall UX

`cona setup` always indexes + (project scope) installs git hooks, then picks
agents. Installing an agent also registers the MCP server wherever that
harness keeps its config (mcp_config.rs) — written with the ABSOLUTE binary
path from agent_exe(). Skipped when the parent dir does not exist (except the project root), and a
failure there warns instead of aborting the install. Claude installs are
plugin-aware (claude_plugin_enabled): an enabled cona plugin (`enabledPlugins`
`cona`/`cona@…`) already ships hooks + skill + MCP, so install never writes
those three and REMOVES copies a plugin-unaware install left ("removed (plugin
has …)", else "skipped …") — one `agents install` is the whole de-dupe; writes
only guide + subagent patches — else every session fires each hook twice and
gets the SessionStart context twice. Scope-aware: the global scope counts only
a plugin in HOME settings (a project-only plugin must not strip the home hooks
other repos use); the project scope counts home OR project settings.
`doctor` flips polarity with the plugin: PRESENT settings
hooks/skill/.mcp.json = duplicate issue (hint: `cona agents install claude
[--global]`),
absent = healthy; plugin counts as hooks_configured for the liveness check. Interactive = no `-y`, no explicit scope arg, TTY → pick_agents shows
ONE ui::multiselect across BOTH scopes (PROJECT + HOME sections via Row::Header,
items pre-checked by `installed() || detected()` — reality first, detection only
as the first-run suggestion; descriptions state the row's state via
AgentName::state_desc, so remove-on-uncheck is visible before enter). **Setup is also the manage surface: unchecking an
installed agent REMOVES it.** pick_agents diffs checked-now vs installed-before
into a per-scope ScopePlan{add,remove}; cmd_setup uninstalls then installs
(still-checked agents are re-installed — idempotent, refreshes stale marker
blocks after a version bump). Non-interactive (`-y`, an explicit
`project|global|all`, or non-TTY) installs every detected agent in the active
scopes and removes NOTHING — there is no checklist to diff against, so nothing
expresses "I want this gone", and `-y` must never delete files under ~/.claude.
Not a special case: the same ScopePlan with an empty `remove` half.
SetupScope still gates which sections/hooks run.
**Every user-facing command prints its OWN title** (banner or `▸ heading`) —
never the dispatch site, never the caller. `cmd_hooks` prints `▸ git hooks`
itself, so `cona hooks` and setup's section both get it and a third caller
cannot forget it.
`cona uninstall` mirrors this: interactive (no `-y`, TTY) → ui::multiselect of
agents/binary/data (a UninstallPlan); non-interactive/`-y` → full teardown
(agents + binary), `~/.cona` only with `--purge`. Data removal is always
confirmed separately (irreversible). remove_all_agents/remove_binary are the
shared executors. `cona install` ends with print_next_steps(); install.sh's
binary-download path prints its own next-steps heredoc — keep the two in sync.

## Known limits / roadmap

- `refs`/`context`/`tree --rank` are semantic (identifier nodes) but name-based
  — no real type resolution. narrow_by_scope handles common cases; rest stays
  `·ambiguous`. Full resolution = LSP integration. `tree --rank` counts only
  importable symbols (JS/TS `export`, Rust `pub`) outside tests, and JS/TS
  fan-in only in files that import the name. Rust skips `x.name` (methods,
  fields); same-named locals (`let ok`) still count.
- Unsupported languages fall back to textual word-boundary scan (fail-open,
  matches strings/comments there).
- Token estimate = 4 chars ≈ 1 token (heuristic, trend metric).
- Git submodules are indexed as part of the parent project (one DB), not as
  separate projects — a submodule shared by two repos is indexed twice.
  Unregistered nested repos (a `.git` with no `.gitmodules` entry) stay skipped.
- `--path` (CLI) is a shell path: resolved CWD-relative at the clap boundary
  (`commands::repo_relative`; a path that only exists from an ancestor of the
  CWD — nearest first, root last — keeps that reading; `.` = the CWD, so at the
  root no filter). A file path (grep `--path`, `outline`, `show f:N`) naming no
  indexed file whose BASENAME is unique in the index answers from that file
  with a `note:` (`sole_file_named`) — one dir off, not a different file. MCP paths stay root-relative. It resolves
  directory-vs-prefix by stat-ing the filter, so a filter that
  names a dir which no longer exists on disk degrades to the prefix reading.
- `grep` matches literally by DEFAULT, regex only on `--regex`/`-e`/`-E`. An
  invalid regex alternation (`fn f(|fn g`) keeps the branches that parse and
  escapes the rest (`salvage_branches`, `note:`); a single invalid branch still
  errors. `grep -- PAT --path X` hoists grep's flags back before `--`
  (`hoist_grep_flags`). Literal is
  the default because `foo.bar`/`Vec<T>` are ordinary code — reinterpreting them
  would change what existing queries mean. `regex` is a direct dependency at
  zero cost: it was already in `Cargo.lock` via `tree-sitter` (`cargo tree -i
  regex`), so it adds no crates and ~32 KB of binary. A regex is matched
  in-process by the `regex` crate; under `--include-deps` rg/grep get the
  matching flag so their file list agrees. Exception that keeps the default:
  ZERO literal hits on a regex-looking pattern retry once as a regex, with a
  `note:` line — 30% of empty greps were `\b`/`\.`/`.*` written for a regex.
  `regex_intent` is the ONE test for that. An empty `\|` branch (`\| *tee`) is
  a literal pipe, never a match-all; `\\|` (escaped backslash) never splits —
  `bre_branches` is the ONE splitter. `--exclude-path` and
  `-w`/`-o`/`--no-tests`/`--full-lines`
  are plain filters; a miss under `--path` prints a one-line `— elsewhere:`
  summary (`--strict-path` off). An empty answer while the index lists files
  that no longer exist re-indexes once and retries — never a false "no matches"
  (`rewalk_if_vanished` + `STALE_NOTE`; `refs` and `find` do the same on an
  empty answer, `dead` checks up front).
  `grep A B` where B is a bare identifier naming nothing on disk searches
  `A\|B` (`split_positionals`, `note:` line) — agents mean either name.
- `edit --file` (alias `--from`) names the NEW code. Naming the indexed file
  that defines the symbol is the recurring slip: refused with the pipe form
  (or, with piped stdin, stdin is used + a `note:`). Never splice it in.
- Hook redirects never fire on a file with uncommitted changes, on a
  non-callable file under `NON_CALLABLE_REDIRECT_FACTOR`× the limit, or on a
  grep for an identifier the index has no symbol for (→ `cona grep` advice).
- `dead` skips framework entry files (`EntryClass::Framework`, from
  `entries::is_framework_entry_path`: Next app/pages router,
  middleware/instrumentation; `entries` lists them as api) and default exports of modules
  loaded by `import("…")` — name-based reachability cannot see either. JS/TS
  object-literal methods (kind `member`, set by the walker) whose container is
  no indexed symbol (`export default { setup() {} }`,
  an options object passed inline) are skipped too (`anonymous_member`): they
  are reached through the object, never by name. Members of a NAMED object
  (`const cfg = { boot() {} }`, `object_member`) count the object's name as a
  use too — callers hold the object (`run(cfg)`); an unused object is reported
  together with its members.
- Shebang detection needs the file on disk; `diff` asks the index instead for
  a deleted extension-less script (`is_code`). A `grep -e '--flag'` slip (clap
  reads the pattern as a repeated flag) is answered by `dash_pattern_hint` in
  main.rs with the `-- '<pattern>'` form.
- `rename` semantic (identifier positions) but name-based: collision guard +
  syntax verify + all-or-nothing rollback; unparsable files only with --force.
- `deps`: internal imports → edges; external packages counted + listed but not
  resolved into a real graph (no versions/transitive); std invisible.
- `callees`/`path` follow call positions only: callbacks (`map(f)`) create no
  callee edge (caller side sees them).
- Arity disambiguation (rule 4 in narrow_by_scope, SHIPPED) separates same-named
  defs of differing param count. Receiver-type hints (receiver.rs, SHIPPED)
  narrow the `refs T.m` fallback when no site names T, and are rule 0 of
  narrow_by_scope for `context` callees (the only caller holding the site's
  line); the call graph (callers/callees/path) has no line text, so no receiver
  rule there. Real `x.foo()` type resolution = LSP.
- stack-graphs tier (resolve.rs, SHIPPED — details in Architecture) separates
  same-arity same-named defs. Open subtleties: (line,name) addressing can't
  separate two same-name calls on ONE line; rust.tsg covers inherent methods
  with `let x = T{..}`/`T::ctor()` typing — no traits/generics/macros/path
  resolution (fail-open → empty defs); `use` imports best-effort. Semantic
  filtering of refs = follow-up. Upstream stack-graphs archived 2025-09 —
  weigh an LSP tier before investing further.

## Statistics schema (global.db)

`usage(ts, project, cmd, ms, results, tokens_out, tokens_saved, detail, outcome)` —
every query logs via `db::log_usage`/`log_usage_detail`. `tokens_saved` =
baseline − actual output, clamped ≥0. Baseline = **grep-then-Read** model
(`db::baseline_tokens`): grep pass (≈free) + targeted Read window
(±`READ_PAD_LINES`=40, overlapping windows merged) per hit, capped at whole
file — NOT whole file per hit (that inflated symbol-scoped show/refs/grep
2–3×). show/refs/grep pass hit lines through it; context/diff keep whole-file
for the extra files they force open (you'd genuinely reopen those). Each
`cmd_*` computes baseline inline from line lengths its scan already holds,
returns `(String, i64)`. `detail` = query target (symbol/file) for top-target
aggregation; added via guarded migration (`ALTER TABLE … ADD COLUMN`,
`column_exists`). Hook logs redirected reads as `cmd = "hook:read-block"`,
greps as `"hook:grep-block"`, and the advisory (non-blocking) outcomes as
`"hook:read-advise"` (mid-size ≥`CONA_ADVISE_MIN_LINES`, repeat read of a
path already read this session, or the yield on a retried denied read),
`"hook:grep-advise"` (broad grep whose output is already bounded — `-l`/`-c`/
context flags), `"hook:grep-literal"` (broad grep for a non-identifier
pattern — class name, string, regex — pointed at `cona grep`), `"hook:read-streak"` (every `CONA_READ_STREAK`-th full read in
one session), `"hook:partial-streak"` (every `CONA_PARTIAL_STREAK`-th narrow
slice of ONE indexed callable file in a session, default 3, 0 = off — its own
`partials` marker kind so a slice neither marks the file "already read" nor
moves the full-read counter), `"hook:grep-single-file"` (broad identifier grep
scoped to one file) and `"hook:read-nudge"` / `"hook:grep-nudge"` (unindexed repo;
first eligible event per session, repeats every `CONA_NUDGE_EVERY` suppressed
ones, default 10, 0 = never) — all count lines with
`tokens_saved = 0` (saving credited to the follow-up query, else
double-counting). `cmd_grep` and `scan_ref_sites` prefilter the INDEXED file
list in-process (`prefilter_indexed`, parallel, `Matcher::matches_text`) —
no rg spawn or tree walk (~12ms off every grep/refs/context); rg/grep only
serve `--include-deps` (outside the index). Hit labeling stays with the index. `db::is_maintenance_cmd` (index/edit/rename/note/hook:*)
separates maintenance from query lines; `stats` + TUI show maintenance as
compact one-liners under the query table, never in savings columns. Aggregate
helpers (totals/per_command/top_targets/recent/savings_series) feed both
`stats` and the `ui` dashboard.
<!-- cona:begin -->
## cona — code navigation (use FIRST, not as fallback)

In a cona-indexed repo, cona IS how you read and search code. It reads one
symbol instead of a whole file and searches only indexed code (no deps, no
build output), so it replaces the generic read-the-file / grep-the-tree habit:

- Need ONE function/class/method → `cona show <Sym>`, or `cona context <Sym>`
  for source + callees + call sites. Do not read a whole file for one symbol.
- Searching for an identifier (definition, call site, usage) →
  `cona grep <name>` / `cona refs <Name>`. Do not run plain grep/rg over
  source trees for identifiers.
- Opening an unfamiliar file → `cona outline <file>` first; read the full
  file only if the outline shows you truly need every line.
- Orienting in an unknown repo → `cona tree --rank`.

Whole-file reads are for files you are about to rewrite, unindexed files, and
non-code (docs, configs, data). `cona edit <Sym>` writes syntax-verified;
`cona replace <file> OLD NEW [OLD NEW …]` makes several text edits in one file
(each OLD unique, all-or-nothing) — not sed/python.

`<Sym>` = `Name`, `Parent.Name`, or `file.rs:Name` — quote paths with `[`
(`'app/[id]/page.tsx:Name'`), the shell globs them. Index auto-refreshes;
`cona index` (~1s) if a repo isn't indexed yet. In a sandbox where `~/.cona`
is not writable, cona falls back to temporary storage; set `CONA_DATA_DIR` when
you need a persistent index. Use `--read-only` to inspect an existing index
without writing code, indexes, or usage stats.

Too many hits? `--path <dir|file>` scopes `find`/`refs`/`grep`/`tree`/`show`.
Ambiguous name? `cona show <Sym> --all` prints every definition instead of
erroring. `cona grep` is full-text over indexed files — string literals, JSX
tags, CSS classes, comments too — and matches literally (`a\|b` = either);
`--regex` for a real regex; `-C 3` prints context lines, so `cona grep X --path f -C 3`
replaces `grep -n X f` + `sed -n` range reads; `cona show f:40-80` prints a
line range. `-l`/`-c` list matching files / counts. Batch: `show A B`,
`refs A B`, `outline f1 f2`, `find A B`. Go methods are `Type.Method`.

Everything else — `context` `impact` `diff` `deps` `callers` `tests` `dead`
`blame` `insert` `rename` `note` `check` — is listed in `cona --help`, with details per
group (`cona nav --help`, `inspect`, `code`, `history`, `project`, `maint`).
<!-- cona:end -->
`outcome` ('' ok / `empty` / `miss` / `ambiguous` / `error`, guarded
migration, index `usage_project_ts`; a scoped grep miss that lists hits
`— elsewhere:` answered → '') feeds `stats`' failed column and
`cona learn` (recurring failures + closest name / qualified forms; ≥2× in
30d with a concrete fix → ≤3 lines in the SessionStart context). The same
log feeds `hot_symbols`: answered show/context/refs on ≥2 distinct days in
30d, re-resolved against the current index → ≤5 "kept coming back to" lines
(days rank, not count — one looping session is not a hub). SessionStart also
lists the 3 newest notes (or, while there are none, a one-line `cona note`
nudge); `rename` carries notes along (`notes_rekey`).
`hook_conversion` = share of hook hints followed by a cona query in the same
project within `CONVERSION_WINDOW_SECS` (time-correlated, not session-exact).
Orientation baseline (`tree`) is capped at `ORIENT_BASELINE_CAP` (20k) via
`db::orient_baseline`; `SAVED_SUM` applies the same cap retroactively to old
rows in every aggregate. `find` claims 0 (it replaces only the
grep pass; the Read is the follow-up show's) — `SAVED_SUM` zeroes old find
rows too. `log_usage_outcome` drops a row whose project+cmd+detail was logged
within `REPEAT_WINDOW_SECS` (benchmark loops) and logs nothing under
`CONA_NO_STATS` (set it for benchmark runs). `stats --daily/--weekly` = `savings_series`.
`cona discover` reads `~/.claude/projects/<dir>/**/*.jsonl` (read-only, never
logged elsewhere) and reports full code reads cona could have answered.
