# Workspace

A desktop AI workspace for Windows and Linux: one conversation across API
models and a local model, a code editor with language servers and a debugger,
agent teams that plan and build in parallel, and the Workshop for designing
software visually. See [what's new](CHANGELOG.md).

<!-- Screenshot: put the image in images/ and uncomment.
![Workspace](images/workspace.png)
-->

- **Chat with any model, switch freely.** Anthropic, OpenAI, Gemini, any
  OpenAI-compatible endpoint (OpenRouter, Groq, a local llama.cpp) and a built-in
  engine for GGUF models, where Qwen and Llama work on your files too. Switching to a model with a smaller window summarises
  the older messages and keeps the recent ones, and shows you exactly what the
  model received.
- **A real editor.** Language servers (definitions, references, rename, code
  actions), a debugger, git (changed lines, staging, commits, blame), split
  editors, a terminal, Ctrl+P, Vim mode, your own keymap. **Run** compiles and
  runs Python, JavaScript/TypeScript, C/C++, Rust, Java, Kotlin, Ruby, PHP and
  LaTeX files.
- **Agent teams.** Tick *Coordinate*: a lead model plans the task and starts
  workers (on a cheaper model if you like) that run side by side, talk in a team
  chat you can watch and join, work in their own git copies, and ask you only
  when it matters. **Settings → Team mode** gives each worker role its own
  model and fallbacks. Ask a team how some app, binary or website does something,
  and it switches on the bundled [Reverse Engineer Anything](https://github.com/morluto/rea)
  to inspect it without its source.
- **Git and GitHub.** Branches, push and pull, the branch's pull request and
  CI, cloning a repo, and GitHub's own tools for the agent if you want them.
- **The Workshop.** Draw a system from 82 parts and 29 connectors, or from a
  description. Simulate its load, a traffic spike or an outage to find bugs and
  bottlenecks, then have agents build it and measure the real thing.
- **Tools and skills.** Add MCP tool servers (with a form, or by pasting a
  config) and Claude Code-style skills (write one, or add them from GitHub)
  from Settings, without restarting. Turn a codebase into a knowledge graph you
  can explore and ask about.

## Download

Get the latest version from the
[Releases page](https://github.com/D13Maxx/WorkSpace/releases/latest).

**Windows 10/11:** download `Workspace_x.y.z_x64-setup.exe` and run it. It
installs for your user only, no admin rights needed. The installer is not
signed yet, so Windows SmartScreen may warn: choose *More info → Run anyway*.

**Linux (Ubuntu 22.04+, Debian 12+, Mint and other Debian-based systems):**
download `Workspace_x.y.z_amd64.deb`, then

```bash
sudo apt install ./Workspace_*_amd64.deb
```

Both need a 64-bit processor with AVX2, which most since 2015 have: local models
are far slower without it. The installers check. For an older computer, build
Workspace on it instead (see [DEVELOPING.md](DEVELOPING.md)).

### What else to install

Workspace itself needs nothing else to chat, edit files and run agents. Some
features use tools from your system, found on PATH. Workspace offers
*language packs* that install these for you: the Windows installer asks once
it's done, and on Ubuntu and Debian the first start does (more later in
**Settings → Languages**); see the [guide](GUIDE.md#language-packs).
Otherwise:

| To use | Install |
| --- | --- |
| Git features, agent workers in their own copies | Git |
| Running `.py` files, AI knowledge graphs | Python 3, Node.js |
| Running `.js` / `.ts` files, tool servers started with `npx` | Node.js |
| Reverse engineering in agent teams | Node.js 22.23.4+, 24.22.1+ or 26.12.1+; for native binaries also Ghidra, IDA or Hopper |
| Running C/C++ | gcc/g++ or clang |
| Language servers | the server for each language, e.g. `rust-analyzer`, `pyright`, `typescript-language-server`, `clangd` |
| The debugger | `lldb-dap` (from LLVM) |
| GitHub tools for the agent | [github-mcp-server](https://github.com/github/github-mcp-server) |

On Windows:

```powershell
winget install Git.Git OpenJS.NodeJS Python.Python.3.13 LLVM.LLVM
```

On Linux:

```bash
sudo apt install git nodejs python3 clangd lldb
```

Restart Workspace after installing so it sees the new PATH.

## Getting started

1. Open **Settings** (the gear at the bottom of the icon strip on the left).
   Under **API keys**, paste a key next to `anthropic`, `openai` or
   `gemini`, or under **OpenAI-compatible endpoints** add one such as
   OpenRouter (`https://openrouter.ai/api/v1`) or Groq
   (`https://api.groq.com/openai/v1`).
   You can also load a local `.gguf` model instead. Most Qwen and Llama ones
   can work on files too, though builds and teams need one of the others.
2. Pick a model at the top of a chat and start talking.
3. Open a folder (or clone a repo) from the buttons above the file tree to
   edit its files and let the agent work on them. Edits show as diffs with
   Undo; commands ask before they run.
4. For a bigger task, tick **Coordinate** under the message box and the model
   runs it as a team.

The [guide](GUIDE.md) covers each feature in detail: providers, agent
teams, local models, running code, the Workshop, tool servers, skills and
knowledge graphs.

## Your data

API keys are kept in your system's credential store (Windows Credential
Manager, or the Linux desktop keyring such as GNOME Keyring or KWallet) and
nowhere else: not in the database, not in logs, not in exports. Conversations,
settings and your parts inventory live in the app data folder:

- Windows: `%APPDATA%\dev.debargha.friday`
- Linux: `~/.local/share/dev.debargha.friday`

Chats, images and attachments there are encrypted, with a random key kept in
the same credential store. That protects copies and backups of the folder and
other users of the computer, not someone signed in as you. **Settings → Chat
encryption** turns it off, or on again, at the next start. Without a credential
store, as on a headless Linux box, chats stay unencrypted.

Nothing leaves the computer except what you send to a model's provider and to
tool servers you connect; with a local model, nothing does.

## Build from source

See [DEVELOPING.md](DEVELOPING.md) for building, testing, releasing and
how the code is laid out.

## License

Apache License 2.0; see [LICENSE](LICENSE). The bundled Ponytail and
Understand-Anything skills and pipeline, and Reverse Engineer Anything, are MIT,
with their licences alongside. The installers bring the licences of every library
Workspace is built with, in `licenses` where it is installed. Reverse Engineer Anything is for software you
own or are allowed to examine.
