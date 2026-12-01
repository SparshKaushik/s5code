//! `ProjectRepositoriesSettings` and `ProjectWorktreeLayoutSettings` for each physical checkout.

use super::{Checkout, Read, error, error_message, refresh, request, rows, scratch, take, value};
use crate::{
    App, Route, data, env, kit,
    settings::{about::about_row, controls::section},
    shell::palette::{self, add_project},
    theme::{self, T},
};
use rune::{El, TextEdit, col, row, text};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};

const TRACKED_FOLDERS_MAX: usize = 128;

#[derive(Default)]
pub(super) struct Ui {
    writes: HashMap<u64, (Read, &'static str)>,
    add: Option<Add>,
}

struct Add {
    checkout: Checkout,
    root: String,
    path: TextEdit,
}

impl Add {
    fn browse(&self) -> Read {
        let directory = add_project::directory(self.path.text.trim());
        Read::Browse(self.checkout.clone(), self.root.clone(), directory)
    }
}

pub(super) fn reads(s: &App) -> Vec<Read> {
    if !matches!(&s.route, Route::Settings(page) if page == "projects") {
        return vec![];
    }
    let Some(id) = &s.ui.settings.project else {
        return vec![];
    };
    let mut reads = Vec::new();
    for (environment, project) in crate::settings::projects::group_members(s, id) {
        let checkout = Checkout {
            environment,
            project,
        };
        let Some(row) = project_row(s, &checkout) else {
            continue;
        };
        let root = data::s(row, "workspaceRoot");
        if !scratch(s, &checkout, root) {
            reads.extend([
                Read::Folders(checkout.clone()),
                Read::Scan(checkout.clone(), root.into()),
                Read::Layout(checkout),
            ]);
        }
    }
    if let Some(add) = &s.ui.workspaces.projects.add {
        let read = add.browse();
        if matches!(&read, Read::Browse(_, _, dir) if !dir.is_empty()) {
            reads.push(read);
        }
    }
    reads
}

fn project_row<'a>(s: &'a App, checkout: &Checkout) -> Option<&'a Value> {
    s.state()
        .projects
        .iter()
        .find(|row| row["id"] == checkout.project && env::of(s, row) == checkout.environment)
}

fn busy(s: &App, read: &Read) -> bool {
    s.ui.workspaces
        .pending
        .values()
        .any(|pending| pending == read)
        || s.ui
            .workspaces
            .projects
            .writes
            .values()
            .any(|(pending, _)| pending == read)
}

fn write(s: &mut App, read: Read, method: &str, input: Value, title: &'static str) -> bool {
    if busy(s, &read) {
        return false;
    }
    let c = read.checkout();
    if !env::connected(s, &c.environment) {
        return false;
    }
    if let Some(id) = request(s, c, method, input) {
        s.ui.workspaces.projects.writes.insert(id, (read, title));
        return true;
    }
    false
}

pub(super) fn poll(s: &mut App) -> bool {
    if !matches!(&s.route, Route::Settings(page) if page == "projects") {
        s.ui.workspaces.projects.add = None;
    }
    let mut changed = false;
    for id in
        s.ui.workspaces
            .projects
            .writes
            .keys()
            .copied()
            .collect::<Vec<_>>()
    {
        let Some(reply) = take(s, id) else { continue };
        let (read, title) = s.ui.workspaces.projects.writes.remove(&id).unwrap();
        if let Err(error) = reply {
            palette::toast_error_brief(s, title, Some(&error_message(&error, "Try again.")));
        } else if s
            .ui
            .workspaces
            .projects
            .add
            .as_ref()
            .is_some_and(|add| read == Read::Folders(add.checkout.clone()))
        {
            s.ui.workspaces.projects.add = None;
        }
        refresh(s, &read);
        changed = true;
    }
    changed
}

fn tracked_write(s: &mut App, c: &Checkout, path: &str, name: Option<&str>) {
    if !c.can(s, "orchestration:operate") {
        return;
    }
    let mut input =
        json!({"type": "project.update", "commandId": s5_net::uuid(), "projectId": c.project});
    let title = if let Some(name) = name {
        input["trackFolders"] = json!([{"path": path, "name": name}]);
        "Failed to add folder"
    } else {
        input["untrackFolders"] = json!([path]);
        "Failed to remove folder"
    };
    write(s, Read::Folders(c.clone()), "projects.mutate", input, title);
}

fn suggested<'a>(folders: &[Value], scanned: &'a [Value]) -> Vec<&'a Value> {
    let mut seen: HashSet<&str> = folders
        .iter()
        .map(|folder| data::s(folder, "path"))
        .collect();
    scanned
        .iter()
        .filter(|folder| {
            folder["source"] == "code-workspace" && seen.insert(data::s(folder, "path"))
        })
        .collect()
}

