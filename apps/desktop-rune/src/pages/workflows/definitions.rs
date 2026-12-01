//! WorkflowDefinitionEditor: the files on each server and the unsaved editor for each file.

use std::collections::HashMap;

use super::*;

const GET: &str = "workflows.getDefinition";
const SAVE: &str = "workflows.saveDefinition";
const DELETE: &str = "workflows.deleteDefinition";

type File = (String, String);

#[derive(Default)]
pub(super) struct Ui {
    read: Read,
    catalog: HashMap<String, Value>,
    drafts: HashMap<File, Draft>,
    pending: Option<Write>,
    refresh: u64,
    naming: Option<TextEdit>,
    notice: Option<(File, String, Value)>,
}

struct Draft {
    edit: TextEdit,
    baseline: String,
    disk: Option<String>,
}

impl Draft {
    fn new(source: Option<&str>) -> Self {
        let text = source.unwrap_or_default();
        Self {
            edit: TextEdit::new(text),
            baseline: text.to_owned(),
            disk: source.map(str::to_owned),
        }
    }

    fn dirty(&self) -> bool {
        self.edit.text != self.baseline
    }

    fn stale(&self) -> bool {
        self.disk.as_deref().unwrap_or_default() != self.baseline
    }

    fn follow(&mut self, source: Option<&str>, saving: bool) {
        if self.disk.as_deref() == source {
            return;
        }
        if !self.dirty() && !saving {
            self.baseline = source.unwrap_or_default().to_owned();
            self.edit.replace_text(&self.baseline);
        }
        self.disk = source.map(str::to_owned);
    }

    fn saved(&mut self, source: &str) {
        self.baseline = source.to_owned();
        self.disk = Some(source.to_owned());
    }
}

fn state(s: &mut App) -> &mut Ui {
    &mut ui(s).definitions
}

fn disk_file<'a>(catalog: &'a Value, name: &str) -> Option<&'a Value> {
    runs::values(catalog, "files")
        .iter()
        .find(|file| file["name"] == name)
}

pub(super) fn poll(s: &mut App, route: Option<&Location>) -> bool {
    let mut u = std::mem::take(state(s));
    let finished = u
        .pending
        .as_ref()
        .and_then(|write| reply(s, &write.environment, write.id));
    let mut changed = finished.is_some();
    if let Some(reply) = finished {
        let write = u.pending.take().expect("reply matches pending write");
        let key = (write.environment, field(&write.input, "name").to_owned());
        match reply {
            Err(error) => {
                u.notice = Some((key, message(&error, "The change failed."), Value::Null))
            }
            Ok(result) => {
                let written = result["changed"] == true;
                let problems = result["problems"].clone();
                let deleted = written && write.action == DELETE;
                if deleted {
                    u.drafts.remove(&key);
                    if let Some(files) = u
                        .catalog
                        .get_mut(&key.0)
                        .and_then(|catalog| catalog["files"].as_array_mut())
                    {
                        files.retain(|file| file["name"] != key.1);
                    }
                    if matches!(&s.route, Route::Workflows(location) if location.environment.as_ref() == Some(&key.0) && location.file.as_ref() == Some(&key.1))
                        && let Route::Workflows(location) = &mut s.route
                    {
                        location.file = None;
                    }
                } else if written && let Some(draft) = u.drafts.get_mut(&key) {
                    draft.saved(field(&write.input, "source"));
                }
                let label = match (
                    write.action,
                    written,
                    runs::values(&result, "problems").is_empty(),
                ) {
                    (SAVE, true, true) => "Saved and running",
                    (SAVE, true, false) => "Saved, but the file does not run yet.",
                    (SAVE, false, _) => "The file could not be saved.",
                    (DELETE, true, true) => "File deleted.",
                    (DELETE, true, false) => "File deleted. The workflow registry has a problem.",
                    _ => "The file could not be deleted.",
                };
                u.notice = Some((
                    (key.0, if deleted { String::new() } else { key.1 }),
                    label.to_owned(),
                    problems,
                ));
                if written {
                    u.refresh += 1;
                    // Discard a read sent before this write finished.
                    u.read.asked = None;
                }
            }
        }
    }
    let location = route.filter(|loc| loc.definitions);
    let env = location.and_then(|loc| environment(s, loc));
    let can_read = env.as_deref().filter(|env| {
        available(s, env)
            && permissions::can_on(s, env, "filesystem:read")
            && matches!(
                crate::env::source(s, env),
                Some(crate::data::Source::Live(_))
            )
    });
    let revision = s.ui.pages.workflows.snapshot["definition"]["revision"].clone();
    changed |= u.read.sync(
        s,
        GET,
        can_read.map(|env| (env, json!({}), json!([revision, u.refresh]))),
    );
    if let (Some(env), Some(catalog)) = (can_read, u.read.value())
        && u.catalog.get(env) != Some(catalog)
    {
        u.catalog.insert(env.to_owned(), catalog.clone());
        let saving = u
            .pending
            .as_ref()
            .filter(|write| write.environment == env)
            .map(|write| field(&write.input, "name"));
        for ((server, name), draft) in &mut u.drafts {
            if server == env {
                draft.follow(
                    disk_file(catalog, name).and_then(|file| file["source"].as_str()),
                    saving == Some(name.as_str()),
                );
            }
        }
    }
    if let (Some(env), Some(name)) = (env, location.and_then(|loc| loc.file.as_ref())) {
        let key = (env, name.clone());
        if let Some(catalog) = u.catalog.get(&key.0) {
            u.drafts.entry(key.clone()).or_insert_with(|| {
                Draft::new(disk_file(catalog, &key.1).and_then(|file| file["source"].as_str()))
            });
        }
    }
    *state(s) = u;
    changed
}

