# What's new in Workspace

## 0.3.0 (January 2027)

The biggest update so far: a new look, a much larger Workshop, local models that
work on your files, and agent teams you can rely on.

### New

- **Local models do real work.** Qwen and Llama models that run on your own
  computer can read, search and edit your files, hold much longer chats, and run
  about five times faster.
- **OpenAI and Gemini models can use tools,** so they work on files and build
  projects as Claude does. Models that can only chat say so.
- **A new look.** A dark design in red and black, new fonts and icons, and a chat
  that reads like a log of what the agent did.
- **The Workshop grew up.** 82 parts and 29 connectors, and a system can be drawn
  from a description. *Run over time* plays a traffic spike, slow growth or an
  outage, with real waiting times, and finds retry storms and services that block
  each other. Many findings fix themselves with a click. Undo, copy and paste
  work, and an agent can build only what changed since the last build.
- **See what it costs.** The tokens and the cost of every reply, by chat, model
  and worker, where the provider says what it charged. Prompts are cached, so
  long agent runs cost less.
- **More languages.** Java, Kotlin, Ruby and PHP, or any language you add
  yourself, installed from *Settings → Languages*.
- **Agent teams share a board** for the decisions everyone must follow. The
  explorer and reviewer can only read, and that is enforced.

### Better

- A team run that is cut off, because Workspace closed or the lead ran out of
  rounds, can be resumed where it stopped.
- Workers wait out rate limits and outages, or move to another model. One that
  runs out of rounds still reports what it did.
- Claude and OpenAI models get their real limits: replies of up to 32,000 tokens
  instead of 4,096, and far longer chats before older messages are summarised.
- A reply cut off at its limit says so. Before, it looked finished although the
  file it was writing was lost.
- The model list shows only models that can chat, and keeps itself up to date.
- Chats open at the newest message and follow a reply as it is written.
- Closing Workspace asks about unsaved files, by name.

### Fixed

- Work a helper saved as its own git commit is no longer deleted.
- Stop ends commands, programs and tool scripts with everything they started,
  and can no longer leave a Claude chat stuck.
- A new user's first chat uses a model that exists.
- The Changes panel and agent teams work in a folder inside a bigger git project.
- Merging a worker's changes keeps older text files that are not UTF-8 intact.
- Agents cannot change git's own files, and a file cannot pass itself off to a
  local model as a message from you.
- Libraries with known security holes are updated, among them the ones for
  encrypted connections and for running tool scripts.

### Before you update

- Your chats, settings and keys stay as they are. Once 0.3.0 has opened them,
  version 0.2.0 cannot any more.
- Workspace now needs a processor with AVX2, which most since 2015 have. The
  installers check, and leave your old version alone if it is missing.
- Mixture-of-experts Llama models no longer load.
