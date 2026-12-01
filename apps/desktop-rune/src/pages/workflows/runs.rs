use std::collections::{HashMap, HashSet};

use super::*;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Filter {
    NeedsYou,
    Running,
    All,
}

impl Filter {
    fn label(self) -> &'static str {
        match self {
            Self::NeedsYou => "Needs you",
            Self::Running => "Running",
            Self::All => "All",
        }
    }
}

pub(super) fn values<'a>(value: &'a Value, key: &str) -> &'a [Value] {
    value[key].as_array().map(Vec::as_slice).unwrap_or_default()
}

pub(super) fn run<'a>(snapshot: &'a Value, id: &str) -> Option<&'a Value> {
    values(snapshot, "runs")
        .iter()
        .find(|run| run["runId"] == id)
}

pub(super) fn questions<'a>(snapshot: &'a Value, id: &'a str) -> impl Iterator<Item = &'a Value> {
    values(snapshot, "questions")
        .iter()
        .filter(move |question| question["runId"] == id)
}

pub(super) fn active(run: &Value) -> bool {
    run["endedAt"].is_null()
}

fn question_key(q: &Value) -> (String, String) {
    (field(q, "runId").to_owned(), field(q, "name").to_owned())
}

/// applyWorkflowRunsUpdate: an empty delta still signals that a run's steps may have changed.
pub(super) fn apply(snapshot: &mut Value, frame: Value) {
    if frame["_tag"] != "changed" {
        *snapshot = frame;
        return;
    }
    if snapshot.is_null() {
        return;
    }
    let changed_runs = values(&frame, "runs");
    let removed_runs = values(&frame, "removed");
    if !changed_runs.is_empty() || !removed_runs.is_empty() {
        let mut runs = merge(
            values(snapshot, "runs"),
            changed_runs,
            removed_runs
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned),
            |run| field(run, "runId").to_owned(),
        );
        runs.sort_by(|left, right| field(right, "startedAt").cmp(field(left, "startedAt")));
        snapshot["runs"] = Value::Array(runs);
    }
    let changed_questions = values(&frame, "questions");
    let closed_questions = values(&frame, "closed");
    if !changed_questions.is_empty() || !closed_questions.is_empty() {
        let mut questions = merge(
            values(snapshot, "questions"),
            changed_questions,
            closed_questions.iter().map(question_key),
            question_key,
        );
        questions.sort_by(|left, right| field(left, "askedAt").cmp(field(right, "askedAt")));
        snapshot["questions"] = Value::Array(questions);
    }
}

fn merge<K: std::hash::Hash + Eq>(
    held: &[Value],
    changed: &[Value],
    gone: impl Iterator<Item = K>,
    key: impl Fn(&Value) -> K,
) -> Vec<Value> {
    let gone: HashSet<_> = gone.collect();
    let mut fresh: HashMap<_, _> = changed.iter().map(|row| (key(row), row)).collect();
    let kept: Vec<_> = held
        .iter()
        .filter_map(|row| {
            let key = key(row);
            (!gone.contains(&key)).then(|| fresh.remove(&key).unwrap_or(row).clone())
        })
        .collect();
    changed
        .iter()
        .filter(|row| fresh.contains_key(&key(row)))
        .cloned()
        .chain(kept)
        .collect()
}

fn parent<'a>(run: &'a Value, by_id: &HashMap<&str, &'a Value>) -> Option<&'a Value> {
    by_id.get(field(run, "parentRunId")).copied()
}

fn root<'a>(mut run: &'a Value, by_id: &HashMap<&str, &'a Value>) -> &'a str {
    for _ in 0..by_id.len() {
        let Some(next) = parent(run, by_id) else {
            break;
        };
        run = next;
    }
    field(run, "runId")
}

struct Listing<'a> {
    root: &'a Value,
    filter: Filter,
    workflows: HashSet<&'a str>,
}

