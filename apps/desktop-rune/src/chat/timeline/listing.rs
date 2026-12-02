//! The transcript as an owned list for `El::virtual_rows`: each row naming its items by their
//! place in the projection, so a row builds from the app state alone and scrolling builds only
//! the rows the list mounts. Everything the old row loop carried from row to row (steer runs,
//! moved replies, revert targets, changed files) is worked out here.
//!
//! A thread's rows are kept in spans: runs of turns cut before a prompt that shares no run with
//! the items above it (`cuts`). Every map the derivation keeps is per turn, run or attempt, so a
//! span derives alone to the rows it shows among all the items (`rows::derive_part`). While an
//! agent runs, only the newest span, from its last such prompt, derives again; a span above it
//! derives again only when an item in it changes (the projection's `edits`) or something it reads
//! beside its items does (`Reads`, `Context::stamp`). A thread opened at its end derives its
//! newest turns first and the rest over the next frames (`poll`), and a page of older history
//! landing above moves the spans down. The rows come out the same as deriving the whole
//! projection at once (the tests check it event by event).

use super::rows::{self, Entry, Row, Visibility};
use crate::App;
use crate::data::s;
use s5_net::{Change, ThreadView};
use serde_json::Value;
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::ops::Range;
use std::rc::Rc;

/// Where a row's item sits: an index into one of the projection's lists, or a sent message the
/// server hasn't echoed yet (`pending::shown`). `Visible` counts from its span's first row.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum Ref {
    Turn(usize),
    Visible(usize),
    Message(usize),
    Request(usize),
    Checkpoint(usize),
    Pending(String),
    Missing,
}

pub(super) static NULL: Value = Value::Null;

impl Ref {
    /// The item, from the projection the listing was derived from (or the sent messages), its
    /// span starting at visible row `base`.
    fn get<'a>(&self, app: &'a App, p: &'a Value, base: usize) -> &'a Value {
        let at = |key: &str, i: usize| rows::array(p, key).get(i);
        let found = match self {
            Ref::Turn(i) => at("turnItems", *i),
            Ref::Visible(i) => at("visibleTurnItems", base + i).map(|v| &v["item"]),
            Ref::Message(i) => at("messages", *i),
            Ref::Request(i) => at("runtimeRequests", *i),
            Ref::Checkpoint(i) => at("checkpoints", *i),
            Ref::Pending(id) => super::pending::sent(app, id),
            Ref::Missing => None,
        };
        found.unwrap_or(&NULL)
    }
}

fn addr(v: &Value) -> usize {
    v as *const Value as usize
}

/// Each list entry's place, by address. Addresses are only keys here: they are looked up for
/// the rows `derive` just returned from the same projection, never dereferenced.
fn places(p: &Value) -> HashMap<usize, Ref> {
    let mut out = HashMap::new();
    let lists: [(&str, fn(usize) -> Ref); 4] =
        [("turnItems", Ref::Turn), ("messages", Ref::Message), ("runtimeRequests", Ref::Request), ("checkpoints", Ref::Checkpoint)];
    for (key, place) in lists {
        for (i, v) in rows::array(p, key).iter().enumerate() {
            out.insert(addr(v), place(i));
        }
    }
    for (i, v) in rows::array(p, "visibleTurnItems").iter().enumerate() {
        out.insert(addr(&v["item"]), Ref::Visible(i));
    }
    out
}

thread_local! {
    /// Items the listings derived rows from, and items they read to place their spans; tests
    /// count them.
    pub(super) static DERIVED: Cell<usize> = const { Cell::new(0) };
    pub(super) static SCANNED: Cell<usize> = const { Cell::new(0) };
    /// The latest listings, by thread: the routed chat's and a side chat's can show at once.
    static SESSIONS: RefCell<Vec<Session>> = const { RefCell::new(Vec::new()) };
}

fn count(n: &'static std::thread::LocalKey<Cell<usize>>, by: usize) {
    n.with(|n| n.set(n.get() + by));
}

const KEPT: usize = 4;
/// The fewest items a span above the newest holds, once there are that many above it.
const SPAN: usize = 1500;
/// How many items a thread opened at its end derives for its first frame, newest first.
const FIRST: usize = 300;

/// What a span reads of its items, beyond its rows: what the spans beside it must not share,
/// what its rows read elsewhere in the projection, and what its revert targets read.
#[derive(Clone, Default)]
struct Reads {
    /// The runs its items belong to ("" for runless ones), in order.
    runs: Vec<String>,
    run_set: HashSet<String>,
    ids: HashSet<String>,
    /// Request ids its items carry, approvals' native items, and unfinished tools' native items.
    requests: Vec<String>,
    approvals: Vec<(String, String)>,
    tools: Vec<String>,
    /// `rows::revert_prompts`.
    target_runs: Vec<String>,
    prompts: Vec<(String, usize)>,
    /// Its positions run in order.
    ordered: bool,
    /// Its first item can open a span (`opens_span`).
    opens: bool,
}

/// A prompt a span can start at: its rows begin with it on a row of its own, so nothing groups
/// or attaches across it.
fn opens_span(item: &Value) -> bool {
    s(item, "type") == "user_message"
        && !s(item, "runId").is_empty()
        && !rows::hidden(item)
        && s(item, "requestId").is_empty()
        && rows::open_tool(item).is_none()
}

fn scan(visible: &[Value]) -> Reads {
    count(&SCANNED, visible.len());
    let mut r = Reads { ordered: true, opens: visible.first().is_some_and(|v| opens_span(&v["item"])), ..Default::default() };
    let mut requests = HashSet::new();
    let mut previous = None;
    for v in visible {
        let item = &v["item"];
        let run = s(item, "runId");
        if !r.run_set.contains(run) {
            r.run_set.insert(run.to_owned());
            r.runs.push(run.to_owned());
        }
        r.ids.insert(s(item, "id").to_owned());
        let request = s(item, "requestId");
        if !request.is_empty() && requests.insert(request) {
            r.requests.push(request.to_owned());
        }
        if s(item, "type") == "approval_request"
            && let Some(native) = rows::native(item)
        {
            r.approvals.push((request.to_owned(), native.to_owned()));
        }
        if let Some(native) = rows::open_tool(item) {
            r.tools.push(native.to_owned());
        }
        let at = position(v);
        r.ordered &= previous.is_none_or(|p| p <= at);
        previous = Some(at);
    }
    let (runs, prompts) = rows::revert_prompts(visible.iter().map(|v| (&v["item"], s(v, "visibility") == "inherited")));
    r.target_runs = runs.into_iter().map(str::to_owned).collect();
    r.prompts = prompts.into_iter().map(|(id, at)| (id.to_owned(), at)).collect();
    r
}

/// Where a visible row sorts (`rows::ordered`).
fn position(row: &Value) -> i64 {
    row["position"].as_i64().unwrap_or(0)
}

/// Where visible rows `range` can split into spans: before each prompt that opens a span and
/// shares no run with the rows above it in the range.
fn cuts(visible: &[Value], range: Range<usize>) -> Vec<usize> {
    count(&SCANNED, range.len());
    let run = |i: usize| s(&visible[i]["item"], "runId");
    let mut last: HashMap<&str, usize> = HashMap::new();
    for i in range.clone() {
        last.insert(run(i), i);
    }
    let mut reach = range.start;
    let mut out = Vec::new();
    for c in range.clone() {
        if c > range.start && reach < c && opens_span(&visible[c]["item"]) {
            out.push(c);
        }
        reach = reach.max(last[run(c)]);
    }
    out
}

/// Rows `range` in spans of at least `SPAN` items, cut where `cuts` allows.
fn split(cuts: &[usize], range: Range<usize>) -> Vec<Range<usize>> {
    let mut out = Vec::new();
    let mut from = range.start;
    while from < range.end {
        let end = cuts.iter().copied().find(|&c| c > from && c < range.end && c - from >= SPAN).unwrap_or(range.end);
        out.push(from..end);
        from = end;
    }
    out
}

/// The span just above row `top`: from the latest cut at least `size` rows up, else the top.
fn above(cuts: &[usize], top: usize, size: usize) -> usize {
    cuts.iter().rev().copied().find(|&c| c + size <= top).unwrap_or(0)
}

/// What spans read of the projection beside their items, read once for all of them.
struct Context<'p> {
    p: &'p Value,
    visibility: Visibility,
    /// Pending requests' places in `runtimeRequests`.
    pending: HashMap<&'p str, usize>,
    runs: HashMap<&'p str, &'p Value>,
    newest: Option<&'p str>,
    attempts: HashMap<&'p str, Vec<&'p Value>>,
    nodes: Cell<Option<u64>>,
    /// Native items pending approvals stand for, among all the spans (`rows::asked`).
    asked: HashSet<String>,
    rewind: rows::Rewind<'p>,
}