fn open(s: &mut App, env: &str, file: Option<String>) {
    let Some(mut location) = location(s).cloned() else {
        return;
    };
    location.environment = Some(env.to_owned());
    location.file = file;
    state(s).naming = None;
    state(s).notice = None;
    go(s, location);
}

fn file_name(input: &str) -> Option<String> {
    let input = input.trim();
    let mut bytes = input.bytes();
    let word = |byte: u8| byte.is_ascii_alphanumeric() || byte == b'_';
    if !bytes.next().is_some_and(word)
        || !bytes.all(|byte| word(byte) || matches!(byte, b'.' | b'-'))
    {
        return None;
    }
    Some(
        if [".ts", ".mts", ".js", ".mjs"]
            .iter()
            .any(|ext| input.ends_with(ext))
        {
            input.to_owned()
        } else {
            format!("{input}.ts")
        },
    )
}

fn create(s: &mut App, env: &str) {
    if let Some(name) = state(s)
        .naming
        .as_ref()
        .and_then(|edit| file_name(&edit.text))
    {
        open(s, env, Some(name));
    }
}

fn mutate(s: &mut App, key: &File, action: &'static str) {
    if !can_write(s, &key.0, action) || state(s).pending.is_some() {
        return;
    }
    let u = state(s);
    let Some(catalog) = u.catalog.get(&key.0) else {
        return;
    };
    let file = disk_file(catalog, &key.1);
    let input = if action == SAVE {
        let Some(draft) = u.drafts.get(key).filter(|draft| draft.dirty()) else {
            return;
        };
        json!({"name": key.1, "source": draft.edit.text})
    } else if catalog["single"] != true && file.is_some() {
        json!({"name": key.1})
    } else {
        return;
    };
    let Some(id) = crate::env::net_of(s, &key.0).map(|net| net.request(action, input.clone()))
    else {
        return;
    };
    state(s).notice = None;
    state(s).pending = Some(Write {
        environment: key.0.clone(),
        id,
        action,
        input,
    });
}

fn problems(value: &Value, t: &T) -> impl Iterator<Item = El> {
    value.as_array().into_iter().flatten().map(move |problem| {
        let message = field(problem, "message");
        let file = field(problem, "file");
        let line = problem["line"].as_u64();
        let label = match (file, line) {
            ("", None) => message.to_owned(),
            ("", Some(line)) => format!("Line {line} · {message}"),
            (_, None) => format!("{file} · {message}"),
            (_, Some(line)) => format!("{file}:{line} · {message}"),
        };
        note(label, t)
    })
}