fn listing(snapshot: &Value, show_skipped: bool) -> Vec<Listing<'_>> {
    let all = values(snapshot, "runs");
    let by_id: HashMap<_, _> = all.iter().map(|run| (field(run, "runId"), run)).collect();
    let asks: HashSet<_> = values(snapshot, "questions")
        .iter()
        .map(|q| field(q, "runId"))
        .collect();
    let mut roots = HashMap::new();
    for run in all {
        let id = root(run, &by_id);
        let root = by_id[id];
        if !show_skipped && root["status"] == "skipped" {
            continue;
        }
        let row = roots.entry(id).or_insert_with(|| Listing {
            root,
            filter: if active(root) {
                Filter::Running
            } else {
                Filter::All
            },
            workflows: HashSet::new(),
        });
        row.workflows.insert(field(run, "workflow"));
        if run["status"] == "paused" || asks.contains(field(run, "runId")) {
            row.filter = Filter::NeedsYou;
        }
    }
    let mut listed: Vec<_> = roots.into_values().collect();
    listed.sort_by(|left, right| {
        let rank = |filter| match filter {
            Filter::NeedsYou => 0,
            Filter::Running => 1,
            Filter::All => 2,
        };
        rank(left.filter)
            .cmp(&rank(right.filter))
            .then_with(|| field(right.root, "updatedAt").cmp(field(left.root, "updatedAt")))
            .then_with(|| field(right.root, "startedAt").cmp(field(left.root, "startedAt")))
            .then_with(|| field(left.root, "runId").cmp(field(right.root, "runId")))
    });
    listed
}

fn select_button(label: impl Into<String>, selected: bool) -> Button {
    button(label).variant(if selected { "secondary" } else { "ghost" })
}

pub(super) fn view(
    s: &App,
    env: &str,
    location: &Location,
    width: f32,
    t: &T,
    overlays: &mut Vec<El>,
) -> El {
    let u = &s.ui.pages.workflows;
    if u.watching.as_deref() != Some(env) {
        return empty("Loading workflow runs…", t);
    }
    if let Some(error) = &u.error {
        return col()
            .w_full()
            .grow(1.0)
            .center()
            .gap(10.0)
            .child(note(error.clone(), t))
            .child(
                button("Retry")
                    .on_press(|s: &mut App| {
                        stop_watch(s);
                    })
                    .build(t),
            );
    }
    if u.snapshot.is_null() {
        return empty("Loading workflow runs…", t);
    }
    let snapshot = &u.snapshot;
    let selected = location.run.as_deref();
    let opened_skipped = selected
        .and_then(|id| run(snapshot, id))
        .is_some_and(|r| r["status"] == "skipped");
    let listed = listing(snapshot, u.show_skipped || opened_skipped);
    let filter = u.filter.unwrap_or_else(|| {
        let first = listed.first().map_or(Filter::All, |row| row.filter);
        selected
            .and_then(|id| run(snapshot, id))
            .map_or(first, |run| {
                listed
                    .iter()
                    .find(|entry| entry.root["runId"] == run["runId"])
                    .map_or(Filter::All, |row| row.filter)
            })
    });
    let mut tabs = row().gap(2.0).w_full().center_y();
    for tab in [Filter::NeedsYou, Filter::Running, Filter::All] {
        let label = if tab == Filter::NeedsYou {
            match u.counts["needsYou"].as_u64().filter(|count| *count > 0) {
                Some(count) => format!("Needs you {count}"),
                None => tab.label().to_owned(),
            }
        } else {
            tab.label().to_owned()
        };
        tabs = tabs.child(
            select_button(label, filter == tab)
                .on_press(move |s: &mut App| ui(s).filter = Some(tab))
                .build(t),
        );
    }
    let mut workflows: Vec<_> = values(snapshot, "workflows")
        .iter()
        .map(|w| field(w, "name"))
        .chain(
            values(snapshot, "runs")
                .iter()
                .map(|w| field(w, "workflow")),
        )
        .collect();
    workflows.sort_unstable();
    workflows.dedup();
    let mut toolbar = col().w_full().gap(6.0).padding(8.0).child(tabs);
    if !workflows.is_empty() {
        workflows.insert(0, "");
        toolbar = toolbar.child(
            kit::Select::new("workflow-filter", &workflows)
                .current(Some(u.workflow.as_deref().unwrap_or("")))
                .option_name("", "All workflows")
                .size("sm")
                .width(178.0)
                .open(u.menu == Some("workflow"))
                .on_toggle(|s: &mut App| toggle_menu(s, "workflow"))
                .on_close(|s: &mut App| ui(s).menu = None)
                .on_choose(|s: &mut App, value, _| {
                    ui(s).workflow = (!value.is_empty()).then(|| value.to_owned());
                    ui(s).menu = None;
                })
                .build(&kit::theme(t), overlays),
        );
    }
    let matches = |entry: &Listing<'_>| {
        (filter == Filter::All || filter == entry.filter)
            && u.workflow
                .as_deref()
                .is_none_or(|workflow| entry.workflows.contains(workflow))
    };
    let mut rows = col().w_full().padding(8.0).gap(3.0).virtualize(34.0);
    for entry in listed.iter().filter(|entry| matches(entry)) {
        let run = entry.root;
        let id = field(run, "runId").to_owned();
        let chosen = Some(id.as_str()) == selected;
        let env = env.to_owned();
        rows = rows.child(
            select_button(field(run, "title"), chosen)
                .on_press(move |s| select_run(s, &env, Some(&id)))
                .build(t)
                .key(field(run, "runId"))
                .w_full()
                .child(row().grow(1.0).child(spacer()).child(status(
                    run,
                    entry.filter == Filter::NeedsYou,
                    t,
                ))),
        );
    }
    if !listed.iter().any(matches) {
        rows = rows.child(note("No runs in this view.", t));
    }
    let skipped = values(snapshot, "runs")
        .iter()
        .filter(|run| {
            run["parentRunId"].is_null()
                && run["status"] == "skipped"
                && u.workflow.as_deref().is_none_or(|w| run["workflow"] == w)
        })
        .count();
    if filter == Filter::All && skipped > 0 {
        let label = if u.show_skipped {
            "Hide skipped".into()
        } else {
            format!("Show {skipped} skipped")
        };
        rows = rows.child(
            button(label)
                .on_press(|s: &mut App| ui(s).show_skipped ^= true)
                .build(t),
        );
    }
    let mut body = col().w_full().grow(1.0).min_h(0.0);
    if let Some(problem) = snapshot["definition"]["problem"].as_str() {
        body = body
            .child(col().w_full().padding(10.0).child(note(problem, t)))
            .child(kit::separator(t));
    }
    if values(snapshot, "runs").is_empty() && selected.is_none() {
        return body.child(empty("No workflow runs yet", t));
    }
    let detail = match selected {
        Some(id) => feed(s, env, id, t),
        None => empty("Select a workflow run", t),
    };
    let pane = location
        .transcript
        .as_ref()
        .map(|target| transcript::view(s, target, t));
    if width < 600.0 && pane.is_some() {
        return body.children(pane);
    }
    body.child(
        row()
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .children((pane.is_none() || width >= 1030.0).then(|| {
                col()
                    .w(272.0)
                    .shrink()
                    .min_h(0.0)
                    .child(toolbar)
                    .child(scroll("workflow-runs", rows, t))
            }))
            .children((pane.is_none() || width >= 1030.0).then(|| kit::vertical_separator(t)))
            .child(detail)
            .children(pane.as_ref().map(|_| kit::vertical_separator(t)))
            .children(pane),
    )
}

