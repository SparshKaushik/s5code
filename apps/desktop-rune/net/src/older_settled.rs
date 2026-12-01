//! Per-connection Settled history, mirroring client-runtime's `olderSettledThreads.ts`.

use std::{
    collections::{HashMap, HashSet},
    time::{Duration, Instant},
};

use serde_json::{Value, json};

use crate::{Conn, Net, Reply, State, projection};

pub const PAGE_SIZE: usize = 25;
const METHOD: &str = "orchestration.getOlderSettledThreads";

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Cursor {
    pub settled_at: String,
    pub thread_id: Option<String>,
}

impl Cursor {
    fn payload(&self) -> Value {
        let mut value = json!({ "settledAt": self.settled_at });
        if let Some(id) = &self.thread_id {
            value["threadId"] = json!(id);
        }
        value
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum PageStatus {
    #[default]
    Ready,
    Loading,
    Failed,
}

pub(crate) enum Read {
    Shelf,
    Search { snapshot: u64 },
    Family { snapshot: u64, thread: String },
}

#[derive(Clone, Debug)]
pub struct OlderSettled {
    before: Cursor,
    counts: HashMap<String, usize>,
    snapshot: u64,
    counts_sequence: u64,
    counts_due: Option<(u64, Instant)>,
    counts_request: Option<u64>,
    removed_at: HashMap<String, u64>,
    project_ids: Option<Vec<String>>,
    frontier: Option<Cursor>,
    status: PageStatus,
    page_request: Option<u64>,
    families_read: HashSet<String>,
}

fn counts(value: &Value) -> HashMap<String, usize> {
    projection::rows(value, "counts")
        .iter()
        .filter_map(|row| {
            Some((
                row["projectId"].as_str()?.to_owned(),
                usize::try_from(row["count"].as_u64()?).ok()?,
            ))
        })
        .collect()
}

fn listed(row: &Value) -> bool {
    let lineage = &row["lineage"];
    lineage["relationshipToParent"] != "subagent"
        && lineage["sideChat"] != true
        && lineage["workflowStep"] != true
}

impl OlderSettled {
    pub fn from_snapshot(value: &Value) -> Option<Self> {
        let before = Cursor {
            settled_at: value["before"].as_str()?.to_owned(),
            thread_id: None,
        };
        let snapshot = value["asOfSequence"].as_u64()?;
        Some(Self {
            counts: counts(value),
            snapshot,
            counts_sequence: snapshot,
            counts_due: None,
            counts_request: None,
            removed_at: HashMap::new(),
            project_ids: None,
            frontier: Some(before.clone()),
            before,
            status: PageStatus::Ready,
            page_request: None,
            families_read: HashSet::new(),
        })
    }

    fn is_older(&self, row: &Value) -> bool {
        listed(row)
            && row["delegatedFrom"].is_null()
            && row["settledOverride"] == "settled"
            && row["settledAt"]
                .as_str()
                .is_some_and(|at| at < self.before.settled_at.as_str())
    }

    pub(crate) fn thread_updated(
        &mut self,
        prior: Option<&Value>,
        row: &Value,
        active: bool,
        sequence: u64,
    ) {
        let was_older = prior.is_some_and(|row| self.is_older(row));
        let is_older = active && self.is_older(row);
        // A previously omitted row can leave the counted set before we have ever seen it.
        let may_have_been_older = prior.is_none()
            && listed(row)
            && row["createdAt"]
                .as_str()
                .is_some_and(|at| at < self.before.settled_at.as_str());
        if was_older != is_older
            || may_have_been_older
            || (was_older && prior.is_some_and(|old| old["projectId"] != row["projectId"]))
        {
            self.invalidate_counts(sequence);
        }
    }

    pub(crate) fn thread_removed(&mut self, id: &str, sequence: u64) {
        self.removed_at.insert(id.to_owned(), sequence);
        self.invalidate_counts(sequence);
    }

    fn invalidate_counts(&mut self, sequence: u64) {
        if sequence > self.counts_sequence {
            self.counts_due = Some((sequence, Instant::now() + Duration::from_millis(500)));
        }
    }

    pub fn status(&self, project_ids: Option<&[String]>) -> PageStatus {
        if self.project_ids.as_deref() == project_ids {
            self.status
        } else {
            PageStatus::Ready
        }
    }

    pub fn frontier(&self, project_ids: Option<&[String]>) -> Option<&Cursor> {
        if self.project_ids.as_deref() == project_ids {
            self.frontier.as_ref()
        } else {
            Some(&self.before)
        }
    }

    /// Server counts include older rows retained in the snapshot (e.g. pinned or snoozed).
    pub fn unloaded_count(&self, project_ids: Option<&[String]>, local_rows: &[Value]) -> usize {
        let in_scope =
            |id: &str| project_ids.is_none_or(|ids| ids.iter().any(|project| project == id));
        let mut unloaded: HashMap<&str, usize> = self
            .counts
            .iter()
            .filter(|(project, _)| in_scope(project))
            .map(|(project, count)| (project.as_str(), *count))
            .collect();
        if unloaded.is_empty() {
            return 0;
        }
        for row in local_rows
            .iter()
            .filter(|row| crate::local_shell_row(row) && self.is_older(row))
        {
            if let Some(count) = row["projectId"]
                .as_str()
                .and_then(|id| unloaded.get_mut(id))
            {
                *count = count.saturating_sub(1);
            }
        }
        unloaded.values().sum()
    }

    fn merge_page(
        &mut self,
        local_rows: &mut Vec<Value>,
        archived: &[Value],
        page: &Value,
    ) -> bool {
        let (Some(sequence), Some(rows)) = (
            page["snapshotSequence"].as_u64(),
            page["threads"].as_array(),
        ) else {
            return false;
        };
        let next = if rows.len() >= PAGE_SIZE {
            let last = &rows[rows.len() - 1];
            let (Some(settled_at), Some(id)) = (last["settledAt"].as_str(), last["id"].as_str())
            else {
                return false;
            };
            Some(Cursor {
                settled_at: settled_at.to_owned(),
                thread_id: Some(id.to_owned()),
            })
        } else {
            None
        };
        if next.is_some() && next == self.frontier {
            return false;
        }

        self.merge_rows(local_rows, archived, sequence, rows);
        self.frontier = next;
        true
    }

    fn merge_rows(
        &self,
        local_rows: &mut Vec<Value>,
        archived: &[Value],
        sequence: u64,
        rows: &[Value],
    ) -> bool {
        if sequence < self.snapshot || rows.is_empty() {
            return false;
        }
        // The shell is authoritative for rows it already knows. A removal newer than this read
        // must also win, even when the thread had never appeared in the trimmed snapshot.
        let start = local_rows.len();
        let mut known: HashSet<String> = local_rows
            .iter()
            .chain(archived)
            .filter(|row| crate::local_shell_row(row))
            .filter_map(|row| row["id"].as_str().map(str::to_owned))
            .collect();
        for row in rows.iter().filter(|row| self.is_older(row)) {
            if let Some(id) = row["id"].as_str()
                && self
                    .removed_at
                    .get(id)
                    .is_none_or(|removed| *removed <= sequence)
                && known.insert(id.to_owned())
            {
                local_rows.push(row.clone());
            }
        }
        local_rows.len() > start
    }
}

impl Net {
    pub(crate) fn prepare_older_settled_search(
        &mut self,
        id: u64,
        method: &str,
        payload: &mut Value,
    ) {
        if method == "orchestration.searchThreads"
            && self.can_read_older_settled()
            && let Some(older) = &self.state.older_settled
        {
            payload["olderSettledBefore"] = json!(older.before.settled_at);
            self.older_settled_requests.insert(
                id,
                Read::Search {
                    snapshot: older.snapshot,
                },
            );
        }
    }

    /// Loads a direct or remembered thread route that a trimmed snapshot may have left out.
    pub fn read_older_settled_thread(&mut self, thread: &str) -> bool {
        if !self.can_read_older_settled() {
            return false;
        }
        let Some(older) = &mut self.state.older_settled else {
            return false;
        };
        if !older.families_read.insert(thread.to_owned()) {
            return self.loading_older_settled_thread(thread);
        }
        let snapshot = older.snapshot;
        let id = self.request(
            "orchestration.getThreadFamily",
            json!({ "threadId": thread }),
        );
        self.older_settled_requests.insert(
            id,
            Read::Family {
                snapshot,
                thread: thread.to_owned(),
            },
        );
        true
    }

    pub fn loading_older_settled_thread(&self, thread: &str) -> bool {
        self.state.older_settled.as_ref().is_some_and(|older| {
            self.older_settled_requests.values().any(|read| {
                matches!(read, Read::Family { snapshot, thread: id } if *snapshot == older.snapshot && id == thread)
            })
        })
    }

    pub(crate) fn fold_older_settled_replies(&mut self) -> bool {
        // Reconcile after every shell event already in this drain. Search replies also continue
        // to the caller, while the environment merger sees the fetched rows with their owner.
        let landed: Vec<_> = self
            .older_settled_requests
            .keys()
            .copied()
            .filter(|id| self.replies.contains_key(id))
            .collect();
        let mut changed = false;
        for id in landed {
            let Some(read) = self.older_settled_requests.remove(&id) else {
                continue;
            };
            match read {
                Read::Shelf => {
                    if let Some(reply) = self.replies.remove(&id) {
                        changed |= self.state.older_settled_reply(id, reply);
                    }
                }
                Read::Search { snapshot } => {
                    if let Some(Ok(result)) = self.replies.get(&id) {
                        changed |= self.state.merge_older_settled_rows(snapshot, result);
                    }
                }
                Read::Family { snapshot, .. } => {
                    if let Some(Ok(result)) = self.replies.remove(&id) {
                        self.state.merge_older_settled_rows(snapshot, &result);
                    }
                    changed = true;
                }
            }
        }
        changed
    }

    pub fn load_older_settled(&mut self, project_ids: Option<Vec<String>>, retry: bool) -> bool {
        if !self.can_read_older_settled() {
            return false;
        }
        let Some(older) = self.state.older_settled.as_mut() else {
            return false;
        };
        if older.project_ids != project_ids {
            older.project_ids = project_ids;
            older.frontier = Some(older.before.clone());
            older.status = PageStatus::Ready;
            older.page_request = None;
        }
        if older.status == PageStatus::Loading || (older.status == PageStatus::Failed && !retry) {
            return false;
        }
        let Some(before) = &older.frontier else {
            return false;
        };
        let mut input = json!({ "before": before.payload(), "limit": PAGE_SIZE });
        if let Some(project_ids) = &older.project_ids {
            input["projectIds"] = json!(project_ids);
        }
        let id = self.request(METHOD, input);
        if let Some(older) = self.state.older_settled.as_mut() {
            older.status = PageStatus::Loading;
            older.page_request = Some(id);
        }
        self.older_settled_requests.insert(id, Read::Shelf);
        true
    }

    fn can_read_older_settled(&self) -> bool {
        self.state.conn == Conn::Open
            && self.state.shell_ready
            && self.state.supports_older_settled()
    }

    pub fn refresh_older_settled_counts(&mut self) {
        if !self.can_read_older_settled() {
            return;
        }
        let Some(older) = &mut self.state.older_settled else {
            return;
        };
        if older.counts_request.is_some()
            || older.counts_due.is_none_or(|(_, due)| due > Instant::now())
        {
            return;
        }
        older.counts_due = None;
        let input = json!({ "before": older.before.payload(), "limit": 0 });
        let id = self.request(METHOD, input);
        if let Some(older) = self.state.older_settled.as_mut() {
            older.counts_request = Some(id);
        }
        self.older_settled_requests.insert(id, Read::Shelf);
    }
}

impl State {
    pub fn supports_older_settled(&self) -> bool {
        self.config
            .as_ref()
            .is_some_and(|c| c["shellOlderSettled"] == true)
    }

    fn merge_older_settled_rows(&mut self, snapshot: u64, result: &Value) -> bool {
        let (Some(older), Some(sequence), Some(rows)) = (
            &self.older_settled,
            result["snapshotSequence"].as_u64(),
            result["threads"].as_array(),
        ) else {
            return false;
        };
        if older.snapshot != snapshot
            || !older.merge_rows(&mut self.threads, &self.archived, sequence, rows)
        {
            return false;
        }
        self.shell_revision += 1;
        true
    }

    pub(crate) fn older_settled_reply(&mut self, id: u64, reply: Reply) -> bool {
        let Some(older) = &mut self.older_settled else {
            return false;
        };
        if older.page_request == Some(id) {
            older.page_request = None;
            let merged =
                reply.is_ok_and(|page| older.merge_page(&mut self.threads, &self.archived, &page));
            older.status = if merged {
                PageStatus::Ready
            } else {
                PageStatus::Failed
            };
            if merged {
                self.shell_revision += 1;
            }
            return true;
        }
        if older.counts_request == Some(id) {
            older.counts_request = None;
            if let Ok(result) = reply
                && let Some(sequence) = result["snapshotSequence"].as_u64()
                && sequence >= older.counts_sequence
            {
                older.counts_sequence = sequence;
                older.counts = counts(&result);
                older.counts_due.take_if(|(dirty, _)| *dirty <= sequence);
                return true;
            }
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transport::Route;

    const CUT: &str = "2026-09-01T00:00:00.000Z";
    const OLD: &str = "2026-08-01T00:00:00.000Z";

    fn row(id: &str, project: &str) -> Value {
        json!({
            "id":id, "projectId":project, "createdAt":OLD,
            "settledOverride":"settled", "settledAt":OLD
        })
    }

    fn snapshot(state: &mut State, sequence: u64, rows: &[Value]) {
        state.fold(Route::Shell, json!({"kind":"snapshot","snapshot":{
            "snapshotSequence":sequence, "threads":rows, "olderSettled":{
                "before":CUT,"asOfSequence":sequence,"counts":[{"projectId":"p","count":4},{"projectId":"other","count":2}]
            }
        }}));
    }

    fn live(state: &mut State, sequence: u64, thread: Value) {
        state.fold(Route::Shell, json!({"kind":"thread.updated","location":"active","sequence":sequence,"thread":thread}));
    }

    #[test]
    fn pages_dedupe_live_rows_and_do_not_revive_a_newer_removal_or_unsettle() {
        let mut state = State::default();
        snapshot(&mut state, 10, &[row("kept", "p")]);
        let mut active = row("unsettled", "p");
        active["settledOverride"] = json!("active");
        active["settledAt"] = Value::Null;
        live(&mut state, 11, active.clone());
        state.fold(
            Route::Shell,
            json!({"kind":"thread.removed","location":"active","sequence":12,"threadId":"removed"}),
        );

        let mut foreign = row("new", "other");
        foreign[crate::SHELL_ENVIRONMENT_TAG] = json!("away");
        state.threads.push(foreign.clone());
        state.older_settled.as_mut().unwrap().page_request = Some(1);
        assert!(state.older_settled_reply(1, Ok(json!({"snapshotSequence":10,"threads":[
            row("kept","p"), row("unsettled","p"), row("removed","p"), row("new","p"), row("new","p")
        ]}))));
        assert_eq!(
            state.threads,
            vec![row("kept", "p"), active, foreign.clone(), row("new", "p")]
        );
        assert_eq!(
            state
                .older_settled
                .as_ref()
                .unwrap()
                .unloaded_count(Some(&["p".into()]), &state.threads),
            2
        );

        state.fold(
            Route::Shell,
            json!({"kind":"thread.removed","location":"active","sequence":13,"threadId":"new"}),
        );
        assert_eq!(
            state
                .threads
                .iter()
                .filter(|row| row["id"] == "new")
                .collect::<Vec<_>>(),
            vec![&foreign]
        );
    }

    #[test]
    fn snapshot_invalidates_pending_pages_and_count_reads_preserve_the_cut() {
        let mut state = State::default();
        snapshot(&mut state, 10, &[]);
        state.older_settled.as_mut().unwrap().page_request = Some(1);
        snapshot(&mut state, 20, &[]);
        assert!(!state.older_settled_reply(
            1,
            Ok(json!({"snapshotSequence":12,"threads":[row("late","p")]}))
        ));
        assert!(state.threads.is_empty());

        let older = state.older_settled.as_mut().unwrap();
        older.counts_request = Some(2);
        assert!(state.older_settled_reply(
            2,
            Ok(json!({
                "snapshotSequence":23,"counts":[{"projectId":"p","count":1}]
            }))
        ));
        let older = state.older_settled.as_ref().unwrap();
        assert_eq!(older.unloaded_count(Some(&["p".into()]), &state.threads), 1);
        assert_eq!(
            older.unloaded_count(Some(&["other".into()]), &state.threads),
            0
        );
        assert_eq!(older.frontier(None).unwrap().settled_at, CUT);
    }

    #[test]
    fn search_and_direct_thread_reads_fill_trimmed_rows_without_moving_the_shelf_cursor() {
        let mut net = Net::offline();
        snapshot(net.state_mut(), 10, &[]);
        net.state.config = Some(json!({"shellOlderSettled":true}));
        net.state.conn = Conn::Open;
        net.state.shell_ready = true;

        let search = net.request(
            "orchestration.searchThreads",
            json!({"query":"archived work","limit":10}),
        );
        assert!(matches!(
            net.older_settled_requests.get(&search),
            Some(Read::Search { snapshot: 10 })
        ));
        let result = json!({"snapshotSequence":11, "threads":[row("match","p")], "matches":[{"threadId":"match"}]});
        net.put_reply(search, Ok(result.clone()));
        assert!(net.drain());
        assert_eq!(net.take_reply(search), Some(Ok(result)));

        assert!(net.read_older_settled_thread("route"));
        assert!(net.read_older_settled_thread("route"));
        let id = net.older_settled_requests.keys().copied().next().unwrap();
        assert_eq!(net.older_settled_requests.len(), 1);
        net.put_reply(
            id,
            Ok(json!({"snapshotSequence":12, "threads":[row("route","p")]})),
        );
        assert!(net.drain());
        assert!(!net.loading_older_settled_thread("route"));
        assert_eq!(
            net.state.threads,
            vec![row("match", "p"), row("route", "p")]
        );
        assert_eq!(
            net.state
                .older_settled
                .as_ref()
                .unwrap()
                .frontier(None)
                .unwrap()
                .settled_at,
            CUT
        );
    }

    #[test]
    fn a_full_page_advances_by_the_last_wire_row_even_if_a_live_removal_excludes_it() {
        let mut state = State::default();
        snapshot(&mut state, 10, &[]);
        state.fold(
            Route::Shell,
            json!({"kind":"thread.removed","location":"active","sequence":11,"threadId":"24"}),
        );
        let rows: Vec<_> = (0..PAGE_SIZE)
            .map(|i| row(&format!("{i:02}"), "p"))
            .collect();
        state.older_settled.as_mut().unwrap().page_request = Some(1);
        assert!(state.older_settled_reply(1, Ok(json!({"snapshotSequence":10,"threads":rows}))));
        assert_eq!(state.threads.len(), PAGE_SIZE - 1);
        assert_eq!(
            state
                .older_settled
                .as_ref()
                .unwrap()
                .frontier(None)
                .unwrap()
                .thread_id
                .as_deref(),
            Some("24")
        );
    }
}