pub(super) fn view(s: &App, env: &str, location: &Location, t: &T) -> El {
    let u = &s.ui.pages.workflows.definitions;
    let online = available(s, env);
    if connected(s, env) && !permissions::can_on(s, env, "filesystem:read") {
        return empty("Workflow definitions need permission to read files.", t);
    }
    let Some(catalog) = u.catalog.get(env) else {
        return empty(
            if !online {
                "This environment is unavailable."
            } else {
                u.read.error().unwrap_or("Loading workflow files…")
            },
            t,
        );
    };
    let mut body = col().w_full().max_w(960.0).padding(16.0).gap(12.0);
    if !online {
        let status = if connected(s, env) {
            "has Workflows turned off"
        } else {
            "is not connected"
        };
        body = body.child(note(format!("{} {status}.", crate::env::label(s, env)), t));
    }
    let notice_key = (env.to_owned(), location.file.clone().unwrap_or_default());
    if let Some((_, title, errors)) = u.notice.as_ref().filter(|(key, _, _)| key == &notice_key) {
        body = body.child(
            col()
                .w_full()
                .gap(4.0)
                .child(note(title, t))
                .children(problems(errors, t)),
        );
    }
    if let Some(error) = u.read.error() {
        body = body.child(note(error, t));
    }
    body = if let Some(name) = &location.file {
        editor(s, catalog, notice_key, name, body, t)
    } else {
        files(s, env, catalog, body, t)
    };
    scroll("workflow-definitions", body, t)
}

fn files(s: &App, env: &str, catalog: &Value, mut body: El, t: &T) -> El {
    let u = &s.ui.pages.workflows.definitions;
    let mut header = row()
        .gap(8.0)
        .w_full()
        .center_y()
        .child(note(field(catalog, "directory"), t).selectable(true))
        .child(spacer());
    if catalog["single"] != true && can_write(s, env, SAVE) {
        if let Some(edit) = &u.naming {
            let (submit, click) = (env.to_owned(), env.to_owned());
            header = header
                .child(
                    kit::Input::new(edit)
                        .size("sm")
                        .placeholder("File name")
                        .build(t)
                        .w(160.0)
                        .on_edit(|s: &mut App| {
                            state(s).naming.get_or_insert_with(TextEdit::default)
                        })
                        .on_submit(move |s: &mut App, _| create(s, &submit)),
                )
                .child(
                    button("Create")
                        .disabled(file_name(&edit.text).is_none())
                        .on_press(move |s| create(s, &click))
                        .build(t),
                )
                .child(
                    button("Cancel")
                        .variant("ghost")
                        .on_press(|s: &mut App| state(s).naming = None)
                        .build(t),
                );
        } else {
            header = header.child(
                button("New file")
                    .on_press(|s: &mut App| state(s).naming = Some(TextEdit::default()))
                    .build(t),
            );
        }
    }
    body = body
        .child(header)
        .children(problems(&catalog["problems"], t));
    let mut names: Vec<&str> = runs::values(catalog, "files")
        .iter()
        .map(|file| field(file, "name"))
        .collect();
    names.extend(
        u.drafts
            .iter()
            .filter(|((server, name), draft)| {
                server == env && draft.dirty() && disk_file(catalog, name).is_none()
            })
            .map(|((_, name), _)| name.as_str()),
    );
    names.sort_unstable();
    if names.is_empty() {
        body = body.child(note("No workflow files yet.", t));
    }
    for name in names {
        let title = disk_file(catalog, name).map(|file| {
            runs::values(file, "workflows")
                .iter()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>()
                .join(", ")
        });
        let (env, name) = (env.to_owned(), name.to_owned());
        let mut row = row().gap(10.0).center_y().w_full().child(
            button(name.clone())
                .on_press(move |s| open(s, &env, Some(name.clone())))
                .build(t),
        );
        if let Some(title) = title.filter(|title| !title.is_empty()) {
            row = row.child(note(title, t));
        }
        body = body.child(row);
    }
    body
}

