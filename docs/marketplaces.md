# Skills, plugins and marketplaces

## Use

```bash
aifx marketplace add community https://github.com/example/skills-marketplace.git
aifx skill search "code review"
aifx skill inspect code-review          # files, permissions, source
aifx skill add code-review              # for you, everywhere
aifx plugin add data-analyst --scope project   # for this repository
aifx skill list
aifx skill update                       # --scope project for the repository
aifx skill remove code-review
```

`add`, `remove` and `update` accept `--dry-run`. `add` accepts `--version ^1.2`.

Skills are copied to `~/.claude/skills` and `~/.agents/skills` (Codex), or to `.claude/skills` and
`.agents/skills` in a project. `aifx agent run` installs whatever the configuration declares, so an
organization or team layer that lists `skills` provides an always-on set.

## What is written where

| File | Content |
|---|---|
| `packages.yaml` (`~/.config/aifx/`, or `.aifx/`) | what you added; managed by `aifx` |
| `lock.yaml` (same places) | exact versions, revisions and checksums |
| `~/.config/aifx/marketplaces.yaml` | registered marketplaces |

Commit `.aifx/packages.yaml` and `.aifx/lock.yaml`. Placed project skills ignore themselves in Git;
a teammate's `aifx agent run` recreates them from the lock file.

`aifx` never overwrites or deletes a file it did not write, or one you edited afterwards.

## Making a marketplace

A Git repository or a directory:

```text
marketplace.yaml
skills/code-review/skill.yaml
skills/code-review/SKILL.md
plugins/data-analyst/plugin.yaml
```

```yaml
# marketplace.yaml
schema_version: 1
id: community
packages:
  skills:
    - {id: code-review, path: skills/code-review, version: 1.2.0, description: Review code, tags: [review]}
  plugins:
    - {id: data-analyst, path: plugins/data-analyst, version: 1.0.0}
```

```yaml
# skills/code-review/skill.yaml
id: code-review
name: Code review
version: 1.2.0
description: Review code for correctness.
publisher: community
# optional: agents: [claude, codex], permissions, tags, license
# optional: dependencies: [{id: other-skill, version: ^1}]
```

`SKILL.md` needs frontmatter with `name` and `description`.

```yaml
# plugins/data-analyst/plugin.yaml
id: data-analyst
name: Data analyst
version: 1.0.0
description: Data analysis skills.
publisher: community
skills: [{id: code-review}]
# optional: dependencies (other plugins), conflicts, permissions
```

A project may also declare marketplaces in `.aifx/config.yaml`; they are used once you trust it:

```yaml
version: 1
marketplaces:
  team: {git: git@github.com:example/skills.git}
skills: [{id: team/code-review}]
```

## Limits

- Plugins that declare MCP servers cannot be installed yet (M3).
- Symlinks, submodules and `.mcp.json` are refused. A package is at most 500 files and 10 MiB.
  `aifx` never runs package scripts, but an agent may run them when it uses the skill.
- A marketplace offers one version of each package at a time. Older versions install only from a
  lock file or the local copy.
- A personal skill overrides a project skill of the same name in Claude Code.
- Codex 0.176 and later do not show skill descriptions up front. Name the skill as `$name`, or set
  `omit_skill_descriptions = false` under `[features]` in `~/.codex/config.toml`.