impl<'p> Context<'p> {
    fn new<'r>(p: &'p Value, visibility: Visibility, paged: bool, spans: impl Iterator<Item = &'r Reads>) -> Self {
        let pending: HashMap<&str, usize> =
            rows::array(p, "runtimeRequests").iter().enumerate().filter(|(_, r)| s(r, "status") == "pending").map(|(i, r)| (s(r, "id"), i)).collect();
        let mut attempts: HashMap<&str, Vec<&Value>> = HashMap::new();
        for a in rows::array(p, "attempts") {
            attempts.entry(s(a, "runId")).or_default().push(a);
        }
        let mut asked = HashSet::new();
        for reads in spans {
            for (request, native) in &reads.approvals {
                if pending.contains_key(request.as_str()) {
                    asked.insert(native.clone());
                }
            }
        }
        let runs = rows::array(p, "runs");
        Context {
            p,
            visibility,
            pending,
            runs: runs.iter().map(|r| (s(r, "id"), r)).collect(),
            newest: runs.iter().max_by_key(|r| r["ordinal"].as_i64().unwrap_or(0)).map(|r| s(r, "id")),
            attempts,
            nodes: Cell::new(None),
            asked,
            rewind: rows::Rewind::new(p, paged),
        }
    }

    /// The execution tree's shape, which superseded attempts are found through.
    fn nodes(&self) -> u64 {
        if let Some(stamp) = self.nodes.get() {
            return stamp;
        }
        let mut h = std::collections::hash_map::DefaultHasher::new();
        for node in rows::array(self.p, "nodes") {
            (s(node, "id"), s(node, "parentNodeId"), s(node, "rootNodeId")).hash(&mut h);
        }
        let stamp = h.finish();
        self.nodes.set(Some(stamp));
        stamp
    }

    /// What a span's rows read beside its items, hashed: its runs (their state, which is
    /// newest, their attempts and, once one was superseded, the tree that places items in
    /// them), its requests, and the approvals pending for its unfinished tools.
    fn stamp(&self, reads: &Reads) -> u64 {
        let mut h = std::collections::hash_map::DefaultHasher::new();
        for run in &reads.runs {
            let state = self.runs.get(run.as_str()).map(|r| (s(r, "status"), s(r, "startedAt"), s(r, "requestedAt"), s(r, "completedAt")));
            (state, self.newest == Some(run.as_str())).hash(&mut h);
            let attempts = self.attempts.get(run.as_str()).map_or(&[][..], Vec::as_slice);
            for a in attempts {
                (s(a, "id"), s(a, "rootNodeId"), s(a, "status"), s(a, "completedAt")).hash(&mut h);
            }
            if attempts.iter().any(|a| s(a, "status") == "superseded") {
                self.nodes().hash(&mut h);
            }
        }
        for request in &reads.requests {
            self.pending.get(request.as_str()).hash(&mut h);
        }
        for native in &reads.tools {
            self.asked.contains(native).hash(&mut h);
        }
        h.finish()
    }

    /// What a span's revert targets read beside its items, after run `previous`, hashed.
    fn targets_stamp(&self, reads: &Reads, previous: Option<&str>) -> u64 {
        let mut h = std::collections::hash_map::DefaultHasher::new();
        let mut before = previous;
        for run in &reads.target_runs {
            (self.rewind.target(before), self.rewind.active(run)).hash(&mut h);
            before = Some(run);
        }
        h.finish()
    }
}

/// One run of turns' rows (see the module docs), and everything else it works out of them that
/// holds wherever it stands in the list.
struct Span {
    /// Visible rows it covers.
    len: usize,
    rows: Vec<Entry<Ref>>,
    /// Row keys before repeats across the list are numbered (`super::row_keys`), with how many
    /// times each occurs here.
    bases: Vec<String>,
    counts: HashMap<String, usize>,
    meta: Vec<bool>,
    /// Each prompt's steer marker, before a run of steers keeps only its first.
    markers: Vec<Option<&'static str>>,
    users: HashMap<String, usize>,
    apps: Vec<(usize, String)>,
    pages: Vec<(usize, String)>,
    reads: Reads,
    /// `Context::stamp` when it derived.
    context: u64,
    /// What the rows after the last span read (`rows::Part`).
    seen: HashSet<String>,
    working: HashSet<String>,
    compacting: HashSet<String>,
    busy: HashSet<String>,
    /// The whole projection's rows, for one without a visible list in order.
    whole: bool,
    /// Superseded attempts inside finished turns' folds, found once a fold is open.
    nested: RefCell<Option<Rc<HashMap<String, String>>>>,
    /// Each single-item row's content hash, worked out when the row first builds.
    stamps: RefCell<Vec<Option<u64>>>,
}

impl Span {
    fn of(derived: &[Row], meta: &HashSet<&str>, places: &HashMap<usize, Ref>) -> Span {
        let place = |v: &&Value| places.get(&addr(v)).cloned().unwrap_or(Ref::Missing);
        // Replies whose meta row moved below their trailing work.
        let moved: HashSet<&str> = derived.iter().filter_map(|r| if let Row::Meta { item, .. } = r { Some(s(item, "id")) } else { None }).collect();
        let (mut apps, mut pages, mut users) = (Vec::new(), Vec::new(), HashMap::new());
        let mut markers = Vec::with_capacity(derived.len());
        for (index, row) in derived.iter().enumerate() {
            markers.push(if let Row::User(item) = row { super::work::steer(item) } else { None });
            if let Row::User(item) = row {
                for id in [s(item, "messageId"), s(item, "id")].into_iter().filter(|id| !id.is_empty()) {
                    users.entry(id.to_owned()).or_insert(index);
                }
            }
            for item in super::row_items(row) {
                if crate::panel::mcp_app::reference(item).is_some() {
                    apps.push((index, s(item, "id").to_owned()));
                }
                if let Some((id, _)) = crate::chat::details::html_render::reference(item) {
                    pages.push((index, id));
                }
            }
        }
        let bases: Vec<String> = derived.iter().map(super::row_key_base).collect();
        let mut counts: HashMap<String, usize> = HashMap::new();
        for base in &bases {
            *counts.entry(base.clone()).or_default() += 1;
        }
        Span {
            len: 0,
            rows: derived.iter().map(|r| r.map(&place)).collect(),
            meta: derived
                .iter()
                .map(|r| matches!(r, Row::Assistant(item) if meta.contains(s(item, "id")) && !moved.contains(s(item, "id"))))
                .collect(),
            stamps: RefCell::new(vec![None; derived.len()]),
            bases,
            counts,
            markers,
            users,
            apps,
            pages,
            reads: Reads::default(),
            context: 0,
            seen: HashSet::new(),
            working: HashSet::new(),
            compacting: HashSet::new(),
            busy: HashSet::new(),
            whole: false,
            nested: RefCell::new(None),
        }
    }

    /// Whether a sent steer after it continues a run of steers, the row above it being one if
    /// `steer`.
    fn ends_in_steer(&self, steer: bool) -> bool {
        self.markers.last().map_or(steer, Option::is_some)
    }
}

/// Visible rows `base..base + reads`' span's rows.
fn derive_span(cx: &Context, base: usize, len: usize, reads: Reads) -> Span {
    count(&DERIVED, len);
    let visible = &rows::array(cx.p, "visibleTurnItems")[base..base + len];
    let items: Vec<&Value> = visible.iter().map(|v| &v["item"]).collect();
    let part = rows::derive_part(cx.p, items.clone(), cx.visibility, &|native| cx.asked.contains(native));
    let requests = rows::array(cx.p, "runtimeRequests");
    let mut places = HashMap::with_capacity(len + requests.len());
    for (i, r) in requests.iter().enumerate() {
        places.insert(addr(r), Ref::Request(i));
    }
    for (j, item) in items.iter().enumerate() {
        places.insert(addr(item), Ref::Visible(j));
    }
    let owned = |set: HashSet<&str>| -> HashSet<String> { set.into_iter().map(str::to_owned).collect() };
    Span {
        len,
        context: cx.stamp(&reads),
        reads,
        seen: owned(part.seen),
        working: owned(part.working),
        compacting: owned(part.compacting),
        busy: owned(part.busy),
        ..Span::of(&part.rows, &part.meta, &places)
    }
}

/// A span's keys, its repeats numbered after those in the spans above it (`seed`).
struct Keyed {
    keys: Vec<String>,
    seed: Vec<(String, usize)>,
    hash: u64,
}

