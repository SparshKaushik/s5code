//! Typed views of the server's rows (`packages/contracts/src/orchestrationV2.ts`), read once
//! instead of on every frame: the shell's projects and threads ([`Shell`]) and a thread's
//! projection ([`ThreadProjection`]).
//!
//! The `serde_json::Value` rows on [`crate::State`] and [`crate::ThreadView`] stay the source of
//! truth, so code that still reads fields by name keeps working. These types hold the fields hot
//! readers need, parsed leniently as `Thread::from_shell` and the projection fold read them (a
//! missing or mistyped field reads as absent rather than failing the whole row), with ids as
//! [`Id`] so copies share one allocation.
//!
//! [`Derived`] caches a typed value only where every change to its rows is seen: a [`crate::Net`]'s
//! own state, whose folds keep it current and whose [`crate::Net::state_mut`] drops it. Fixture
//! states and clones are edited in place, so theirs is built afresh on each read.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};

use serde_json::Value;

/// An id or short string from the wire, shared rather than copied.
pub type Id = Arc<str>;

fn id(v: &Value) -> Option<Id> {
    v.as_str().map(Id::from)
}

/// A string field, empty when absent or not a string (as `crate::data::s` reads it).
fn text(v: &Value) -> Id {
    Id::from(v.as_str().unwrap_or(""))
}

/// A non-empty string field.
fn filled(v: &Value) -> Option<Id> {
    v.as_str().filter(|s| !s.is_empty()).map(Id::from)
}

fn ts(v: &Value) -> Option<i64> {
    v.as_str().and_then(iso_ms)
}

/// An ISO-8601 UTC timestamp (`2026-11-06T09:47:25.123Z`) as Unix milliseconds.
pub fn iso_ms(iso: &str) -> Option<i64> {
    let b = iso.as_bytes();
    if b.len() < 19 || b[4] != b'-' || b[10] != b'T' {
        return None;
    }
    let n = |r: std::ops::Range<usize>| iso.get(r)?.parse::<i64>().ok();
    let (y, mo, d, h, mi, sec) = (n(0..4)?, n(5..7)?, n(8..10)?, n(11..13)?, n(14..16)?, n(17..19)?);
    let mut ms = 0;
    if b.get(19) == Some(&b'.') {
        let frac: String = iso[20..].chars().take_while(|c| c.is_ascii_digit()).collect();
        ms = format!("{frac:0<3}")[..3].parse().unwrap_or(0);
    }
    // Days from the civil date (Howard Hinnant's algorithm).
    let y2 = if mo <= 2 { y - 1 } else { y };
    let era = y2.div_euclid(400);
    let yoe = y2 - era * 400;
    let doy = (153 * ((mo + 9) % 12) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146097 + doe - 719468;
    Some(((days * 24 + h) * 60 + mi) * 60_000 + sec * 1000 + ms)
}

fn list<'a>(v: &'a Value, key: &str) -> &'a [Value] {
    v[key].as_array().map(Vec::as_slice).unwrap_or(&[])
}

/// A value derived from rows, cached under `K` (a revision) while its owner sees every change.
pub struct Derived<K, T> {
    live: bool,
    cell: Mutex<Option<(K, Arc<T>)>>,
}

impl<K, T> Default for Derived<K, T> {
    fn default() -> Self {
        Self { live: false, cell: Mutex::new(None) }
    }
}

/// A copy can be edited apart from its owner's folds, so it never trusts a cache.
impl<K, T> Clone for Derived<K, T> {
    fn clone(&self) -> Self {
        Self::default()
    }
}

impl<K, T> std::fmt::Debug for Derived<K, T> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Derived").field("live", &self.live).finish_non_exhaustive()
    }
}

impl<K: PartialEq + Clone, T: Clone> Derived<K, T> {
    pub(crate) fn live() -> Self {
        Self { live: true, cell: Mutex::new(None) }
    }

