//! Tools the model can call during a turn.
//!
//! The orchestrator only knows this trait. The MCP client implements it for
//! real servers such as Serena; tests implement it with a fake.

use ws_context::ToolSpec;

/// What running one tool produced. Errors go back to the model as text, so
/// it can correct itself rather than the turn failing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolOutput {
    pub text: String,
    pub is_error: bool,
    /// Files the call changed, when the host saw it happen: a script that
    /// edits several. Each is recorded with a diff and Undo; the model never
    /// sees them. A host that names one file up front uses `file_for` instead.
    pub changes: Vec<Change>,
}

/// One file a tool call changed. `path` must be inside the project: Undo
/// writes `before` back to it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Change {
    pub path: std::path::PathBuf,
    /// None: the call created the file.
    pub before: Option<Vec<u8>>,
    /// None: the call deleted it.
    pub after: Option<Vec<u8>>,
}

impl ToolOutput {
    #[must_use]
    pub fn ok(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            is_error: false,
            changes: Vec::new(),
        }
    }

    #[must_use]
    pub fn error(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            is_error: true,
            changes: Vec::new(),
        }
    }
}

/// What a call ended by the user answers.
pub const STOPPED: &str = "cancelled by the user while running";

#[async_trait::async_trait]
pub trait ToolHost: Send + Sync + std::fmt::Debug {
    /// Every tool on offer, with names unique across servers.
    fn specs(&self) -> Vec<ToolSpec>;

    /// The ones among them for working on files, for a model with little room.
    fn core_specs(&self) -> Vec<ToolSpec> {
        Vec::new()
    }

    /// Whether the user must approve a call before it runs. Anything that can
    /// change files or run commands must answer true.
    fn needs_approval(&self, name: &str) -> bool;

    /// The same, for one call with its arguments, where what it does depends
    /// on them (a script naming the tools it calls). Must be at least as strict
    /// as the host enforces when the call runs unapproved.
    fn needs_approval_for(&self, name: &str, _args: &serde_json::Value) -> bool {
        self.needs_approval(name)
    }

    async fn call(&self, name: &str, args: serde_json::Value) -> ToolOutput;

    /// The same, ended when `stop` is cancelled. A host whose one call can edit
    /// several files says in the answer what it had changed by then.
    async fn call_until(
        &self,
        name: &str,
        args: serde_json::Value,
        stop: &tokio_util::sync::CancellationToken,
    ) -> ToolOutput {
        tokio::select! {
            out = self.call(name, args) => out,
            () = stop.cancelled() => ToolOutput::error(STOPPED),
        }
    }

    /// Whether the tool writes files, even where it runs without asking (in a
    /// team's copy). Roles that only read never get it.
    fn changes_files(&self, _name: &str) -> bool {
        false
    }

    /// The file a call will edit, if known, so it can be snapshotted for a
    /// diff and undo. Must stay inside the project: undo writes to it.
    fn file_for(&self, _name: &str, _args: &serde_json::Value) -> Option<std::path::PathBuf> {
        None
    }

    /// Background the model should start a turn with, such as an outline of
    /// the open project. Added to the system prompt, once per turn.
    fn context(&self) -> Option<String> {
        None
    }

    /// A private copy of the project for helper `id`, so helpers cannot
    /// trample each other or the user's files. `None` when there is nothing to
    /// copy (no project open, or one outside git).
    fn isolate(&self, _id: &str) -> Option<Result<Isolated, String>> {
        None
    }

    /// The copy [`ToolHost::isolate`] made for `id`, from snapshot `base`, if
    /// it is still there: for a team run Workspace closed on.
    fn reopen(&self, _id: &str, _base: &str) -> Option<Result<Isolated, String>> {
        None
    }
}

/// Commits a helper's work given a message; whether there was any.
pub type Seal = Box<dyn Fn(&str) -> Result<bool, String> + Send + Sync>;

/// A helper's private copy of the project, from [`ToolHost::isolate`].
pub struct Isolated {
    /// The same tools, working in the copy.
    pub host: std::sync::Arc<dyn ToolHost>,
    /// The open folder it copies, where the work is merged back.
    pub root: String,
    /// Where the helper works.
    pub folder: String,
    pub branch: String,
    /// The snapshot it started from.
    pub base: String,
    /// Commit what the helper left, given a message; whether it changed
    /// anything. A copy with no changes is removed.
    pub seal: Seal,
}

impl std::fmt::Debug for Isolated {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Isolated")
            .field("folder", &self.folder)
            .field("branch", &self.branch)
            .finish_non_exhaustive()
    }
}

/// Several hosts offered as one: the skill loader alongside the MCP servers.
#[derive(Debug)]
pub struct ToolSet(Vec<std::sync::Arc<dyn ToolHost>>);

impl ToolSet {
    #[must_use]
    pub fn new(hosts: Vec<std::sync::Arc<dyn ToolHost>>) -> Self {
        Self(hosts)
    }

    fn owner(&self, name: &str) -> Option<&std::sync::Arc<dyn ToolHost>> {
        self.0
            .iter()
            .find(|h| h.specs().iter().any(|s| s.name == name))
    }