/// How many times each of `span`'s keys occurs in the spans above it, where it does.
fn seed(counts: &HashMap<String, usize>, above: &[&HashMap<String, usize>]) -> Vec<(String, usize)> {
    let mut out: Vec<(String, usize)> = counts
        .keys()
        .filter_map(|base| {
            let n: usize = above.iter().map(|c| c.get(base).copied().unwrap_or(0)).sum();
            (n > 0).then(|| (base.clone(), n))
        })
        .collect();
    out.sort();
    out
}

fn number(bases: &[String], seed: Vec<(String, usize)>) -> Keyed {
    let mut seen: HashMap<&str, usize> = seed.iter().map(|(base, n)| (base.as_str(), *n)).collect();
    let keys: Vec<String> = bases
        .iter()
        .map(|base| {
            let n = seen.entry(base).or_default();
            *n += 1;
            if *n == 1 { base.clone() } else { format!("{base}-{n}") }
        })
        .collect();
    Keyed { hash: roll(&keys), keys, seed }
}

/// The keys' hash, foldable across spans (`join`): the same keys hash alike however they split.
const ROLL: u64 = 0x0000_0100_0000_01b3;

fn roll(keys: &[String]) -> u64 {
    keys.iter().fold(0, |h, key| {
        let mut k = std::collections::hash_map::DefaultHasher::new();
        key.hash(&mut k);
        h.wrapping_mul(ROLL).wrapping_add(k.finish())
    })
}

fn join(h: u64, part: u64, len: usize) -> u64 {
    h.wrapping_mul(ROLL.wrapping_pow(len as u32)).wrapping_add(part)
}

/// A span's revert targets as it stands: they read the run before it.
struct Targets {
    stamp: u64,
    map: HashMap<String, (String, String)>,
}

/// A span in the list: where its rows and visible rows start, its keys, the steer state above
/// it and its revert targets.
#[derive(Clone)]
struct Placed {
    row: usize,
    base: usize,
    span: Rc<Span>,
    keys: Rc<Keyed>,
    steer: bool,
    targets: Rc<Targets>,
}

/// Each run's last reply in `turnItems` (`changed::by_reply`), kept from the projection's edits.
#[derive(Default)]
struct Replies(HashMap<String, (usize, String)>);

impl Replies {
    fn of(p: &Value) -> Self {
        let mut replies = Replies::default();
        replies.scan(p, 0..usize::MAX);
        replies
    }

    fn scan(&mut self, p: &Value, range: Range<usize>) {
        let items = rows::array(p, "turnItems");
        let range = range.start.min(items.len())..range.end.min(items.len());
        count(&SCANNED, range.len());
        for (at, item) in items[range.clone()].iter().enumerate().map(|(i, item)| (range.start + i, item)) {
            let run = s(item, "runId");
            if s(item, "type") != "assistant_message" || run.is_empty() {
                continue;
            }
            match self.0.get_mut(run) {
                Some(last) if last.0 > at => {}
                Some(last) => *last = (at, s(item, "id").to_owned()),
                None => {
                    self.0.insert(run.to_owned(), (at, s(item, "id").to_owned()));
                }
            }
        }
    }

    /// Items at `dirty` changed. A run whose last reply changed into something else scans afresh.
    fn update(&mut self, p: &Value, dirty: &[Range<usize>]) {
        if dirty.iter().any(|r| r.start == 0) {
            *self = Replies::of(p);
            return;
        }
        let inside = |at: usize| dirty.iter().any(|r| r.contains(&at));
        let lost: Vec<(String, usize)> = self.0.iter().filter(|(_, (at, _))| inside(*at)).map(|(run, (at, _))| (run.clone(), *at)).collect();
        for (run, _) in &lost {
            self.0.remove(run);
        }
        for range in dirty {
            self.scan(p, range.clone());
        }
        if lost.iter().any(|(run, at)| self.0.get(run).is_none_or(|(now, _)| now < at)) {
            *self = Replies::of(p);
        }
    }

    /// The changed-files checkpoint under each run's last reply, by reply id.
    fn changes(&self, p: &Value) -> HashMap<String, usize> {
        let mut out = HashMap::new();
        for (i, c) in rows::array(p, "checkpoints").iter().enumerate() {
            if c["appRunOrdinal"].is_null() || rows::array(c, "files").is_empty() {
                continue;
            }
            if let Some((_, reply)) = self.0.get(s(c, "runId")) {
                out.insert(reply.clone(), i);
            }
        }
        out
    }
}

/// One revision's transcript rows and what each row needs from the rows around it.
pub(super) struct Listing {
    /// The `toolCallVisibility` the rows were derived under (`rows::Visibility::of`).
    pub visibility: Visibility,
    /// The keys' hash: streamed text leaves it, a row coming or going changes it.
    pub keys_stamp: u64,
    /// The last row is a steer, so a sent steer after it continues the run.
    pub ends_in_steer: bool,
    /// Rows holding MCP apps and rendered HTML pages, with their ids.
    pub apps: Vec<(usize, String)>,
    pub pages: Vec<(usize, String)>,
    parts: Vec<Placed>,
    /// The rows after the last span (`rows::tail_rows`), and their keys.
    after: Vec<Entry<Ref>>,
    after_keys: Vec<String>,
    len: usize,
    /// The changed-files checkpoint under each reply that has one, by reply id.
    changes: HashMap<String, usize>,
}

/// A slot in the list being settled: a span kept, one whose items changed in place, one derived
/// above while the list filled, or rows to derive.
enum Slot {
    Kept(Placed),
    Dirty(Placed, Reads),
    Ready(usize, Rc<Span>),
    New(usize, usize, Reads),
}

impl Slot {
    fn reads(&self) -> &Reads {
        match self {
            Slot::Kept(placed) => &placed.span.reads,
            Slot::Dirty(_, reads) | Slot::New(_, _, reads) => reads,
            Slot::Ready(_, span) => &span.reads,
        }
    }

    fn base(&self) -> usize {
        match self {
            Slot::Kept(placed) | Slot::Dirty(placed, _) => placed.base,
            Slot::Ready(base, _) | Slot::New(base, ..) => *base,
        }
    }
}

/// A thread's listing as it stands, and what it was derived from.
struct Session {
    thread: String,
    /// The projection's address and revision, and the setting and paging the rows read.
    addr: usize,
    revision: u64,
    visibility: Visibility,
    paged: bool,
    /// The spans in order, covering visible rows from the first's base; above it they are still
    /// to derive (`climb`).
    parts: Vec<Placed>,
    /// Spans derived above while the list fills, newest first.
    climbed: Vec<(usize, Rc<Span>)>,
    ends_in_steer: bool,
    replies: Replies,
    listing: Rc<Listing>,
}

impl Session {
    /// A projection's listing afresh: in spans, or (`partial`) only the newest of them, about
    /// `FIRST` items, the rest to come (`climb`).
    fn fresh(thread: &str, p: &Value, revision: u64, paged: bool, visibility: Visibility, partial: bool) -> Session {
        let mut session = Session {
            thread: thread.to_owned(),
            addr: addr(p),
            revision,
            visibility,
            paged,
            parts: Vec::new(),
            climbed: Vec::new(),
            ends_in_steer: false,
            replies: Replies::default(),
            listing: Rc::new(Listing::empty(visibility)),
        };
        if let Some(visible) = p["visibleTurnItems"].as_array() {
            let n = visible.len();
            let cuts = cuts(visible, 0..n);
            let newest = cuts.last().copied().unwrap_or(0);
            let mut ranges = if partial { Vec::new() } else { split(&cuts, 0..newest) };
            let mut top = newest;
            while partial && top > 0 && n - top < FIRST {
                let start = above(&cuts, top, FIRST);
                ranges.insert(0, start..top);
                top = start;
            }
            ranges.push(newest..n);
            let slots = ranges.into_iter().filter(|r| !r.is_empty()).map(|r| Slot::New(r.start, r.len(), scan(&visible[r]))).collect();
            session.replies = Replies::of(p);
            if session.settle(p, slots) && (!partial || session.listing.len > 0) {
                return session;
            }
            if partial {
                return Session::fresh(thread, p, revision, paged, visibility, false);
            }
        }
        session.whole(p);
        session
    }