    /// The value at `key`, built from the rows when nothing current is cached.
    pub fn get(&self, key: K, build: impl FnOnce() -> T) -> Arc<T> {
        if !self.live {
            return Arc::new(build());
        }
        let mut cell = self.cell.lock().unwrap_or_else(PoisonError::into_inner);
        match &*cell {
            Some((at, value)) if *at == key => value.clone(),
            _ => {
                let value = Arc::new(build());
                *cell = Some((key, value.clone()));
                value
            }
        }
    }

    /// Whether reads are cached (see the module docs).
    pub fn is_live(&self) -> bool {
        self.live
    }

    pub(crate) fn clear(&mut self) {
        *self.cell.get_mut().unwrap_or_else(PoisonError::into_inner) = None;
    }

    /// The value cached at `from`, moved to `to` for the caller to update in step with its rows;
    /// anything else cached is dropped, to be rebuilt on the next read.
    pub(crate) fn advance(&mut self, from: &K, to: K) -> Option<&mut T> {
        let cell = self.cell.get_mut().unwrap_or_else(PoisonError::into_inner);
        if !matches!(cell, Some((at, _)) if at == from) {
            *cell = None;
            return None;
        }
        let (at, value) = cell.as_mut()?;
        *at = to;
        Some(Arc::make_mut(value))
    }
}

// --- Shell ------------------------------------------------------------------------------------

/// `ProjectShell`, as far as the client reads it per frame.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ProjectShell {
    pub id: Id,
    pub title: Id,
    pub workspace_root: Id,
    pub archived: bool,
    /// The environment key of a row copied from a parked environment (`SHELL_ENVIRONMENT_TAG`).
    pub environment: Option<Id>,
}

impl ProjectShell {
    pub fn from_value(v: &Value) -> ProjectShell {
        ProjectShell {
            id: text(&v["id"]),
            title: text(&v["title"]),
            workspace_root: text(&v["workspaceRoot"]),
            archived: !v["archivedAt"].is_null(),
            environment: id(&v[crate::SHELL_ENVIRONMENT_TAG]),
        }
    }
}

/// `ThreadShell` (`OrchestrationV2ThreadShell`): the summary row the sidebar, palette and chat
/// header read. Optional strings the web treats as unset when empty are `None` when empty.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ThreadShell {
    pub id: Id,
    pub project_id: Id,
    pub title: Id,
    pub environment: Option<Id>,
    /// `status`; the web reads a missing one as "idle".
    pub status: Option<Id>,
    /// `providerInstanceId`, else `modelSelection.instanceId`.
    pub provider: Option<Id>,
    pub branch: Option<Id>,
    pub worktree_path: Option<Id>,
    pub created_at: Option<i64>,
    pub updated_at: Option<i64>,
    pub latest_user_message_at: Option<i64>,
    /// `None` when the field is absent (older servers); `Some(None)` when it is null.
    pub latest_user_authored_message_at: Option<Option<i64>>,
    pub latest_run_id: Option<Id>,
    pub latest_run_requested_at: Option<i64>,
    pub latest_run_started_at: Option<i64>,
    /// `None` when the field is absent; `Some(None)` when it is null.
    pub latest_run_completed_at: Option<Option<i64>>,
    pub active_run_id: Option<Id>,
    /// `activeProviderThreadId` is set.
    pub active_provider_thread: bool,
    pub activity_run_status: Option<Id>,
    /// `None` when the field is absent; `Some(None)` when it is null.
    pub activity_run_started_at: Option<Option<i64>>,
    pub last_error_class: Option<Id>,
    /// Some pending background task is awaited, a subagent, or a background task.
    pub holds_background_work: bool,
    /// `pendingRuntimeRequest.kind`.
    pub pending_request: Option<Id>,
    pub blocked_on_wait: bool,
    pub pending_guest_messages: u32,
    pub interaction_mode: Option<Id>,
    pub has_actionable_proposed_plan: bool,
    pub goal_active: bool,
    /// `archivedAt` or `deletedAt` is set.
    pub archived: bool,
    pub relationship_to_parent: Option<Id>,
    pub side_chat: bool,
    /// `settledOverride`: "settled" or "active".
    pub settled_override: Option<Id>,
    pub settled_at: Option<i64>,
    pub unsettled_at: Option<i64>,
    pub snoozed_until: Option<i64>,
    pub snoozed_at: Option<i64>,
    pub pinned: bool,
    pub pin_order_key: Option<Id>,
    pub active_order_key: Option<Id>,
    /// `Some(i64::MIN)` for an unparseable visit, which reads as "long ago".
    pub last_visited_at: Option<i64>,
    pub title_regenerating: bool,
    /// The row's `pullRequests`, `linkedPullRequest` and `branchPullRequest` as sent, for the
    /// badge rules the client keeps (`resolveThreadPullRequestBadge`); `None` with none set.
    pub pull_request_links: Option<Arc<Value>>,
}

