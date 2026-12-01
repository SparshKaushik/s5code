//! Web `usePromptSuggestion`: the provider's predicted next prompt, shown as the empty composer's
//! placeholder while the run that produced it is the thread's latest completed run. Tab or the
//! hint takes it; Escape dismisses it for that run.

use std::collections::HashSet;

use serde_json::{Value, json};

use crate::data::s;
use crate::{App, Route};

const METHOD: &str = "orchestration.subscribePromptSuggestion";

#[derive(Default)]
pub struct State {
    /// The environment and thread whose suggestion is subscribed.
    watched: Option<(String, String)>,
    /// Dismissed suggestions, by environment and run; run ids can repeat across environments.
    dismissed: HashSet<(String, String)>,
    /// Scenes: a suggestion standing in for the subscription's.
    pub fixture: Option<Value>,
}

/// The routed thread whose suggestion to follow: older servers decode the missing setting as
/// false, so true also proves the method exists. A draft has no run, and so no suggestion.
fn wanted(app: &App) -> Option<String> {
    if crate::settings::server_settings(app)["promptSuggestionsEnabled"] != true {
        return None;
    }
    let Route::Thread(id) = app.frame_route() else { return None };
    let thread = app.state().threads.iter().find(|t| s(t, "id") == id.as_str())?;
    (!thread["latestRunId"].is_null()).then(|| id.clone())
}

pub fn poll(app: &mut App) -> bool {
    let next = wanted(app).map(|thread| (app.ui.env.active.clone(), thread));
    if next == app.ui.chat.composer.suggestion.watched {
        return false;
    }
    let before = std::mem::replace(&mut app.ui.chat.composer.suggestion.watched, next.clone());
    if let Some((env, thread)) = before
        && let Some(net) = crate::env::net_of(app, &env)
    {
        net.unwatch_resource(METHOD, json!({"threadId": thread}));
    }
    if let Some((_, thread)) = next
        && let Some(net) = app.src.net()
    {
        net.watch_resource(METHOD, json!({"threadId": thread}));
    }
    true
}

/// `offeredPromptSuggestion`: the suggestion while its run is the latest that ran and completed.
/// A message promoted to Steer leaves its queued run cancelled before it started, still the
/// latest run, so the comparison skips to the last run that ran, once the runs include it.
fn offered<'a>(suggestion: &'a Value, latest_run: Option<&str>, run: Option<&Value>, runs: &[Value]) -> Option<&'a str> {
    let skipped_unseen = latest_run.is_some_and(|latest| {
        run.is_none_or(|r| s(r, "id") != latest)
            && !runs.iter().any(|r| s(r, "id") == latest && s(r, "status") == "cancelled" && r["startedAt"].is_null())
    });
    let run = run?;
    let runs_match = s(run, "id") == s(suggestion, "runId") && s(run, "status") == "completed";
    (!skipped_unseen && runs_match).then(|| s(suggestion, "text")).filter(|text| !text.is_empty())
}

/// The suggestion for the routed thread, and the run it came from, unless dismissed.
fn current(app: &App) -> Option<(String, String)> {
    let thread = app.ui.chat.composer.suggestion.watched.as_ref().map(|(_, t)| t.clone()).or_else(|| match app.frame_route() {
        Route::Thread(id) if app.ui.chat.composer.suggestion.fixture.is_some() => Some(id.clone()),
        _ => None,
    })?;
    let state = &app.ui.chat.composer.suggestion;
    let suggestion = match &state.fixture {
        Some(fixture) => fixture,
        None => app.src.net_ref()?.resource(METHOD, json!({"threadId": thread}))?,
    };
    let shell = app.state().threads.iter().find(|t| s(t, "id") == thread)?;
    let projection = &app.state().thread_views.get(&thread)?.projection;
    let runs = projection["runs"].as_array().map(Vec::as_slice).unwrap_or_default();
    let run = crate::chat::timeline::announced_run(projection);
    let text = offered(suggestion, shell["latestRunId"].as_str(), run, runs)?;
    let run = s(suggestion, "runId").to_owned();
    (!state.dismissed.contains(&(app.ui.env.active.clone(), run.clone()))).then(|| (text.to_owned(), run))
}

