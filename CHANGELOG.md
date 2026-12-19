# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.1.19](https://github.com/ph1p/cona/compare/v0.1.18...v0.1.19) - 2026-12-19

### Fixed

- *(prompts)* drop caps emphasis in agent guidance

## [0.1.18](https://github.com/ph1p/cona/compare/v0.1.17...v0.1.18) - 2026-12-11

### Fixed

- *(deps)* bump serde_json to 1.0.157 for RUSTSEC advisories
- *(hook)* mark redirect denies as not an error

## [0.1.17](https://github.com/ph1p/cona/compare/v0.1.16...v0.1.17) - 2026-12-06

### Fixed

- *(show)* resolve mod:: paths; refresh stale files before a miss

### Other

- cargo fmt new cli test
- *(index,grep,show)* hook refreshes one file; recover agent slips
- drop redundant xml test and dead is_type_kind

## [0.1.16](https://github.com/ph1p/cona/compare/v0.1.15...v0.1.16) - 2026-12-03

### Fixed

- *(show,replace,grep)* agent slips seen in session logs

## [0.1.15](https://github.com/ph1p/cona/compare/v0.1.14...v0.1.15) - 2026-12-02

### Added

- *(refs)* receiver-type hints narrow the Type.method fallback
- *(edit)* replace — several text edits in one file, one call
- *(grep,outline)* --rev reads a git revision
- *(hcl)* name Terraform blocks by their reference address

### Fixed

- *(locate)* build-file locators, impl blocks, miss hints, dot-dirs

### Other

- *(deps)* rusqlite 0.43, notify 9, tree-sitter-c-sharp 0.24, patch bumps
- *(locate)* build the miss error once; receiver rule in narrow_by_scope
- *(grep)* one scan core for indexed and --rev grep; review cleanups
- architecture diagrams, search in MCP tool counts

## [0.1.14](https://github.com/ph1p/cona/compare/v0.1.13...v0.1.14) - 2026-11-30

### Added

- *(search)* rank misses by name, share with find
- *(grep)* suggest symbols sharing words on a miss

### Other

- *(search)* one closest-symbols answer for show/refs/grep misses

## [0.1.13](https://github.com/ph1p/cona/compare/v0.1.12...v0.1.13) - 2026-11-23

### Added

- *(lang)* index .astro files for search

### Fixed

- *(grep)* literal pipes in alternations, quiet multi-scope misses

## [0.1.12](https://github.com/ph1p/cona/compare/v0.1.11...v0.1.12) - 2026-11-17

### Other

- update Cargo.lock dependencies

## [0.1.11](https://github.com/ph1p/cona/compare/v0.1.10...v0.1.11) - 2026-11-17

### Added

- act on usage feedback (shebang scripts, dead, grep, MCP)

### Other

- simplify follow-ups (member kind, stale-index retry)

## [0.1.10](https://github.com/ph1p/cona/compare/v0.1.9...v0.1.10) - 2026-11-09

### Fixed

- *(deps)* bump rusqlite to 0.41 for RUSTSEC-2026-0459

## [0.1.9](https://github.com/ph1p/cona/compare/v0.1.8...v0.1.9) - 2026-11-07

### Added

- *(lang)* index JS/TS object members and test blocks

### Other

- cargo fmt

## [0.1.8](https://github.com/ph1p/cona/compare/v0.1.7...v0.1.8) - 2026-11-06

### Fixed

- *(cli)* resolve --path from the cwd and add refs -C

## [0.1.7](https://github.com/ph1p/cona/compare/v0.1.6...v0.1.7) - 2026-11-04

### Added

- add dead-code finder and act on usage feedback

### Other

- skip cwd canonicalize on windows in hook grep test

## [0.1.6](https://github.com/ph1p/cona/compare/v0.1.5...v0.1.6) - 2026-10-31

### Fixed

- harden mutations and optimize investigation workflows
- retain overloaded test definition identities
- stage source mutations and report recovery failures

### Other

- index scope candidates for reverse references
- isolate color policy from terminal state
- retain only bounded search candidates
- index unique definition pairs for impact diff

## [0.1.5](https://github.com/ph1p/cona/compare/v0.1.4...v0.1.5) - 2026-10-31

### Added

- improve agent investigation workflows

## [0.1.4](https://github.com/ph1p/cona/compare/v0.1.3...v0.1.4) - 2026-10-30

### Fixed

- index Swift computed props, survive open.x, accept agent lookup forms

## [0.1.3](https://github.com/ph1p/cona/compare/v0.1.2...v0.1.3) - 2026-10-29

### Other

- share lookup helpers, defer fuzzy miss text

## [0.1.2](https://github.com/ph1p/cona/compare/v0.1.1...v0.1.2) - 2026-10-29

### Added