impl ThreadShell {
    pub fn from_value(v: &Value) -> ThreadShell {
        let tasks = list(v, "pendingBackgroundTasks");
        let links: serde_json::Map<String, Value> = ["pullRequests", "linkedPullRequest", "branchPullRequest"]
            .into_iter()
            .filter_map(|key| v.get(key).filter(|link| !link.is_null()).map(|link| (key.to_owned(), link.clone())))
            .collect();
        let lineage = &v["lineage"];
        ThreadShell {
            id: text(&v["id"]),
            project_id: text(&v["projectId"]),
            title: text(&v["title"]),
            environment: id(&v[crate::SHELL_ENVIRONMENT_TAG]),
            status: id(&v["status"]),
            provider: id(&v["providerInstanceId"]).or_else(|| id(&v["modelSelection"]["instanceId"])),
            branch: filled(&v["branch"]),
            worktree_path: filled(&v["worktreePath"]),
            created_at: ts(&v["createdAt"]),
            updated_at: ts(&v["updatedAt"]),
            latest_user_message_at: ts(&v["latestUserMessageAt"]),
            latest_user_authored_message_at: v.get("latestUserAuthoredMessageAt").map(ts),
            latest_run_id: id(&v["latestRunId"]),
            latest_run_requested_at: ts(&v["latestRunRequestedAt"]),
            latest_run_started_at: ts(&v["latestRunStartedAt"]),
            latest_run_completed_at: v.get("latestRunCompletedAt").map(ts),
            active_run_id: filled(&v["activeRunId"]),
            active_provider_thread: !v["activeProviderThreadId"].is_null(),
            activity_run_status: id(&v["activityRunStatus"]),
            activity_run_started_at: v.get("activityRunStartedAt").map(ts),
            last_error_class: filled(&v["lastErrorClass"]),
            holds_background_work: tasks.iter().any(|t| t["awaited"] == true || t["kind"] == "subagent" || t["kind"] == "background_task"),
            pending_request: id(&v["pendingRuntimeRequest"]["kind"]),
            blocked_on_wait: v["blockedOnThreadWait"] == true,
            pending_guest_messages: v["pendingGuestMessageCount"].as_u64().unwrap_or(0) as u32,
            interaction_mode: id(&v["interactionMode"]),
            has_actionable_proposed_plan: v["hasActionableProposedPlan"] == true,
            goal_active: v["goal"]["status"] == "active",
            archived: !v["archivedAt"].is_null() || !v["deletedAt"].is_null(),
            relationship_to_parent: id(&lineage["relationshipToParent"]),
            side_chat: lineage["sideChat"] == true,
            settled_override: id(&v["settledOverride"]),
            settled_at: ts(&v["settledAt"]),
            unsettled_at: ts(&v["unsettledAt"]),
            snoozed_until: ts(&v["snoozedUntil"]),
            snoozed_at: ts(&v["snoozedAt"]),
            pinned: !v["pinnedAt"].is_null(),
            pin_order_key: filled(&v["pinOrderKey"]),
            active_order_key: filled(&v["activeOrderKey"]),
            last_visited_at: v["lastVisitedAt"].as_str().map(|at| iso_ms(at).unwrap_or(i64::MIN)),
            title_regenerating: !v["titleRegeneration"].is_null(),
            pull_request_links: (!links.is_empty()).then(|| Arc::new(Value::Object(links))),
        }
    }
}