/// The suggestion the open composer offers: only where the default placeholder would show, so it
/// never hides a pending question, and never in a side chat's composer.
pub fn shown(app: &App) -> Option<String> {
    if super::drawing(app).is_some() || !super::placeholder_is_default(app) || super::running(app) || super::send_busy(app) {
        return None;
    }
    let draft = super::draft(app);
    if draft.is_some_and(|d| !d.contexts.is_empty() || !d.edit.text.is_empty()) {
        return None;
    }
    current(app).map(|(text, _)| text)
}

pub fn dismiss(app: &mut App) {
    if let Some((_, run)) = current(app) {
        let env = app.ui.env.active.clone();
        app.ui.chat.composer.suggestion.dismissed.insert((env, run));
    }
}

/// Puts the suggestion into the empty draft; a late accept never prepends it to typed text.
pub fn accept(app: &mut App) -> bool {
    let Some(text) = shown(app) else { return false };
    let draft = super::draft_mut(app);
    if !draft.edit.text.is_empty() {
        return false;
    }
    draft.edit.insert(&text);
    true
}

/// Scene: a finished turn on the showcase thread with its suggested follow-up.
pub fn scene(app: &mut App) {
    let Some(thread) = app.state().threads.iter().find(|t| t["title"] == "Replay showcase").map(|t| s(t, "id").to_owned()) else { return };
    app.navigate(Route::Thread(thread.clone()));
    let run = app.state().thread_views.get(&thread).and_then(|v| crate::chat::timeline::announced_run(&v.projection)).map(|r| s(r, "id").to_owned());
    let Some(run) = run else { return };
    if let crate::data::Source::Fixture(state) = &mut app.src {
        if let Some(view) = state.thread_views.get_mut(&thread)
            && let Some(r) = view.projection["runs"].as_array_mut().and_then(|runs| runs.iter_mut().find(|r| r["id"] == run.as_str()))
        {
            r["status"] = json!("completed");
        }
        if let Some(shell) = state.threads.iter_mut().find(|t| t["id"] == thread.as_str()) {
            shell["latestRunId"] = json!(run);
            shell["activeRunId"] = Value::Null;
        }
    }
    app.ui.chat.composer.suggestion.fixture = Some(json!({"runId": run, "text": "Add a test for the empty state too"}));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_suggestion_shows_only_for_the_latest_completed_run() {
        let suggestion = json!({"runId": "r2", "text": "Run the tests"});
        let done = json!({"id": "r2", "status": "completed"});
        let runs = vec![json!({"id": "r1", "status": "completed"}), done.clone()];
        assert_eq!(offered(&suggestion, Some("r2"), Some(&done), &runs), Some("Run the tests"));
        let running = json!({"id": "r2", "status": "running"});
        assert_eq!(offered(&suggestion, Some("r2"), Some(&running), &runs), None, "FAILED: a run still going has no suggestion yet");
        let newer = json!({"id": "r3", "status": "completed"});
        assert_eq!(offered(&suggestion, Some("r3"), Some(&newer), &runs), None, "FAILED: a newer run makes it stale");
    }

    #[test]
    fn a_steered_queued_run_skips_only_once_the_runs_include_it() {
        let suggestion = json!({"runId": "r2", "text": "Next"});
        let done = json!({"id": "r2", "status": "completed"});
        let steered = json!({"id": "r3", "status": "cancelled", "startedAt": null});
        let runs = vec![done.clone(), steered];
        assert_eq!(offered(&suggestion, Some("r3"), Some(&done), &runs), Some("Next"));
        // The shell names a run the detail hasn't caught up to yet.
        assert_eq!(offered(&suggestion, Some("r3"), Some(&done), &[done.clone()]), None);
    }
}
