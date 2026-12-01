//! `ThreadRepositorySections` and the Git targets in `DiffPanel`.

use super::{Checkout, Read, error, error_message, refresh, request, rows, scratch, take, value};
use crate::{
    App, Route, data, env, icons, kit,
    shell::palette,
    theme::{self, AlphaMul, T},
};
use rune::{El, col, el, text};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Repository {
    pub path: String,
    pub name: String,
    pub cwd: String,
}

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
struct Thread {
    checkout: Checkout,
    id: String,
    cwd: String,
    root: String,
    worktree: bool,
}

#[derive(Default)]
pub(super) struct Ui {
    picker: Option<Thread>,
    adding: Option<(u64, Thread, String)>,
    expanded: Option<Thread>,
    pins: HashMap<(String, String), Vec<Repository>>,
}

fn thread(s: &App) -> Option<Thread> {
    let Route::Thread(id) = &s.route else {
        return None;
    };
    let context = crate::chat::composer::ctx(s);
    let row = context.thread?;
    let project = context.project?;
    let checkout = Checkout::new(&env::of(s, row), data::s(project, "id"));
    let root = data::s(project, "workspaceRoot");
    if root.is_empty() || scratch(s, &checkout, root) {
        return None;
    }
    let worktree = data::s(row, "worktreePath");
    Some(Thread {
        checkout,
        id: id.clone(),
        cwd: if worktree.is_empty() { root } else { worktree }.into(),
        root: root.into(),
        worktree: !worktree.is_empty(),
    })
}

impl Thread {
    fn folder_read(&self) -> Read {
        Read::Folders(self.checkout.clone())
    }

    fn task_read(&self) -> Read {
        Read::Task(self.checkout.clone(), self.cwd.clone())
    }

    fn pin_key(&self) -> (String, String) {
        (self.checkout.environment.clone(), self.id.clone())
    }
}

fn task<'a>(s: &'a App, thread: &Thread) -> &'a Value {
    value(s, &thread.task_read())
        .get("taskFolder")
        .unwrap_or(&Value::Null)
}

pub fn project_is_worktree(s: &App) -> Option<bool> {
    let thread = thread(s)?;
    task(s, &thread)["projectIsWorktree"].as_bool()
}

pub(super) fn reads(s: &App) -> Vec<Read> {
    let Some(thread) = thread(s) else {
        return vec![];
    };
    let details = crate::chat::details::shows_repository_rows(s);
    let diff = crate::panel::repository_diff_open(s);
    let picker = s.ui.workspaces.repositories.picker.as_ref() == Some(&thread);
    let mut reads = vec![];
    if thread.worktree && (details || diff || picker) {
        reads.push(thread.task_read());
    }
    if (!thread.worktree && (diff || details)) || picker {
        reads.push(thread.folder_read());
    }
    reads
}

fn repository(path: &str, name: &str, cwd: &str) -> Option<Repository> {
    if path.is_empty() || cwd.is_empty() {
        return None;
    }
    let name = if name.is_empty() {
        path.rsplit(['/', '\\']).next().unwrap_or(path)
    } else {
        name
    };
    Some(Repository {
        path: path.into(),
        name: name.into(),
        cwd: cwd.into(),
    })
}

fn changed(projection: &Value) -> Vec<Repository> {
    let mut last = HashMap::new();
    for checkpoint in rows(projection, "checkpoints")
        .iter()
        .filter(|c| !c["runId"].is_null())
    {
        let ordinal = checkpoint["ordinalWithinScope"]
            .as_u64()
            .unwrap_or_default();
        last.entry(data::s(checkpoint, "scopeId"))
            .and_modify(|seen: &mut u64| *seen = (*seen).max(ordinal))
            .or_insert(ordinal);
    }
    let mut scopes: Vec<_> = rows(projection, "checkpointScopes")
        .iter()
        .filter_map(|scope| {
            let repo = repository(
                data::s(scope, "repositoryPath"),
                data::s(scope, "label"),
                data::s(scope, "cwd"),
            )?;
            Some((repo, last.get(data::s(scope, "id")).copied()))
        })
        .collect();
    scopes.sort_by(|(a, a_last), (b, b_last)| {
        b_last
            .cmp(a_last)
            .then_with(|| a.name.cmp(&b.name))
            .then_with(|| a.path.cmp(&b.path))
    });
    scopes.into_iter().map(|(repo, _)| repo).collect()
}

fn changed_for(s: &App, thread: &Thread) -> Vec<Repository> {
    s.state()
        .thread_views
        .get(&thread.id)
        .map(|view| changed(&view.projection))
        .unwrap_or_default()
}