    /// The projection's rows derived at once: it has no visible list, or one out of order.
    fn whole(&mut self, p: &Value) {
        count(&DERIVED, rows::ordered(p).len().max(rows::array(p, "messages").len()));
        let (derived, meta) = rows::derive_with_meta(p, self.visibility);
        let places = places(p);
        let span = Rc::new(Span { whole: true, ..Span::of(&derived, &meta, &places) });
        let keys = Rc::new(number(&span.bases, Vec::new()));
        let targets = Rc::new(Targets { stamp: 0, map: rows::revert_targets(p, self.paged) });
        self.ends_in_steer = span.ends_in_steer(false);
        self.parts = vec![Placed { row: 0, base: 0, span, keys, steer: false, targets }];
        self.climbed.clear();
        let checkpoints = rows::array(p, "checkpoints");
        let at: HashMap<usize, usize> = checkpoints.iter().enumerate().map(|(i, c)| (addr(c), i)).collect();
        let changes = super::changed::by_reply(p).into_iter().filter_map(|(reply, c)| Some((reply.to_owned(), *at.get(&addr(c))?))).collect();
        self.listing = Rc::new(self.assemble(p, Vec::new(), changes));
    }

    fn is_whole(&self) -> bool {
        self.parts.first().is_some_and(|placed| placed.span.whole)
    }

    fn top(&self) -> usize {
        self.parts.first().map_or(0, |placed| placed.base)
    }

    /// The listing at `view`'s revision from this one's, deriving again only the spans whose
    /// items or reads changed. False when it can't follow (a projection replaced or edits
    /// missed): the caller derives afresh.
    fn update(&mut self, view: &ThreadView) -> bool {
        let p = &view.projection;
        let (Some(edits), Some(visible)) = (view.edits_since(self.revision), p["visibleTurnItems"].as_array()) else { return false };
        if self.is_whole() || self.parts.is_empty() {
            return false;
        }
        let n = visible.len();
        // The edits as ranges of today's rows, and how far rows that landed above moved the rest.
        let (mut shift, mut dirty, mut turn_dirty) = (0, Vec::<Range<usize>>::new(), Vec::new());
        for edit in edits {
            match edit.visible {
                Change::None => {}
                Change::At(i) => dirty.push(i..i + 1),
                Change::From(i) => dirty.push(i..usize::MAX),
                Change::Prepend(k) => {
                    shift += k;
                    for r in &mut dirty {
                        *r = r.start + k..r.end.saturating_add(k);
                    }
                }
            }
            match edit.turn_items {
                Change::None => {}
                Change::At(i) => turn_dirty.push(i..i + 1),
                Change::From(i) => turn_dirty.push(i..usize::MAX),
                Change::Prepend(_) => turn_dirty.push(0..usize::MAX),
            }
        }
        if !turn_dirty.is_empty() {
            self.replies.update(p, &turn_dirty);
        }
        for placed in &mut self.parts {
            placed.base += shift;
        }
        for (base, _) in &mut self.climbed {
            *base += shift;
        }
        let top = self.top();
        if shift > 0 || dirty.iter().any(|r| r.start < top) {
            self.climbed.clear();
        }
        if dirty.iter().any(|r| r.start < top && r.end > top) {
            return false;
        }
        let last = self.parts.len() - 1;
        let end = |k: usize| if k == last { usize::MAX } else { self.parts[k].base + self.parts[k].span.len };
        let hit = |k: usize, r: &Range<usize>| r.start < end(k) && r.end > self.parts[k].base;
        let newest = &self.parts[last];
        let grew = newest.base + newest.span.len != n;
        // The spans from the first a row moved in derive again, or the newest if its rows changed.
        let mut from = (0..=last).find(|&k| dirty.iter().any(|r| r.end == usize::MAX && r.start < end(k)));
        if from.is_none() && (grew || dirty.iter().any(|r| hit(last, r))) {
            from = Some(last);
        }
        let mut region = from.map(|k| self.parts[k].base);
        // A turn starting below a short span takes it in, so the spans above stay long.
        if let (Some(k), Some(start)) = (from, region)
            && k > 0
            && start < n
            && !cuts(visible, start..n).is_empty()
            && self.parts[k - 1].span.len < SPAN
            && !dirty.iter().any(|r| hit(k - 1, r))
        {
            from = Some(k - 1);
            region = Some(self.parts[k - 1].base);
        }
        // A page that landed above a list holding its top derives with the old first span, whose
        // first row needn't have opened a turn.
        let mut head = (shift > 0 && self.top() == shift).then(|| end(0));
        if head.is_some() && (from == Some(0) || last == 0) {
            (head, from, region) = (None, Some(0), Some(0));
        }
        let mut slots = Vec::with_capacity(self.parts.len() + 1);
        if let Some(h) = head {
            for r in split(&cuts(visible, 0..h), 0..h) {
                slots.push(Slot::New(r.start, r.len(), scan(&visible[r])));
            }
        }
        for (k, placed) in self.parts.iter().enumerate().take(from.unwrap_or(last + 1)).skip(usize::from(head.is_some())) {
            if dirty.iter().any(|r| hit(k, r)) {
                slots.push(Slot::Dirty(placed.clone(), scan(&visible[placed.base..placed.base + placed.span.len])));
            } else {
                slots.push(Slot::Kept(placed.clone()));
            }
        }
        if let Some(start) = region.filter(|&start| start < n) {
            let cuts = cuts(visible, start..n);
            let newest = cuts.last().copied().unwrap_or(start);
            for r in split(&cuts, start..newest).into_iter().chain([newest..n]) {
                slots.push(Slot::New(r.start, r.len(), scan(&visible[r])));
            }
        }
        self.revision = view.revision;
        self.paged = view.has_more_history;
        self.settle(p, slots)
    }

    /// Derives one more span above a list still filling; with the list's top reached, lands
    /// them all at once, as each landing costs the virtual list a pass over its keys. Returns
    /// whether they landed, or None with nothing to fill.
    fn climb(&mut self, p: &Value) -> Option<bool> {
        let top = self.top();
        if top == 0 || self.is_whole() {
            return None;
        }
        let visible = p["visibleTurnItems"].as_array()?;
        let high = self.climbed.last().map_or(top, |(base, _)| *base);
        if high > 0 {
            let start = above(&cuts(visible, 0..high), high, SPAN);
            let reads = scan(&visible[start..high]);
            let spans = self.parts.iter().map(|placed| &placed.span.reads).chain(self.climbed.iter().map(|(_, span)| &span.reads));
            let cx = Context::new(p, self.visibility, self.paged, spans.chain([&reads]));
            self.climbed.push((start, Rc::new(derive_span(&cx, start, high - start, reads))));
            if start > 0 {
                return Some(false);
            }
        }
        let mut slots: Vec<Slot> = self.climbed.drain(..).rev().map(|(base, span)| Slot::Ready(base, span)).collect();
        slots.extend(self.parts.iter().cloned().map(Slot::Kept));
        if !self.settle(p, slots) {
            *self = Session::fresh(&self.thread, p, self.revision, self.paged, self.visibility, false);
        }
        Some(true)
    }