- recover from common agent slips seen in transcripts
- *(plugin)* install the cona binary on first session

## [0.1.1](https://github.com/ph1p/cona/compare/v0.1.0...v0.1.1) - 2026-10-21

### Added

- *(learn)* surface recurring symbols and notes at session start

### Fixed

- *(note)* keep notes on their own symbol and through rename

## [0.1.0](https://github.com/ph1p/cona/compare/v0.0.39...v0.1.0) - 2026-10-20

### Added

- *(refs)* fold test-file sites into one count line

### Fixed

- *(skill)* sync canonical SKILL.md with the plugin copy
- *(mcp)* drop outputSchema so clients get compact text
- *(stats)* stop find and benchmark loops from inflating savings
- *(install.sh)* fall back to the newest release with a build for this target
- *(upgrade)* fall back to the newest release that has binaries

### Other

- bump version to 0.1.0
- cargo fmt the stats and mcp tests
- *(readme)* add measured A/B numbers, drop bench from repo

## [0.0.39](https://github.com/ph1p/cona/compare/v0.0.38...v0.0.39) - 2026-10-20

### Other

- update Cargo.lock dependencies

## [0.0.38](https://github.com/ph1p/cona/compare/v0.0.37...v0.0.38) - 2026-10-20

### Added

- *(agents)* add Devin CLI target

### Other

- *(mcp)* list Devin among mcpServers harnesses

## [0.0.37](https://github.com/ph1p/cona/compare/v0.0.36...v0.0.37) - 2026-10-16

### Other

- *(tree)* parallelize tree --rank file scan

## [0.0.36](https://github.com/ph1p/cona/compare/v0.0.35...v0.0.36) - 2026-10-11

### Other

- *(grep)* prefilter indexed files in-process instead of spawning rg

## [0.0.35](https://github.com/ph1p/cona/compare/v0.0.34...v0.0.35) - 2026-10-11

### Fixed

- *(index)* reindex Windows indexes holding legacy backslash paths

## [0.0.34](https://github.com/ph1p/cona/compare/v0.0.33...v0.0.34) - 2026-10-10

### Added

- *(grep)* -l/-c and one honest empty result
- *(show)* print a line range with file:N-M
- *(ui)* tabs for index and failures, background reindex

### Fixed

- *(index)* store repo-relative paths with / on Windows
- *(grep)* normalize Windows separators in prefilter output
- *(locate)* list real code before test helpers
- *(rank)* rust method calls do not count for free fns
- *(show)* a file:Name miss says where Name is defined
- *(rank)* rank only importable code, count js/ts uses at imports

### Other

- line ranges, grep -l/-c, export-aware rank

## [0.0.33](https://github.com/ph1p/cona/compare/v0.0.32...v0.0.33) - 2026-10-06

### Added

- tighten code comments across the codebase
- *(discover)* find missed cona lookups in Claude transcripts
- *(stats)* add --daily and --weekly savings series
- *(stats)* show how often hook hints convert
- *(learn)* log query outcomes and suggest fixes for failed lookups

### Fixed

- *(discover)* use native path separators for transcript reads
- *(stats)* cap the tree baseline and add an A/B benchmark

### Other

- *(resolve)* persist stack-graphs results on disk

## [0.0.32](https://github.com/ph1p/cona/compare/v0.0.31...v0.0.32) - 2026-10-04

### Added

- *(guidance)* grep -C, `\|`, show --path and batching
- *(lang)* Go receiver methods and file-scope constants
- *(nav)* show --path and multi-target outline/find
- *(grep)* BRE alternation and context lines

### Fixed

- *(hook)* judge wide sed slices and Read limits as full reads
- *(show)* drop candidates from deleted files before resolving

## [0.0.31](https://github.com/ph1p/cona/compare/v0.0.30...v0.0.31) - 2026-09-30

### Other

- drop semantic-resolution spike, fold rationale into architecture
- rewrite README

## [0.0.30](https://github.com/ph1p/cona/compare/v0.0.29...v0.0.30) - 2026-09-30

### Added

- *(edit)* blank-line spacing for insert, clearer rename/verify output

### Fixed

- *(install)* strip plugin duplicates on install, scope-aware plugin check

## [0.0.29](https://github.com/ph1p/cona/compare/v0.0.28...v0.0.29) - 2026-09-30

### Fixed

- *(hook)* recognise cd, pipe filters, flag clusters and literal greps

## [0.0.28](https://github.com/ph1p/cona/compare/v0.0.27...v0.0.28) - 2026-09-30

### Fixed

- *(install)* tidy doctor, setup and uninstall output
- *(uninstall)* remove git hooks written with a quoted exe path
- *(upgrade)* check GitHub releases first, retry failed checks hourly

## [0.0.27](https://github.com/ph1p/cona/compare/v0.0.26...v0.0.27) - 2026-09-30

