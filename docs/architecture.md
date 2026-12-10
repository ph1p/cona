# cona — architecture

Per-module design rationale and the non-obvious constraints behind it.
Invariants, build/test, and release rules live in CLAUDE.md.

## Overview

![How cona works](diagrams/how-it-works.svg)

Four moving parts, one binary:

| Part | Modules | Job |
| ---- | ------- | --- |
| Entry points | `cli.rs` + `main.rs`, `commands/mcp_server.rs` + `mcp.rs`, `hook/` | Turn a CLI call, an MCP `tools/call` or a hook payload into ONE `cmd_*` call. No entry point has logic of its own. |
| Query engine | `commands/`, `graph.rs`, `search.rs`, `resolve.rs` | Answer by symbol. Every line-number access goes through `locate_fresh` (invariant 2). |
| Indexer | `indexer.rs`, `lang/`, `deps.rs` | walk → parallel tree-sitter parse → one write transaction. Also re-parses a single stale file on demand. |
| Storage + measurement | `db/`, `commands/stats.rs`, `dashboard.rs`, `commands/learn.rs` | Per-project index + `global.db` (registry, usage log). Usage feeds `stats`, `ui`, `learn` and the SessionStart hints. |

A single redirected read, end to end. The hook turns a 688-line `Read` into a
deny that names the right symbol; the follow-up `show` checks freshness,
re-parses the file if needed, and returns 58 lines:

![One lookup, end to end](diagrams/lookup.svg)

Diagram sources and the shared theme live in [`diagrams/`](diagrams/README.md).

## Module reference

