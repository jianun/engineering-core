# Using Engineering Core from other AI agents (MCP)

`eng mcp` is a [Model Context Protocol](https://modelcontextprotocol.io) server over stdio. It gives any MCP-capable agent (OpenCode, Claude Code, Codex, …) the same tools the Pi extension has, backed by the same `eng` CLI. The engine, the approval model and the evidence rules are identical for every agent; only the thin integration differs.

```bash
eng mcp                  # serve on stdin/stdout (what an agent starts)
eng mcp --read-only      # only tools that cannot start, cancel or write anything
eng mcp --list-tools     # the tool definitions as JSON
eng context --prompt     # the project's agent instructions (also sent as the server's MCP `instructions`)
```

The server works on the **project of its working directory** (agents start MCP servers in the project directory). Every tool also accepts an optional absolute `project_dir`.

## Tools

| Tool | Purpose | Read-only |
|---|---|---|
| `project_context` | Roots, environment, configured tasks, trust state | yes |
| `environment_status` | Environment and runner readiness (`ready`, `busy`, `stale`, `stopped`) | yes |
| `workflow_status` | Which build/test results cover the **current** code, and the verdict | yes |
| `task_list` | Recent runs (`limit`, `status`) | yes |
| `task_status` | State of a run, with the last 20 log lines | yes |
| `task_log` | State of a run with `lines` log lines (at most 500) | yes |
| `task_wait` | Wait up to `timeout_seconds` (default 30, at most 55) for a run; `pending: true` means it is still running | yes |
| `task_plan` | The exact commands, directory, environment and approval digest a task would run with | yes |
| `task_start` | Start a task in the background; returns the run ID at once; queues when the environment is busy | no |
| `task_run` | Start a task and wait up to `timeout_seconds` (default and maximum 55); for quick tasks | no |
| `task_cancel` | Request cancellation of a run | no |
| `engineering_init` | Propose (`write: false`, default) or write a minimal `.pi/engineering.json` | no |

Run selectors are a full run ID, a unique prefix of at least 8 characters, or `latest`. Results are the JSON `data` of the CLI's `--format json` envelope; long log tails lose their oldest lines first (`log_tail_trimmed: true`), and a result never exceeds 20,000 characters.

## Safety and approval

- **The gate is `eng trust`,** which only the engineer can run. It binds the exact configuration, the environment profile and the scripts a task runs. Until then `task_plan`, `task_start` and `task_run` fail with `E_UNTRUSTED` and tell the agent to ask the engineer.
- **Runs are bound to the approved digest:** `task_start` plans first and starts with `--expected-digest`, so the run executes exactly what was approved, and the CLI re-checks it when a queued run starts.
- **The per-run dialog is the client's.** The Pi extension shows the exact plan and asks per run. With MCP, the client's own tool-permission prompt is the equivalent (it sees the tool name and arguments). Use your client's permission settings to make `task_start`, `task_run` and `task_cancel` ask. `--read-only` removes the tools that change anything.
- **Errors carry the CLI's stable codes** (`E_UNTRUSTED`, `E_ENV_UNAVAILABLE`, `E_UNRESOLVED_RUN`, …) plus guidance on what only the engineer can do (`eng trust`, `eng env attach`). Tool errors are returned as results with `isError: true`; protocol errors use the JSON-RPC codes.
- Arguments are validated strictly (run IDs, task names, ranges, single-line option strings), and every `eng` subprocess has a deadline.

## What differs from Pi

| | Pi | MCP agents |
|---|---|---|
| Result of a build | posted into the conversation when it finishes | the agent polls with `task_wait` (at most 55 s per call) |
| Approval | exact plan shown per run | the client's permission prompt; the real gate is `eng trust` |
| Progress footer, end-of-request reminder, model routing | yes | no |
| Instructions | injected into the system prompt each turn | the server's `instructions` (once, at connection) plus `AGENTS.md`/`CLAUDE.md` |

## Registering the server

**Recommended: `eng agent install opencode`** (see [adapters.md](adapters.md)). It writes the configuration entry without disturbing the rest of your file, adds the instruction block, keeps backups, and asks OpenCode whether the server connects. The manual steps below are what it does.

**OpenCode** (verified with OpenCode 2.2.5: `opencode mcp list` shows `✓ eng connected`). Put the server under `mcp.<name>` in `opencode.json`/`opencode.jsonc`, in the project or in `~/.config/opencode/`:

```json
{ "mcp": { "eng": { "type": "local", "command": ["/path/to/eng", "mcp"], "enabled": true } } }
```

Use the absolute path of `eng` (`command -v eng`), so the agent does not depend on its `PATH`. OpenCode reads both `mcp.<name>` (shown above, the shape of an existing `opencode.jsonc`) and the `mcp.servers.<name>` shape that `opencode mcp add` writes. Observed with OpenCode 2.2.5 when checking with `opencode mcp list`: right after its background service starts, the first listing can say "No MCP servers configured" for a few seconds (list again); a server added while the service was running was picked up within seconds; a server removed from the file stayed listed until the service restarted. If `eng` does not show up, run `opencode service restart` (which ends running sessions) or restart OpenCode.

**Claude Code:** `claude mcp add eng -- /path/to/eng mcp` (not yet verified here).

**Other agents:** any client that can start a local stdio MCP server: command `eng mcp`.

## Limits

- No push into the conversation: long runs are polled. A 5-minute coverage run is a polling loop of `task_wait` calls.
- Approval is the client's permission prompt; MCP elicitation (the server asking the human) is not used yet.
- `notifications/cancelled` is accepted and ignored: a cancelled `task_wait` simply runs out (at most 55 s).
- Calls are answered on separate threads; after stdin closes the server waits up to 10 s for calls in flight.