fn folder_name(name: &str) -> String {
    let mut count = 0;
    name.trim()
        .chars()
        .take_while(|c| {
            count += c.len_utf16();
            count <= 128
        })
        .collect::<String>()
        .trim_end()
        .to_owned()
}

fn button(t: &T, label: &str, disabled: bool, f: impl Fn(&mut App) + 'static) -> El {
    kit::Button::new(label)
        .variant("outline")
        .size("xs")
        .disabled(disabled)
        .on_press(f)
        .build(t)
}

fn folder_path(path: &str, root: &str) -> String {
    let path_slashes = path.replace('\\', "/");
    let root = root.replace('\\', "/");
    path_slashes
        .strip_prefix(root.trim_end_matches('/'))
        .and_then(|p| p.strip_prefix('/'))
        .filter(|p| !p.is_empty())
        .unwrap_or(path)
        .to_owned()
}

fn checkout_repositories(s: &App, t: &T, c: &Checkout, project: &Value, out: &mut Vec<El>) {
    let root = data::s(project, "workspaceRoot");
    let read = Read::Folders(c.clone());
    let folders = value(s, &read)
        .get("folders")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_else(|| rows(project, "trackedFolders"));
    let scanned = rows(value(s, &Read::Scan(c.clone(), root.into())), "folders");
    let disabled =
        !c.can(s, "orchestration:operate") || !env::connected(s, &c.environment) || busy(s, &read);
    let full = folders.len() >= TRACKED_FOLDERS_MAX;
    let (checkout, add_root) = (c.clone(), root.to_owned());
    out.push(about_row(
        t,
        &env::label(s, &c.environment),
        root,
        button(t, "Add folder", disabled || full, move |s| {
            s.ui.workspaces.projects.add = Some(Add {
                checkout: checkout.clone(),
                root: add_root.clone(),
                path: TextEdit::new(
                    &add_project::parent(&add_root)
                        .unwrap_or_else(|| add_project::ensure_directory(&add_root)),
                ),
            });
        }),
    ));
    if folders.is_empty() && !busy(s, &read) {
        out.push(note(t, "Repositories inside this folder are part of the project as soon as they are there. Add a folder to bring in one from somewhere else."));
    }
    for folder in folders {
        let (c, path) = (c.clone(), data::s(folder, "path").to_owned());
        let state = match data::s(folder, "state") {
            "git" => "Git repository",
            "plain" => "Folder",
            "missing" => "Missing",
            _ => "",
        };
        let title = data::s(folder, "name");
        let title = if state.is_empty() {
            title.to_owned()
        } else {
            format!("{title} · {state}")
        };
        let description = folder_path(&path, root);
        let control = if folder["discovered"] == true {
            row()
        } else {
            button(t, "Remove", disabled, move |s| {
                tracked_write(s, &c, &path, None)
            })
        };
        out.push(about_row(t, &title, &description, control));
    }
    for folder in suggested(folders, scanned) {
        let (path, name) = (
            data::s(folder, "path").to_owned(),
            folder_name(data::s(folder, "name")),
        );
        let title = format!("{name} · In workspace file");
        let description = folder_path(&path, root);
        let c = c.clone();
        out.push(about_row(
            t,
            &title,
            &description,
            button(t, "Add", disabled || full, move |s| {
                tracked_write(s, &c, &path, Some(&name))
            }),
        ));
    }
    if let Some(message) = error(s, &read) {
        out.push(retry(t, "Could not load repositories", &message, read));
    }
}

fn retry(t: &T, title: &str, message: &str, read: Read) -> El {
    about_row(
        t,
        title,
        message,
        button(t, "Retry", false, move |s| refresh(s, &read)),
    )
}

fn note(t: &T, body: &str) -> El {
    text(body.to_owned())
        .font(theme::TEXT_XS)
        .color(t.c.muted_foreground)
        .wrap()
        .w_full()
        .px(16.0)
        .py(8.0)
}