/// The shell's lists, typed and indexed by id. Positions match the `Value` lists on
/// [`crate::State`], so a typed lookup leads back to the row.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Shell {
    pub projects: Vec<ProjectShell>,
    pub threads: Vec<ThreadShell>,
    pub archived: Vec<ThreadShell>,
    project_at: HashMap<Id, usize>,
    thread_at: HashMap<Id, usize>,
    archived_at: HashMap<Id, usize>,
}

/// Each id's first position, as `iter().find(|row| row["id"] == id)` picks it.
fn first_positions<'a>(ids: impl Iterator<Item = &'a Id>) -> HashMap<Id, usize> {
    let mut at = HashMap::new();
    for (i, id) in ids.enumerate() {
        at.entry(id.clone()).or_insert(i);
    }
    at
}

impl Shell {
    pub fn new(projects: &[Value], threads: &[Value], archived: &[Value]) -> Shell {
        let projects: Vec<ProjectShell> = projects.iter().map(ProjectShell::from_value).collect();
        let threads: Vec<ThreadShell> = threads.iter().map(ThreadShell::from_value).collect();
        let archived: Vec<ThreadShell> = archived.iter().map(ThreadShell::from_value).collect();
        Shell {
            project_at: first_positions(projects.iter().map(|p| &p.id)),
            thread_at: first_positions(threads.iter().map(|t| &t.id)),
            archived_at: first_positions(archived.iter().map(|t| &t.id)),
            projects,
            threads,
            archived,
        }
    }

    /// The position of the first active thread with this id, in any environment.
    pub fn thread_position(&self, id: &str) -> Option<usize> {
        self.thread_at.get(id).copied()
    }

    pub fn archived_position(&self, id: &str) -> Option<usize> {
        self.archived_at.get(id).copied()
    }

    pub fn project_position(&self, id: &str) -> Option<usize> {
        self.project_at.get(id).copied()
    }

    pub fn thread(&self, id: &str) -> Option<&ThreadShell> {
        self.thread_position(id).map(|i| &self.threads[i])
    }

    pub fn project(&self, id: &str) -> Option<&ProjectShell> {
        self.project_position(id).map(|i| &self.projects[i])
    }
}

// --- Thread projection ------------------------------------------------------------------------

/// `OrchestrationV2RunStatus`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RunStatus {
    Preparing,
    Queued,
    Starting,
    Running,
    Waiting,
    Completed,
    Interrupted,
    Failed,
    Cancelled,
    RolledBack,
    /// A status this client does not know, or none.
    Other(Id),
}

impl RunStatus {
    pub fn parse(v: &Value) -> RunStatus {
        match v.as_str().unwrap_or("") {
            "preparing" => RunStatus::Preparing,
            "queued" => RunStatus::Queued,
            "starting" => RunStatus::Starting,
            "running" => RunStatus::Running,
            "waiting" => RunStatus::Waiting,
            "completed" => RunStatus::Completed,
            "interrupted" => RunStatus::Interrupted,
            "failed" => RunStatus::Failed,
            "cancelled" => RunStatus::Cancelled,
            "rolled_back" => RunStatus::RolledBack,
            other => RunStatus::Other(Id::from(other)),
        }
    }

    pub fn as_str(&self) -> &str {
        match self {
            RunStatus::Preparing => "preparing",
            RunStatus::Queued => "queued",
            RunStatus::Starting => "starting",
            RunStatus::Running => "running",
            RunStatus::Waiting => "waiting",
            RunStatus::Completed => "completed",
            RunStatus::Interrupted => "interrupted",
            RunStatus::Failed => "failed",
            RunStatus::Cancelled => "cancelled",
            RunStatus::RolledBack => "rolled_back",
            RunStatus::Other(status) => &**status,
        }
    }