    /// Places `slots` as the list's spans: checks they still split where they do, derives the
    /// new ones and those whose reads changed, and numbers keys again below the first that
    /// changed. False when the spans no longer split there.
    fn settle(&mut self, p: &Value, slots: Vec<Slot>) -> bool {
        let visible = rows::array(p, "visibleTurnItems");
        let reads: Vec<&Reads> = slots.iter().map(Slot::reads).collect();
        for (k, (slot, r)) in slots.iter().zip(&reads).enumerate() {
            let fresh = !matches!(slot, Slot::Kept(_));
            if fresh && (!r.ordered || (slot.base() > 0 && !r.opens)) {
                return false;
            }
            // Spans meet in position order (inside a kept one, the order holds).
            let base = slot.base();
            if k > 0 && (base == 0 || visible.get(base).zip(visible.get(base - 1)).is_none_or(|(at, before)| position(before) > position(at))) {
                return false;
            }
            if fresh && reads.iter().enumerate().any(|(j, other)| j != k && (!r.run_set.is_disjoint(&other.run_set) || !r.ids.is_disjoint(&other.ids))) {
                return false;
            }
        }
        let cx = Context::new(p, self.visibility, self.paged, reads.into_iter());
        let mut parts: Vec<Placed> = Vec::with_capacity(slots.len());
        let mut olds: Vec<Option<Placed>> = Vec::with_capacity(slots.len());
        let (mut steer, mut run): (bool, Option<String>) = (false, None);
        for slot in slots {
            let (base, span, old) = match slot {
                Slot::Kept(old) if cx.stamp(&old.span.reads) == old.span.context => (old.base, old.span.clone(), Some(old)),
                Slot::Kept(old) => (old.base, Rc::new(derive_span(&cx, old.base, old.span.len, old.span.reads.clone())), Some(old)),
                Slot::Dirty(old, reads) => (old.base, Rc::new(derive_span(&cx, old.base, old.span.len, reads)), Some(old)),
                Slot::Ready(base, span) if cx.stamp(&span.reads) == span.context => (base, span, None),
                Slot::Ready(base, span) => (base, Rc::new(derive_span(&cx, base, span.len, span.reads.clone())), None),
                Slot::New(base, len, reads) => (base, Rc::new(derive_span(&cx, base, len, reads)), None),
            };
            let stamp = cx.targets_stamp(&span.reads, run.as_deref());
            let targets = match old.as_ref().filter(|old| Rc::ptr_eq(&old.span, &span) && old.targets.stamp == stamp) {
                Some(old) => old.targets.clone(),
                None => Rc::new(Targets { stamp, map: cx.rewind.targets(&span.reads.target_runs, &span.reads.prompts, run.as_deref()) }),
            };
            let next = span.ends_in_steer(steer);
            run = span.reads.target_runs.last().cloned().or(run);
            parts.push(Placed { row: 0, base, keys: Rc::new(Keyed { keys: Vec::new(), seed: Vec::new(), hash: 0 }), span, steer, targets });
            olds.push(old);
            steer = next;
        }
        // Keys number repeats from the top: a span keeps its keys while the spans above it hold
        // the same keys.
        let mut moved = false;
        for k in 0..parts.len() {
            let same = olds[k].as_ref().filter(|old| Rc::ptr_eq(&old.span, &parts[k].span));
            parts[k].keys = match same {
                Some(old) if !moved => old.keys.clone(),
                _ => {
                    let above: Vec<&HashMap<String, usize>> = parts[..k].iter().map(|placed| &placed.span.counts).collect();
                    let seed = seed(&parts[k].span.counts, &above);
                    match same {
                        Some(old) if old.keys.seed == seed => old.keys.clone(),
                        _ => Rc::new(number(&parts[k].span.bases, seed)),
                    }
                }
            };
            moved |= same.is_none();
        }
        self.parts = parts;
        self.ends_in_steer = steer;
        let spans = &self.parts;
        let tail = rows::tail_rows(p, self.visibility, &rows::Tail {
            seen: &|id| spans.iter().any(|placed| placed.span.seen.contains(id)),
            working: &|run| spans.iter().any(|placed| placed.span.working.contains(run)),
            compacting: &|run| spans.iter().any(|placed| placed.span.compacting.contains(run)),
            busy: &|run| spans.iter().any(|placed| placed.span.busy.contains(run)),
        });
        let changes = self.replies.changes(p);
        self.listing = Rc::new(self.assemble(p, tail, changes));
        true
    }

    fn assemble(&self, p: &Value, tail: Vec<Row>, changes: HashMap<String, usize>) -> Listing {
        let requests: HashMap<usize, usize> = rows::array(p, "runtimeRequests").iter().enumerate().map(|(i, r)| (addr(r), i)).collect();
        let after: Vec<Entry<Ref>> = tail.iter().map(|r| r.map(&|v: &&Value| requests.get(&addr(v)).map_or(Ref::Missing, |i| Ref::Request(*i)))).collect();
        let bases: Vec<String> = tail.iter().map(super::row_key_base).collect();
        let mut counts: HashMap<String, usize> = HashMap::new();
        for base in &bases {
            counts.insert(base.clone(), 1);
        }
        let above: Vec<&HashMap<String, usize>> = self.parts.iter().map(|placed| &placed.span.counts).collect();
        let after_keys = number(&bases, seed(&counts, &above));
        let mut parts = self.parts.clone();
        let (mut row, mut stamp, mut apps, mut pages) = (0, 0, Vec::new(), Vec::new());
        for placed in &mut parts {
            placed.row = row;
            apps.extend(placed.span.apps.iter().map(|(at, id)| (row + at, id.clone())));
            pages.extend(placed.span.pages.iter().map(|(at, id)| (row + at, id.clone())));
            stamp = join(stamp, placed.keys.hash, placed.keys.keys.len());
            row += placed.span.rows.len();
        }
        Listing {
            visibility: self.visibility,
            keys_stamp: join(stamp, after_keys.hash, after_keys.keys.len()),
            ends_in_steer: self.ends_in_steer && after.is_empty(),
            apps,
            pages,
            len: row + after.len(),
            parts,
            after,
            after_keys: after_keys.keys,
            changes,
        }
    }
}

/// `thread`'s listing at its current revision. Fixtures change projections in place without a
/// revision, so theirs is derived afresh on every call.
pub(super) fn get(app: &App, thread: &str) -> Option<Rc<Listing>> {
    let view = app.state().thread_views.get(thread)?;
    let visibility = Visibility::of(app);
    let p = &view.projection;
    if !matches!(app.src, crate::data::Source::Live(_)) {
        return Some(Session::fresh(thread, p, view.revision, view.has_more_history, visibility, false).listing);
    }
    let kept = SESSIONS.with_borrow_mut(|sessions| sessions.iter().position(|k| k.thread == thread).map(|at| sessions.remove(at)));
    let same = |k: &Session| k.addr == addr(p) && k.visibility == visibility;
    let session = match kept {
        Some(k) if same(&k) && k.revision == view.revision && k.paged == view.has_more_history => k,
        Some(mut k) if same(&k) => {
            if k.update(view) {
                k
            } else {
                Session::fresh(thread, p, view.revision, view.has_more_history, visibility, false)
            }
        }
        // A thread shown for the first time, its reader at its end, starts with its newest rows.
        kept => Session::fresh(thread, p, view.revision, view.has_more_history, visibility, kept.is_none() && !super::pending::resumes_mid_scroll(app, thread)),
    };
    let listing = session.listing.clone();
    SESSIONS.with_borrow_mut(|sessions| {
        sessions.insert(0, session);
        sessions.truncate(KEPT);
    });
    Some(listing)
}

/// Fills the listings still missing their older rows, a span a frame; true when one landed, so
/// the timeline shows it.
pub(super) fn poll(app: &App, tx: &mut rune::Tx) -> bool {
    SESSIONS.with_borrow_mut(|sessions| {
        let mut landed = false;
        for session in sessions.iter_mut() {
            let Some(view) = app.state().thread_views.get(&session.thread) else { continue };
            // A projection that changed since updates in its next view first.
            if session.addr != addr(&view.projection) || session.revision != view.revision {
                continue;
            }
            match session.climb(&view.projection) {
                Some(true) => landed = true,
                Some(false) => tx.wake_after(std::time::Duration::ZERO),
                None => {}
            }
        }
        landed
    })
}

impl Listing {
    fn empty(visibility: Visibility) -> Listing {
        Listing {
            visibility,
            keys_stamp: 0,
            ends_in_steer: false,
            apps: Vec::new(),
            pages: Vec::new(),
            parts: Vec::new(),
            after: Vec::new(),
            after_keys: Vec::new(),
            len: 0,
            changes: HashMap::new(),
        }
    }

    /// A projection's listing, derived afresh.
    #[cfg(test)]
    pub fn new(p: &Value, paged: bool, visibility: Visibility) -> Listing {
        let session = Session::fresh("", p, 0, paged, visibility, false);
        Rc::try_unwrap(session.listing).unwrap_or_else(|_| unreachable!("the session holds the only listing"))
    }

    pub fn len(&self) -> usize {
        self.len
    }

    /// Row `c`'s span and its place in it; None past the spans.
    fn locate(&self, c: usize) -> Option<(&Placed, usize)> {
        let k = self.parts.partition_point(|placed| placed.row <= c).checked_sub(1)?;
        let placed = &self.parts[k];
        (c - placed.row < placed.span.rows.len()).then_some((placed, c - placed.row))
    }

    fn spans_len(&self) -> usize {
        self.len - self.after.len()
    }

    pub fn key(&self, c: usize) -> &str {
        match self.locate(c) {
            Some((placed, i)) => &placed.keys.keys[i],
            None => self.after_keys.get(c.wrapping_sub(self.spans_len())).map_or("", String::as_str),
        }
    }

    /// Row `c` over its items.
    pub fn row<'a>(&self, app: &'a App, p: &'a Value, c: usize) -> Row<'a> {
        match self.locate(c) {
            Some((placed, i)) => placed.span.rows[i].map(&|r: &Ref| r.get(app, p, placed.base)),
            None => self.after.get(c.wrapping_sub(self.spans_len())).map_or(Row::Thinking { id: String::new() }, |r| r.map(&|r: &Ref| r.get(app, p, 0))),
        }
    }

