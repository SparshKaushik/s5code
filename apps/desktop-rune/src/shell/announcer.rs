//! BackgroundThreadAnnouncer: a polite live region that speaks status changes of threads other
//! than the open one, for the life of the app. It sits outside the sidebar, which may be closed.
//! First sightings are a silent baseline, so starting the app or reconnecting reads out nothing.

use std::collections::HashMap;

use rune::{Color, El, LiveRegion, el, text};

use crate::shell::sidebar::{self, logic};
use crate::{App, Route, env};

#[derive(Clone, Copy, PartialEq, Debug)]
enum Request {
    Approval,
    Input,
}

#[derive(Clone, PartialEq, Debug)]
struct Snapshot {
    key: String,
    title: String,
    request: Option<Request>,
    /// `None` for a subagent's request, which the parent only knows by kind.
    request_id: Option<String>,
    run: Option<String>,
    run_status: Option<String>,
    /// The run doing work now, which can be older than a queued run cancelled while it ran.
    active_run: Option<String>,
    snoozed: bool,
}

#[derive(Clone, PartialEq, Debug)]
struct Memory {
    request: Option<Request>,
    request_id: Option<String>,
    /// The last run whose ending is known, so each run's ending is said once.
    settled: Option<String>,
}

#[derive(Default)]
pub struct Ui {
    memory: HashMap<String, Memory>,
    said: Option<String>,
    /// Each environment's shell revision and liveness, and the open thread, when last looked at.
    seen: Option<(Vec<(String, u64, bool)>, Option<String>)>,
    /// Alternates so the same words said twice still change the region's text.
    count: u64,
}

/// `runOutcomeText`.
fn outcome(status: Option<&str>) -> Option<&'static str> {
    match status? {
        "completed" => Some("Done"),
        "failed" => Some("Failed"),
        "interrupted" | "cancelled" => Some("Stopped"),
        _ => None,
    }
}

/// `nextBackgroundThreadAnnouncement`.
fn next(previous: &HashMap<String, Memory>, threads: &[Snapshot], open: Option<&str>) -> (HashMap<String, Memory>, Option<String>) {
    let mut memory = HashMap::new();
    let mut said = vec![];
    for thread in threads {
        let before = previous.get(&thread.key);
        let ended = outcome(thread.run_status.as_deref());
        let settled = ended.is_some() || thread.run_status.as_deref() == Some("rolled_back");
        memory.insert(thread.key.clone(), Memory {
            request: thread.request,
            request_id: thread.request_id.clone(),
            settled: if settled { thread.run.clone() } else { before.and_then(|b| b.settled.clone()) },
        });
        let Some(before) = before else { continue };
        if Some(thread.key.as_str()) == open || thread.snoozed {
            continue;
        }
        if let Some(request) = thread.request
            && (Some(request) != before.request || thread.request_id != before.request_id)
        {
            let label = if request == Request::Approval { "Needs approval" } else { "Needs your input" };
            said.push(format!("{label}: {}", thread.title));
        }
        // While another run works, the latest run's ending (a queued message cancelled before it
        // started) isn't the thread finishing.
        let another_working = thread.active_run.is_some() && thread.active_run != thread.run;
        if let Some(ended) = ended
            && thread.run != before.settled
            && !another_working
        {
            said.push(format!("{ended}: {}", thread.title));
        }
    }
    (memory, (!said.is_empty()).then(|| said.join(". ")))
}

/// Every listed thread on a live environment, with `resolveBackgroundThreadRequest`.
fn snapshots(s: &App) -> Vec<Snapshot> {
    let requests = sidebar::child_requests(s);
    let now = s.now_ms;
    let mut live: HashMap<String, bool> = HashMap::new();
    s.state()
        .threads
        .iter()
        .filter_map(|v| {
            let t = logic::Thread::from_shell(v);
            let environment = env::of(s, v);
            let up = *live.entry(environment.clone()).or_insert_with(|| env::connected(s, &environment));
            if t.archived || t.hidden || !up {
                return None;
            }
            let key = logic::thread_key(&environment, &t.id);
            let own = v["pendingRuntimeRequest"]["id"].as_str().map(str::to_owned);
            let child = requests.get(&key).copied();
            let (request, request_id) = if t.pending_approval {
                (Some(Request::Approval), own)
            } else if child == Some(logic::ChildRequest::Approval) {
                (Some(Request::Approval), None)
            } else if t.pending_input {
                (Some(Request::Input), own)
            } else if child == Some(logic::ChildRequest::Input) {
                (Some(Request::Input), None)
            } else {
                (None, None)
            };
            Some(Snapshot {
                key,
                title: t.title.clone(),
                request,
                request_id,
                run: t.run.as_ref().map(|r| r.id.clone()),
                run_status: t.run.as_ref().map(|r| r.status.clone()),
                active_run: t.runtime.as_ref().and_then(|r| r.active_run_id.clone()),
                snoozed: t.snoozed(now),
            })
        })
        .collect()
}

