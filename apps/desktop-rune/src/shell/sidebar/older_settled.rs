//! `useOlderSettledShelf`: page each environment to a common settle-time frontier.

use s5_net::older_settled::{Cursor, OlderSettled, PageStatus};
use serde_json::Value;

use super::{Model, Shelf, Ui, logic, settled_limit, sidebar_threads};
use crate::{App, data::iso_ms, env};

#[derive(Default)]
pub struct ShelfHistory {
    frontier: Option<(i64, Option<String>)>,
    pub unloaded: usize,
    pub loading: bool,
    pub failed: bool,
}

struct SourceHistory<'a> {
    key: String,
    projects: Option<Vec<String>>,
    frontier: Option<Cursor>,
    status: PageStatus,
    older: &'a OlderSettled,
    rows: &'a [Value],
    connected: bool,
}

fn histories(s: &App) -> impl Iterator<Item = SourceHistory<'_>> {
    let scope = &s.ui.shell.sidebar.project_scope;
    env::sources(s).filter_map(move |(key, source)| {
        let state = source.state();
        let older = state.older_settled.as_ref()?;
        if !state.supports_older_settled() {
            return None;
        }
        let projects = if scope.is_empty() {
            None
        } else {
            let mut projects: Vec<String> = state
                .projects
                .iter()
                .filter(|row| row.get(env::TAG).is_none())
                .filter_map(|row| row["id"].as_str())
                .filter(|id| scope.iter().any(|project| project.as_str() == *id))
                .map(str::to_owned)
                .collect();
            if projects.is_empty() {
                return None;
            }
            projects.sort_unstable();
            Some(projects)
        };
        let status = older.status(projects.as_deref());
        let frontier = older.frontier(projects.as_deref()).cloned();
        Some(SourceHistory {
            key: key.to_owned(),
            projects,
            frontier,
            status,
            older,
            rows: &state.threads,
            connected: state.conn == s5_net::Conn::Open && state.shell_ready,
        })
    })
}