fn checkout_layout(s: &App, t: &T, c: &Checkout, root: &str, multiple: bool) -> Option<El> {
    let read = Read::Layout(c.clone());
    if let Some(message) = error(s, &read) {
        return Some(section(
            "Worktree layout",
            vec![retry(
                t,
                "Could not load the worktree layout commands",
                &message,
                read,
            )],
            t,
        ));
    }
    let commands = rows(value(s, &read), "commands");
    if commands.is_empty() {
        return None;
    }
    let policy = super::approval::policy(s, c)
        .map(|org| format!("{org} turned off project worktree layout commands."));
    let can_approve = c.can(s, "terminal:operate");
    let disabled = !can_approve || !env::connected(s, &c.environment) || busy(s, &read);
    let mut list = vec![note(t, policy.as_deref().unwrap_or("This checkout's t3.json defines commands that run on its environment with your permissions. A command whose text changes needs approval again."))];
    if multiple {
        list.push(note(
            t,
            &format!("{} · {root}", env::label(s, &c.environment)),
        ));
    }
    for command in commands {
        let kind = data::s(command, "kind");
        let approved = command["approved"] == true;
        let status = if policy.is_some() {
            "Off"
        } else if approved {
            "Approved"
        } else {
            "Needs approval"
        };
        let title = format!(
            "{} command · {status}",
            if kind == "create" { "Create" } else { "Remove" }
        );
        let approval = super::approval::entry(command, !approved);
        let c = c.clone();
        list.push(
            col()
                .w_full()
                .child(about_row(
                    t,
                    &title,
                    super::approval::label(kind),
                    button(
                        t,
                        if approved { "Revoke" } else { "Approve" },
                        disabled || (!approved && policy.is_some()),
                        move |s| {
                            if c.can(s, "terminal:operate")
                                && (approved || super::approval::policy(s, &c).is_none())
                            {
                                let input =
                                    json!({"projectId": c.project, "approvals": [approval]});
                                let title = if approved {
                                    "Could not revoke the approval"
                                } else {
                                    "Could not approve the command"
                                };
                                write(
                                    s,
                                    Read::Layout(c.clone()),
                                    "workspace.approveLayoutCommands",
                                    input,
                                    title,
                                );
                            }
                        },
                    ),
                ))
                .child(
                    super::approval::command_text(t, data::s(command, "command"))
                        .mx(16.0)
                        .mb(10.0),
                ),
        );
    }
    if !can_approve {
        list.push(note(
            t,
            "This connection cannot approve commands. Use a client that can use the terminal.",
        ));
    }
    Some(section("Worktree layout", list, t))
}

pub fn sections(s: &App, t: &T, members: &[(String, String)]) -> Vec<El> {
    let mut folders = vec![];
    let mut layouts = vec![];
    for (environment, project) in members {
        let c = Checkout::new(environment, project);
        let Some(project) = project_row(s, &c) else {
            continue;
        };
        let root = data::s(project, "workspaceRoot");
        if scratch(s, &c, root) {
            continue;
        }
        checkout_repositories(s, t, &c, project, &mut folders);
        layouts.extend(checkout_layout(s, t, &c, root, members.len() > 1));
    }
    if !folders.is_empty() {
        layouts.insert(0, section("Repositories", folders, t));
    }
    layouts
}

fn absolute(path: &str) -> bool {
    let bytes = path.as_bytes();
    path.starts_with('/')
        || path.starts_with("\\\\")
        || (bytes.len() > 2
            && bytes[0].is_ascii_alphabetic()
            && bytes[1] == b':'
            && matches!(bytes[2], b'/' | b'\\'))
}

fn chosen_path(query: &str, listing: &Value) -> Option<(String, String)> {
    let query = query.trim();
    let at_directory = query.ends_with(['/', '\\']);
    let cursor = query.rsplit(['/', '\\']).next().unwrap_or_default();
    let path = if at_directory {
        listing["parentPath"].as_str()
    } else {
        rows(listing, "entries")
            .iter()
            .find(|entry| entry["name"] == cursor)
            .and_then(|entry| entry["fullPath"].as_str())
    }
    .or_else(|| absolute(query).then_some(query))?;
    let path = path.trim_end_matches(['/', '\\']);
    let name = folder_name(path.rsplit(['/', '\\']).next()?);
    (!name.is_empty() && !name.ends_with(':')).then(|| (path.into(), name))
}

fn submit_add(s: &mut App) {
    let Some(add) = &s.ui.workspaces.projects.add else {
        return;
    };
    let checkout = add.checkout.clone();
    if let Some((path, name)) = chosen_path(&add.path.text, value(s, &add.browse())) {
        tracked_write(s, &checkout, &path, Some(&name));
    }
}