pub fn poll(s: &mut App) -> bool {
    let open = match s.frame_route() {
        Route::Thread(id) => s.state().threads.iter().find(|v| crate::data::s(v, "id") == id).map(|v| logic::thread_key(&env::of(s, v), id)),
        _ => None,
    };
    // Rows only change with a shell revision; nothing to say until one does.
    let revisions = env::keys(s).into_iter().map(|key| {
        let revision = env::source(s, &key).map_or(0, |src| src.state().shell_revision);
        let up = env::connected(s, &key);
        (key, revision, up)
    });
    let seen = Some((revisions.collect(), open.clone()));
    if s.ui.shell.announcer.seen == seen {
        return false;
    }
    s.ui.shell.announcer.seen = seen;
    let threads = snapshots(s);
    let ui = &mut s.ui.shell.announcer;
    let (memory, said) = next(&ui.memory, &threads, open.as_deref());
    ui.memory = memory;
    let Some(said) = said else { return false };
    ui.said = Some(said);
    ui.count += 1;
    true
}

/// The region, in the tree but unseen; zero opacity would drop it from accessibility too.
pub fn view(s: &App) -> El {
    let ui = &s.ui.shell.announcer;
    let words = ui.said.as_deref().map_or_else(String::new, |w| if ui.count % 2 == 0 { w.to_owned() } else { format!("{w}\u{200b}") });
    el().key("background-thread-announcer").absolute(0., 0.).w(1.).h(1.).clip_rounded(0.).child(text(words).live_region(LiveRegion::Polite).color(Color::TRANSPARENT).single_line())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn thread(key: &str, request: Option<Request>, request_id: Option<&str>, run: Option<&str>, run_status: Option<&str>) -> Snapshot {
        Snapshot {
            key: key.into(),
            title: format!("Thread {key}"),
            request,
            request_id: request_id.map(str::to_owned),
            run: run.map(str::to_owned),
            run_status: run_status.map(str::to_owned),
            active_run: None,
            snoozed: false,
        }
    }

    /// What is said across `steps`, the first being the silent baseline.
    fn said(steps: &[Vec<Snapshot>], open: Option<&str>) -> Vec<Option<String>> {
        let mut memory = HashMap::new();
        steps
            .iter()
            .map(|threads| {
                let (m, said) = next(&memory, threads, open);
                memory = m;
                said
            })
            .collect()
    }

    #[test]
    fn background_threads_speak_requests_and_endings_once() {
        let a = |request, id, status| vec![thread("a", request, id, Some("r1"), status)];
        let steps = [
            a(None, None, Some("running")),
            a(Some(Request::Approval), Some("q1"), Some("running")),
            a(Some(Request::Approval), Some("q1"), Some("running")),
            a(Some(Request::Approval), Some("q2"), Some("running")),
            a(None, None, Some("completed")),
            a(None, None, Some("completed")),
        ];
        assert_eq!(said(&steps, None), [None, Some("Needs approval: Thread a".into()), None, Some("Needs approval: Thread a".into()), Some("Done: Thread a".into()), None]);
    }

    #[test]
    fn the_open_snoozed_or_newly_seen_thread_stays_quiet() {
        let done = thread("a", None, None, Some("r1"), Some("failed"));
        assert_eq!(said(&[vec![], vec![done.clone()]], None), [None, None], "a first sighting is the baseline");
        let running = thread("a", None, None, Some("r1"), Some("running"));
        assert_eq!(said(&[vec![running.clone()], vec![done.clone()]], Some("a")), [None, None], "the open thread has its own announcer");
        let snoozed = Snapshot { snoozed: true, ..done.clone() };
        assert_eq!(said(&[vec![running.clone()], vec![snoozed]], None), [None, None]);
        assert_eq!(said(&[vec![running], vec![done]], None), [None, Some("Failed: Thread a".into())]);
    }

    #[test]
    fn a_cancelled_queued_run_is_not_the_thread_finishing() {
        let working = thread("a", None, None, Some("r2"), Some("queued"));
        let cancelled = Snapshot { active_run: Some("r1".into()), ..thread("a", None, None, Some("r2"), Some("cancelled")) };
        assert_eq!(said(&[vec![working], vec![cancelled]], None), [None, None]);
        let two = vec![thread("a", Some(Request::Input), None, None, None), thread("b", None, None, Some("r"), Some("interrupted"))];
        let base = vec![thread("a", None, None, None, None), thread("b", None, None, Some("r"), Some("running"))];
        assert_eq!(said(&[base, two], None), [None, Some("Needs your input: Thread a. Stopped: Thread b".into())]);
    }
}