    /// A copy from the first host that makes one, working alongside the
    /// other hosts as they are.
    fn copy_with(
        &self,
        make: impl Fn(&dyn ToolHost) -> Option<Result<Isolated, String>>,
    ) -> Option<Result<Isolated, String>> {
        self.0.iter().enumerate().find_map(|(i, h)| {
            make(h.as_ref()).map(|made| {
                made.map(|mut iso| {
                    let mut hosts = self.0.clone();
                    hosts[i] = iso.host;
                    iso.host = std::sync::Arc::new(Self(hosts));
                    iso
                })
            })
        })
    }
}

#[async_trait::async_trait]
impl ToolHost for ToolSet {
    fn specs(&self) -> Vec<ToolSpec> {
        self.0.iter().flat_map(|h| h.specs()).collect()
    }

    fn core_specs(&self) -> Vec<ToolSpec> {
        self.0.iter().flat_map(|h| h.core_specs()).collect()
    }

    fn needs_approval(&self, name: &str) -> bool {
        self.owner(name).is_none_or(|h| h.needs_approval(name))
    }

    fn needs_approval_for(&self, name: &str, args: &serde_json::Value) -> bool {
        self.owner(name)
            .is_none_or(|h| h.needs_approval_for(name, args))
    }

    fn file_for(&self, name: &str, args: &serde_json::Value) -> Option<std::path::PathBuf> {
        self.owner(name).and_then(|h| h.file_for(name, args))
    }

    fn changes_files(&self, name: &str) -> bool {
        self.owner(name).is_some_and(|h| h.changes_files(name))
    }

    fn context(&self) -> Option<String> {
        let parts: Vec<String> = self.0.iter().filter_map(|h| h.context()).collect();
        (!parts.is_empty()).then(|| parts.join("\n\n"))
    }

    /// The first host that can make a copy does; the others (skills, tool
    /// servers) are shared as they are.
    fn isolate(&self, id: &str) -> Option<Result<Isolated, String>> {
        self.copy_with(|h| h.isolate(id))
    }

    fn reopen(&self, id: &str, base: &str) -> Option<Result<Isolated, String>> {
        self.copy_with(|h| h.reopen(id, base))
    }

    async fn call(&self, name: &str, args: serde_json::Value) -> ToolOutput {
        match self.owner(name) {
            Some(h) => h.call(name, args).await,
            None => ToolOutput::error(format!("there is no tool called {name}")),
        }
    }

    async fn call_until(
        &self,
        name: &str,
        args: serde_json::Value,
        stop: &tokio_util::sync::CancellationToken,
    ) -> ToolOutput {
        match self.owner(name) {
            Some(h) => h.call_until(name, args, stop).await,
            None => self.call(name, args).await,
        }
    }
}

#[cfg(test)]
mod tests {
    // Tests may unwrap and expect: a panic is the failure report.
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;
    use std::sync::Arc;

    #[derive(Debug)]
    struct One(&'static str, bool);

    #[async_trait::async_trait]
    impl ToolHost for One {
        fn specs(&self) -> Vec<ToolSpec> {
            vec![ToolSpec {
                name: self.0.to_owned(),
                description: String::new(),
                input_schema: serde_json::json!({"type": "object"}),
            }]
        }
        fn needs_approval(&self, _: &str) -> bool {
            self.1
        }
        async fn call(&self, _: &str, _: serde_json::Value) -> ToolOutput {
            ToolOutput::ok(self.0)
        }
    }

    #[tokio::test]
    async fn a_tool_set_routes_each_call_to_the_host_that_offers_it() {
        let set = ToolSet::new(vec![
            Arc::new(One("load_skill", false)),
            Arc::new(One("serena__edit", true)),
        ]);
        assert_eq!(set.specs().len(), 2);
        assert_eq!(
            set.call("serena__edit", serde_json::json!({})).await.text,
            "serena__edit"
        );
        assert!(!set.needs_approval("load_skill"));
        assert!(set.needs_approval("serena__edit"));
        assert!(set.needs_approval("missing"), "unknown asks");
        assert!(set.call("missing", serde_json::json!({})).await.is_error);
    }

    #[test]
    fn a_tool_set_asks_the_owner_about_a_call_with_its_arguments() {
        /// Asks only when the call says `risky`.
        #[derive(Debug)]
        struct Picky;
        #[async_trait::async_trait]
        impl ToolHost for Picky {
            fn specs(&self) -> Vec<ToolSpec> {
                One("execute", true).specs()
            }
            fn needs_approval(&self, _: &str) -> bool {
                true
            }
            fn needs_approval_for(&self, _: &str, args: &serde_json::Value) -> bool {
                args["risky"] == true
            }
            async fn call(&self, _: &str, _: serde_json::Value) -> ToolOutput {
                ToolOutput::ok("")
            }
        }
        let set = ToolSet::new(vec![Arc::new(One("load_skill", false)), Arc::new(Picky)]);
        let args = |risky: bool| serde_json::json!({ "risky": risky });
        assert!(!set.needs_approval_for("execute", &args(false)));
        assert!(set.needs_approval_for("execute", &args(true)));
        assert!(
            set.needs_approval_for("missing", &args(false)),
            "unknown asks"
        );
        assert!(
            !set.needs_approval_for("load_skill", &args(true)),
            "a host without its own rule keeps its name-only answer"
        );
    }
}
