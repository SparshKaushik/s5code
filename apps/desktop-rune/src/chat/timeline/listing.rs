//! The transcript as an owned list for `El::virtual_rows`: derived once per thread revision, each
//! row naming its items by their place in the projection, so a row builds from the app state
//! alone and scrolling builds only the rows the list mounts. Everything the old row loop carried
//! from row to row (steer runs, moved replies, revert targets, changed files) is worked out here.

use super::rows::{self, Entry, Row};
use crate::App;
use crate::data::s;
use serde_json::Value;
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::rc::Rc;

/// Where a row's item sits: an index into one of the projection's lists, or a sent message the
/// server hasn't echoed yet (`pending::shown`).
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
    /// The item, from the projection the listing was derived from (or the sent messages).
    pub fn get<'a>(&self, app: &'a App, p: &'a Value) -> &'a Value {
        let at = |key: &str, i: usize| rows::array(p, key).get(i);
        let found = match self {
            Ref::Turn(i) => at("turnItems", *i),
            Ref::Visible(i) => at("visibleTurnItems", *i).map(|v| &v["item"]),
            Ref::Message(i) => at("messages", *i),
            Ref::Request(i) => at("runtimeRequests", *i),
            Ref::Checkpoint(i) => at("checkpoints", *i),
            Ref::Pending(id) => super::pending::sent(app, id),
            Ref::Missing => None,
        };
        found.unwrap_or(&NULL)
    }
}