    /// Preparing through waiting: the run still holds the thread.
    pub fn active(&self) -> bool {
        matches!(self, RunStatus::Preparing | RunStatus::Queued | RunStatus::Starting | RunStatus::Running | RunStatus::Waiting)
    }
}

/// `OrchestrationV2Run`, as far as the fold and per-frame readers need it.
#[derive(Clone, Debug, PartialEq)]
pub struct Run {
    pub id: Id,
    pub status: RunStatus,
    pub ordinal: Option<i64>,
}

impl Run {
    pub fn from_value(v: &Value) -> Run {
        Run { id: text(&v["id"]), status: RunStatus::parse(&v["status"]), ordinal: v["ordinal"].as_i64() }
    }
}

/// `OrchestrationV2RunAttempt`'s identity and status.
#[derive(Clone, Debug, PartialEq)]
pub struct Attempt {
    pub id: Id,
    pub run_id: Option<Id>,
    pub root_node_id: Option<Id>,
    pub status: Id,
}

impl Attempt {
    pub fn from_value(v: &Value) -> Attempt {
        Attempt { id: text(&v["id"]), run_id: id(&v["runId"]), root_node_id: id(&v["rootNodeId"]), status: text(&v["status"]) }
    }

    pub fn superseded(&self) -> bool {
        &*self.status == "superseded"
    }
}

/// A turn item's `type` (`OrchestrationV2TurnItem`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ItemKind {
    UserMessage,
    AssistantMessage,
    Reasoning,
    ProposedPlan,
    TodoList,
    UserInputRequest,
    ApprovalRequest,
    FileChange,
    CommandExecution,
    FileSearch,
    WebSearch,
    DynamicTool,
    Checkpoint,
    Subagent,
    RunInterruptRequest,
    RunInterruptResult,
    SystemNotice,
    Error,
    Compaction,
    Handoff,
    Fork,
    ThreadCreated,
    Notification,
    SecretRequest,
    LinkRequest,
    FeedbackRequest,
    /// Any other `type`, kept as sent.
    Other(Id),
}

impl ItemKind {
    pub fn parse(v: &Value) -> ItemKind {
        match v.as_str().unwrap_or("") {
            "user_message" => ItemKind::UserMessage,
            "assistant_message" => ItemKind::AssistantMessage,
            "reasoning" => ItemKind::Reasoning,
            "proposed_plan" => ItemKind::ProposedPlan,
            "todo_list" => ItemKind::TodoList,
            "user_input_request" => ItemKind::UserInputRequest,
            "approval_request" => ItemKind::ApprovalRequest,
            "file_change" => ItemKind::FileChange,
            "command_execution" => ItemKind::CommandExecution,
            "file_search" => ItemKind::FileSearch,
            "web_search" => ItemKind::WebSearch,
            "dynamic_tool" => ItemKind::DynamicTool,
            "checkpoint" => ItemKind::Checkpoint,
            "subagent" => ItemKind::Subagent,
            "run_interrupt_request" => ItemKind::RunInterruptRequest,
            "run_interrupt_result" => ItemKind::RunInterruptResult,
            "system_notice" => ItemKind::SystemNotice,
            "error" => ItemKind::Error,
            "compaction" => ItemKind::Compaction,
            "handoff" => ItemKind::Handoff,
            "fork" => ItemKind::Fork,
            "thread_created" => ItemKind::ThreadCreated,
            "notification" => ItemKind::Notification,
            "secret_request" => ItemKind::SecretRequest,
            "link_request" => ItemKind::LinkRequest,
            "feedback_request" => ItemKind::FeedbackRequest,
            other => ItemKind::Other(Id::from(other)),
        }
    }
}

/// A turn item's work page placeholder (`deferredWork`).
#[derive(Clone, Debug, PartialEq)]
pub struct DeferredWork {
    pub cursor: Option<Id>,
    pub last_ordinal: Option<i64>,
}