fn editor(s: &App, catalog: &Value, key: File, name: &str, mut body: El, t: &T) -> El {
    let u = &s.ui.pages.workflows.definitions;
    let Some(draft) = u.drafts.get(&key) else {
        return body.child(note("Loading file…", t));
    };
    let disk = disk_file(catalog, name);
    let busy = u.pending.is_some();
    let editable = can_write(s, &key.0, SAVE) || !connected(s, &key.0);
    let savable = can_write(s, &key.0, SAVE) && !busy && draft.dirty();
    let (back, save) = (key.0.clone(), key.clone());
    let mut actions = row()
        .gap(6.0)
        .w_full()
        .center_y()
        .child(
            button("Files")
                .variant("ghost")
                .on_press(move |s| open(s, &back, None))
                .build(t),
        )
        .child(
            text(name.to_owned())
                .font(theme::SM_MEDIUM)
                .color(t.c.foreground),
        )
        .child(spacer());
    if draft.dirty() {
        actions = actions.child(note("Unsaved changes", t));
    }
    actions = actions.child(
        button("Save")
            .variant("default")
            .disabled(!savable)
            .on_press(move |s| mutate(s, &save, SAVE))
            .build(t),
    );
    if disk.is_some() && catalog["single"] != true && can_write(s, &key.0, DELETE) {
        let delete = key.clone();
        actions = actions.child(
            button("Delete file")
                .disabled(busy)
                .on_press(move |s: &mut App| {
                    let key = delete.clone();
                    crate::shell::confirm::request(
                        s,
                        format!(
                            "Delete {}? The workflows it defines can no longer be started.",
                            key.1
                        ),
                        true,
                        move |s| mutate(s, &key, DELETE),
                    );
                })
                .build(t),
        );
    }
    body = body.child(actions);
    if draft.stale() {
        let reset = key.clone();
        body = body
            .child(note(
                "The file changed on disk while you were editing. Saving replaces that change.",
                t,
            ))
            .child(
                button("Load the file and drop my changes")
                    .disabled(busy)
                    .on_press(move |s: &mut App| {
                        if let Some(draft) = state(s).drafts.get_mut(&reset) {
                            *draft = Draft::new(draft.disk.as_deref());
                        }
                    })
                    .build(t),
            );
    }
    if let Some(disk) = disk {
        body = body.children(problems(&disk["problems"], t));
    }
    let edit_key = key.clone();
    let mut style = kit::theme(t);
    style.ty.ui = theme::MONO_SM;
    let edit = kit::TextArea::new(&draft.edit)
        .width(None)
        .rows(20)
        .scroll_bar(true)
        .spellcheck(false)
        .label(format!("Edit {name}"))
        .read_only(!editable)
        .on_edit(move |s: &mut App| {
            &mut state(s)
                .drafts
                .entry(edit_key.clone())
                .or_insert_with(|| Draft::new(None))
                .edit
        })
        .build(&style)
        .key(format!("workflow-definition-{}-{}", key.0, key.1))
        .w_full();
    body.child(edit)
        .on_key(move |s: &mut App, event: &rune::KeyEvent, _| {
            if !event.is_command('s') || event.mods.alt || event.mods.shift {
                return false;
            }
            mutate(s, &key, SAVE);
            true
        })
}

pub(super) fn scene(s: &mut App) {
    super::scene(s);
    let Route::Workflows(location) = &mut s.route else {
        return;
    };
    location.definitions = true;
    location.file = Some("issue-triage.ts".into());
    let env = location.environment.clone().unwrap_or_default();
    let source = "// Review new issues before publishing triage.\nexport const workflowName = \"issue-triage\";\n";
    let u = state(s);
    u.catalog.insert(
        env.clone(),
        json!({"directory": "/home/dev/.t3/workflows", "files": [
            {"name": "issue-triage.ts", "source": source, "workflows": ["issue-triage@2"]}
        ]}),
    );
    let mut draft = Draft::new(Some(source));
    draft
        .edit
        .replace_text(format!("{source}\nexport const reviewRequired = true;\n"));
    u.drafts.insert((env, "issue-triage.ts".into()), draft);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_clean_editor_follows_disk_and_a_dirty_editor_keeps_its_draft() {
        let mut draft = Draft::new(Some("original"));
        draft.follow(Some("disk edit"), false);
        assert_eq!(draft.edit.text, "disk edit");
        draft.edit.replace_text("draft");
        draft.follow(Some("another disk edit"), false);
        assert_eq!(draft.edit.text, "draft");
        assert!(draft.stale());
        draft.saved("draft");
        assert!(!draft.stale());
        assert!(!draft.dirty());
    }

    #[test]
    fn a_new_file_name_is_local_to_the_definitions_folder() {
        assert_eq!(file_name(" triage "), Some("triage.ts".into()));
        assert_eq!(file_name("triage.mjs"), Some("triage.mjs".into()));
        assert!(file_name("../triage.ts").is_none());
        assert!(file_name("a\\b.js").is_none());
    }
}
