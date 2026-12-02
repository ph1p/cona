# Diagrams

Sources are [yuhwa](https://www.npmjs.com/package/yuhwa) text files; the SVGs
next to them are generated and committed so GitHub renders them.

| Source | Shows | Used in |
| ------ | ----- | ------- |
| [`how-it-works.yu`](how-it-works.yu) | The whole system: entry points, query engine, indexer, storage, measurement | README, architecture.md |
| [`lookup.yu`](lookup.yu) | One redirected `Read`, end to end, as a sequence | README, architecture.md |
| [`cona-theme.yu`](cona-theme.yu) | The shared `cona` theme and node classes | imported by every diagram |

## Edit and render

```sh
scripts/diagrams.sh                        # lint + render every diagram
npx yuhwa edit docs/diagrams/lookup.yu     # visual editor, saves the layout back
npx yuhwa guide                            # language reference
```

`scripts/diagrams.sh` fails on any yuhwa warning, so fix diagnostics before
committing. Re-render after every source change; the SVG is what readers see.

## The `cona` theme

It matches the CLI: a dark terminal background with the cyan accent that
`ui::heading` and `ui::cmd` paint (`1;36`), green for "ok", amber for warnings.
Every diagram starts with `import "./cona-theme.yu"` and colours nodes by
**kind** through a class, never per node:

| Class | Kind | Look |
| ----- | ---- | ---- |
| `.agent` | The coding agent | purple pill |
| `.surface` | Entry point (CLI, MCP, hooks) | cyan box |
| `.core` | cona internals | dark box, cyan outline |
| `.store` | SQLite database | amber cylinder |
| `.trigger` | Something that starts a reindex | green hexagon |
| `.measure` | Stats and learning | pink box |
| `.src` | The user's repository | slate document |

Gotchas:

- Use plain palette names (`purple`, `amber`); shades such as `purple-400`
  are silently ignored in classes and render grey.
- An edge that crosses the layout (a feedback loop, a side effect) reads
  better with `[constraint: false]`; its label may land far from the line, so
  explain it in the `legend:` instead.