fn frontier<'a>(sources: &'a [SourceHistory<'_>]) -> Option<&'a Cursor> {
    sources
        .iter()
        .filter(|source| source.connected && source.status != PageStatus::Failed)
        .filter_map(|source| source.frontier.as_ref())
        .max_by(|a, b| {
            // A same-time cursor with a smaller id is higher. The bare cut comes after every tie.
            a.settled_at
                .cmp(&b.settled_at)
                .then_with(|| match (&a.thread_id, &b.thread_id) {
                    (Some(a), Some(b)) => b.cmp(a),
                    (Some(_), None) => std::cmp::Ordering::Greater,
                    (None, Some(_)) => std::cmp::Ordering::Less,
                    (None, None) => std::cmp::Ordering::Equal,
                })
        })
}

impl ShelfHistory {
    pub fn build(s: &App) -> Self {
        let sources: Vec<_> = histories(s).collect();
        Self {
            frontier: frontier(&sources).and_then(listed_cut),
            unloaded: sources
                .iter()
                .map(|source| {
                    source
                        .older
                        .unloaded_count(source.projects.as_deref(), source.rows)
                })
                .sum(),
            loading: sources
                .iter()
                .any(|source| source.connected && source.status == PageStatus::Loading),
            failed: sources
                .iter()
                .any(|source| source.connected && source.status == PageStatus::Failed),
        }
    }

    pub fn is_listed(&self, thread: &logic::Thread) -> bool {
        is_listed(thread, self.frontier.as_ref())
    }
}

fn listed_cut(cursor: &Cursor) -> Option<(i64, Option<String>)> {
    Some((iso_ms(&cursor.settled_at)?, cursor.thread_id.clone()))
}

fn is_listed(thread: &logic::Thread, cut: Option<&(i64, Option<String>)>) -> bool {
    let (Some(at), Some((cut, id))) = (thread.settled_at, cut) else {
        return true;
    };
    at > *cut
        || (at == *cut
            && id
                .as_ref()
                .is_none_or(|id| thread.id.as_str() <= id.as_str()))
}

pub(super) fn poll(s: &mut App) -> bool {
    let ui = &s.ui.shell.sidebar;
    if !ui.expanded.contains(&Shelf::Settled) || ui.collapsed || !ui.search.text.trim().is_empty() {
        return false;
    }
    let sources: Vec<_> = histories(s).collect();
    let Some(highest) = frontier(&sources) else {
        return false;
    };
    let wanted: Vec<_> = sources
        .iter()
        .filter(|source| {
            source.connected
                && source.status == PageStatus::Ready
                && source.frontier.as_ref() == Some(highest)
        })
        .map(|source| (source.key.clone(), source.projects.clone()))
        .collect();
    if wanted.is_empty() {
        return false;
    }
    let cut = listed_cut(highest);
    let limit = settled_limit(ui);
    let candidate = |row: &serde_json::Value| {
        row["settledOverride"] == "settled"
            || ui
                .patches
                .get(crate::data::s(row, "id"))
                .is_some_and(|patch| patch.settled == Some(true))
    };
    let listed = sidebar_threads(s, candidate)
        .into_iter()
        .filter(|thread| {
            !thread.hidden
                && !thread.archived
                && thread.settled
                && !thread.snoozed(s.now_ms)
                && is_listed(thread, cut.as_ref())
        })
        .take(limit)
        .count();
    if listed == limit {
        return false;
    }
    let mut changed = false;
    for (key, projects) in wanted {
        changed |= env::net_of(s, &key).is_some_and(|net| net.load_older_settled(projects, false));
    }
    changed
}

pub(super) fn show_more(s: &mut App) {
    let history = ShelfHistory::build(s);
    if history.loading {
        return;
    }
    let failed: Vec<_> = histories(s)
        .filter(|source| source.connected && source.status == PageStatus::Failed)
        .map(|source| (source.key, source.projects))
        .collect();
    for (key, projects) in failed {
        if let Some(net) = env::net_of(s, &key) {
            net.load_older_settled(projects, true);
        }
    }
    s.ui.shell.sidebar.settled_pages += 1;
}

pub(super) fn hidden_count(model: &Model, ui: &Ui) -> usize {
    (model.sections.settled.len() + model.history.unloaded)
        .saturating_sub(model.listed_settled_count().min(settled_limit(ui)))
}

pub(super) fn scene_network(s: &App, failed: bool) -> s5_net::Net {
    let mut net = s5_net::Net::offline();
    let state = net.state_mut();
    *state = s.state().clone();
    state.threads.truncate(3);
    state.config.get_or_insert_with(|| serde_json::json!({}))["shellOlderSettled"] = true.into();
    let project = state.projects.first().map(|row| &row["id"]);
    state.older_settled = s5_net::older_settled::OlderSettled::from_snapshot(&serde_json::json!({
        "before":"2024-01-01T00:00:00.000Z", "asOfSequence":0,
        "counts":[{"projectId":project,"count":38}]
    }));
    net.load_older_settled(None, false);
    if failed {
        net.drain();
    }
    net
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data::Source;
    use serde_json::json;

    fn history(net: &mut s5_net::Net, cutoff: &str, project: &str) {
        let state = net.state_mut();
        state.conn = s5_net::Conn::Open;
        state.shell_ready = true;
        state.config = Some(json!({"shellOlderSettled":true}));
        state.projects.push(json!({"id":project}));
        state.older_settled = s5_net::older_settled::OlderSettled::from_snapshot(&json!({
            "before":cutoff, "asOfSequence":2, "counts":[{"projectId":project, "count":2}]
        }));
    }

    #[test]
    fn expands_scoped_history_across_sources_and_retries_the_failed_cursor() {
        let mut app = App::new();
        let (mut local, local_sent) = s5_net::Net::in_memory_sent("http://local");
        let (mut away, away_sent) = s5_net::Net::in_memory_sent("http://away");
        let cutoff = "2026-01-01T12:00:00.000Z";
        history(&mut local, cutoff, "here");
        history(&mut away, cutoff, "there");
        app.src = Source::Live(local);
        env::park(&mut app, "away", Source::Live(away));
        app.ui.shell.sidebar.project_scope = vec!["here".into(), "there".into()];
        assert_eq!(ShelfHistory::build(&app).unloaded, 4);
        assert!(!poll(&mut app));
        app.ui.shell.sidebar.expanded.insert(Shelf::Settled);
        assert!(poll(&mut app));
        assert!(ShelfHistory::build(&app).loading);

        let mut inputs = vec![];
        let key = app.ui.env.active.clone();
        for (key, sent, project) in [
            (&key, &local_sent, "here"),
            (&"away".to_owned(), &away_sent, "there"),
        ] {
            let (id, method, input) = sent.requests().pop().unwrap();
            assert_eq!(method, "orchestration.getOlderSettledThreads");
            assert_eq!(
                input,
                json!({"before":{"settledAt":cutoff},"projectIds":[project],"limit":25})
            );
            let reply = if project == "here" {
                Ok(
                    json!({"snapshotSequence":3,"threads":[{"id":"same","projectId":"here","settledOverride":"settled","settledAt":"2025-12-31T00:00:00.000Z"}]}),
                )
            } else {
                Err(json!({"message":"network lost"}))
            };
            env::net_of(&mut app, key).unwrap().put_reply(id, reply);
            inputs.push(input);
        }
        assert!(env::drain(&mut app));
        let shelf = ShelfHistory::build(&app);
        assert!(shelf.failed);
        assert_eq!(shelf.unloaded, 3);
        assert!(shelf.frontier.is_none());
        show_more(&mut app);
        let (_, _, retry) = away_sent.requests().pop().unwrap();
        assert_eq!(retry, inputs[1]);
        assert!(ShelfHistory::build(&app).loading);
    }
}