### Added

- *(install)* add claude_permissions for read-only allow rules

### Other

- *(deps)* bump dirs 7, sha2 0.11 and six grammars

## [0.0.26](https://github.com/ph1p/cona/compare/v0.0.25...v0.0.26) - 2026-08-22

### Added

- *(hook)* close the three gaps the rule keeps falling through

### Other

- sync module maps with the directory splits
- *(tests)* split tests/basic.rs into tests/basic/ modules
- *(install)* split upgrade.rs into upgrade/ module
- *(db)* split db.rs into db/ module
- *(cli)* extract clap definitions from main.rs into cli.rs
- *(install)* split agents.rs into agents/ module
- *(commands)* split query.rs into query/ module
- *(lang)* split lang.rs into lang/ module
- *(hook)* split hook.rs into hook/ module

## [0.0.25](https://github.com/ph1p/cona/compare/v0.0.24...v0.0.25) - 2026-08-22

### Added

- *(install)* skip Claude pieces the enabled plugin already ships

### Other

- *(install)* rustfmt line wrapping in agents.rs

## [0.0.24](https://github.com/ph1p/cona/compare/v0.0.23...v0.0.24) - 2026-08-22

### Added

- *(install)* make guide text imperative, not advisory

### Fixed

- *(hook)* resolve relative grep paths against payload cwd

## [0.0.23](https://github.com/ph1p/cona/compare/v0.0.22...v0.0.23) - 2026-08-20

### Added

- *(grep)* add --include-deps to search dependency trees
- *(lang)* index xml and html elements as symbols

### Fixed

- *(test)* gate include_deps test to unix and rg
- *(html)* stop vue's bundled scanner hijacking tree-sitter-html

### Other

- *(lang)* single-pass markup naming, skip dep reindex on grep
- *(outline)* print leaf names, not the qualified chain
- *(index)* skip dependency lock files

## [0.0.22](https://github.com/ph1p/cona/compare/v0.0.21...v0.0.22) - 2026-08-18

### Fixed

- *(lang)* deny-list parse-only languages in has_callable_symbols
- *(install)* harden the install and upgrade paths

### Other

- install verification, matcher single-source, spike status
- dedupe plugin manifest JSON loading
- *(plugin)* sync plugin manifest versions in the release flow

## [0.0.21](https://github.com/ph1p/cona/compare/v0.0.20...v0.0.21) - 2026-08-16

### Fixed

- *(index)* never let the session hook walk $HOME, dedupe concurrent walks

### Other

- skip the $HOME session-start test on Windows

## [0.0.20](https://github.com/ph1p/cona/compare/v0.0.19...v0.0.20) - 2026-08-15

### Added

- *(cli)* flag clipped lists with a shared --limit trailer
- *(mcp)* expose limit/budget/max_depth knobs on the query tools
- *(doctor)* report hook liveness and stale Codex plugin caches
- *(hook)* advise instead of block on output-bounded greps
- *(hook)* count reads honestly and repeat the nudge on a cadence
- *(mcp)* name the CLI fallback in more's disclosure
- *(show)* render small ambiguities instead of erroring
- *(doctor)* implement the advertised --json output

### Fixed

- *(lang)* make remaining AST walkers iterative
- *(lang)* walk symbol trees with a worklist, not recursion
- *(install)* say when the MCP server is skipped for a missing config dir
- *(cli)* point the read-only bail at CONA_DATA_DIR
- *(hook)* break the read-redirect loop
- *(outline)* dead-end error now says which repair applies
- *(cli)* deps takes --path like every other path filter

### Other

- dedup limit trailers, hook markers, doctor liveness
- *(cli)* make find's --limit a usize like every other limit
- *(install)* share ONE agent picker between setup and cona agents
- *(install)* fold the per-agent guide blocks into the config_paths loop
- *(edit)* share the write-path locate via locate_for_write
- *(cli)* fold query dispatch arms into one queried() envelope
- describe the new hook tiers and show auto-all
- *(edit)* drop dead conn param from write_verified

## [0.0.19](https://github.com/ph1p/cona/compare/v0.0.18...v0.0.19) - 2026-08-13

### Added

- *(plugin)* ship the plugin for Codex as well
- *(hook)* intercept reads and greps issued through a shell tool

### Other

- *(hook)* derive the PreToolUse matcher from one tool-name list

## [0.0.18](https://github.com/ph1p/cona/compare/v0.0.17...v0.0.18) - 2026-08-13

### Added

- *(plugin)* ship a Claude Code plugin
- *(index)* walk registered git submodules
- *(mcp)* progressive tool disclosure + outputSchema on row tools
- *(agents)* support 6 more harnesses

### Fixed

- *(index)* reject escaping submodule paths lexically
- *(mcp)* disclose gated tools via tools/list_changed