    /// Every row over its items, in order.
    pub fn rows<'a>(&'a self, app: &'a App, p: &'a Value) -> impl Iterator<Item = Row<'a>> + 'a {
        (0..self.len).map(move |c| self.row(app, p, c))
    }

    /// The steer marker a prompt shows: the first of a run of steers (continuesSteer).
    pub fn steer(&self, c: usize) -> Option<&'static str> {
        let (placed, i) = self.locate(c)?;
        let above = if i == 0 { placed.steer } else { placed.span.markers[i - 1].is_some() };
        placed.span.markers[i].filter(|_| !above)
    }

    /// A reply that shows its meta under it, rather than below its trailing work.
    pub fn meta(&self, c: usize) -> bool {
        self.locate(c).is_some_and(|(placed, i)| placed.span.meta[i])
    }

    /// The changed-files checkpoint under row `c`, a reply that has one.
    pub fn change<'a>(&self, app: &'a App, p: &'a Value, c: usize) -> Option<&'a Value> {
        let Row::Assistant(item) = self.row(app, p, c) else { return None };
        rows::array(p, "checkpoints").get(*self.changes.get(s(item, "id"))?)
    }

    /// Where "Edit from here" rewinds a prompt to (`rows::revert_targets`).
    pub fn target(&self, id: &str) -> Option<&(String, String)> {
        self.parts.iter().rev().find_map(|placed| placed.targets.map.get(id))
    }

    /// The row a prompt sits in, by its message id or item id.
    pub fn user_row(&self, id: &str) -> Option<usize> {
        self.parts.iter().find_map(|placed| placed.span.users.get(id).map(|at| placed.row + at))
    }

    /// `rows::fold_attempts` for row `c`'s span, worked out once.
    pub fn nested(&self, p: &Value, c: usize) -> Rc<HashMap<String, String>> {
        let Some((placed, _)) = self.locate(c) else { return Rc::default() };
        let span = &placed.span;
        span.nested
            .borrow_mut()
            .get_or_insert_with(|| {
                Rc::new(if span.whole {
                    rows::fold_attempts(p, self.visibility)
                } else {
                    let visible = rows::array(p, "visibleTurnItems");
                    let items = visible.get(placed.base..placed.base + span.len).unwrap_or_default().iter().map(|v| &v["item"]).collect();
                    rows::fold_attempts_in(p, items, self.visibility)
                })
            })
            .clone()
    }

    /// Row `c`'s single item's content hash, once while its span stands.
    pub fn stamp(&self, c: usize, item: &Value) -> u64 {
        let Some((placed, i)) = self.locate(c) else { return value_stamp(item) };
        let mut stamps = placed.span.stamps.borrow_mut();
        match stamps.get(i).copied().flatten() {
            Some(stamp) => stamp,
            None => {
                let stamp = value_stamp(item);
                if let Some(slot) = stamps.get_mut(i) {
                    *slot = Some(stamp);
                }
                stamp
            }
        }
    }
}

/// A JSON value's content hash.
pub(super) fn value_stamp(v: &Value) -> u64 {
    fn feed(v: &Value, h: &mut impl Hasher) {
        match v {
            Value::Null => 0u8.hash(h),
            Value::Bool(b) => (1u8, b).hash(h),
            Value::Number(n) => (2u8, n.as_i64(), n.as_u64(), n.as_f64().map(f64::to_bits)).hash(h),
            Value::String(text) => (3u8, text).hash(h),
            Value::Array(items) => {
                (4u8, items.len()).hash(h);
                for item in items {
                    feed(item, h);
                }
            }
            Value::Object(map) => {
                (5u8, map.len()).hash(h);
                for (key, value) in map {
                    key.hash(h);
                    feed(value, h);
                }
            }
        }
    }
    let mut h = std::collections::hash_map::DefaultHasher::new();
    feed(v, &mut h);
    h.finish()
}

/// A set of strings' hash, whatever order it iterates in.
pub(super) fn set_stamp(set: &HashSet<String>) -> u64 {
    let one = |k: &String| {
        let mut h = std::collections::hash_map::DefaultHasher::new();
        k.hash(&mut h);
        h.finish()
    };
    set.iter().map(one).fold(set.len() as u64, |acc, x| acc ^ x.rotate_left(1).wrapping_add(x))
}

/// Feeds `Debug` output into a hasher without building the string.
pub(super) struct HashWrite<'h, H: Hasher>(pub &'h mut H);