fn status(run: &Value, needs_you: bool, t: &T) -> El {
    let (label, ink) = if needs_you {
        ("Needs you", t.c.warning)
    } else {
        match field(run, "status") {
            "running" => ("Running", t.c.primary),
            "waiting" => ("Waiting", t.c.muted_foreground),
            "paused" => ("Paused", t.c.warning),
            "completed" => ("Finished", t.c.muted_foreground),
            "stopped" => ("Stopped", t.c.destructive_foreground),
            "skipped" => ("Skipped", t.c.muted_foreground),
            "cancelled" => ("Cancelled", t.c.muted_foreground),
            _ => ("", t.c.muted_foreground),
        }
    };
    text(label).font(theme::TEXT_XS).color(ink)
}

fn card(t: &T) -> El {
    col()
        .w_full()
        .gap(8.0)
        .padding(12.0)
        .radius(theme::radius::LG)
        .border(1.0, t.c.border)
}

fn heading(title: &str, t: &T) -> El {
    text(title.to_owned())
        .font(theme::SM_MEDIUM)
        .color(t.c.foreground)
        .wrap()
}

fn feed(s: &App, env: &str, id: &str, t: &T) -> El {
    let u = &s.ui.pages.workflows;
    let detail = u
        .run
        .value()
        .filter(|detail| detail["run"]["runId"] == id || detail["run"].is_null());
    let Some(run) = run(&u.snapshot, id).or_else(|| detail.map(|detail| &detail["run"])) else {
        return empty(u.run.error().unwrap_or("Loading workflow run…"), t);
    };
    let env_key = env.to_owned();
    let mut top = row()
        .w_full()
        .gap(6.0)
        .center_y()
        .child(
            button("Back to runs")
                .variant("ghost")
                .on_press(move |s| select_run(s, &env_key, None))
                .build(t),
        )
        .child(spacer());
    if active(run) {
        let payload = json!({"runId": id});
        let stop_enabled =
            can_write(s, env, "workflows.cancel") && !busy(u, env, "workflows.cancel", &payload);
        let title = field(run, "title").to_owned();
        let env = env.to_owned();
        top = top.child(
            button("Stop")
                .disabled(!stop_enabled)
                .on_press(move |s: &mut App| {
                    let (env, payload) = (env.clone(), payload.clone());
                    crate::shell::confirm::request(
                        s,
                        format!("Cancel {title}? Its agents stop and the run cannot be resumed."),
                        true,
                        move |s| write(s, &env, "workflows.cancel", payload.clone()),
                    );
                })
                .build(t),
        );
    }
    let mut feed = col()
        .w_full()
        .padding(16.0)
        .gap(12.0)
        .child(top)
        .child(
            text(field(run, "title").to_owned())
                .font(theme::TEXT_LG)
                .color(t.c.foreground)
                .wrap(),
        )
        .child(
            row()
                .gap(8.0)
                .center_y()
                .child(note(
                    format!("{} · v{}", field(run, "workflow"), run["version"]),
                    t,
                ))
                .child(status(run, false, t)),
        );
    if let Some((_, error)) = &u.write_error.as_ref().filter(|(key, _)| key == env) {
        feed = feed.child(note(error.clone(), t));
    }
    if let Some(parent) = run["parentRunId"].as_str() {
        let (env, parent) = (env.to_owned(), parent.to_owned());
        feed = feed.child(
            button("Parent run")
                .on_press(move |s| select_run(s, &env, Some(&parent)))
                .build(t),
        );
    }
    if run["status"] == "paused" {
        let mut pause = card(t).child(heading("Why it paused", t));
        if let Some(detail) = run["detail"].as_str() {
            pause = pause.child(note(detail, t));
        }
        if run["retired"] == true {
            pause = pause.child(note(
                "This workflow version must be registered before the run can continue.",
                t,
            ));
        } else {
            if let Some(at) = run["resumesAt"].as_str() {
                pause = pause.child(note(format!("Retries at {at}"), t));
            }
            let payload = json!({"runId": id});
            let disabled = !can_write(s, env, "workflows.resume")
                || busy(u, env, "workflows.resume", &payload);
            let env = env.to_owned();
            pause = pause.child(
                button("Resume")
                    .disabled(disabled)
                    .on_press(move |s| write(s, &env, "workflows.resume", payload.clone()))
                    .build(t),
            );
        }
        feed = feed.child(pause);
    } else if let Some(detail) = run["detail"].as_str() {
        feed = feed.child(note(detail, t));
    }
    for question in questions(&u.snapshot, id) {
        feed = feed.child(question_card(s, env, question, t));
    }
    if let Some(detail) = detail {
        for step in values(detail, "steps") {
            feed = feed.child(step_card(s, env, step, t));
        }
        for reference in values(detail, "references") {
            let title = field(reference, "title");
            let link = if reference["kind"] == "thread" {
                let label = if title.is_empty() {
                    "Transcript"
                } else {
                    title
                };
                thread_button(s, env, &reference["address"], label, t)
            } else {
                web_link(title, &reference["url"], t)
            };
            feed = feed.children(link);
        }
    } else {
        feed = feed.child(note(u.run.error().unwrap_or("Loading steps…"), t));
    }
    for child in values(&u.snapshot, "runs")
        .iter()
        .filter(|run| run["parentRunId"] == id)
    {
        let (env, id) = (env.to_owned(), field(child, "runId").to_owned());
        feed = feed.child(
            card(t)
                .child(heading(field(child, "title"), t))
                .child(status(
                    child,
                    questions(&u.snapshot, &id).next().is_some(),
                    t,
                ))
                .child(
                    button("Open run")
                        .on_press(move |s| select_run(s, &env, Some(&id)))
                        .build(t),
                ),
        );
    }
    if !run["result"].is_null() {
        feed = feed.child(
            card(t)
                .child(heading("Result", t))
                .child(result(&run["result"], t)),
        );
    }
    col()
        .grow(1.0)
        .min_w(0.0)
        .min_h(0.0)
        .child(scroll("workflow-feed", feed, t))
}