/// One turn item's identity, kind and place. The body stays on the projection's `Value`, at the
/// same position.
#[derive(Clone, Debug, PartialEq)]
pub struct TurnItem {
    pub id: Id,
    pub kind: ItemKind,
    pub thread_id: Option<Id>,
    pub run_id: Option<Id>,
    pub node_id: Option<Id>,
    pub message_id: Option<Id>,
    pub request_id: Option<Id>,
    pub ordinal: i64,
    pub input_intent: Option<Id>,
    pub deferred_work: Option<DeferredWork>,
}

impl TurnItem {
    pub fn from_value(v: &Value) -> TurnItem {
        let work = &v["deferredWork"];
        TurnItem {
            id: text(&v["id"]),
            kind: ItemKind::parse(&v["type"]),
            thread_id: id(&v["threadId"]),
            run_id: id(&v["runId"]),
            node_id: id(&v["nodeId"]),
            message_id: id(&v["messageId"]),
            request_id: id(&v["requestId"]),
            ordinal: v["ordinal"].as_i64().unwrap_or(0),
            input_intent: id(&v["inputIntent"]),
            deferred_work: work.is_object().then(|| DeferredWork { cursor: id(&work["cursor"]), last_ordinal: work["lastOrdinal"].as_i64() }),
        }
    }
}

/// A `visibleTurnItems` row: the item and where it comes from.
#[derive(Clone, Debug, PartialEq)]
pub struct VisibleRow {
    /// `visibility` is "local" (this thread's own item, not inherited or synthetic).
    pub local: bool,
    pub source_thread_id: Option<Id>,
    pub source_item_id: Option<Id>,
    pub item: TurnItem,
}

impl VisibleRow {
    pub fn from_value(v: &Value) -> VisibleRow {
        VisibleRow {
            local: v["visibility"] == "local",
            source_thread_id: id(&v["sourceThreadId"]),
            source_item_id: id(&v["sourceItemId"]),
            item: TurnItem::from_value(&v["item"]),
        }
    }
}

/// `OrchestrationV2Subagent`'s identity and status.
#[derive(Clone, Debug, PartialEq)]
pub struct Subagent {
    pub id: Id,
    pub child_thread_id: Option<Id>,
    pub status: Option<Id>,
}

impl Subagent {
    pub fn from_value(v: &Value) -> Subagent {
        Subagent { id: text(&v["id"]), child_thread_id: id(&v["childThreadId"]), status: id(&v["status"]) }
    }
}

/// `OrchestrationV2RuntimeRequest`'s identity, kind and status.
#[derive(Clone, Debug, PartialEq)]
pub struct RuntimeRequest {
    pub id: Id,
    pub kind: Option<Id>,
    pub status: Option<Id>,
}

impl RuntimeRequest {
    pub fn from_value(v: &Value) -> RuntimeRequest {
        RuntimeRequest { id: text(&v["id"]), kind: id(&v["kind"]), status: id(&v["status"]) }
    }

    pub fn pending(&self) -> bool {
        self.status.as_deref() == Some("pending")
    }
}

/// A thread's projection (`ThreadProjection`), typed: each list has the same length and order as
/// the `Value` list of the same name, so a position found here reads the full row there.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ThreadProjection {
    pub thread_id: Option<Id>,
    pub runs: Vec<Run>,
    pub attempts: Vec<Attempt>,
    pub turn_items: Vec<TurnItem>,
    pub visible: Vec<VisibleRow>,
    pub subagents: Vec<Subagent>,
    pub runtime_requests: Vec<RuntimeRequest>,
    /// Each turn item id's last position, as the fold's upsert finds it.
    item_at: HashMap<Id, usize>,
}

impl ThreadProjection {
    pub fn from_value(p: &Value) -> ThreadProjection {
        let turn_items: Vec<TurnItem> = list(p, "turnItems").iter().map(TurnItem::from_value).collect();
        ThreadProjection {
            thread_id: id(&p["thread"]["id"]),
            runs: list(p, "runs").iter().map(Run::from_value).collect(),
            attempts: list(p, "attempts").iter().map(Attempt::from_value).collect(),
            item_at: turn_items.iter().enumerate().map(|(i, item)| (item.id.clone(), i)).collect(),
            turn_items,
            visible: list(p, "visibleTurnItems").iter().map(VisibleRow::from_value).collect(),
            subagents: list(p, "subagents").iter().map(Subagent::from_value).collect(),
            runtime_requests: list(p, "runtimeRequests").iter().map(RuntimeRequest::from_value).collect(),
        }
    }

