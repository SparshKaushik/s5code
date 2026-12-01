//! Checkout-scoped reads shared by Projects settings, thread details, and the diff panel.
pub mod approval;
pub mod projects;
pub mod repositories;

use crate::{App, env, settings::permissions};
use serde_json::{Value, json};
use std::collections::HashMap;

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub struct Checkout {
    pub environment: String,
    pub project: String,
}

impl Checkout {
    pub fn new(environment: &str, project: &str) -> Self {
        Self {
            environment: environment.into(),
            project: project.into(),
        }
    }

    pub fn can(&self, s: &App, scope: &str) -> bool {
        permissions::can_on(s, &self.environment, scope)
    }

    fn input(&self) -> Value {
        json!({"projectId": self.project})
    }
}

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
enum Read {
    Folders(Checkout),
    Scan(Checkout, String),
    Layout(Checkout),
    Task(Checkout, String),
    Browse(Checkout, String, String),
}

impl Read {
    fn checkout(&self) -> &Checkout {
        match self {
            Self::Folders(c)
            | Self::Scan(c, _)
            | Self::Layout(c)
            | Self::Task(c, _)
            | Self::Browse(c, _, _) => c,
        }
    }

    fn rpc(&self) -> (&'static str, Value) {
        match self {
            Self::Folders(c) => ("workspace.listFolders", c.input()),
            Self::Scan(_, root) => ("workspace.scanFolders", json!({"workspaceRoot": root})),
            Self::Layout(c) => ("workspace.layoutCommands", c.input()),
            Self::Task(_, path) => ("workspace.taskFolder", json!({"worktreePath": path})),
            Self::Browse(_, root, path) => (
                "filesystem.browse",
                json!({"cwd": root, "partialPath": path}),
            ),
        }
    }
}

#[derive(Default)]
pub struct Ui {
    reads: HashMap<Read, Result<Value, Value>>,
    pending: Vec<(u64, Read)>,
    projects: projects::Ui,
    repositories: repositories::Ui,
    approval: approval::Ui,
}

fn rows<'a>(value: &'a Value, field: &str) -> &'a [Value] {
    value[field]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default()
}

fn value<'a>(s: &'a App, read: &Read) -> &'a Value {
    s.ui.workspaces
        .reads
        .get(read)
        .and_then(|reply| reply.as_ref().ok())
        .unwrap_or(&Value::Null)
}

fn error(s: &App, read: &Read) -> Option<String> {
    s.ui.workspaces
        .reads
        .get(read)?
        .as_ref()
        .err()
        .map(|error| error_message(error, "Try again."))
}

fn error_message(error: &Value, fallback: &str) -> String {
    error["detail"]
        .as_str()
        .filter(|detail| !detail.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| crate::shell::palette::error_message(error, fallback))
}

/// Request ids are per connection, so a reply is taken from the checkout's own environment.
fn take(s: &mut App, c: &Checkout, id: u64) -> Option<Result<Value, Value>> {
    env::net_of(s, &c.environment)?.take_reply(id)
}

fn request(s: &mut App, c: &Checkout, method: &str, payload: Value) -> Option<u64> {
    env::net_of(s, &c.environment).map(|net| net.request(method, payload))
}

fn refresh(s: &mut App, read: &Read) {
    s.ui.workspaces.reads.remove(read);
    start(s, read);
}

fn start(s: &mut App, read: &Read) {
    if s.ui
        .workspaces
        .pending
        .iter()
        .any(|(_, pending)| pending == read)
    {
        return;
    }
    let c = read.checkout();
    if !c.can(s, "filesystem:read") || !env::connected(s, &c.environment) {
        return;
    }
    let (method, payload) = read.rpc();
    if let Some(id) = request(s, c, method, payload) {
        s.ui.workspaces.pending.push((id, read.clone()));
    }
}

pub fn poll(s: &mut App) -> bool {
    let mut changed = projects::poll(s) | repositories::poll(s) | approval::poll(s);
    if !matches!(s.src, crate::data::Source::Live(_)) {
        return changed;
    }
    let wanted: Vec<_> = projects::reads(s)
        .into_iter()
        .chain(repositories::reads(s))
        .filter(|read| {
            read.checkout().can(s, "filesystem:read")
                && env::connected(s, &read.checkout().environment)
        })
        .collect();
    let ui = &mut s.ui.workspaces;
    let before = ui.reads.len();
    ui.reads.retain(|key, _| wanted.contains(key));
    changed |= before != ui.reads.len();
    for (id, read) in std::mem::take(&mut s.ui.workspaces.pending) {
        match take(s, read.checkout(), id) {
            Some(reply) if wanted.contains(&read) => {
                s.ui.workspaces.reads.insert(read, reply);
                changed = true;
            }
            Some(_) => {}
            None => s.ui.workspaces.pending.push((id, read)),
        }
    }
    for read in wanted {
        if !s.ui.workspaces.reads.contains_key(&read) {
            start(s, &read);
        }
    }
    changed
}

fn scratch(s: &App, c: &Checkout, root: &str) -> bool {
    env::source(s, &c.environment)
        .and_then(|source| source.state().config.as_ref())
        .and_then(|config| config["scratchWorkspaceRoot"].as_str())
        .is_some_and(|scratch| {
            scratch.trim_end_matches(['/', '\\']) == root.trim_end_matches(['/', '\\'])
        })
}