fn web_link(label: &str, url: &Value, t: &T) -> Option<El> {
    let url = url
        .as_str()
        .filter(|url| url.starts_with("https://") || url.starts_with("http://"))?
        .to_owned();
    let label = if label.trim().is_empty() {
        url.clone()
    } else {
        label.to_owned()
    };
    Some(
        button(label)
            .on_press(move |s| crate::settings::auth::open_url(s, &url))
            .build(t),
    )
}

fn result(value: &Value, t: &T) -> El {
    let display = value
        .as_str()
        .map(str::to_owned)
        .unwrap_or_else(|| serde_json::to_string_pretty(value).unwrap_or_default());
    note(display, t).selectable(true)
}

fn step_card(s: &App, env: &str, step: &Value, t: &T) -> El {
    let mut body = card(t).child(heading(field(step, "name"), t)).child(note(
        format!("{} · {}", field(step, "kind"), field(step, "status")),
        t,
    ));
    if let Some(detail) = step["detail"].as_str() {
        body = body.child(note(detail, t));
    }
    if let Some(said) = step["said"].as_str() {
        body = body.child(note(said, t).selectable(true));
    }
    if !step["result"].is_null() {
        body = body.child(result(&step["result"], t));
    }
    if let Some(transcript) = thread_button(
        s,
        env,
        step,
        if step["status"] == "running" {
            "Watch live"
        } else {
            "Transcript"
        },
        t,
    ) {
        body = body.child(transcript);
    }
    body
}

