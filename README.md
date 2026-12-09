# crew-ai

A provider-agnostic agent swarm CLI. The Orchestrator plans a batch of work, delegates assignments to subagents, and synthesizes their results. Every agent gets its instructions from a role preset. The built-in presets are Orchestrator, Researcher, Builder, and Reviewer.

## Install

The [release page](https://github.com/mivnixv/crew-ai/releases/latest) provides x64 and ARM64 binaries for macOS, Linux, and Windows, with SHA-256 checksums. The binaries run without Rust installed.

### macOS with Homebrew

```sh
brew tap mivnixv/crew-ai https://github.com/mivnixv/crew-ai.git
brew install mivnixv/crew-ai/crew-ai && crew-ai init
```

### Linux

Requires glibc 2.35 or later. Run this in a POSIX shell with `curl`, `tar`, and `sha256sum`.

```sh
(
  set -eu
  case "$(uname -m)" in
    x86_64) arch=x64 ;;
    aarch64|arm64) arch=arm64 ;;
    *) echo "Unsupported architecture" >&2; exit 1 ;;
  esac
  asset="crew-ai-linux-$arch.tar.gz"
  release=https://github.com/mivnixv/crew-ai/releases/latest/download
  tmp=$(mktemp -d)
  trap 'rm -rf -- "$tmp"' EXIT
  curl -fsSL "$release/$asset" -o "$tmp/$asset"
  curl -fsSL "$release/SHA256SUMS" -o "$tmp/SHA256SUMS"
  (cd "$tmp" && grep "  $asset\$" SHA256SUMS | sha256sum -c -)
  mkdir -p -m 700 "$HOME/.agents/crew-ai"
  tar -xzf "$tmp/$asset" -C "$HOME/.agents/crew-ai"
  "$HOME/.agents/crew-ai/crew-ai" init
)
```

Run the binary at `$HOME/.agents/crew-ai/crew-ai`.

### Windows PowerShell

```powershell
$arch = switch ([System.Runtime.InteropServices.RuntimeInformation]::OSArchitecture.ToString()) {
    'X64' { 'x64' }
    'Arm64' { 'arm64' }
    default { throw 'Unsupported architecture' }
}
$root = Join-Path $HOME '.agents\crew-ai'
$release = 'https://github.com/mivnixv/crew-ai/releases/latest/download'
$asset = "crew-ai-windows-$arch.zip"
$zip = Join-Path ([System.IO.Path]::GetTempPath()) ("crew-ai-{0}.zip" -f [guid]::NewGuid())
$checksums = "$zip.sha256"
try {
    Invoke-WebRequest -UseBasicParsing "$release/$asset" -OutFile $zip -ErrorAction Stop
    Invoke-WebRequest -UseBasicParsing "$release/SHA256SUMS" -OutFile $checksums -ErrorAction Stop
    $entry = Get-Content -LiteralPath $checksums | Where-Object { $_.EndsWith("  $asset") }
    if (-not $entry -or (Get-FileHash -Path $zip).Hash -ne ($entry -split '\s+')[0]) {
        throw 'Checksum verification failed'
    }
    Expand-Archive -LiteralPath $zip -DestinationPath $root -Force -ErrorAction Stop
    & (Join-Path $root 'crew-ai.exe') init
    if ($LASTEXITCODE -ne 0) { throw 'crew-ai init failed' }
} finally {
    Remove-Item -LiteralPath $zip, $checksums -ErrorAction SilentlyContinue
}
```

Run the binary with `& "$HOME\.agents\crew-ai\crew-ai.exe"`.

## Configure and run

The first install creates these files under `~/.agents/crew-ai`:

- `config.json` stores provider selections and swarm options.
- `roles.json` defines each role's prompt and optional provider and model overrides.
- `agents.md` adds shared project context and working conventions to every role's prompt.
- `orchestrator.md` adds instructions for the Orchestrator's planning and final answer.

Edit either Markdown file to customize the next run. crew-ai includes the content in the prompt sent to the provider CLI. Run `crew-ai init` to create missing files while keeping your edits.

1. Install a provider CLI, put it on `PATH`, and sign in or configure it using that CLI.
2. Run `crew-ai providers` to see what was detected. crew-ai uses the first installed provider in the list unless you select one explicitly with `crew-ai providers use <id>`. Use `crew-ai providers use auto` to restore automatic selection.
3. Run a goal and inspect its transcript.

   ```sh
   crew-ai run "Compare three approaches to reducing support wait times"
   crew-ai sessions
   crew-ai show <session-id>
   ```

   Use `crew-ai run -` to pass a goal and supporting material through stdin.

### Provider CLIs

Built-in adapters include OpenAI Codex (`codex`), Claude Code (`claude`), Google Antigravity (`antigravity`, executable `agy`), Gemini CLI (`gemini`), GitHub Copilot (`copilot`), Cursor (`cursor`, executable `cursor-agent`), OpenCode (`opencode`), Grok Build (`grok`), Factory Droid (`droid`), Qwen Code (`qwen`), Amp (`amp`), Goose (`goose`), Pi (`pi`), Mistral Vibe (`vibe`), and `bbdev`.

The `bbdev` preset expects a one-shot executable that reads a prompt from stdin and prints the final answer to stdout. If your installation needs arguments or uses another invocation, register its command or a wrapper with `providers add`. The same interface works with other CLIs.

```sh
crew-ai providers add my-provider -- my-provider chat --non-interactive
crew-ai providers use my-provider
```

The command runs directly with the supplied arguments. A wrapper can adapt stdin and stdout to the provider's own protocol. Use absolute paths for any wrapper scripts. On Windows, Copilot and Cursor adapters that pass a prompt as an argument require a native executable or a stdin wrapper.

For a specific role, set `provider` to a listed ID in `roles.json`. Leave `model` unset to use the CLI's own selection, or set it where the adapter supports a model flag. crew-ai delegates credentials and sign-in entirely to the provider CLI. When upgrading from an API-based version, select a CLI with `crew-ai providers use <id>` or `use auto`. Saving the choice drops the old endpoint settings and keeps swarm options. Existing role references to `openai` and `anthropic` map to Codex and Claude Code.

The swarm runs all assignments concurrently by default. Set optional positive integers `parallelism` or `max_tasks` in `config.json` to cap concurrent calls or assignments per run. You can also set `timeout_seconds` for each provider process. A run invokes the CLI once for planning, once per assignment, and once for synthesis.

crew-ai stores its transcripts and temporary provider workspaces under `~/.agents/crew-ai/sessions/`. It uses non-persistent modes where exposed. An installed provider can still keep its own history or settings according to its configuration, including after crew-ai is uninstalled.

## Continue a crew task

```sh
crew-ai run "Draft an implementation plan"
crew-ai agents <session-id>
crew-ai agent add <session-id> reviewer
crew-ai continue <session-id> "Have the reviewer check the plan, then revise it"
```

Each `run` creates a crew session and prints its ID to stderr. When a request finishes, the CLI exits and the saved crew waits for another request. Use `continue` with the same ID for as many requests as needed. The Orchestrator can reuse an existing agent by ID or spawn another from the configured role presets. Use `agent add` between requests to add a worker explicitly. Each agent keeps its own recorded assignments and results, and crew-ai passes that history to the provider when reusing the agent.

An agent captures its role, provider, and model override when it joins. Changes to role presets apply to newly added agents. The Orchestrator also receives the earlier requests and answers for the crew. The session processes one request at a time.

### Queue or steer work

```sh
crew-ai send <session-id> "Compare the plan with our requirements"
crew-ai send <session-id> --steer "Reassign the remaining work to a reviewer"
crew-ai agent add <session-id> reviewer --steer

crew-ai send <session-id> --to <agent-id> "Explain your recommendation"
crew-ai send <session-id> --steer --to <agent-id> "Check the assumption first"
```

- **Queue** is the default. Requests wait behind the active request and run in order. `continue` is an alias for `send`.
- **Steer** interrupts the active request and runs before queued work. When addressed to the Orchestrator, it passes the interrupted plan's unfinished assignments and completed results to the next planning pass. `agent add --steer` applies the roster change and replans interrupted Orchestrator work with the new agent included.
- **Direct work** uses `--to <agent-id>` and runs only on that agent, with its history. Direct steering interrupts the active crew request and runs the direct command first. Send a steer request to the Orchestrator when you want it to replan the interrupted crew work.

If another process already owns the crew, a submission returns its request ID immediately. The current owner drains the queue. If the crew is idle, the submitting command processes the queue itself.

### Manage pending requests

```sh
crew-ai queue <session-id> --json
crew-ai queue move <session-id> <request-id> front
crew-ai queue move <session-id> <request-id> back
crew-ai queue cancel <session-id> <request-id>
crew-ai queue run <session-id>
```

`queue move` changes the order within a mode. Steer stays ahead of queue. Move and cancel apply to pending requests. `queue run` resumes pending work if the previous CLI process exited unexpectedly.

## Build on the CLI

Run `crew-ai` as a subprocess and read its standard output.

```sh
crew-ai roles --json
crew-ai providers --json
crew-ai sessions --json
crew-ai run --jsonl "Compare these options"
crew-ai continue <session-id> --jsonl "Refine the second option"
crew-ai send <session-id> --steer --to <agent-id> --jsonl "Check the assumption"
crew-ai queue <session-id> --json
crew-ai agents <session-id> --json
crew-ai show <session-id>
```

- `roles --json` returns an object with `schema_version` and a `roles` array. Each role has `id`, `name`, `kind` (`orchestrator` or `worker`), `prompt`, `provider` (null when none is selected or detected), and `model` (null when the provider CLI chooses).
- `providers --json` returns an object with `schema_version`, the `selected` provider ID or null, and a `providers` array of objects with `id`, `command`, and `installed`. Detection checks executable availability.
- `sessions --json` returns an object with `schema_version` and a `sessions` array of session IDs, newest first. Use `show` to get a session's recorded state and outputs.
- `agents <session-id> --json` returns the crew status (`waiting`, `running`, or `interrupted`), latest turn ID, and agents with their stable IDs and recorded histories.
- `queue <session-id> --json` returns `claimed` (the active queued request ID or null) and `requests` in dispatch order. Each request includes its ID, mode, and work (`send` or `add`).
- `run --jsonl` and `send <session-id> --jsonl` flush JSON Lines. Use `-` as the goal to read from stdin. When another CLI owns the session, `send` returns a `request_queued` acknowledgement with the request ID. The owning process writes the execution events to the session transcript and, if it was launched with `--jsonl`, to its stdout.

Each transcript event has `schema_version` (currently `1`), `session_id`, `process_id` (the CLI process ID), `seq` (starting at 1 per session), `turn_id` (starting at 1 per request, null for queue and roster changes between requests), `request_id` (null for the initial run), `target`, `time_ms` (Unix time in milliseconds), `event`, and `data`.

| Event | Data |
| --- | --- |
| `started` | The goal as a string. |
| `request_started` | The queued message selected for execution. |
| `request_requeued` | A previously claimed message recovered before it had started a turn. |
| `request_finished` | The result of a roster change or an error before a turn started. |
| `roles` | A snapshot of the roles used for this run, in the same format as the `roles` array. |
| `agent_added` | The new agent's ID, role, name, prompt, provider, and model override. |
| `reassigning` | The previous goal, unfinished assignments, and completed results passed to the new plan. |
| `phase` | An object with `role` and `phase` (`planning` or `synthesizing`). |
| `planner_output` | The raw planning response as a string. |
| `plan` | An array of assignments with `assignment_id`, `agent_id`, `role` (role ID), and `task`. |
| `worker_started` | The `assignment_id`, `agent_id`, and an `assignment` object with `role` and `task`. |
| `worker` | The same assignment fields and either `output` or `error`. Results can arrive out of order. |
| `completed` | The answer to this request as a string. The crew can accept another request. |
| `interrupted` | The goal, unfinished assignments, and completed results at the point a steer request interrupted the turn. |
| `failed` | The request error as a string. The current CLI exits nonzero if its own request fails. |

Use `assignment_id` to correlate task events within a session and `agent_id` to group an agent's tasks across requests. A request with no terminal event is incomplete when the subprocess has exited. The next `continue` records that interruption before starting a new request. Errors before a session starts go to stderr with a nonzero exit code. An active or interrupted transcript can end with a partial line, so replay complete lines only. Older transcripts remain readable through `show` and may lack newer fields. Clients should ignore unknown fields and event types within schema version 1.

## Uninstall

Stop any active runs, then remove the binary and local data. This permanently deletes presets, settings, and session transcripts.

**Homebrew**

```sh
brew uninstall mivnixv/crew-ai/crew-ai
brew cleanup --prune=all mivnixv/crew-ai/crew-ai
brew untrust --formula mivnixv/crew-ai/crew-ai
brew untap mivnixv/crew-ai
rm -rf -- "$HOME/.agents/crew-ai"
```

**Linux**

```sh
rm -rf -- "$HOME/.agents/crew-ai"
```

**Windows**

```powershell
Remove-Item -LiteralPath (Join-Path $HOME '.agents\crew-ai') -Recurse -Force
```

## Build from source

Run `cargo test --locked` and `cargo build --release --locked`. Tests use Python 3 to mock provider CLIs. The binary is in `target/release`. Pushing a version tag builds, tests, and publishes all six release archives. After publication, update the Homebrew formula's URLs, version, and macOS checksums.
