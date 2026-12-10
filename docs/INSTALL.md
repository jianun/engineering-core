# Installation guide

How to install Engineering Core (`eng`), connect a build environment, and wire it into an AI agent. For daily use see [USER-GUIDE.md](USER-GUIDE.md); for how it works see [DESIGN.md](DESIGN.md).

## 1. What you need

| Needed | For | Notes |
|---|---|---|
| Linux (macOS builds, but only Linux is tested end to end) | everything | |
| Rust toolchain (`cargo`, a recent stable) | building `eng` | `rustup update stable` |
| `git` | module discovery and the "is this code verified?" evidence | projects outside Git work, but evidence is `unknown` |
| `bash` | the runner scripts and helper scripts | |
| Docker | `eng env attach` finds the container that mounts your checkout | not needed with `--no-docker` (runner on the host) |
| An AI agent (optional) | Pi 1.8 or OpenCode 2.x today | `eng` also works from a plain terminal |
| Node / `npx` (optional) | development only: the extension type-check and ShellCheck in `scripts/check.sh` | |

`eng` never starts Docker, never runs `lunch` or `envsetup`, and never installs anything outside the paths listed in section 6.

## 2. Install the program

```bash
git clone <repository URL> ~/tools/engineering-core
cd ~/tools/engineering-core
cargo install --locked --path . --force     # puts `eng` in ~/.cargo/bin
eng --help                                  # make sure ~/.cargo/bin is on PATH
```

To check a checkout before installing: `bash scripts/check.sh` (format, clippy, all tests, runner smoke test, ShellCheck, extension type-check, release build).

## 3. Once per machine: `eng setup`

```bash
eng setup --dry-run        # shows exactly what would be written
eng setup
```

It installs, under `~/.config/engineering-core/`, the runner scripts and model-routing policies, the Pi extension (`~/.pi/agent/extensions/engineering-core.ts`) and a managed block in `~/.pi/agent/AGENTS.md`. Files you changed and symlinks are never overwritten; `eng setup --upgrade` refreshes unmodified files, writes `*.eng-new` proposals for modified ones, and keeps backups.

Platform helpers are optional: `eng setup --profile android` installs the Android device-test helper ([profiles/android.md](profiles/android.md)).

If you do not use Pi you can skip the Pi parts: they are harmless but unused. Use section 5 for your agent.

## 4. Connect a build environment (once per SDK shell)

Skip this section if tasks run directly on the host (no `environment` in the module configuration).

1. Start your SDK shell the way you always do (container, Tmux, `source build/envsetup.sh && lunch ...`). This stays your shell; `eng` does not touch it.
2. On the host, from inside the checkout:

   ```bash
   eng env attach phoenix          # --container C, --no-docker, --host-root/--runtime-root, --dry-run
   ```

   `eng` finds the container and the bind mount, prepares a private mailbox (`<host root>/.eng-mailbox/phoenix`, mode 0700, git-ignored), copies the runner scripts and helpers into it, and prints one command.
3. Run that command in the SDK shell. It starts a detached runner that inherits the shell's **exported** variables (aliases and shell functions such as `m`/`mm` are not inherited), answers a one-time challenge, and returns; the shell stays usable.
4. The host verifies the handshake (challenge, live runner, container identity) and registers the environment. Check it:

   ```bash
   eng env status phoenix          # ready | busy | stale | ...
   ```

Requirements: the container user can read and write the 0700 mailbox (same UID as the host user, or root). Re-run `eng env attach NAME` after you recreate the container or restart the runner outside `eng` (the recorded container ID and the runner generation are checked before every dispatch), and after upgrading `eng` to refresh the runner scripts.

## 5. Once per module

```bash
cd ~/Phoenix_workspace/phx-aosp/vendor/ford/hardware/tcu/soa-proxy
eng init --build-cmd 'mm my.unittests' --test-cmd 'helper:eng-device-test.sh my.unittests'   # --dry-run first
eng preview build               # the exact plan: commands, runtime, files covered by approval
eng trust                       # your approval; binds configuration, environment profile and scripts
eng doctor                      # everything the first run needs
```

`eng init` writes `.pi/engineering.json` (two lines are enough for a shared environment) and the project block in `AGENTS.md`. `eng trust` is always a human decision: agents are instructed never to run it.

## 6. Connect an AI agent

### OpenCode

```bash
eng agent install opencode --dry-run     # what would change
eng agent install opencode               # MCP entry + instruction block, backups kept, then checks `opencode mcp list`
eng agent status opencode
```