impl<H: Hasher> std::fmt::Write for HashWrite<'_, H> {
    fn write_str(&mut self, text: &str) -> std::fmt::Result {
        self.0.write(text.as_bytes());
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn rows_resolve_to_the_items_they_were_derived_from() {
        let p = json!({
            "runs": [{"id": "r", "status": "completed", "startedAt": "1970-01-01T00:00:00Z", "completedAt": "1970-01-01T00:00:09Z"}],
            "visibleTurnItems": [
                {"position": 0, "item": {"id": "u", "type": "user_message", "runId": "r", "messageId": "m-u", "ordinal": 1}},
                {"position": 1, "item": {"id": "t", "type": "command_execution", "runId": "r", "ordinal": 2}},
                {"position": 2, "item": {"id": "a", "type": "assistant_message", "runId": "r", "ordinal": 3}}],
            "checkpoints": [{"id": "c", "runId": "r", "appRunOrdinal": 1, "files": [{"path": "x"}]}],
            "turnItems": [{"id": "a", "type": "assistant_message", "runId": "r", "ordinal": 3}],
        });
        let app = crate::App::new();
        let listing = Listing::new(&p, false, Visibility::ShowAll);
        let derived = rows::derive(&p, Visibility::ShowAll);
        assert_eq!(listing.rows(&app, &p).collect::<Vec<_>>(), derived, "each row names the same items, by place");
        assert_eq!((0..listing.len()).map(|c| listing.key(c)).collect::<Vec<_>>(), super::super::row_keys(&derived));
        assert_eq!(listing.user_row("m-u"), Some(0));
        assert_eq!(listing.user_row("u"), Some(0));
        let reply = derived.iter().position(|r| matches!(r, Row::Assistant(_))).expect("the reply row");
        assert!(listing.meta(reply), "a settled reply shows its meta");
        assert_eq!(listing.change(&app, &p, reply).map(|c| s(c, "id")), Some("c"));
    }

    #[test]
    fn a_run_of_steers_marks_its_first_prompt_only() {
        let p = json!({"messages": [], "turnItems": [
            {"id": "u", "type": "user_message", "ordinal": 1},
            {"id": "s1", "type": "user_message", "inputIntent": "steer", "ordinal": 2},
            {"id": "s2", "type": "user_message", "inputIntent": "steer", "ordinal": 3}]});
        let listing = Listing::new(&p, false, Visibility::ShowAll);
        assert_eq!((0..3).map(|c| listing.steer(c).is_some()).collect::<Vec<_>>(), [false, true, false]);
        assert!(listing.ends_in_steer);
    }

    #[test]
    fn stamps_follow_content_and_sets_hash_alike_in_any_order() {
        assert_eq!(value_stamp(&json!({"a": 1, "b": "x"})), value_stamp(&json!({"a": 1, "b": "x"})));
        assert_ne!(value_stamp(&json!({"text": "hi"})), value_stamp(&json!({"text": "hi!"})));
        let a: HashSet<String> = ["x", "y", "z"].map(String::from).into();
        let mut b = HashSet::new();
        for k in ["z", "x", "y"] {
            b.insert(k.to_owned());
        }
        assert_eq!(set_stamp(&a), set_stamp(&b));
        b.remove("y");
        assert_ne!(set_stamp(&a), set_stamp(&b));
    }

    const AT: &str = "2026-01-01T00:00:00Z";
    const LATER: &str = "2026-01-01T00:05:00Z";

    /// Turn `i`'s items: its prompt, `work` tool calls and a reply. Turn 1 was steered: its
    /// first attempt was superseded, its first call ran there.
    fn turn(i: usize, work: usize) -> Vec<Value> {
        let run = format!("r{i}");
        let mut out = vec![json!({"id": format!("u{i}"), "type": "user_message", "runId": run, "messageId": format!("m{i}"), "inputIntent": "turn_start", "text": format!("Question {i}"), "status": "completed", "createdAt": AT})];
        for k in 0..work {
            let node = if i == 1 && k == 0 { "n1a" } else { "" };
            out.push(json!({"id": format!("w{i}-{k}"), "type": "command_execution", "runId": run, "nodeId": node, "status": "completed", "input": format!("ls {k}"), "startedAt": AT, "completedAt": AT}));
            if i == 1 && k == 0 {
                out.push(json!({"id": "s1", "type": "user_message", "runId": run, "inputIntent": "steer", "text": "Steer", "status": "completed", "createdAt": AT}));
            }
        }
        out.push(json!({"id": format!("a{i}"), "type": "assistant_message", "runId": run, "messageId": format!("ma{i}"), "text": format!("Answer {i}"), "status": "completed", "completedAt": AT}));
        out
    }

    fn run(i: usize, status: &str) -> Value {
        json!({"id": format!("r{i}"), "status": status, "ordinal": i + 1, "activeAttemptId": format!("att{i}"), "startedAt": AT, "completedAt": AT})
    }

    fn checkpoint(i: usize) -> Value {
        json!({"id": format!("c{i}"), "runId": format!("r{i}"), "status": "ready", "scopeId": "s", "appRunOrdinal": i + 1, "ordinalWithinScope": i + 1, "files": [{"path": format!("f{i}")}]})
    }

    fn row(item: &Value, at: usize) -> Value {
        json!({"position": at, "visibility": "local", "sourceThreadId": "t", "sourceItemId": item["id"], "item": item})
    }

    /// A thread of turns `from..to`, each with `work` tool calls, every third with a checkpoint.
    fn thread(from: usize, to: usize, work: usize) -> Value {
        let mut items: Vec<Value> = (from..to).flat_map(|i| turn(i, work)).collect();
        for (k, item) in items.iter_mut().enumerate() {
            item["threadId"] = json!("t");
            item["ordinal"] = json!(from * 1000 + k + 1);
        }
        let mut checkpoints = vec![json!({"id": "c-start", "status": "ready", "scopeId": "s", "ordinalWithinScope": 0, "appRunOrdinal": null})];
        checkpoints.extend((from..to).filter(|i| i % 3 == 0).map(checkpoint));
        let mut attempts: Vec<Value> = (from..to).map(|i| json!({"id": format!("att{i}"), "runId": format!("r{i}"), "rootNodeId": format!("n{i}"), "status": "completed"})).collect();
        if (from..to).contains(&1) {
            attempts.push(json!({"id": "att1a", "runId": "r1", "rootNodeId": "n1a", "status": "superseded", "completedAt": LATER}));
        }
        json!({
            "thread": {"id": "t", "activeProviderThreadId": "pt", "modelSelection": {"instanceId": "pi"}},
            "providerThreads": [{"id": "pt", "providerSessionId": "ps", "providerInstanceId": "pi"}],
            "providerTurns": (from..to).map(|i| json!({"id": format!("pturn{i}"), "runAttemptId": format!("att{i}"), "providerThreadId": "pt", "ordinal": i})).collect::<Vec<_>>(),
            "runs": (from..to).map(|i| run(i, "completed")).collect::<Vec<_>>(),
            "attempts": attempts,
            "nodes": [],
            "checkpoints": checkpoints,
            "runtimeRequests": [],
            "visibleTurnItems": items.iter().enumerate().map(|(at, item)| row(item, at)).collect::<Vec<_>>(),
            "turnItems": items,
        })
    }

    fn event(view: &mut ThreadView, kind: &str, payload: Value) {
        view.apply(&json!({"threadId": "t", "type": kind, "payload": payload, "occurredAt": LATER}));
    }

    fn item(id: &str, kind: &str, run: &str, ordinal: usize, extra: Value) -> Value {
        let mut item = json!({"id": id, "threadId": "t", "type": kind, "runId": run, "ordinal": ordinal, "status": "completed", "createdAt": LATER});
        for (k, v) in extra.as_object().into_iter().flatten() {
            item[k] = v.clone();
        }
        item
    }

    /// Everything a listing gives its rows, to compare with a fresh derive.
    #[derive(Debug, PartialEq)]
    struct Shown<'a> {
        rows: Vec<Row<'a>>,
        keys: Vec<String>,
        keys_stamp: u64,
        steer: Vec<Option<&'static str>>,
        meta: Vec<bool>,
        changes: Vec<Option<&'a Value>>,
        targets: Vec<Option<(String, String)>>,
        users: Vec<Option<usize>>,
        nested: Vec<Vec<(String, String)>>,
        stamps: Vec<Option<u64>>,
        apps: Vec<(usize, String)>,
        pages: Vec<(usize, String)>,
        ends_in_steer: bool,
    }

    fn prompt_ids<'a>(row: &Row<'a>) -> Vec<&'a str> {
        match row {
            Row::User(item) => [s(item, "messageId"), s(item, "id")].into_iter().filter(|id| !id.is_empty()).collect(),
            _ => Vec::new(),
        }
    }

    fn single<'a>(row: &Row<'a>) -> Option<&'a Value> {
        match row {
            Row::User(item) | Row::Assistant(item) | Row::Meta { item, .. } => Some(*item),
            _ => None,
        }
    }

    fn folded(row: &Row, attempts: &HashMap<String, String>) -> Vec<(String, String)> {
        let Row::Work { items, .. } = row else { return Vec::new() };
        let mut out: Vec<(String, String)> = items.iter().filter_map(|i| attempts.get(s(i, "id")).map(|a| (s(i, "id").to_owned(), a.clone()))).collect();
        out.sort();
        out
    }

    fn shown<'a>(app: &'a App, listing: &'a Listing, p: &'a Value) -> Shown<'a> {
        let rows: Vec<Row> = listing.rows(app, p).collect();
        let n = listing.len();
        Shown {
            keys: (0..n).map(|c| listing.key(c).to_owned()).collect(),
            keys_stamp: listing.keys_stamp,
            steer: (0..n).map(|c| listing.steer(c)).collect(),
            meta: (0..n).map(|c| listing.meta(c)).collect(),
            changes: (0..n).map(|c| listing.change(app, p, c)).collect(),
            targets: rows.iter().map(|r| if let Row::User(item) = r { listing.target(s(item, "id")).cloned() } else { None }).collect(),
            users: rows.iter().flat_map(prompt_ids).map(|id| listing.user_row(id)).collect(),
            nested: rows.iter().enumerate().map(|(c, r)| folded(r, &listing.nested(p, c))).collect(),
            stamps: rows.iter().enumerate().map(|(c, r)| single(r).map(|item| listing.stamp(c, item))).collect(),
            apps: listing.apps.clone(),
            pages: listing.pages.clone(),
            ends_in_steer: listing.ends_in_steer,
            rows,
        }
    }

    /// The listing as deriving the whole projection at once gives it.
    fn whole<'a>(p: &'a Value, paged: bool, visibility: Visibility) -> Shown<'a> {
        let (rows, meta) = rows::derive_with_meta(p, visibility);
        let keys = super::super::row_keys(&rows);
        let moved: HashSet<&str> = rows.iter().filter_map(|r| if let Row::Meta { item, .. } = r { Some(s(item, "id")) } else { None }).collect();
        let by_reply = super::super::changed::by_reply(p);
        let targets = rows::revert_targets(p, paged);
        let attempts = rows::fold_attempts(p, visibility);
        let mut users: HashMap<&str, usize> = HashMap::new();
        let (mut steer, mut previous, mut apps, mut pages) = (Vec::new(), false, Vec::new(), Vec::new());
        for (index, row) in rows.iter().enumerate() {
            let marker = if let Row::User(item) = row { super::super::work::steer(item) } else { None };
            steer.push(marker.filter(|_| !previous));
            previous = marker.is_some();
            for id in prompt_ids(row) {
                users.entry(id).or_insert(index);
            }
            for item in super::super::row_items(row) {
                if crate::panel::mcp_app::reference(item).is_some() {
                    apps.push((index, s(item, "id").to_owned()));
                }
                if let Some((id, _)) = crate::chat::details::html_render::reference(item) {
                    pages.push((index, id));
                }
            }
        }
        Shown {
            keys_stamp: roll(&keys),
            keys,
            steer,
            meta: rows.iter().map(|r| matches!(r, Row::Assistant(item) if meta.contains(s(item, "id")) && !moved.contains(s(item, "id")))).collect(),
            changes: rows.iter().map(|r| if let Row::Assistant(item) = r { by_reply.get(s(item, "id")).copied() } else { None }).collect(),
            targets: rows.iter().map(|r| if let Row::User(item) = r { targets.get(s(item, "id")).cloned() } else { None }).collect(),
            users: rows.iter().flat_map(prompt_ids).map(|id| users.get(id).copied()).collect(),
            nested: rows.iter().map(|r| folded(r, &attempts)).collect(),
            stamps: rows.iter().map(|r| single(r).map(value_stamp)).collect(),
            apps,
            pages,
            ends_in_steer: previous,
            rows,
        }
    }

    fn follows(app: &App, session: &mut Session, view: &ThreadView, step: &str) {
        assert!(session.update(view), "FAILED: {step}: the listing follows the edit without deriving afresh");
        let p = &view.projection;
        let (got, want) = (shown(app, &session.listing, p), whole(p, view.has_more_history, session.visibility));
        assert_eq!(got, want, "FAILED: {step}: the incremental listing is the whole projection's");
    }

    /// Over a stream of edits, the listing kept in spans and derived again only where they
    /// changed comes out as deriving the whole projection afresh after each.
    #[test]
    fn an_incremental_listing_matches_a_fresh_derive_after_every_edit() {
        let app = crate::App::new();
        for visibility in [Visibility::ShowAll, Visibility::Zen] {
            let mut view = ThreadView { projection: thread(1, 70, 25), has_more_history: true, history_cursor: Some("older".into()), ..Default::default() };
            let p = &view.projection;
            let mut session = Session::fresh("t", p, view.revision, true, visibility, false);
            assert!(session.parts.len() >= 2, "a long thread derives in spans ({})", session.parts.len());
            assert_eq!(shown(&app, &session.listing, p), whole(p, true, visibility), "FAILED: the first listing is the whole projection's");

            // A new turn starts, and its reply streams in.
            event(&mut view, "run.created", json!({"id": "r70", "status": "running", "ordinal": 71, "activeAttemptId": "att70", "startedAt": LATER}));
            event(&mut view, "turn-item.updated", item("u70", "user_message", "r70", 90_001, json!({"inputIntent": "turn_start", "text": "Next", "messageId": "m70"})));
            follows(&app, &mut session, &view, "a prompt appended");
            event(&mut view, "turn-item.updated", item("w70-0", "command_execution", "r70", 90_002, json!({"status": "running", "input": "make"})));
            follows(&app, &mut session, &view, "a tool call appended");
            event(&mut view, "turn-item.updated", item("w70-0", "command_execution", "r70", 90_002, json!({"input": "make", "completedAt": LATER})));
            event(&mut view, "turn-item.updated", item("a70", "assistant_message", "r70", 90_003, json!({"text": "Hel", "streaming": true, "status": "running"})));
            follows(&app, &mut session, &view, "a reply started");
            let keys = session.listing.keys_stamp;
            event(&mut view, "turn-item.updated", item("a70", "assistant_message", "r70", 90_003, json!({"text": "Hello there", "streaming": true, "status": "running"})));
            follows(&app, &mut session, &view, "a reply streamed");
            assert_eq!(session.listing.keys_stamp, keys, "FAILED: streamed text keeps the keys' version");

            // A steer joins the running turn; an approval waits on its tool, then is answered.
            event(&mut view, "turn-item.updated", item("s70", "user_message", "r70", 90_004, json!({"inputIntent": "steer", "text": "Also"})));
            follows(&app, &mut session, &view, "a steer");
            event(&mut view, "runtime-request.updated", json!({"id": "q70", "status": "pending", "runId": "r70"}));
            event(&mut view, "turn-item.updated", item("w70-1", "command_execution", "r70", 90_005, json!({"status": "running", "nativeItemRef": {"nativeId": "nat"}})));
            event(&mut view, "turn-item.updated", item("p70", "approval_request", "r70", 90_006, json!({"status": "pending", "requestId": "q70", "nativeItemRef": {"nativeId": "nat"}})));
            follows(&app, &mut session, &view, "an approval waits");
            event(&mut view, "runtime-request.updated", json!({"id": "q70", "status": "resolved", "runId": "r70"}));
            follows(&app, &mut session, &view, "the approval was answered");

            // An old item changes; an old run gains a checkpoint; the run ends.
            let ordinal = rows::array(&view.projection, "turnItems").iter().find(|i| i["id"] == "w5-3").and_then(|i| i["ordinal"].as_u64()).expect("w5-3");
            event(&mut view, "turn-item.updated", item("w5-3", "command_execution", "r5", ordinal as usize, json!({"status": "failed", "exitCode": 2})));
            follows(&app, &mut session, &view, "an old tool call failed");
            event(&mut view, "checkpoint.captured", checkpoint(4));
            follows(&app, &mut session, &view, "an old run's checkpoint");
            event(&mut view, "run.updated", run(70, "completed"));
            event(&mut view, "checkpoint.captured", checkpoint(70));
            follows(&app, &mut session, &view, "the run ended");

            // Older history pages in above.
            let mut state = s5_net::State::default();
            state.thread_views.insert("t".into(), view);
            let older = thread(0, 1, 25);
            let page = json!({"items": older["visibleTurnItems"], "nextCursor": null, "hasMoreHistory": false});
            state.merge_history("t", "older", &page);
            let mut view = state.thread_views.remove("t").expect("the view");
            follows(&app, &mut session, &view, "older history paged in");

            // Another turn, then it is reverted.
            event(&mut view, "run.created", json!({"id": "r71", "status": "running", "ordinal": 72, "startedAt": LATER}));
            event(&mut view, "turn-item.updated", item("u71", "user_message", "r71", 91_001, json!({"inputIntent": "turn_start", "text": "Again"})));
            event(&mut view, "turn-item.updated", item("a71", "assistant_message", "r71", 91_002, json!({"text": "Done"})));
            follows(&app, &mut session, &view, "another turn");
            event(&mut view, "run.updated", json!({"id": "r71", "status": "rolled_back", "ordinal": 72}));
            follows(&app, &mut session, &view, "the turn reverted");
        }
    }

    /// A thread opened at its end derives its newest turns first, the rest a span a frame,
    /// landing at once as the whole projection's.
    #[test]
    fn a_long_thread_opens_with_its_newest_turns_and_fills_in_above() {
        let app = crate::App::new();
        let p = thread(0, 200, 25);
        DERIVED.with(|n| n.set(0));
        let mut session = Session::fresh("t", &p, 0, false, Visibility::ShowAll, true);
        let first = DERIVED.with(Cell::get);
        assert!((FIRST..FIRST + 100).contains(&first), "FAILED: the first frame derives its newest {FIRST} items or so ({first})");
        assert!(session.top() > 0 && session.listing.len() < 100, "the first listing holds only the newest rows");
        let mut frames = 0;
        while session.climb(&p) == Some(false) {
            frames += 1;
        }
        assert!(frames >= 2, "FAILED: the rest derives over several frames ({frames})");
        assert_eq!(session.top(), 0);
        assert_eq!(session.climb(&p), None, "nothing is left to fill");
        assert_eq!(shown(&app, &session.listing, &p), whole(&p, false, Visibility::ShowAll), "FAILED: the filled listing is the whole projection's");
    }

    /// While an agent streams into a long thread, each event derives only its turn's span.
    #[test]
    fn a_streamed_event_derives_only_the_newest_turn() {
        let mut view = ThreadView { projection: thread(0, 200, 25), ..Default::default() };
        event(&mut view, "run.created", json!({"id": "r200", "status": "running", "ordinal": 201, "startedAt": LATER}));
        event(&mut view, "turn-item.updated", item("u200", "user_message", "r200", 300_001, json!({"inputIntent": "turn_start", "text": "Go"})));
        for k in 0..24 {
            event(&mut view, "turn-item.updated", item(&format!("w200-{k}"), "command_execution", "r200", 300_002 + k, json!({})));
        }
        let total = rows::array(&view.projection, "visibleTurnItems").len();
        assert!(total > 5000);
        DERIVED.with(|n| n.set(0));
        let mut session = Session::fresh("t", &view.projection, view.revision, false, Visibility::ShowAll, false);
        assert_eq!(DERIVED.with(Cell::get), total, "a fresh listing derives every item once");
        let mut keys = None;
        for text in ["H", "He", "Hel", "Hello"] {
            event(&mut view, "turn-item.updated", item("a200", "assistant_message", "r200", 300_100, json!({"text": text, "streaming": true, "status": "running"})));
            DERIVED.with(|n| n.set(0));
            SCANNED.with(|n| n.set(0));
            assert!(session.update(&view));
            let (derived, scanned) = (DERIVED.with(Cell::get), SCANNED.with(Cell::get));
            assert!(derived <= 26, "FAILED: a streamed word derives only its turn's 26 items, not {total} ({derived})");
            assert!(scanned <= 4 * 26, "FAILED: placing the spans reads only the newest turn ({scanned})");
            // The reply's first word adds its row; the rest keep the keys.
            let now = session.listing.keys_stamp;
            assert!(keys.is_none_or(|keys| keys == now), "FAILED: streamed text keeps the keys' version");
            keys = Some(now);
        }
        let app = crate::App::new();
        assert_eq!(shown(&app, &session.listing, &view.projection), whole(&view.projection, false, Visibility::ShowAll));
    }
}