    /// The position of the turn item with this id (its last copy).
    pub fn item_position(&self, id: &str) -> Option<usize> {
        self.item_at.get(id).copied()
    }

    pub fn item(&self, id: &str) -> Option<&TurnItem> {
        self.item_position(id).map(|i| &self.turn_items[i])
    }

    pub fn run(&self, id: &str) -> Option<&Run> {
        self.runs.iter().find(|r| &*r.id == id)
    }

    /// Some run still holds the thread.
    pub fn running(&self) -> bool {
        self.runs.iter().any(|r| r.status.active())
    }

    pub fn pending_requests(&self) -> impl Iterator<Item = &RuntimeRequest> {
        self.runtime_requests.iter().filter(|r| r.pending())
    }

    /// Mirrors an upsert the fold made at `at` (`None`: appended) into the turn items.
    pub(crate) fn upsert_item(&mut self, at: Option<usize>, item: TurnItem) {
        let i = mirror(&mut self.turn_items, at, item);
        self.item_at.insert(self.turn_items[i].id.clone(), i);
    }
}

/// Writes `value` where the `Value` fold wrote its row: over position `at`, else at the end.
/// Returns the position written.
pub(crate) fn mirror<T>(rows: &mut Vec<T>, at: Option<usize>, value: T) -> usize {
    match at {
        Some(i) if i < rows.len() => {
            rows[i] = value;
            i
        }
        _ => {
            rows.push(value);
            rows.len() - 1
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn shell_rows_read_leniently_and_index_by_first_id() {
        let shell = Shell::new(
            &[json!({"id": "p", "title": "App", "workspaceRoot": "/w"})],
            &[
                json!({"id": "t", "projectId": "p", "title": 5, "status": "running", "branch": "", "lastVisitedAt": "nope",
                       "latestRunCompletedAt": null, "pendingBackgroundTasks": [{"kind": "subagent"}], "pinnedAt": "2026-01-01T00:00:00Z"}),
                json!({"id": "t", "_environment": "box"}),
            ],
            &[],
        );
        let t = &shell.threads[0];
        assert_eq!((&*t.title, t.status.as_deref(), t.branch.as_deref()), ("", Some("running"), None));
        assert_eq!(t.last_visited_at, Some(i64::MIN));
        assert_eq!(t.latest_run_completed_at, Some(None));
        assert_eq!(t.latest_user_authored_message_at, None);
        assert!(t.holds_background_work && t.pinned && t.pull_request_links.is_none());
        assert_eq!(shell.thread_position("t"), Some(0));
        assert_eq!(shell.threads[1].environment.as_deref(), Some("box"));
        assert_eq!(shell.project("p").map(|p| &*p.title), Some("App"));
        assert!(shell.thread("missing").is_none());
    }

    #[test]
    fn a_live_cache_holds_its_key_and_a_fixture_builds_afresh() {
        let builds = std::cell::Cell::new(0);
        let build = || {
            builds.set(builds.get() + 1);
            7
        };
        let mut live: Derived<u64, i32> = Derived::live();
        assert_eq!(*live.get(1, build), 7);
        assert_eq!(*live.get(1, build), 7);
        assert_eq!(builds.get(), 1);
        *live.advance(&1, 2).expect("cached at 1") += 1;
        assert_eq!(*live.get(2, build), 8);
        assert!(live.advance(&1, 3).is_none(), "a stale key drops the value");
        assert_eq!(*live.get(3, build), 7);
        let fixture: Derived<u64, i32> = Derived::default();
        fixture.get(1, build);
        fixture.get(1, build);
        assert_eq!(builds.get(), 4);
        assert!(live.clone().advance(&3, 4).is_none(), "a copy starts empty");
    }
}