```
src/lib.rs       Module root (binary uses the lib; tests import cona::*)
src/main.rs      Dispatch to commands/* (+ cmd_setup); clap surface lives in
                 src/cli.rs (binary-only module). 6 command groups
                 (nav/inspect/code/history/project/maint, one
                 subcommand enum each) = canonical grouped --help. Args live ONCE
                 in *Args structs (clap::Args, in cli.rs), shared by group AND flat alias;
                 every flat shorthand (`cona show …`) kept as hidden alias
                 (backward compat + fewer agent tokens). run() matches Cmd
                 directly; grouped + flat share ONE body via or-pattern — no
                 second dispatch enum. hooks/agents take IntegrationAction
                 (ValueEnum), not a raw String.
src/commands/    cmd_* implementations, split by concern:
                 mod.rs   shared: open_indexed/finish/jout/BudgetOut/locate_*/
                          render_symbol_body/scan_ref_sites/ENCLOSING_SYMBOL_SQL;
                          `defaults` module = THE per-command limits/budgets,
                          used by clap default_value_t AND the MCP fallbacks
                          (MCP query tools expose them as optional limit/
                          budget/max_depth args; unset = the same default).
                          path_ok/path_matches_in/path_matches_dir = THE `--path`
                          policy (find/refs/grep/tree). Directory and prefix
                          readings CONFLICT — `--path src/commands` must exclude
                          `src/commands_old.rs`, `--path src/comm` must include
                          `src/commands/query/`; identical string shape,
                          opposite answers. No lexical rule separates them, so
                          path_matches_in asks the filesystem (is_dir) and
                          path_matches_dir (pure, tested) takes the answer as
                          `dir_filter`: real dir → `/`-boundary only, partial
                          name → prefix. locate_all = every candidate for
                          `show --all` (lists, never picks — invariant 4)
                 query/   tree/outline (dir arg → points at `tree --path`)/find
                          (--path over-fetches so the SQL LIMIT can't clip
                          in-scope rows before the Rust filter; empty-but-exists-
                          elsewhere says so instead of falling through to fuzzy)/
                          show (multi-symbol; --sig = index-only signature peek,
                          no body read; --all = all candidates; a file arg
                          outlines it — a bare name/suffix too, via
                          files_named, ambiguity listed never picked)/refs/context (--no-tests filters at
                          COLLECTION time — the caller cap is first-come, so
                          post-filtering would let test fns crowd out real
                          callers; hidden count disclosed)/diff/grep.
                          Matcher = THE grep line-matching rule: literal by
                          default (`foo.bar` is code, not a pattern), regex on
                          `--regex`/`-e`; Matcher::literal for identifier
                          callers (scan_ref_sites) where regex is never right.
                          Matcher::build adds `-w` (word edges only where the
                          pattern starts/ends in a word char); regex_intent is
                          the ONE "was this written as a regex" test (zero-hit
                          retry + miss wording). cmd_grep wraps grep_once: an
                          empty answer while the index lists files that no
                          longer exist re-indexes once and retries (`note:`),
                          so a stale file list is never reported as "no
                          matches". A miss under `--path` prints a one-line
                          `— elsewhere:` summary (`--strict-path` = off).
                          show: `Sym:A-B` (symbol_range) slices one symbol —
                          absolute file lines, or symbol-relative when the
                          range lies wholly above it (banner says which);
                          `--raw` = bare source for piping. outline of a
                          symbol-less file (barrel) prints it whole (≤60
                          lines) or its export lines (`symbolless`). refs on
                          `T.m` with zero resolved sites falls back to `m` by
                          name with an `·ambiguous` banner; sites whose
                          receiver provably has ANOTHER type defining its own
                          `m` (receiver.rs) are left out, counted in the banner.
                          rev.rs: grep/outline `--rev` — ls-tree + ONE
                          `cat-file --batch`, blobs parsed on the spot (no
                          index rows, so locate_fresh does not apply); same
                          Matcher, regex_intent retry, scope filters and
                          render_rows/render_context_blocks as the indexed path.
                          prefilter_indexed narrows the indexed files
                          in-process (Matcher::matches_text = a per-file
                          SUPERSET of per-line matching; regex stays per line
                          so `^` keeps its meaning). rg/grep run only for
                          --include-deps, where prefilter_flag keeps them
                          reading the pattern the SAME way — a disagreeing
                          prefilter drops files holding real matches. Invalid regex = error, never a
                          silent literal fallback. Zero LITERAL hits on a
                          regex-looking pattern (`\b`, `.*`, `a|b`) retry it
                          as a regex in-process and say so in a `note:` line
                          — agents rarely retry an empty grep themselves;
                          literal hits always win, so no existing query
                          changes meaning. Still zero → names the plain part
                          (`regexish_literal`, shell-quoted). BRE `a\|b` whose
                          branches carry other escapes compiles as a regex
                          (`\.x\|\by`), else stays literal branches
                          context --edit is separate from the unchanged default
                          renderer. Atomic bodies, selected types/constants and
                          small helpers, representative reference excerpts and
                          shared depth-2 test evidence pay for their entire
                          serialized envelope. Selection caps: 96 identifiers,
                          16 dependency blocks, 8 caller excerpts. Byte/4 is
                          an estimate, not a tokenizer; below the minimum
                          omission + show-selector envelope is an error.
                          diff --impact similarly leaves default diff alone:
                          resolves one Git revision, maps both old/new hunks
                          against parsed sources, pairs only unique same-file
                          qualified names/kinds, retains explicit deletions and
                          module changes. One shared depth-2 selector/graph
                          serves at most 32 targets and 100 callers/tests.
                          Whole-output budgeting removes atomic evidence rows
                          with an omission flag. No inferred rename identity or
                          claim that an impacted name represents a failure.
                 mutate.rs edit / edit --range / insert (--before/--after <Sym>
                          OR --at <file> <line>, incl. new/empty file) / note /
                          rename / replace (OLD NEW pairs in one file,
                          editing::replace_pairs: in order, each OLD unique
                          unless --all, one verify, all-or-nothing; pairs via
                          argv or a JSON array on stdin for multi-line text).
                          write_verified = THE shared syntax-verify +
                          write gate for all edit paths (invariant 3)
                          and verify_source supplies rename's same syntax rule.
                          Mutations exclusively create short sibling stages
                          (create_new, bounded retries); guards delete only owned,
                          unconsumed stages. Existing permissions are preserved;
                          stage writes/permission failures leave sources intact.
                          Rename validates indexed paths/readability before
                          refresh_candidate_files, then resolves identity and
                          collisions against refreshed indexed candidates (not
                          newly created unindexed files). Force bypasses collision,
                          syntax and textual-fallback refusal, never I/O safety.
                          commit_changes stages replacements AND recovery copies
                          before any swap, compares live bytes with planned
                          originals, then atomically replaces one sibling at a
                          time. All commit errors use best-effort recovery of
                          earlier swaps; the failing swap never truncates its
                          source. Failed recovery retains/names original backups
                          and reports actual restoration counts. Observed edits
                          during commit/recovery are refused, but checks are
                          optimistic, not cross-process locking or protection
                          against hostile parent-directory replacement. This is
                          NOT crash-atomic across files. Notes and reindex run
                          after source commit; their failures explicitly report
                          already committed sources rather than promise rollback.
                 insight.rs entries/tests/shape/deps/check/impact (check =
                          syntax_errors as command; impact = refs+callers+tests+
                          blame in ONE pack)
                 test_selection.rs shared typed static test evidence for
                          tests/context --edit/diff --impact. Depth 1 retains
                          direct identifier references; opt-in depths build one
                          graph and reverse adjacency, then breadth-first walk
                          in memory with cycle protection. Depth is capped at
                          8. Every returned path is evidence of a name-based
                          relationship, not execution coverage. Deleted-name
                          lookup marks initial edges ambiguous. Batch consumers
                          reuse TestSelector rather than rebuilding per node.
                          refresh_candidate_files is the shared pre-selection
                          freshness gate for tests, editing context and graphs:
                          refresh every indexed candidate before counting or
                          narrowing names, prune confirmed missing files only
                          when writable, and refuse any remaining stale data.
                          Read-only queries must error rather than combine live
                          references with stale symbol identities. Fresh queries
                          pay a metadata sweep, not a full parse or tree walk.
                 history.rs blame/hot/coupling
                 callgraph.rs callers/callees/path + build_graph
                 stats.rs, mcp_server.rs (mcp_tools/mcp_call/cmd_mcp)
                 learn.rs `learn` (usage.outcome ≠ '' grouped → fix:
                          resolves now / closest (fuzzy) / qualified forms) +
                          learned_hints for SessionStart; hot_symbols
                          (db::hot_targets: answered show/context/refs on ≥2
                          days in 30d, split + re-resolved against the CURRENT
                          index, ambiguous skipped) = the "kept coming back
                          to" SessionStart block, ≤5 lines
                 discover.rs `discover` (Claude transcripts: tool_use paired
                          with tool_result; shell lines classified per segment
                          via hook::classify_command; full reads of callable
                          files priced against outline + median symbol span)
                 dead.rs `dead` (candidates = callable/type kinds minus tests,
                          generated files, main/test entries, implicit hooks
                          (dunder, override/@objc/#[test]…), methods of trait
                          impls/protocol extensions; uses = ident_counts_members
                          over EVERY indexed file minus that file's own defs,
                          + Rust `{NAME}` format args; split prod vs tests.
                          Name-based → errs alive; bash skipped (calls are
                          `word` nodes). CLI-only — no MCP schema cost)
src/lang/        Language detection + tree-sitter symbol extraction: mod.rs
                 (detect_lang/language_for/parse/extract_symbols), classify.rs
                 (node-kind table), names.rs (naming heuristics), walk.rs
                 (symbol walk), idents.rs (identifier scan).
                 Extension-less scripts: `shebang_lang` maps the `#!` line
                 (env flags/assignments skipped, version suffix stripped) to a
                 language. `detect_src(path, src)` is the pure form for sites
                 holding the source; `detect_file(abs, rel)` reads 128 bytes
                 and only for a basename without a `.`, so the walk pays one
                 small read per extension-less file and nothing else. No
                 schema change — the next walk simply stops skipping them.
                 Symbols: Rust, Python, JS/TS/TSX, Go, Java, C, C++, CSS, Ruby,
                 PHP, C#, Kotlin, Swift, Bash, Lua, Scala, Elixir, Dart, TOML,
                 YAML, Markdown, Zig, Haskell, OCaml, Julia, PowerShell, ObjC,
                 Protobuf, SQL, Perl, HCL/Terraform, Makefile, Dockerfile.
                 Refs/grep only (no symbols): JSON/HTML/Nix/Svelte/Vue/R/XML/
                 GraphQL. Name sentinels in node_name: FIRST_CHILD (CSS selector,
                 Bash word, TOML key, PowerShell/ObjC/Proto), DEF_CALL (Elixir —
                 everything is a `call`, name = def/defp/defmodule arg), HEADING
                 (Markdown), DOCKER_FROM (stage = AS alias, else image_spec),
                 HCL_BLOCK (everything is a `block`; name = type + string labels
                 via `.` in Terraform's reference form: aws_instance.web,
                 var.region, module.vpc; `locals` entries = local.x via
                 HCL_LOCAL), NESTED (name is a
                 known descendant kind behind wrappers — OCaml bindings, Julia
                 signature/type_head, SQL object_reference, Perl package_name,
                 ObjC method, Makefile target; per-language in nested_name).
                 JS/TS extras (walk.rs): declarative object-literal members
                 (`executors.update`, `useStore.reorder`, nested via
                 `Parent.key`) — only when every ancestor up to program/return
                 is declarative (object/pair/call/arrow/declarator/export/as/
                 satisfies…), so callback bags inside function bodies stay out;
                 function values get kind `prop` (key-dispatched → `dead` skips
                 them). A method written in an object literal (`{ boot() {} }`)
                 is kind `member`, a class method stays `method` — the walker
                 knows the parent node, so `dead` need not look the container
                 up. describe/it/test(+.only/.skip…) blocks with a literal
                 title → kind `test`, qualified `outer.inner`; `find` sorts
                 them after definitions. EXTRACT_VERSION 6 re-parses old rows.
                 Makefile+Dockerfile detected via basename (Dockerfile also
                 Dockerfile.<flavour>/<name>.dockerfile/Containerfile).
                 Vue+Dockerfile grammars vendored (vendor/*, build.rs + cc) —
                 their crates.io crates pin an incompatible tree-sitter runtime
                 (C symbol collision); bound via extern "C".
                 Swift properties: static/class ones and computed instance
                 ones (`var x: T { … }`) are `Type.name` symbols; stored
                 instance properties stay fields (swift_type_property).
                 Swift sources are masked length-preserving before parse:
                 `#if` lines blanked; on a broken parse only, `open.x`
                 receivers retried as `_pen.x` (grammar reads `open` as the
                 access modifier and ERRORs the whole file).
                 Kotlin/Swift: interface/struct/enum collapse to
                 class_declaration → label "class". C/C++: node_name drills into
                 nested declarators; needs_body filters bare struct refs.
                 Semantic identifier search (identifier nodes only — strings/
                 comments never match): ref_lines() (refs + context caller),
                 idents_in_range() (context callees), ident_counts() (tree
                 --rank). Fail-open fallback (unparsable → textual scan via
                 each_ident_token) lives ONLY here — never rebuild elsewhere.
src/indexer.rs   3-phase: walk → parallel parse → one write transaction.
                 EXCLUDED_DIRS (node_modules/target/… pruned even without git) +
                 MAX_FILE_BYTES (512 KB) keep index small. watch_project
                 (`index --watch`, notify, 300ms debounce) runs through
                 index_project — the ONE write path.
                 PostToolUse runs `index --quiet --from-hook`
                 (refresh_from_hook): the edited file from the payload only,
                 stale-checked; no file named → full walk.
                 SessionStart runs `index --quiet --session-start`, the
                 UNATTENDED variant: it refuses $HOME and the fs root outright
                 (exit 0, no context — a session opened in ~ must not walk the
                 whole home dir) and takes db::IndexLock so N sessions opening
                 at once produce ONE walk, not N. A typed `cona index` still
                 warns-and-indexes and never dedupes — the user asked for it.
                 Git submodules: `ignore` treats a nested `.git` as a separate
                 repo and walks none of it, so submodule source is invisible to
                 find/refs/grep. parse_gitmodules (pure, tested) reads the
                 `path =` declarations from `.gitmodules`, submodule_dirs keeps
                 the ones that exist, each becomes an extra WalkBuilder root,
                 and filter_entry whitelists those prefixes so EXCLUDED_DIRS
                 cannot prune them (the common checkout dir is `vendor/`, which
                 IS in the list). Declared paths are filtered for absolute and
                 `..` components — .gitmodules is repo content, not trusted
                 input, and must not aim the walker outside the root.
src/editing.rs   splice_lines/splice_insert/apply_renames — pure, tested splice
                 logic for edit/rename (CRLF-preserving, right-to-left per line).
                 splice_insert_spaced = insert's variant: pads the new code
                 with one blank line on each side that lacks one (none after
                 an opener `{([:` or before a closer `})]`), built in one pass over join_lines (splice_insert trims
                 trailing newlines, so padding can't ride on it).
                 join_lines = shared tail assembly; a source with no final
                 newline keeps that state (no spurious EOF-newline diff flip)
src/graph.rs     In-memory call graph (one pass over all files): callers_of/
                 callees_of/path. Name-based. narrow_by_scope = THE scope
                 preference policy (used by prefer_scope AND cmd_context): on
                 multiple defs ONE candidate wins (0) the call's receiver
                 type when receiver.rs proves it (context only — it holds the
                 site's line), (1) same parent scope, (2)
                 same file, (3) same directory, (4) matching arity (call arg
                 count == declared param count; methods minus implicit receiver,
                 first_param_is_receiver in lang/mod.rs) — each rule fires ONLY on
                 exactly one survivor, never guessing among equals. Signals in
                 struct Candidate; first_unique is the shared ordered policy.
                 Reverse references summarize parent/file/directory groups once
                 per name's ORIGINAL definition pool, borrowing snapshot keys.
                 Unique winners avoid per-use candidate scans/clones; failed
                 rules still consult the full pool, and unresolved ambiguity
                 retains every eligible edge. Summaries live only during one
                 reverse adjacency build, never across queries. Arity is unknown
                 for reverse references; callee pools keep generic narrowing.
                 Arg count via call_node_of/arg_count_of
                 (lang/idents.rs), param count via param_count. Callee EDGES only from
                 call positions (fn call/method call/macro) — locals create no
                 false edges. `uses` (caller side) keeps ALL occurrences (types,
                 callbacks). Residual ambiguity → ·ambiguous
src/gitmap.rs    Git mining, pure parser + run_git: parse_numstat/churn/
                 co_change (hot/coupling), parse_log_headers for blame
                 (git log -L, \x01-marked headers, diff hunks skipped)
src/deps.rs      extract_imports (line-based, fail-open; multi-line Rust use,
                 expand_use_tree for nested brace groups) + resolve_import
                 (rust crate::/self::/super::/own crate via
                 crate_names_from_manifests; python absolute/relative; js
                 relative with extension swap + index.*). Internal import →
                 edge. external_name mirrors the resolve_* skip logic:
                 unresolvable → external package name (rust first segment minus
                 std/core/alloc/crate/self/super/self_crates; python/js
                 top-level, js scoped @scope/name); cmd_deps counts 1× per
                 importing file, local module names filtered → "── external
                 deps ──". mutual_pairs = cycle signal
src/entries.rs   Pure heuristics for entries/tests: entry_class (main/api/test),
                 is_test_path/is_test_symbol (all-language conventions),
                 is_generated_path (codegen/minified/lockfiles — grep folds
                 them into a `note:`, dead skips them)
src/search.rs    Pure lexical behavior ranking: Unicode alphanumeric tokens split
                 snake/camel/acronym boundaries; query stopwords (English glue
                 + declaration keywords fn/func/struct/…) removed except
                 whole-query exact names. Presence weights name/signature/docs/
                 body = 80/30/20/10, distinct-term coverage bonus 200 each +
                 500 for all terms, exact-name bonus 100000. A query word of
                 3+ chars also matches as a word PREFIX at half weight
                 (`rel` → `relative`: agents abbreviate guessed names). Term
                 RARITY scales a term's field + coverage weight: substring
                 count over all symbol names (`LIKE`, so `can` counts `canvas`),
                 full weight at ≤1 in 500 names, floor 10%, off below 200
                 symbols (small repos/tests rank unweighted) — replaces a
                 hand-kept generic-verb list. No in-field term frequency,
                 stemming, synonyms or semantic identity — embeddings were
                 weighed and rejected (model size, index time, no reliable
                 "none"); lexical evidence first.
                 Query terms cap at32. `Query` is parsed once per scan
                 (lowercased query, terms, needles, rarity). `Needles` = one
                 case-insensitive regex over all query words (`any_of`, shared
                 with grep's `a\|b` literal branches): files, symbols (name/sig
                 /its source span) and fields it rejects are skipped before word
                 sets are built (every token is a lowercase run of its text, so
                 the skip is exact) — the scan's main cost.
                 MISSES: `commands::closest_rows(name, words)` is the ONE
                 ranking for show/refs/grep/find misses — fuzzy hits that
                 CONTAIN the name, then lexical rows (`query::lexical_closest`,
                 non-strict scan: stale files skipped, no excerpt work) sharing
                 its words, then the remaining fuzzy (bare subsequence) hits —
                 on a 100k-symbol index a subsequence threads through any long
                 name, so it only fills leftover slots. Deduped by location.
                 `closest_symbols` renders `qualified  path:start[  (reason)]`;
                 `find` renders fuzzy hits as its full row. An identifier query
                 (no whitespace, `Query.ident`) pays coverage by the field a
                 term hit, so a body naming every word of a guessed name does
                 not outrank a symbol named after two; prose keeps flat
                 coverage. Hence `lexical_closest` tries a `name_pass` first
                 for an identifier (names + signatures straight from the
                 index, no file reads) and scans bodies only when names fill
                 fewer than the asked rows — common words (`load`, `file`) hit
                 thousands of files on a large repo (~1s → ~0.3s, aseprite). grep runs it index-wide only (not under --path /
                 --include-deps), with `guess_terms` (grep.rs, over
                 `regex_fragments`, shared with `regexish_literal`) turning a
                 non-name pattern (`fn rel_\|fn to_rel`) into words — ~40% of
                 empty greps were multi-name guesses. `learn` keeps a bare
                 `fuzzy::rank` (needs the name, not a row).
                 query/search.rs stats + reads + prefilters indexed files in
                 parallel (one stat vs the stored mtime/size; a mismatch
                 reindexes), assigns nested body lines to the smallest symbol span,
                 and reads up to24 contiguous leading comment lines as docs
                 (heuristic). Stable ties use file/start/qualified/end, then
                 encounter order for identical keys. A worst-first heap retains
                 only limit.min(100) hits; selectors/excerpt evidence are built
                 only for candidates entering that prefix. File line lengths
                 are shared by retained hits plus the active scanned file and
                 freed when its last hit is displaced; savings still merge the
                 final displayed sites per file. Limit0 retains nothing but
                 still scans/refreshes and reports whether any match existed.
                 Ranking scans scoped indexed source, not a persistent full-text index;
                 cost scales with source bytes and overlapping symbol spans.
                 Excerpts/signatures/reasons cap at240 characters, results at100
                 plus a conservative512KB aggregate display-size guard. Selectors
                 are never truncated. CLI default10 is shared with disclosed MCP.
src/fuzzy.rs     fuzzy_score — fallback ranking for find when exact+LIKE empty
src/diffmap.rs   Pure, tested diff helpers for diff: parse_unified (git hunks →
                 line ranges), overlaps, has_uncovered (keep container when its
                 own lines changed)
src/receiver.rs  Pure, textual receiver-type hint for the `refs T.m` fallback:
                 site_type reads `T(…).m`, `new T(…).m`, `T.m`, `self`/`this`
                 (= enclosing type) and `x: T` / `x = T(…)` declarations (nearest
                 above, else the single one below). A hint, not resolution: refs
                 drops a site only when the type is proven, differs from T, and
                 defines its own `m` (no inheritance false-drops); unknown stays.
src/resolve.rs   Optional semantic resolution tier (fail-open): spawns
                 cona-resolve-helper (src/resolve-helper/, own tree-sitter
                 0.24 runtime via stack-graphs — NOT in the workspace, excluded
                 from the package) for ts/tsx/js/python AND rust (rust via
                 hand-authored rust.tsg — no published TSG crate; include_str! +
                 LanguageConfiguration::from_sources at runtime). stdin/stdout
                 JSON, refs addressed by (line, name). Request carries optional
                 `deps` (extra files stitched into the SAME stack graph →
                 cross-file resolution); resolved defs report their `file`.
                 resolve_refs caches in memory AND on disk
                 (<data_dir>/resolve-cache/<key>.json, cleared past 2000
                 entries), keyed by CONTENT (lang, path, source hash, dep
                 source hashes, refs, helper path+size+mtime) — the TS helper
                 pays ~0.7s TSG compile per spawn, so a repeat `context` across
                 processes is free; only Some results persist, read-only mode
                 never writes; helper stays stateless. Binary discovery:
                 CONA_RESOLVE_HELPER → sibling path → PATH; missing/crash/
                 unsupported → None (caller keeps name-based result).
                 resolve::disambiguate = THE shared policy (context AND
                 callers/callees): ask helper (with deps), keep only resolved
                 defs coinciding with a candidate line (name,file,line) —
                 stack-graphs intermediate nodes (import bindings) never mask
                 the real resolution. cmd_context collapses ·ambiguous on
                 exactly one survivor; cmd_calls narrows ambiguous callees at
                 the call site (line carried in graph::calls). Only on ambiguity
                 — never in the index write path. rename stays deliberately
                 name-based (refs carry OLD name, collision def the new one → no
                 overlap to filter; ambiguous target = error per invariant 4).
                 Distribution "all in-tool": release.yml bundles the helper per
                 target (best-effort) into the same tarball; install.sh +
                 install/upgrade place it next to cona; cargo-install users
                 lazily fetch from GitHub release (~/.cona/bin, 24h backoff,
                 opt-out CONA_NO_FETCH_HELPER); doctor reports status. NEVER
                 a cargo dependency of cona: stack-graphs pins tree-sitter
                 0.24, our grammars 0.26, and both declare `links =
                 "tree-sitter"` — cargo refuses the graph, so process
                 isolation is the only shape short of downgrading every
                 grammar. Upstream stack-graphs is archived (2025-09-09):
                 further semantic work should weigh an LSP tier first.
src/hook/        PreToolUse + PostToolUse + PreCompact hooks
                 (`cona hook <event>`):
                 PreToolUse = pure decide_read/decide_grep + fail-open runner;
                 redirects large full reads + broad identifier greps (indexed
                 project, no glob/type/path filter) to cona; hook NEVER creates a
                 DB. A broad grep whose OUTPUT is already bounded (-l/-c/
                 --count/context flags, native output_mode files_with_matches|
                 count or -A/-B/-C) is `soft`: same search, but the agent showed
                 restraint, so decide_grep answers Advise (hook:grep-advise,
                 runs as-is) instead of Redirect. A broad search for a NON-
                 identifier (class name, message string, regex) has no symbol
                 for refs/show, so it never blocks or nudges: indexed project +
                 not single-file → Advise (hook:grep-literal) naming a ready-to-
                 paste `cona grep '<pat>'` (+ `--regex` only when the pattern
                 uses regex syntax). An identifier the index holds NO symbol
                 for (`GrepFacts.symbol_known`, folded into `names_symbol()`)
                 is treated the same way — refs/show cannot answer it. decide_read never redirects a file with
                 uncommitted changes (`dirty` — the agent is mid-edit and
                 needs the bytes) and redirects a non-callable file (prose,
                 config, search-only language) only past
                 NON_CALLABLE_REDIRECT_FACTOR × the line limit. try_read gates (partial/
                 non-code/metadata-size) BEFORE reading bytes — multi-GB file
                 must not be slurped just to be allowed. A read the redirect
                 denied is retried verbatim by most agents: note_denied marks the
                 (project,session,path) and the SECOND attempt yields with an
                 advisory instead of denying again — a redirect that loops is
                 worse than the read. The per-session read log is split
                 peek_reads (read-only: seen? + counted volume) / record_read
                 (append; tab-prefixed lines = seen-but-uncounted, so an advised
                 read never ALSO drags the volume streak closer). Marker dirs
                 are pruned of >7-day-old files on first touch per session.
                 Every run() (both events) stamps data_dir()/hook-last-seen so
                 doctor can tell configured-but-silent hooks from healthy ones;
                 throttled to one write/hour (stat first), best-effort.
                 TWO tool shapes reach the same decision. Native Read/Grep is
                 read off tool_input. A harness whose ONLY file tool is a shell
                 (Codex sends tool_name "Bash" with command
                 `/bin/zsh -lc "sed -n '1,400p' f"`) never emits Read or Grep, so
                 classify_shell normalizes the command line into a ShellIntent
                 (Read{path,upto} | PartialRead{path} |
                 Grep{pattern,path,soft} | Other) and
                 try_shell routes it into the SAME try_read/try_grep — the matcher
                 therefore lists the shell tool names too. Pipeline: unwrap_shell
                 _wrapper peels `sh|bash|zsh|… -lc "<script>"` → split_segments
                 splits on && || ; | newline (quote-respecting) → classify_command
                 per segment (split_pipeline also marks segments fed by a
                 single `|`). Two segment shapes are neutral, not intents:
                 `cd DIR`/`pushd DIR` rebases later relative paths onto DIR (a
                 path-less grep becomes a search of DIR; `cd`, `cd -`, `cd ~…`
                 are unresolvable → Other), and a PIPED stdin filter (sort/uniq/
                 cut/tr/awk/jq/head/tail/wc, a grep/rg with no path operand, a
                 sed with no file and no -i) only reshapes the previous output —
                 which is also why `ls | grep foo` is never a tree search. grep
                 short-flag clusters (`-rhno`) are judged letter by letter
                 (presentation rRniHhowsEFPIa, soft lc, anything else → Other),
                 plus a list of presentation-only long flags (--color, --no-
                 heading, --exclude-dir, …; --include/-g narrow, stay Other).
                 Whole-line policy: ONE unrecognised segment makes
                 the line Other (blocking it would block that segment too —
                 `sed -n … f && cargo build` is a build); among recognised
                 segments the strongest intent wins (rank). Metadata probes
                 (wc/ls/file/stat/echo/…, and `cona` itself) are
                 PartialRead{path:None}, not Other,
                 because an agent routinely pairs one with the read it is about
                 to do — they carry no path because they pull no content into
                 context and so are not slices of anything. A PartialRead that
                 DOES name one file (sed range, head/tail with a sole operand)
                 outranks a pathless probe, so `wc -l f && sed -n '40,80p' f` is
                 judged on the slice regardless of segment order.
                 Stderr-only redirects (`2>/dev/null`, `2>&1`) are dropped —
                 stdout, the content, is unchanged; any other redirect stays
                 Other (`cat f > g` is a copy). `command X`, `rtk X` and
                 `rtk proxy X` classify as X. Measured on 43k transcript lines
                 (2026-10-29): these four cut read/grep lines lost to Other by
                 ~9.6k; what still poisons is real work (git, sed -i, heredoc
                 scripts) and stays fail-open.
                 `sed -n '1,N p'` is Read{upto:N}, NOT PartialRead: that is
                 exactly how a shell-only harness spells "read the whole file"
                 (it picks an N it expects to exceed the length). The bound is
                 applied only after the real line count is known (upto < lines →
                 genuinely partial → pass), so the caller, not the parser, decides.
                 Relative paths resolve against the payload `cwd` — the hook runs
                 wherever the harness launched it. This holds for BOTH shapes:
                 try_read joins the file path, grep_start joins the search path
                 (skipping the join walks to a relative "root" whose hash matches
                 no project DB, so an indexed repo answers Nudge — that was the
                 bug). Fail-open by construction: an
                 unrecognised wrapper (a shell proxy prefixing commands) yields
                 Other and passes.
                 Narrow reads are never blocked, but a REPEATED slice of one
                 file is `cona outline` + `show` spelled the long way, re-paying
                 the surrounding context each time — a shape no per-call rule can
                 see. try_partial_read counts slices per (project,session,path)
                 in its own `partials` marker kind (NOT `reads`: a slice must not
                 mark the file "already in context" nor move the full-read volume
                 counter) and advises on every CONA_PARTIAL_STREAK-th
                 (default 3, 0 = off), only for indexed callable source.
                 Both shapes feed it: native Read with offset/limit and the
                 shell PartialRead{path:Some}.
                 PreCompact (no matcher) restates the navigation rule, because
                 compaction summarizes the CONVERSATION and drops injected hook
                 context — the SessionStart block is gone while the session keeps
                 running, the one boundary where the habit reliably lapses. Rule
                 only, no orientation map: re-spending ~900 tokens on it is the
                 very waste cona exists to prevent. Answered in main.rs rather
                 than hook::run (it needs the index counts and emits context, not
                 a decision) and fail-open the same way — no index, no DB, no
                 counts means no output, never a broken compaction.
                 PostToolUse (no matcher) = periodic re-nudge,
                 OFF by default (DEFAULT_RENUDGE_EVERY = 0): repeating the same
                 rule across SessionStart + guide + timer is over-constraint for
                 current models. Opt in with CONA_RENUDGE_EVERY=<n> → a
                 per-(project,session) tool-call counter (tick_toolcall) emits a
                 one-line reminder every n calls in an indexed project
                 (should_renudge = pure, tested). Hook entry stays registered but
                 shell-gated (`[ "$CONA_RENUDGE_EVERY" -gt 0 ] && …`) — the env
                 var alone flips it on, no reinstall, and disabled the cona
                 binary never even spawns. Hot-path order: cheap project_db_path stat
                 + counter tick gate BEFORE the expensive has_index DB-open, so
                 non-nudging calls never open the DB.
                 tick_toolcall + nudge_due share session_marker_path (the ONE
                 session-identity rule via session_id(): CLAUDE_SESSION_ID, else
                 the payload's own `session_id` — Codex exports no env var but
                 sends the field — else a per-day bucket). The unindexed-repo
                 nudge fires on the FIRST eligible event of a session, then
                 again after every CONA_NUDGE_EVERY suppressed ones (default 10,
                 0 = never repeat) — one hint at the start of a long session is
                 otherwise gone for good.
                 The redirect is the ONLY permissionDecision cona ever emits, and
                 only "deny" + the cona command to run instead. Every hint path
                 (advisory, streak, nudge) is additionalContext ONLY. cona NEVER
                 emits "allow" — that would silently bypass the permission system
src/dashboard.rs `cona ui` — ratatui live TUI. Read-only EXCEPT a reindex
                 the user asks for: `i` (or `a` = auto when files go stale,
                 10s cooldown so a file that stays stale cannot loop) runs
                 index_project + the "index" usage line on a worker thread with
                 its OWN connection (rusqlite handles are not Send-shared; WAL
                 keeps the UI's readers live); result arrives over mpsc and
                 shows in the footer (spinner → ✓/✗ toast). Manual `i` = typed
                 `cona index`: takes IndexLock if free but always walks; auto =
                 unattended: defers when the lock is held. Quit waits for an
                 in-flight walk (no orphaned marker). DBs opened ONCE; usage
                 stats refresh 1s, index-state scan (one fs stat/file + lang/
                 density aggregates) 5s. Tabs (1/2/3, tab/←/→): overview
                 (gauge, totals w/ failed + hint conversion, 14d sparkline from
                 savings_series with gap days = 0, by-command table, top
                 targets, live feed), index (per-language files/symbols bars,
                 densest files, stale list modified/deleted), failures
                 (failed_queries 30d + learn::suggest_fixes — the SAME fix
                 `cona learn` prints; only gathered while the tab is open, and
                 fixes only in project scope: the pool is THIS index). Other
                 keys: p scope, s sort, r rescan, space pause, ? help. Widths
                 derive from panel width; empty panels show a hint; below 60×18
                 a notice replaces the layout. draw() is pure over Snapshot/
                 IndexState/Job → TestBackend tests. Requires a TTY.
src/ui.rs        ANSI styling (zero deps): NO_COLOR/CLICOLOR_FORCE/TERM=dumb +
                 IsTerminal — piped output stays plain (agents!). All CLI colors
                 run through here; clap help styles in cli.rs. ui::cmd_table =
                 THE two-column `command  description` table (install's next
                 steps, setup's try-it, `agents status`'s manage list) — one
                 alignment + dim/highlight decision, padded BEFORE coloring.
                 ui::select = THE
                 raw-mode single-select; ui::multiselect = THE raw-mode
                 checklist over ui::Row (Header|Item) — headers/spacers skipped
                 by the cursor, `a` toggles all, returns a bool-per-row mask;
                 both share ONE drop-guard prompt discipline — never re-roll
src/mcp.rs       MCP framing (stdio JSON-RPC 2.0, newline-delimited, pure over
                 BufRead/Write, tested): initialize/ping/tools/list/tools/call;
                 tool error = result with isError, never a protocol error.
                 initialize negotiates protocol version (negotiate_protocol over
                 SUPPORTED_PROTOCOLS, newest-first — echo when supported, else
                 our latest; never blindly echo unknown) + serverInfo.name+title.
                 tool_annotated attaches behaviour hints; read_only (queries) vs
                 writes (edit/insert/batch_edit/note, destructiveHint on
                 body-overwriting tools)
src/install/     install/upgrade/uninstall/agents/doctor:
                 mod.rs   SKILL_MD = include_str!("../../SKILL.md") (single
                          source); marker-block + write_if_changed primitives;
                          idempotent writes (Change: Created/Updated/Unchanged),
                          upsert_block/remove_block (tested); Mark is DATA
                          ({label, verb, why, path}; why = optional
                          "· reason" tail, via mark_why), never pre-rendered text —
                          changed()/render() are methods, so grouping + "did a
                          claude target move?" read fields and a quiet run that
                          records 100+ marks and prints none pays nothing for
                          display (the auto-refresh path is the query hot path);
                          short_path (tested) = THE display path rule
                          (cwd → ./…, $HOME → ~/…, else absolute), symlink-
                          tolerant in 3 attempts cheapest-first — as-spelled
                          (0 syscalls, the common case since paths are built by
                          joining onto the anchor), then both sides canonicalized
                          (macOS /tmp vs /private/tmp), then as-spelled under the
                          resolved anchor (anchor via symlink whose subtree holds
                          a further symlink); GITHUB_REPO/
                          USER_AGENT + fetch_release_archive = THE release
                          download/extract path (self-upgrade AND helper fetch)
                 upgrade/ cmd_install/upgrade/uninstall/hooks (mod.rs upgrade +
                          auto-update, hooks.rs git hooks, binary.rs build/
                          replace/download, install.rs, uninstall.rs); ONE git-hook
                          policy: append_hook_line/strip_git_hook_lines.
                          Auto-upgrade: mtime check + remote check vs crates.io
                          sparse index (curl, fail-open) ≤1×/day (meta
                          last_remote_check) → fetches release binary from
                          GitHub, so upgrade works without source_dir
                          (cargo-install users). After ANY binary swap,
                          cmd_upgrade → refresh_config: ONE loop over global +
                          every registered project (db::registered_project_paths)
                          re-runs idempotent `agents install`, targeting ONLY
                          installed_agents (explicit names — a bare install
                          autodetects and would ADD agents the user never
                          selected; refresh = rustup model, update what IS
                          installed; empty scope → just stamped, no pre-gate —
                          installed_agents IS the gate) — SKILL/guide/hooks
                          (include_str!, baked at build) never lag the binary —
                          and stamps config_ver:<path>=CARGO_PKG_VERSION.
                          Non-quiet prints one dim `path — agents` line per
                          refreshed scope under a lazy heading.
                          Freshness VERSION-keyed, not timed: maybe_auto_update
                          → maybe_refresh_project_config compares
                          config_ver:<root> to env!("CARGO_PKG_VERSION") FIRST
                          (one sqlite read on hot path); only on mismatch does
                          the fs scan + quiet re-sync — self-heals stale project
                          once per version (!= catches downgrades, no unbounded
                          meta rows)
                 agents/  GUIDE_MD (mod.rs); registry.rs = AgentName roster +
                          presence probes, select.rs = picker + ScopePlan,
                          apply.rs = install/uninstall + hooks/MCP wiring.
                          subagent_defs = THE .claude/agents
                          enumeration, RECURSIVE (collections nest by category:
                          design/, engineering/, …; a flat read_dir misses every
                          def) — consumed by sync_subagents AND Claude's
                          Presence::SubagentDefs footprint probe, so a
                          nested-only footprint still counts as installed (else
                          uninstall + the version-gated re-sync skip the
                          scope). Bounded: SUBAGENT_MAX_DEPTH +
                          file_type() (no symlink follow). Subagents can't be
                          reached by one shared file — they run on their own
                          system prompt — so per-def marker blocks are the only
                          mechanism; sync_subagents reads each file ONCE (gate +
                          splice share it; upsert_block_file would re-read) and
                          patches only YAML-frontmatter defs (never README/
                          runbook prose), uninstall strips any marked .md.
                          **Output prints only marks that MOVED**; unchanged
                          ones collapse to one per-label tally line — a big
                          ~/.claude/agents tree is 113 "subagent unchanged"
                          rows that would scroll the real result away;
                          the tally is a linear scan, not a map: the label set is
                          closed (≤8) and first-seen order = touch order;
                          cmd_agents (thin) + cmd_agents_q (fully
                          silent, reports changes via per-mark Mark::changed() —
                          no output-string scanning); claude_hooks (settings.json
                          via serde_json); claude_plugin_enabled = THE plugin
                          probe (enabledPlugins `cona`/`cona@…` true; scope-
                          aware: global scope reads only HOME settings — a
                          project-only plugin must not strip the home hooks
                          other repos use — project scope reads home OR project;
                          invalid/missing file = no plugin, so a broken file
                          degrades to a normal install, never a silently
                          skipped one) — an enabled plugin ships hooks + skill +
                          MCP itself, so install takes the UNINSTALL path for
                          those three (marks "removed · plugin has it" when a
                          plugin-unaware copy existed, else "skipped · plugin
                          has it"; Ctx carries the flag to mcp_register) — one
                          `agents install` is the whole de-dupe, else every
                          session would fire each hook and inject the
                          SessionStart context twice; plain uninstall still
                          strips plugin-unaware leftovers, and doctor
                          flips polarity (present settings hooks/skill =
                          duplicate issue, absent = healthy, plugin counts as
                          hooks_configured); AgentName ValueEnum + AgentSel::want =
                          THE selection rule: named/--all override detection,
                          bare install autodetects, bare uninstall cleans all.
                          prune_empty_dirs = THE post-delete cleanup, called at
                          EVERY uninstall site that removes a file (skill,
                          cursor rule, guide loop both branches, mcp_register,
                          claude_hooks): walks up to the scope anchor with
                          remove_dir — never remove_dir_all — so it stops at the
                          first dir holding anything else and a project that had
                          no .cursor/.claude/.github before cona is left with
                          none after. claude_hooks additionally remembers which
                          event arrays were ALREADY empty on entry: the uninstall
                          sweep drops empty arrays as husks of our own hooks, and
                          without that set it would take a user's empty event —
                          and, if it was the only key, the whole settings.json.
                          xdg_config = THE $XDG_CONFIG_HOME rule (opencode/zed/
                          crush/devin): honoured only when absolute AND under the
                          `home` being probed — an inherited value would let a
                          synthetic test/probe home escape into the developer's
                          real ~/.config; uninstall.sh guards the same way.
                          mark_label = the per-agent status label, capped by
                          install::LABEL_COL (label_widths_fit_the_column) since
                          Mark::render pads to a fixed column.
                          Every harness but Claude (whose skill/hooks/subagents
                          block stays hand-written) shares ONE writer loop in
                          cmd_agents_q driven off config_paths — the Presence tag
                          IS the write mode (Marker = splice into a file the user
                          also owns, Exists = ours alone, deleted outright;
                          content from guide_body, which lets Cursor carry its
                          .mdc frontmatter), so writer and uninstall probe cannot
                          disagree about ownership.
                          TWO per-scope path lists, deliberately separate:
                          config_paths = the guide/skill/hook targets a scope can
                          ACT on (empty at project scope for pi/opencode/zed/
                          devin — the latter three read the project AGENTS.md
                          the generic bucket already owns, so a second writer
                          would fight over one marker block) → agents_in_scope +
                          the n/a cells; footprint_paths = those PLUS the MCP
                          entry (Presence::McpServer) + Claude's subagent-defs
                          probe (Presence::SubagentDefs) = "is cona installed
                          here?" → installed() / project_has_cona (a thin
                          any(installed) over ALL) / the ✓ cells. Merging them
                          would let an MCP-only scope be offered in the picker
                          and then receive nothing. installed_agents = THE
                          refresh target set (plain installed() filter) —
                          upgrade/mod.rs sync_scope_config feeds it as explicit
                          names so refresh never autodetects. state_desc = THE
                          picker state wording (`· installed — uncheck to
                          remove` / `· detected`), shared by setup's pick_agents
                          and cmd_agents_interactive.
                          mcp_registrations = THE single
                          traversal of ALL × scopes × mcp_path, shared by
                          cmd_agents_status (folds to one cell) and doctor
                          (prints registered rows).
                          installed() probes for real markers/skill/
                          hook — feeds cmd_agents_status (ONE row per agent:
                          name + ✓on/–off/n-a per scope + desc; pad BEFORE
                          coloring or ANSI breaks every column) and
                          cmd_agents_interactive (pre-checked checklist; diff of
                          before/after → install added, uninstall removed).
                          Restart-note gated on a claude-labeled mark actually
                          moving. CLI: `agents [status|add|remove|install|
                          uninstall]`, action optional (bare+TTY → interactive,
                          bare+names → add, bare non-TTY → status); add/remove =
                          ValueEnum aliases of install/uninstall
                 mcp_config.rs THE MCP-registration writer, driven by
                          AgentName::mcp_path (per-agent + per-scope; claude
                          .mcp.json project-only — ~/.claude.json is Claude's
                          live session state, never rewritten; windsurf/copilot
                          global-only; pi none) and AgentName::mcp_key. The two
                          are SPLIT because they vary independently: ServerKey
                          says which top-level map + entry shape a harness
                          speaks — McpServers {type:"stdio",command,args} for
                          most (`type` REQUIRED by Cursor, harmless elsewhere),
                          Mcp {type:"local",command:[argv…],enabled} for
                          opencode/crush, ContextServers {source:"custom",…} for
                          zed. A wrong key does NOT error — the harness simply
                          never sees the server — so each agent names its own and
                          entry_shapes_match_each_harness_contract pins all
                          three. json_server_keyed
                          parses + re-serializes (serde_json preserve_order:
                          foreign servers AND key order survive), errors rather
                          than clobbering invalid JSON, and deletes a file that
                          held only cona. toml_server owns a `# cona:begin/end`
                          block (no toml crate dep) — replaced in place, so a
                          moved binary self-heals; backslashes/quotes escaped
                          for Windows paths. registered() = the Presence probe
                          footprint_paths uses, so an MCP-only scope still counts
                          as installed — a SUBSTRING probe, not a parse, because
                          it sits on the auto-refresh hot path (same trade as
                          Presence::Needle); the writers still parse properly.
                          Install/uninstall drive it from ONE loop over
                          AgentName::ALL in cmd_agents_q, never a call per agent
                          block — a new agent's mcp_path arm is then the whole
                          change
                 doctor.rs cmd_doctor: binary/PATH, hooks+skill (global+project),
                          index, per-scope config freshness, helper status,
                          mcp-server registration (informational — MCP is the
                          optional second surface — EXCEPT a project .mcp.json
                          Claude entry while the plugin is on: a duplicate
                          server, counted as an issue), hook liveness
                          (mtime of data_dir()/hook-last-seen, stamped throttled
                          at the top of hook::run — configured-but-silent >7d =
                          issue, the "harness snapshots hooks at startup"
                          failure), Codex plugin-cache staleness (cache versions
                          vs binary — editing the checkout does nothing until
                          `codex plugin add` re-runs)
src/db/          SQLite: ~/.cona/projects/<fnv1a-hash>.db per project.
                 mod.rs paths/open/meta/IndexLock; usage.rs logging + savings
                 baseline; stats.rs aggregates; maint.rs storage + tidy
                 (data dir overridable via CONA_DATA_DIR — tests set it,
                 real ~/.cona never sees test repos)
                 (files/symbols + notes: persistent symbol annotations,
                 auto-shown in show/context; exact key or a BARE key equal to
                 the tail — a qualified `A.run` never shows on `B.run`;
                 `rename` re-keys notes on the symbol + its `Sym.*` members
                 (notes_rekey); `cona note` lists unresolvable keys as
                 `· dangling`; 3 newest are in the SessionStart context); ~/.cona/global.db (registry +
                 usage stats + meta: source_dir/install_path/last_tidy).
                 Storage introspection (total_storage_bytes/global_db_size;
                 storage_summary = THE struct both `stats` and `doctor` render),
                 tidy/auto_tidy (usage prune ≤90d/≤200k + VACUUM; dead paths
                 under temp roots auto-purged daily via is_ephemeral_path,
                 full orphan purge = manual tidy --orphans),
                 forget_project/remove_project_data (feeds `reset
                 [--keep-stats]`), is_home_or_fs_root guard against accidental
                 home indexing
```

## Plugin packaging (`plugin/`)

One directory, two harness manifests. `plugin/.claude-plugin/plugin.json` is
read by Claude Code, `plugin/.codex-plugin/plugin.json` by Codex; the payload
they both point at — `skills/`, `.mcp.json`, `hooks/hooks.json` — is shared, so
there is nothing to keep in sync. The marketplace manifests sit where each CLI
looks for them: `.claude-plugin/marketplace.json` and
`.agents/plugins/marketplace.json`, both at the repo root.

Two Codex behaviours shape how this is used and documented:

- **`local` sources are copied, not linked.** `codex plugin add` snapshots the
  plugin into `~/.codex/plugins/cache/<marketplace>/<plugin>/<version>/`. Editing
  the checkout does not affect an installed plugin until `codex plugin add` runs
  again — the failure mode is silent (old hooks keep firing), so it is called out
  in plugin/README.md.
- **Hooks are hash-trusted.** Codex prompts before running a plugin's hooks the
  first time and after any change to them.

Hook payloads are wire-compatible between the two harnesses (same JSON fields,
same `hookSpecificOutput` response), so `src/hook/` needs no per-harness
branch. What differs is the TOOL, not the protocol: Codex has no Read/Grep, only
a shell — which is what classify_shell in hook/shell.rs exists for (see its entry
above), and why the PreToolUse matcher lists the shell tool names alongside
Read|Grep. The matcher has ONE source: `hook::PRETOOL_MATCHER` (joined from
`NATIVE_TOOLS` + `SHELL_TOOLS`, the same lists the dispatcher matches on). The
installer's `specs` table in install/agents/apply.rs claude_hooks imports it;
plugin/hooks/hooks.json is the one hand-written copy, pinned equal by
`plugin_hook_matcher_matches_the_installer` (the PostToolUse/SessionStart
entries are pinned by `plugin_hooks_match_the_installer`). The installer
reconciles a drifted matcher on reinstall, so widening it self-heals existing
installs.

Distribution overlap is deliberate: the plugin and `cona agents install` deliver
the same components by different routes. Both are idempotent; running both only
duplicates the guidance.

## Subsystem notes (moved from CLAUDE.md)

Detail CLAUDE.md used to carry inline; CLAUDE.md keeps only the rules and points here.

### Indexer, lang and hook map entries (full text)

```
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
```

### Symbol lookup (invariant 4, full text)

`locate_symbol` throws on ambiguity with a candidate list — never silently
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

### MCP server (`cona mcp`)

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

### Plugin (`plugin/`)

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

### Setup / uninstall UX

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

### Known limits / roadmap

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

### Statistics schema (global.db)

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