fn worktrees(task: &Value) -> Vec<Repository> {
    rows(task, "repositories")
        .iter()
        .filter_map(|row| {
            repository(
                data::s(row, "repositoryPath"),
                data::s(row, "name"),
                data::s(row, "worktreePath"),
            )
        })
        .collect()
}

fn folder_repositories(folders: &[Value], root: &str) -> impl Iterator<Item = Repository> {
    folders
        .iter()
        .filter(|folder| folder["state"] == "git")
        .filter_map(move |folder| {
            let path = data::s(folder, "path");
            (path != root)
                .then(|| repository(path, data::s(folder, "name"), path))
                .flatten()
        })
}

/// `threadGitRepositories`: historical changes order the current checkouts.
fn merge_targets(changed: Vec<Repository>, reached: Vec<Repository>) -> Vec<Repository> {
    let mut targets = vec![];
    let mut seen = HashSet::new();
    for repo in &changed {
        if seen.insert(repo.path.as_str()) {
            targets.push(
                reached
                    .iter()
                    .find(|current| current.path == repo.path)
                    .unwrap_or(repo)
                    .clone(),
            );
        }
    }
    targets.extend(
        reached
            .iter()
            .filter(|repo| seen.insert(repo.path.as_str()))
            .cloned(),
    );
    targets
}

pub fn may_have_targets(s: &App) -> bool {
    let Some(thread) = thread(s) else {
        return false;
    };
    if !diff_targets(s).is_empty() {
        return true;
    }
    if thread.worktree && s.ui.workspaces.reads.contains_key(&thread.task_read()) {
        return false;
    }
    thread.checkout.can(s, "filesystem:read")
        && crate::chat::composer::ctx(s)
            .project
            .is_some_and(|project| !rows(project, "trackedFolders").is_empty())
}

pub fn diff_targets(s: &App) -> Vec<Repository> {
    let Some(thread) = thread(s) else {
        return vec![];
    };
    let reached = if thread.worktree {
        worktrees(task(s, &thread))
    } else {
        folder_repositories(
            rows(value(s, &thread.folder_read()), "folders"),
            &thread.cwd,
        )
        .collect()
    };
    merge_targets(changed_for(s, &thread), reached)
}

fn inside(path: &str, root: &str) -> bool {
    !root.is_empty()
        && path
            .strip_prefix(root.trim_end_matches(['/', '\\']))
            .is_some_and(|rest| rest.starts_with(['/', '\\']))
}

fn detail_targets(s: &App, thread: &Thread, task: &Value) -> Vec<Repository> {
    let changed = changed_for(s, thread);
    if !task.is_null() {
        let root = data::s(task, "root");
        let reached = worktrees(task);
        let (known, other): (Vec<_>, _) = changed
            .into_iter()
            .partition(|repo| reached.iter().any(|current| current.path == repo.path));
        let mut list = merge_targets(known, reached);
        list.extend(other.into_iter().filter(|repo| inside(&repo.cwd, root)));
        return list;
    }
    let pins =
        s.ui.workspaces
            .repositories
            .pins
            .get(&thread.pin_key())
            .cloned()
            .unwrap_or_default();
    merge_targets(changed, pins)
}

fn choices(folders: &[Value], root: &str, listed: &[Repository]) -> Vec<Repository> {
    folder_repositories(folders, root)
        .filter(|repo| !listed.iter().any(|existing| existing.path == repo.path))
        .collect()
}

fn can_pick(s: &App, thread: &Thread, task: &Value) -> bool {
    thread.checkout.can(s, "filesystem:read")
        && env::connected(s, &thread.checkout.environment)
        && (!thread.worktree
            || (!task.is_null()
                && crate::chat::can_operate(s)
                && thread.checkout.can(s, "source-control:write")))
}

fn pick(s: &mut App, expected: &Thread, repo: &Repository) {
    if thread(s).as_ref() != Some(expected) {
        return;
    }
    let task = task(s, expected);
    if !can_pick(s, expected, task) {
        return;
    }
    let ui = &mut s.ui.workspaces.repositories;
    ui.picker = None;
    if !expected.worktree {
        let pins = ui.pins.entry(expected.pin_key()).or_default();
        if !pins.iter().any(|pin| pin.path == repo.path) {
            pins.push(repo.clone());
        }
        ui.expanded = Some(expected.clone());
        return;
    }
    if ui.adding.is_none()
        && let Some(id) = request(
            s,
            &expected.checkout,
            "workspace.addTaskFolderRepository",
            json!({"threadId": expected.id, "repositoryPath": repo.path}),
        )
    {
        s.ui.workspaces.repositories.adding = Some((id, expected.clone(), repo.name.clone()));
    }
}