### Other

- apply cargo fmt
- move per-module rationale to docs/architecture.md

## [0.0.17](https://github.com/ph1p/cona/compare/v0.0.16...v0.0.17) - 2026-08-07

### Fixed

- *(skill)* list pi in the agents install targets
- *(show)* render --all candidates from located rows

## [0.0.16](https://github.com/ph1p/cona/compare/v0.0.15...v0.0.16) - 2026-08-06

### Added

- *(grep)* point zero-hit searches at find
- *(lang)* index fn-valued JS/TS bindings and Swift declaration kinds

### Fixed

- *(install)* refresh only installed agents on upgrade
- *(install)* verify the release checksum in install.sh
- honour --read-only for stats and projects
- *(check)* count checked files in the sweep summary
- *(edit)* replace files atomically in write_verified
- *(hook)* nudge on cold open in unindexed repos
- *(indexer)* take immediate transactions for index writes

### Other

- *(install)* deflake the quiet-reinstall no-op check
- *(skill)* list check and impact under --json

## [0.0.15](https://github.com/ph1p/cona/compare/v0.0.14...v0.0.15) - 2026-08-06

### Added

- *(mcp)* register the server in harness configs on agents install

### Other

- *(install)* drive MCP registration from one enumeration

## [0.0.14](https://github.com/ph1p/cona/compare/v0.0.13...v0.0.14) - 2026-07-31

### Added

- *(setup)* manage agents from setup, and modernize CLI output

## [0.0.13](https://github.com/ph1p/cona/compare/v0.0.12...v0.0.13) - 2026-07-31

### Added

- support sandboxed agent navigation
- *(grep)* opt-in regex via --regex
- *(query)* --path scoping, show --all, context --no-tests

### Fixed

- *(hook)* grep redirect no longer sends regex searches away

### Other

- *(commands)* make --path one policy, resolved once

## [0.0.12](https://github.com/ph1p/cona/compare/v0.0.11...v0.0.12) - 2026-07-30

### Fixed

- *(agents)* don't assert index state in the baked guide

## [0.0.11](https://github.com/ph1p/cona/compare/v0.0.10...v0.0.11) - 2026-07-30

### Fixed

- *(deps)* keep byte offsets in one space when scanning a use tree
- *(install)* refuse to install an unverified release binary

## [0.0.10](https://github.com/ph1p/cona/compare/v0.0.9...v0.0.10) - 2026-07-29

### Added

- *(hook)* advisory read tier for mid-size, repeat and high-volume reads

## [0.0.9](https://github.com/ph1p/cona/compare/v0.0.8...v0.0.9) - 2026-07-29

### Fixed

- reach nested subagent definitions when installing the guide

## [0.0.8](https://github.com/ph1p/cona/compare/v0.0.7...v0.0.8) - 2026-07-27

### Other

- right-size agent guidance for current models

## [0.0.7](https://github.com/ph1p/cona/compare/v0.0.6...v0.0.7) - 2026-07-24

### Other

- dedup json + freshness helpers, tidy dashboard footer

## [0.0.6](https://github.com/ph1p/cona/compare/v0.0.5...v0.0.6) - 2026-07-23

### Fixed

- passive-heal global scope config, not just the current project

## [0.0.5](https://github.com/ph1p/cona/compare/v0.0.4...v0.0.5) - 2026-07-23

### Added

- reinforce cona in long contexts (persistence framing + periodic re-nudge)

### Fixed

- treat missing release checksum as non-fatal in cona upgrade

## [0.0.4](https://github.com/ph1p/cona/compare/v0.0.3...v0.0.4) - 2026-07-23

### Fixed

- classify system temp dir as ephemeral on Windows
- update tests
- update cargo and improve readme

## [0.0.3] - 2026-07-23

### Added

- Integration coverage for mutation and MCP flows.
- SHA-256 verification of downloaded release archives before extraction; the
  release workflow now publishes a `.sha256` checksum per target.

### Changed

- `index_project` now uses an RAII transaction, so a failed write no longer
  leaves a poisoned transaction on the connection reused by `index --watch`.
- `rename` reports index-refresh failures instead of silently discarding them,
  making clear when source files were written but the index could not refresh.

### Fixed

- File mutations (`edit --range`, `insert --at`, and their MCP equivalents) are
  now constrained to the project root; absolute paths and traversal/symlink
  escapes are rejected.
- Clippy empty-header lint and a rustfmt discrepancy that were breaking the CI
  baseline.

## [0.0.2] - 2026-07-23

### Added

- Redesigned `install`/`upgrade`/`uninstall`/`setup` CLI with a simplified TUI.
- pi.dev as a supported agent integration target.
- Per-agent install/uninstall UX: status table, interactive multiselect
  checklist spanning project + home scopes, and non-interactive flags.