pub fn dialog(s: &App, t: &T, out: &mut Vec<El>) {
    let Some(add) = &s.ui.workspaces.projects.add else {
        return;
    };
    let read = add.browse();
    let listing = value(s, &read);
    let disabled = busy(s, &Read::Folders(add.checkout.clone()))
        || !env::connected(s, &add.checkout.environment)
        || !add.checkout.can(s, "orchestration:operate");
    let input = kit::Input::new(&add.path)
        .placeholder("Folder path")
        .font("mono")
        .disabled(disabled)
        .on_edit(|s: &mut App| &mut s.ui.workspaces.projects.add.as_mut().unwrap().path)
        .on_submit(|s: &mut App, _| submit_add(s))
        .build(t);
    let mut choices = col().gap(3.0);
    if let Read::Browse(_, _, directory) = &read
        && let Some(parent) = add_project::parent(directory)
    {
        choices = choices.child(button(t, "..", disabled, move |s| {
            if let Some(add) = &mut s.ui.workspaces.projects.add {
                add.path = TextEdit::new(parent.as_str());
            }
        }));
    }
    let tail = add
        .path
        .text
        .trim()
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or_default()
        .to_lowercase();
    for entry in rows(listing, "entries")
        .iter()
        .filter(|entry| data::s(entry, "name").to_lowercase().contains(&tail))
        .take(100)
    {
        let path = data::s(entry, "fullPath").to_owned();
        choices = choices.child(button(t, data::s(entry, "name"), disabled, move |s| {
            if let Some(add) = &mut s.ui.workspaces.projects.add {
                add.path = TextEdit::new(&add_project::ensure_directory(&path));
            }
        }));
    }
    if let Some(message) = error(s, &read) {
        choices = choices.child(note(t, &message));
    } else if !add.checkout.can(s, "filesystem:read") {
        choices = choices.child(note(
            t,
            "This connection cannot browse folders. Enter an absolute path.",
        ));
    }
    let browsing = kit::scroll_area(
        "project-folder-picker-list",
        col()
            .w_full()
            .h(180.0)
            .child(choices)
            .scroll(rune::ScrollSpec {
                stick_bottom: false,
            }),
        t,
    );
    let content = col().gap(8.0).child(input).child(browsing).child(
        row()
            .gap(8.0)
            .justify_end()
            .child(button(t, "Cancel", false, |s| {
                s.ui.workspaces.projects.add = None
            }))
            .child(button(
                t,
                "Add folder",
                disabled || chosen_path(&add.path.text, listing).is_none(),
                submit_add,
            )),
    );
    kit::Dialog::new("project-add-folder", "Add folder")
        .open(true)
        .width(500.0)
        .description("Track a repository or folder anywhere on this project's machine.")
        .child(content)
        .on_close(|s: &mut App| s.ui.workspaces.projects.add = None)
        .build(t, out);
}

pub fn scene(s: &mut App) {
    let Some(id) = s.ui.settings.project.as_deref() else {
        return;
    };
    let c = Checkout::new(&s.ui.env.active, id);
    let Some(project) = project_row(s, &c) else {
        return;
    };
    let root = data::s(project, "workspaceRoot").to_owned();
    let ui = &mut s.ui.workspaces;
    ui.reads.insert(
        Read::Folders(c.clone()),
        Ok(json!({"folders": [
            {"path": format!("{root}/api"), "name": "API", "state": "git", "discovered": true},
            {"path": "/workspace/worker", "name": "Worker", "state": "git"}
        ]})),
    );
    ui.reads.insert(
        Read::Scan(c.clone(), root),
        Ok(json!({"folders": [
            {"path": "/workspace/catalog", "name": "Catalog", "source": "code-workspace"}
        ]})),
    );
    ui.reads.insert(
        Read::Layout(c),
        Ok(json!({"commands": [
            {"kind": "create", "command": "./scripts/create-worktree", "approved": false},
            {"kind": "remove", "command": "./scripts/remove-worktree", "approved": true}
        ]})),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn discovery_only_offers_new_workspace_file_folders() {
        let tracked = json!([{"path": "/one"}]);
        let scanned = json!([
            {"source": "child", "path": "/child"},
            {"source": "code-workspace", "path": "/one"},
            {"source": "code-workspace", "path": "/two"},
            {"source": "code-workspace", "path": "/two"}
        ]);
        let result = suggested(tracked.as_array().unwrap(), scanned.as_array().unwrap());
        assert_eq!(result.len(), 1);
        assert_eq!(result[0]["path"], "/two");
    }

    #[test]
    fn typed_folders_resolve_on_the_server_and_accept_remote_windows_paths() {
        assert_eq!(
            chosen_path("~/worker/", &json!({"parentPath": "/home/user/worker"})),
            Some(("/home/user/worker".into(), "worker".into()))
        );
        assert_eq!(
            chosen_path(r"D:\code\worker", &Value::Null),
            Some((r"D:\code\worker".into(), "worker".into()))
        );
        assert_eq!(chosen_path("worker", &Value::Null), None);
    }
}