pub(super) fn poll(s: &mut App) -> bool {
    if s.ui.workspaces.repositories.picker.is_some()
        && s.ui.workspaces.repositories.picker != thread(s)
    {
        s.ui.workspaces.repositories.picker = None;
    }
    let Some((id, thread, _)) = s.ui.workspaces.repositories.adding.as_ref() else {
        return false;
    };
    let (id, checkout) = (*id, thread.checkout.clone());
    let Some(reply) = take(s, &checkout, id) else {
        return false;
    };
    let (_, thread, name) = s.ui.workspaces.repositories.adding.take().unwrap();
    match reply {
        Ok(task) => {
            s.ui.workspaces.repositories.expanded = Some(thread.clone());
            s.ui.workspaces
                .reads
                .insert(thread.task_read(), Ok(json!({"taskFolder": task})));
        }
        Err(error) => palette::toast_error_brief(
            s,
            &format!("Could not add {name}"),
            Some(&error_message(&error, "Try again.")),
        ),
    }
    true
}

fn button(t: &T, label: impl Into<String>, action: impl Fn(&mut App) + 'static) -> El {
    kit::Button::new(label)
        .variant("ghost-muted")
        .size("xs")
        .on_press(action)
        .build(t)
}

pub fn details(s: &App, t: &T, divided: bool) -> Option<El> {
    let thread = thread(s)?;
    let task = task(s, &thread);
    let list = detail_targets(s, &thread, task);
    let picking = s.ui.workspaces.repositories.picker.as_ref() == Some(&thread);
    let tracked = !rows(value(s, &thread.folder_read()), "folders").is_empty()
        || crate::chat::composer::ctx(s)
            .project
            .is_some_and(|p| !rows(p, "trackedFolders").is_empty());
    let picker = (if thread.worktree {
        !task.is_null()
    } else {
        tracked
    }) && can_pick(s, &thread, task);
    let task_error = thread
        .worktree
        .then(|| error(s, &thread.task_read()))
        .flatten();
    if list.is_empty() && !picker && task.is_null() && task_error.is_none() {
        return None;
    }
    let mut section = col().w_full().px(8.0).pt(9.0).pb(10.0).gap(3.0);
    if divided {
        section = section.child(
            el().absolute(0.0, 0.0)
                .w_full()
                .h(1.0)
                .fill(t.c.border.alpha_mul(0.65)),
        );
    }
    section = section.child(
        text("Repositories")
            .font(theme::XS_MEDIUM)
            .color(t.c.muted_foreground)
            .px(4.0),
    );
    let expanded = s.ui.workspaces.repositories.expanded.as_ref() == Some(&thread);
    let pins = s.ui.workspaces.repositories.pins.get(&thread.pin_key());
    let projection = s
        .state()
        .thread_views
        .get(&thread.id)
        .map(|view| &view.projection)
        .unwrap_or(&Value::Null);
    for repo in list.iter().take(if expanded { list.len() } else { 4 }) {
        let path = repo.path.clone();
        let open = kit::Button::new(&repo.name)
            .variant("ghost-muted")
            .size("xs")
            .icon(&icons::FOLDER_GIT_2)
            .on_press(move |s| crate::panel::open_repository_changes(s, path.clone()))
            .build(t)
            .help(format!("View changes in {}", repo.cwd));
        let mut line = rune::row().w_full().gap(2.0).center_y().child(open);
        if pins.is_some_and(|pins| pins.iter().any(|pin| pin.path == repo.path))
            && !rows(projection, "checkpointScopes")
                .iter()
                .any(|scope| scope["repositoryPath"] == repo.path)
        {
            let key = thread.pin_key();
            let path = repo.path.clone();
            line = line.child(button(t, "Remove", move |s| {
                if let Some(pins) = s.ui.workspaces.repositories.pins.get_mut(&key) {
                    pins.retain(|pin| pin.path != path);
                }
            }));
        }
        section = section.child(line);
    }
    if list.len() > 4 {
        let expected = thread.clone();
        section = section.child(button(
            t,
            if expanded {
                "Show fewer".into()
            } else {
                format!("Show {} more", list.len() - 4)
            },
            move |s| {
                s.ui.workspaces.repositories.expanded = (!expanded).then(|| expected.clone());
            },
        ));
    }
    if let Some(message) = task_error {
        let read = thread.task_read();
        section = section
            .child(
                text(message)
                    .font(theme::TEXT_XS)
                    .color(t.c.muted_foreground)
                    .wrap(),
            )
            .child(button(t, "Retry", move |s| refresh(s, &read)));
    }
    if picker {
        let adding =
            s.ui.workspaces
                .repositories
                .adding
                .as_ref()
                .filter(|(_, target, _)| target == &thread);
        let expected = thread.clone();
        section = section.child(
            kit::Button::new(adding.map_or_else(
                || "Other repositories…".into(),
                |(_, _, name)| format!("Adding a worktree of {name}…"),
            ))
            .variant("ghost-muted")
            .size("xs")
            .icon(&icons::PLUS)
            .disabled(adding.is_some())
            .on_press(move |s: &mut App| {
                s.ui.workspaces.repositories.picker = (!picking).then(|| expected.clone());
                if !picking {
                    refresh(s, &expected.folder_read());
                }
            })
            .build(t)
            .expanded(picking),
        );
    }
    if list.is_empty() && !task.is_null() {
        section = section.child(
            text("This thread has no repository worktrees yet.")
                .font(theme::TEXT_XS)
                .color(t.c.muted_foreground)
                .wrap()
                .px(4.0),
        );
    }
    Some(section)
}