fn thread_button(s: &App, via: &str, thread: &Value, label: &str, t: &T) -> Option<El> {
    let target = transcript::target(s, via, thread)?;
    Some(
        button(label)
            .disabled(!transcript::can_read(s, &target))
            .on_press(move |s| transcript::show(s, target.clone()))
            .build(t),
    )
}

/// readWorkflowQuestion: question requests can carry arbitrary JSON.
fn choice_detail<'a>(question: &'a Value, choice: &str) -> Option<&'a Value> {
    values(&question["request"], "choiceDetails")
        .iter()
        .find(|detail| detail["value"] == choice)
}

fn answer_input(question: &Value, choice: &str, reason: &str) -> Option<Value> {
    if !values(&question["request"], "choices")
        .iter()
        .any(|v| v == choice)
    {
        return None;
    }
    let reason = reason.trim();
    if reason.is_empty()
        && choice_detail(question, choice).is_some_and(|d| d["requireReason"] == true)
    {
        return None;
    }
    let mut input = json!({"runId": question["runId"], "name": question["name"], "choice": choice});
    if !reason.is_empty() {
        input["reason"] = json!(reason);
    }
    Some(input)
}

fn question_card(s: &App, env: &str, question: &Value, t: &T) -> El {
    let u = &s.ui.pages.workflows;
    let (run, name) = question_key(question);
    let key = (
        env.to_owned(),
        run,
        name,
        field(question, "askedAt").to_owned(),
    );
    let request = &question["request"];
    let title = request["title"]
        .as_str()
        .filter(|value| !value.trim().is_empty())
        .unwrap_or(key.2.as_str());
    let pending = busy(u, env, "workflows.answer", question);
    let disabled = pending || !can_write(s, env, "workflows.answer");
    let mut body = card(t)
        .child(text("Needs you").font(theme::XS_MEDIUM).color(t.c.warning))
        .child(heading(title, t));
    if let Some(description) = request["data"]["body"].as_str() {
        body = body.child(note(description, t));
    }
    for link in values(request, "links") {
        body = body.children(web_link(field(link, "label"), &link["url"], t));
    }
    let mut actions = row().w_full().gap(6.0).flex_wrap();
    for choice in values(request, "choices").iter().filter_map(Value::as_str) {
        let detail = choice_detail(question, choice);
        let (key, choice) = (key.clone(), choice.to_owned());
        let action = button(choice.clone())
            .disabled(disabled)
            .on_press(move |s: &mut App| {
                let u = ui(s);
                let Some(q) = questions(&u.snapshot, &key.1)
                    .find(|q| q["name"] == key.2 && q["askedAt"] == key.3)
                else {
                    return;
                };
                let reason = u.reasons.get(&key).map_or("", |edit| edit.text.as_str());
                if let Some(input) = answer_input(q, &choice, reason) {
                    write(s, &key.0, "workflows.answer", input);
                } else {
                    let u = ui(s);
                    u.reason_required = Some(key.clone());
                    u.reasons.entry(key.clone()).or_default();
                }
            })
            .build(t);
        let mut choice_view = col().gap(4.0).child(action);
        if let Some(description) = detail.and_then(|detail| detail["description"].as_str()) {
            choice_view = choice_view.child(note(description, t));
        }
        actions = actions.child(choice_view);
    }
    body = body.child(actions);
    if let Some(edit) = u.reasons.get(&key) {
        if u.reason_required.as_ref() == Some(&key) && edit.text.trim().is_empty() {
            body = body.child(note("This answer needs a reason.", t));
        }
        let field_key = format!("workflow-reason-{}-{}", key.1, key.2);
        body = body.child(
            kit::Input::new(edit)
                .size("sm")
                .placeholder("Reason for your answer")
                .disabled(disabled)
                .on_edit(move |s: &mut App| ui(s).reasons.entry(key.clone()).or_default())
                .build(t)
                .key(field_key),
        );
    } else {
        body = body.child(
            button("Add a reason")
                .variant("ghost")
                .disabled(disabled)
                .on_press(move |s: &mut App| {
                    ui(s).reasons.entry(key.clone()).or_default();
                })
                .build(t),
        );
    }
    body.children(thread_button(
        s,
        env,
        &question["thread"],
        "Ask the agent first",
        t,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deltas_replace_runs_and_close_only_the_named_question() {
        let mut snapshot = json!({"workflows": [{"name": "review"}], "definition": {"revision": 1},
            "runs": [{"runId": "a", "startedAt": "1"}, {"runId": "b", "startedAt": "2"}],
            "questions": [{"runId": "a", "name": "ship"}, {"runId": "b", "name": "ship"}]});
        apply(
            &mut snapshot,
            json!({"_tag": "changed", "runs": [{"runId": "b", "startedAt": "2", "status": "paused"}, {"runId": "c", "startedAt": "3"}],
            "removed": ["a"], "questions": [], "closed": [{"runId": "a", "name": "ship"}]}),
        );
        assert_eq!(snapshot["runs"][0]["runId"], "c");
        assert_eq!(snapshot["runs"][1]["status"], "paused");
        assert_eq!(values(&snapshot, "runs").len(), 2);
        assert_eq!(
            snapshot["questions"],
            json!([{"runId": "b", "name": "ship"}])
        );
        assert_eq!(snapshot["definition"]["revision"], 1);
    }

    #[test]
    fn child_questions_put_the_root_in_needs_you() {
        let snapshot = json!({"runs": [
            {"runId": "root", "workflow": "triage", "status": "running"},
            {"runId": "child", "workflow": "review", "parentRunId": "root"},
            {"runId": "skipped", "status": "skipped", "endedAt": "1"}],
            "questions": [{"runId": "child", "name": "ship"}]});
        let rows = listing(&snapshot, false);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].root["runId"], "root");
        assert!(rows[0].filter == Filter::NeedsYou);
        assert!(rows[0].workflows.contains("review"));
        assert_eq!(listing(&snapshot, true).len(), 2);
    }

    #[test]
    fn answer_requires_a_listed_choice_and_its_reason() {
        let question = json!({"runId": "a", "name": "ship", "request": {
            "choices": ["Approve", "Reject"], "choiceDetails": [{"value": "Reject", "requireReason": true}]}});
        assert!(answer_input(&question, "Reject", "  ").is_none());
        assert!(answer_input(&question, "Maybe", "reason").is_none());
        assert_eq!(
            answer_input(&question, "Approve", ""),
            Some(json!({"runId":"a","name":"ship","choice":"Approve"}))
        );
        assert_eq!(
            answer_input(&question, "Reject", "  Needs work  ").unwrap()["reason"],
            "Needs work"
        );
    }
}