It edits `~/.config/opencode/opencode.jsonc` (or `.json`) by inserting one `mcp.eng` entry and leaves everything else in your file untouched, and appends a managed block to `~/.config/opencode/AGENTS.md`. If verification does not show `eng connected` (OpenCode's background service can be slow to pick up changes), run `opencode service restart` or restart OpenCode and check `opencode mcp list`. Use OpenCode's `permission` settings to make `task_start`, `task_run` and `task_cancel` ask first. Details: [agents/mcp.md](agents/mcp.md).

### Pi

`eng setup` (section 3) already installed the extension. `eng agent status pi` reports whether it is current. In a configured module just start `pi`; the extension adds the project's engineering context to every turn.

### Other agents

Any MCP-capable agent can run `eng mcp` as a stdio server (see [agents/mcp.md](agents/mcp.md)). A new agent gets one-command installation by adding an adapter ([agents/adapters.md](agents/adapters.md)).

## 7. Verify the installation

| Check | Expected |
|---|---|
| `eng --version` or `eng --help` | the installed version |
| `eng env status NAME` | `ready` (or `busy` while a task runs) |
| `eng doctor` in a module | no errors |
| `eng preview build` | the plan you expect (commands, runtime, files covered by approval) |
| `eng context` | `trusted: true` after `eng trust`, and the environment state |
| `eng run build` | passed, with a log under `~/.local/state/engineering-core/native-runs/` |
| `eng evidence` | `verified` after a passing build and test on the current code |
| `eng agent status opencode` | up to date, `eng connected` |

## 8. Upgrading

```bash
cd ~/tools/engineering-core && git pull --ff-only
cargo install --locked --path . --force
eng setup --upgrade --dry-run && eng setup --upgrade     # scripts, extension, policies, AGENTS block
eng env attach NAME                                      # refresh the runner scripts in the environment
eng agent install opencode                               # a no-op if nothing changed
```

Modules configured before 1.4 keep working; `eng migrate --dry-run` converts them to a registered environment ([../MIGRATION.md](../MIGRATION.md)). Editing a script that a task runs, the configuration or the environment profile requires `eng trust` again; that is by design.

## 9. Uninstalling

```bash
eng agent uninstall opencode          # removes exactly what install added; your other settings stay
eng env stop NAME                     # stops only the runner; never the container
eng env remove NAME                   # removes only the profile
cargo uninstall engineering-core
```

Pi: remove `~/.pi/agent/extensions/engineering-core.ts` and the managed block (`<!-- engineering-core:begin … -->` to `end`) from `~/.pi/agent/AGENTS.md` by hand. Data you may also delete: `~/.config/engineering-core/` (policies, helpers, trust records, environment profiles) and `~/.local/state/engineering-core/` (run history, locks). Per module: `.pi/engineering.json` and the project block in `AGENTS.md`.

## 10. Where things live

| Path | Contents |
|---|---|
| `~/.cargo/bin/eng` | the program |
| `~/.config/engineering-core/` | `scripts/` (runner), `helpers/`, `environments/NAME.json`, `trust/`, `models.json`, `routing.json`, `install-manifest.json` |
| `~/.local/state/engineering-core/` | `native-runs/<id>/` (record + log), `locks/`, `environments/` (runtime state) |
| `<module>/.pi/engineering.json` | the module's configuration (commit it) |
| `<host root>/.eng-mailbox/NAME/` | the environment's mailbox: runner scripts, helpers, requests and results (private, git-ignored) |
| `~/.pi/agent/` | Pi extension and AGENTS block |
| `~/.config/opencode/` | the `mcp.eng` entry and the AGENTS block |

## 11. Troubleshooting

| You see | Meaning and what to do |
|---|---|
| `Configuration not trusted; inspect it and run trust explicitly` | the configuration, profile or a script changed since approval. Review with `eng preview TASK`, then `eng trust`. |
| `Runner for environment X is not running; reattach with eng env attach X` | no runner. Rerun the printed command in the SDK shell. |
| `Runner for environment X is gone (its heartbeat is quiet and its lock is free)` | the runner died. Reattach. |
| `runner heartbeat is quiet and its lock cannot be checked` | the runner may be busy or gone and the lock file is unreadable; wait, or check `eng env status X`. |
| `Project, build root or shared environment is busy` | a foreground `eng run` found another run. Use `eng start` (queues), or wait. |
| `Unresolved run ID; inspect before reuse` | an earlier run ended `uncertain` or `abandoned`; its processes may still run. Look at `eng status ID`, then `eng recover ID` once you have checked. |
| `runner was restarted outside eng env attach (generation changed)` / container replaced | run `eng env attach NAME` again. |
| A test run is `failed` with exit code 69 | evidence reports it `blocked`: a prerequisite such as the device is unavailable (for example `adb reports no response`). Restore it and rerun; do not change code. |
| `eng env status` shows `stale` | the runner is gone (a quiet heartbeat with a held lock is `busy`, not `stale`). Reattach. |
| OpenCode: `eng` not listed after install | `opencode service restart`, then `opencode mcp list`. The first listing after the service starts can be empty for a few seconds. |
| Task cannot find `mm`, `m` or a function | only exported variables are inherited. Source what you need inside the task script. |

More detail on every state and error code: [DESIGN.md](DESIGN.md) sections 7 and 11.