pub fn details_overlay(s: &App, t: &T, out: &mut Vec<El>) {
    let Some(thread) =
        thread(s).filter(|thread| s.ui.workspaces.repositories.picker.as_ref() == Some(thread))
    else {
        return;
    };
    let task = task(s, &thread);
    let read = thread.folder_read();
    let list = detail_targets(s, &thread, task);
    let repos = choices(rows(value(s, &read), "folders"), &thread.root, &list);
    let mut content = col().w_full().gap(4.0);
    if repos.is_empty() {
        let message = error(s, &read).unwrap_or_else(|| {
            if value(s, &read).is_null() {
                "Loading repositories…".into()
            } else {
                "No other repositories".into()
            }
        });
        content = content.child(
            text(message)
                .font(theme::TEXT_SM)
                .color(t.c.muted_foreground)
                .wrap(),
        );
    }
    for repo in repos {
        let expected = thread.clone();
        let name = repo.name.clone();
        content = content.child(button(t, name, move |s| pick(s, &expected, &repo)));
    }
    kit::Dialog::new("thread-other-repositories", "Other repositories")
        .open(true)
        .width(400.0)
        .scroll_all()
        .child(content)
        .on_close(|s: &mut App| s.ui.workspaces.repositories.picker = None)
        .build(t, out);
}

pub fn scene(s: &mut App) {
    let Route::Thread(id) = &s.route else { return };
    let id = id.clone();
    let Some(row) = s.state().threads.iter().find(|row| row["id"] == id) else {
        return;
    };
    let project_id = data::s(row, "projectId").to_owned();
    let Some(project) = crate::chat::composer::project_by_id(s, &project_id) else {
        return;
    };
    let root = data::s(project, "workspaceRoot").to_owned();
    let task_root = format!("{root}-task");
    if let crate::data::Source::Fixture(state) = &mut s.src {
        let Some(row) = state.threads.iter_mut().find(|row| row["id"] == id) else {
            return;
        };
        row["worktreePath"] = json!(task_root);
    }
    let Some(thread) = thread(s) else { return };
    s.ui.workspaces.reads.insert(thread.task_read(), Ok(json!({"taskFolder": {
        "projectIsWorktree": false,
        "root": task_root,
        "projectRoot": root,
        "repositories": [
            {"repositoryPath": format!("{root}/api"), "name": "API", "worktreePath": format!("{task_root}/api")},
            {"repositoryPath": format!("{root}/worker"), "name": "Worker", "worktreePath": format!("{task_root}/worker")}
        ]
    }})));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn changed_repositories_keep_order_but_use_current_worktree_paths() {
        let api = |cwd| repository("/api", "API", cwd).unwrap();
        let worker = repository("/worker", "Worker", "/task/worker").unwrap();
        let targets = merge_targets(
            vec![api("/old/api"), api("/old/api")],
            vec![worker.clone(), api("/task/api")],
        );
        assert_eq!(targets, vec![api("/task/api"), worker]);
    }

    #[test]
    fn add_offers_only_git_repositories_missing_from_the_task_folder() {
        let folders = json!([
            {"path": "/project", "state": "git"},
            {"path": "/project/api", "state": "git"},
            {"path": "/project/worker", "state": "git"},
            {"path": "/missing", "state": "missing"},
            {"path": "/plain", "state": "plain"}
        ]);
        let api = repository("/project/api", "API", "/task/api").unwrap();
        let choices = choices(folders.as_array().unwrap(), "/project", &[api]);
        assert_eq!(
            choices
                .into_iter()
                .map(|choice| choice.path)
                .collect::<Vec<_>>(),
            ["/project/worker"]
        );
    }
}