/// Each list entry's place, by address. Addresses are only keys here: they are looked up for
/// the rows `derive` just returned from the same projection, never dereferenced.
fn places(p: &Value) -> HashMap<usize, Ref> {
    let addr = |v: &Value| v as *const Value as usize;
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

/// One thread revision's transcript rows and what each row needs from the rows around it.
pub(super) struct Listing {
    /// The `toolCallVisibility` the rows were derived under (`rows::Visibility::of`).
    pub visibility: rows::Visibility,
    pub rows: Vec<Entry<Ref>>,
    pub keys: Vec<String>,
    /// The keys' hash: streamed text leaves it, a row coming or going changes it.
    pub keys_stamp: u64,
    /// Replies that show their meta under them, rather than below their trailing work.
    pub meta: Vec<bool>,
    /// The steer marker a prompt shows: the first of a run of steers (continuesSteer).
    pub steer: Vec<Option<&'static str>>,
    /// The last row is a steer, so a sent steer after it continues the run.
    pub ends_in_steer: bool,
    /// Where "Edit from here" rewinds each prompt to (`rows::revert_targets`).
    pub targets: HashMap<String, (String, String)>,
    /// The changed-files checkpoint under each reply that has one.
    pub changes: Vec<Option<Ref>>,
    /// Rows holding MCP apps and rendered HTML pages, with their ids.
    pub apps: Vec<(usize, String)>,
    pub pages: Vec<(usize, String)>,
    /// Prompt rows by message id and item id, for the anchored new turn.
    users: HashMap<String, usize>,
    /// Superseded attempts inside finished turns' folds, found once a fold is open.
    nested: RefCell<Option<Rc<HashMap<String, String>>>>,
    /// Each single-item row's content hash, worked out when the row first builds.
    stamps: RefCell<Vec<Option<u64>>>,
}

thread_local! {
    /// The latest listings, by thread, projection, revision and tool call visibility (which
    /// find being open changes): the routed chat's and a side chat's can show at once.
    static CACHE: RefCell<Vec<((String, usize, u64, bool, rows::Visibility), Rc<Listing>)>> = const { RefCell::new(Vec::new()) };
}

const CACHED: usize = 4;

/// `thread`'s listing at its current revision. Fixtures change projections in place without a
/// revision, so theirs is derived afresh on every call.
pub(super) fn get(app: &App, thread: &str) -> Option<Rc<Listing>> {
    let view = app.state().thread_views.get(thread)?;
    let visibility = rows::Visibility::of(app);
    let key = (thread.to_owned(), &view.projection as *const Value as usize, view.revision, view.has_more_history, visibility);
    let live = matches!(app.src, crate::data::Source::Live(_));
    if live && let Some(hit) = CACHE.with(|c| c.borrow().iter().find(|(k, _)| *k == key).map(|(_, l)| l.clone())) {
        return Some(hit);
    }
    let listing = Rc::new(Listing::new(&view.projection, view.has_more_history, visibility));
    if live {
        CACHE.with(|c| {
            let mut c = c.borrow_mut();
            c.retain(|((t, ..), _)| *t != key.0);
            c.insert(0, (key, listing.clone()));
            c.truncate(CACHED);
        });
    }
    Some(listing)
}

impl Listing {
    pub fn new(p: &Value, paged: bool, visibility: rows::Visibility) -> Listing {
        let (derived, meta) = rows::derive_with_meta(p, visibility);
        let keys = super::row_keys(&derived);
        let places = places(p);
        let place = |v: &&Value| places.get(&(*v as *const Value as usize)).cloned().unwrap_or(Ref::Missing);
        // Replies whose meta row moved below their trailing work.
        let moved: HashSet<&str> = derived.iter().filter_map(|r| if let Row::Meta { item, .. } = r { Some(s(item, "id")) } else { None }).collect();
        let by_reply = super::changed::by_reply(p);
        let mut steer = Vec::with_capacity(derived.len());
        let mut prev_steer = false;
        let (mut apps, mut pages, mut users) = (Vec::new(), Vec::new(), HashMap::new());
        for (index, row) in derived.iter().enumerate() {
            let marker = if let Row::User(item) = row { super::work::steer(item) } else { None };
            steer.push(marker.filter(|_| !prev_steer));
            prev_steer = marker.is_some();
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
        let meta_shown = derived
            .iter()
            .map(|r| matches!(r, Row::Assistant(item) if meta.contains(s(item, "id")) && !moved.contains(s(item, "id"))))
            .collect();
        let changes = derived.iter().map(|r| if let Row::Assistant(item) = r { by_reply.get(s(item, "id")).map(&place) } else { None }).collect();
        let mut h = std::collections::hash_map::DefaultHasher::new();
        keys.hash(&mut h);
        Listing {
            visibility,
            keys_stamp: h.finish(),
            rows: derived.iter().map(|r| r.map(&place)).collect(),
            stamps: RefCell::new(vec![None; derived.len()]),
            keys,
            meta: meta_shown,
            steer,
            ends_in_steer: prev_steer,
            targets: rows::revert_targets(p, paged),
            changes,
            apps,
            pages,
            users,
            nested: RefCell::new(None),
        }
    }

    pub fn len(&self) -> usize {
        self.rows.len()
    }

    /// The row a prompt sits in, by its message id or item id.
    pub fn user_row(&self, id: &str) -> Option<usize> {
        self.users.get(id).copied()
    }

    /// `rows::fold_attempts` for this revision, worked out once.
    pub fn nested(&self, p: &Value) -> Rc<HashMap<String, String>> {
        self.nested.borrow_mut().get_or_insert_with(|| Rc::new(rows::fold_attempts(p, self.visibility))).clone()
    }

    /// Row `index`'s single item's content hash, once per revision.
    pub fn stamp(&self, index: usize, item: &Value) -> u64 {
        let mut stamps = self.stamps.borrow_mut();
        match stamps.get(index).copied().flatten() {
            Some(stamp) => stamp,
            None => {
                let stamp = value_stamp(item);
                if let Some(slot) = stamps.get_mut(index) {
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
        let listing = Listing::new(&p, false, rows::Visibility::ShowAll);
        let derived = rows::derive(&p, rows::Visibility::ShowAll);
        let resolved: Vec<Row> = listing.rows.iter().map(|r| r.map(&|r: &Ref| r.get(&app, &p))).collect();
        assert_eq!(resolved, derived, "each row names the same items, by place");
        assert_eq!(listing.keys, super::super::row_keys(&derived));
        assert_eq!(listing.user_row("m-u"), Some(0));
        assert_eq!(listing.user_row("u"), Some(0));
        let reply = derived.iter().position(|r| matches!(r, Row::Assistant(_))).expect("the reply row");
        assert!(listing.meta[reply], "a settled reply shows its meta");
        assert_eq!(listing.changes[reply].as_ref().map(|c| s(c.get(&app, &p), "id")), Some("c"));
    }

    #[test]
    fn a_run_of_steers_marks_its_first_prompt_only() {
        let p = json!({"messages": [], "turnItems": [
            {"id": "u", "type": "user_message", "ordinal": 1},
            {"id": "s1", "type": "user_message", "inputIntent": "steer", "ordinal": 2},
            {"id": "s2", "type": "user_message", "inputIntent": "steer", "ordinal": 3}]});
        let listing = Listing::new(&p, false, rows::Visibility::ShowAll);
        assert_eq!(listing.steer.iter().map(Option::is_some).collect::<Vec<_>>(), [false, true, false]);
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
}
