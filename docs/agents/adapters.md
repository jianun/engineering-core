# Agent adapters

Engineering Core works with several AI agents without per-agent engine code. Three layers keep it that way:

| Layer | What | Agent-specific? |
|---|---|---|
| Engine | the `eng` CLI: tasks, queue, trust, evidence, runners | no |
| Tool server | `eng mcp`: the engine's tools over MCP ([docs/agents/mcp.md](mcp.md)) | no |
| Adapter | how one agent is wired to the two layers above | yes, one small file each |

An **adapter** registers `eng mcp` with its agent, writes the agent's instruction block, and may add what that agent can do beyond MCP. It contains no engine logic and no tool code. Pi (`src/agents/pi.rs`) and OpenCode (`src/agents/opencode.rs`) exist today.

```bash
eng agent list                                   # known agents: found, installed, capabilities
eng agent install opencode --dry-run             # exactly what would change
eng agent install opencode                       # --scope user|project, --read-only, --force, --no-verify
eng agent status [ID]                            # exit 1 when something is not up to date
eng agent uninstall opencode                     # restores your files
```

## What `install` does for OpenCode

- **MCP server:** adds `eng` under `mcp` in `~/.config/opencode/opencode.jsonc` (an existing `.jsonc` first, else `opencode.json`; `--scope project` uses the project's file). The patcher inserts one entry and leaves every other byte alone: comments, other servers, formatting, file mode. A symlinked config is followed (the real file is edited, the link stays). The file is parsed before and after; an unparsable file is never rewritten.
- **Instructions:** appends a managed block (`<!-- engineering-core:begin … -->`) to `~/.config/opencode/AGENTS.md`; your text is untouched. Project scope leaves `AGENTS.md` alone (`eng init` writes the project block).
- **Safety:** a backup (`*.bak-<time>`) is kept before any change to an existing file; a different existing `eng` entry is preserved unless `--force`; `uninstall` removes exactly what was added (tested byte for byte against a real configuration).
- **Verification:** it asks OpenCode itself (`opencode mcp list`) and waits until `eng` shows as connected, because right after OpenCode's background service starts the first listing can be empty for a few seconds. If it does not appear (for example the running service has not reloaded), the exit status is 1 and the message says to run `opencode service restart`. `ENG_AGENT_VERIFY_SECS` shortens the wait.
- **Permissions:** not changed. Use OpenCode's `permission` settings to make `task_start`, `task_run` and `task_cancel` ask (see mcp.md).

## Writing an adapter for another agent

Add `src/agents/<agent>.rs` and register it in `agents::all()`. Implement the `Agent` trait:

| Method | Purpose |
|---|---|
| `id`, `name` | the CLI name (`claude`) and the display name |
| `detect` | find the agent's binary and version (`detect_binary`) |
| `capabilities` | whether the agent pushes results into the chat, shows an approval dialog, injects instructions every turn (documentation and `eng agent list`) |
| `install` | the **steps** that bring the agent to the wanted state |
| `uninstall` | the steps that remove them |
| `verify` | optional: ask the agent whether the integration works |

A **step** is a description (`what`, `path`, an `Action`: create, update, unchanged, preserved, remove, absent, and a note) plus an optional closure that applies it. The framework prints steps for `--dry-run` and `status`, applies them for `install`/`uninstall`, and derives the exit code, the JSON output and `eng agent list` from them. Because `status` is just `install` without applying, an adapter cannot report one thing and do another.

Reusable building blocks:

- `jsonc::set` / `jsonc::remove`: comment-preserving edits of nested JSON(C) members, with conflict detection.
- `bootstrap::block_plan` / `block_apply` / `block_remove` / `block_present`: the managed instruction block (any instruction file: `AGENTS.md`, `CLAUDE.md`, …), preserving unrelated text.
- `capture` (run a command with a timeout), `detect_binary`, `backup_file`.
- `templates/agents/mcp.AGENTS.md`: the instruction text for agents that use the MCP tools.

Rules every adapter follows: idempotent (a second install changes nothing); never overwrite a differing user setting without `--force`; back up before changing a user's file; validate before writing; never touch the user's permission settings; verify with the agent itself where it can be asked; no network access.

Tests: use a fake agent binary on `PATH` (see `tests/agent_install.rs`: a script that prints a version and answers `mcp list` from the configuration), drive `eng agent install/status/uninstall` in a temporary `HOME`, and assert that an existing configuration survives byte for byte.

### Sketch: Claude Code

Not implemented yet. It would register the server with `claude mcp add eng -- /path/to/eng mcp` (or write the project's `.mcp.json`), write the instruction block into `CLAUDE.md` (Claude Code reads `CLAUDE.md`, not `AGENTS.md`), verify with `claude mcp list`, and could later add hooks that block raw build commands. Only `src/agents/claude.rs` would be new.

## Pi

`eng agent install pi` applies the same files `eng setup` installs for Pi (the extension and the global AGENTS block), through the same code path; `status` reports whether they are current. Pi keeps the richest integration (exact plan per run, results pushed into the conversation, per-turn instructions), which is why its capabilities differ from the MCP agents'.
