//! Where the app's server state comes from: a live `s5_net::Net`, or recorded fixtures for
//! headless scenes (`fixtures/`, dumped from a real server), plus small readers over the rows.

use std::path::{Path, PathBuf};

use s5_net::{Conn, Net, State, ThreadView};
use serde_json::Value;

pub enum Source {
    Live(Net),
    Fixture(State),
}

impl Source {
    pub fn state(&self) -> &State {
        match self {
            Source::Live(net) => net.state(),
            Source::Fixture(state) => state,
        }
    }

    pub fn net(&mut self) -> Option<&mut Net> {
        match self {
            Source::Live(net) => Some(net),
            Source::Fixture(_) => None,
        }
    }

    pub fn net_ref(&self) -> Option<&Net> {
        match self {
            Source::Live(net) => Some(net),
            Source::Fixture(_) => None,
        }
    }
}

/// The active source's `rows` (one of its lists) by address, length and shell revision, plus what
/// `env::merge` copied in: a lookup over them may be remembered while this holds. `None` for
/// fixtures, whose rows change in place without a revision.
pub type RowsStamp = (usize, u64, usize, usize, (usize, u64));

pub fn rows_stamp(s: &crate::App, rows: &[Value]) -> Option<RowsStamp> {
    let st = s.state();
    matches!(s.src, Source::Live(_)).then(|| (std::ptr::from_ref(st) as usize, st.shell_revision, rows.as_ptr() as usize, rows.len(), crate::env::merge_stamp(s)))
}

pub fn empty_state() -> State {
    State::default()
}

/// `S5_FIXTURES`, else `fixtures/` next to the crate (where `cargo run` and the harness start).
pub fn fixtures_dir() -> PathBuf {
    std::env::var_os("S5_FIXTURES").map(PathBuf::from).unwrap_or_else(|| Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures"))
}

fn read_json(path: &Path) -> Option<Value> {
    serde_json::from_str(&std::fs::read_to_string(path).ok()?).ok()
}

/// The recorded server: shell snapshot, config, and every thread projection under `threads/`.
pub fn fixture_state() -> State {
    let dir = fixtures_dir();
    let mut state = empty_state();
    state.conn = Conn::Open;
    if let Some(shell) = read_json(&dir.join("shell.json")) {
        let rows = |k: &str| shell[k].as_array().cloned().unwrap_or_default();
        state.projects = rows("projects");
        state.threads = rows("threads");
        state.archived = rows("archivedThreads");
        state.older_settled = s5_net::older_settled::OlderSettled::from_snapshot(&shell["olderSettled"]);
        state.shell_ready = true;
    }
    state.config = read_json(&dir.join("config.json"));
    // `vcs.json`: cwd -> `{local, remote}`, as the `subscribeVcsStatus` stream folds into `State::vcs`.
    if let Some(Value::Object(vcs)) = read_json(&dir.join("vcs.json")) {
        state.vcs = vcs.into_iter().collect();
    }
    if let Ok(entries) = std::fs::read_dir(dir.join("threads")) {
        for entry in entries.flatten() {
            if let Some(projection) = read_json(&entry.path()) {
                let id = projection["thread"]["id"].as_str().unwrap_or_default().to_string();
                state.thread_views.insert(id, ThreadView { projection, synchronized: true, sequence: 0, ..Default::default() });
            }
        }
    }
    state
}

/// Reads a string field, `""` when absent or null.
pub fn s<'a>(v: &'a Value, key: &str) -> &'a str {
    v[key].as_str().unwrap_or("")
}

pub use s5_net::model::iso_ms;

/// An `Arc` compared by identity: a cache key over typed state a live connection keeps until it
/// changes ([`s5_net::State::shell`]), which a fixture rebuilds on every read.
pub struct Same<T>(pub std::sync::Arc<T>);

impl<T> PartialEq for Same<T> {
    fn eq(&self, other: &Self) -> bool {
        std::sync::Arc::ptr_eq(&self.0, &other.0)
    }
}

/// `compute`'s answer, kept in this thread's `cache` until `key` changes.
pub fn memo<K: PartialEq + 'static, V: Clone + 'static>(
    cache: &'static std::thread::LocalKey<std::cell::RefCell<Option<(K, V)>>>,
    key: K,
    compute: impl FnOnce() -> V,
) -> V {
    cache.with(|cell| {
        if let Some((at, value)) = &*cell.borrow()
            && *at == key
        {
            return value.clone();
        }
        let value = compute();
        *cell.borrow_mut() = Some((key, value.clone()));
        value
    })
}

pub fn ts(v: &Value, key: &str) -> Option<i64> {
    v[key].as_str().and_then(iso_ms)
}

pub fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as i64)
}

/// Where wall-clock labels are read: the machine's time zone, as the web's local `Date`
/// getters, or a fixed offset in tests.
#[derive(Clone, Copy, Debug, Default)]
pub enum Zone {
    #[default]
    Local,
    Fixed(i64),
}

impl Zone {
    /// `at` as wall-clock milliseconds: whole days start at local midnight.
    pub fn wall(self, at: i64) -> i64 {
        at + self.offset(at)
    }

    /// The instant a wall-clock time names, using the offset in force then (across DST too).
    pub fn instant(self, wall: i64) -> i64 {
        wall - self.offset(wall - self.offset(wall))
    }

    fn offset(self, at: i64) -> i64 {
        match self {
            Zone::Fixed(offset) => offset,
            Zone::Local => local_offset_ms(at),
        }
    }
}

#[cfg(unix)]
fn local_offset_ms(at: i64) -> i64 {
    // `struct tm` on glibc and macOS: nine ints, then `tm_gmtoff` and `tm_zone`.
    #[repr(C)]
    struct Tm {
        ints: [std::ffi::c_int; 9],
        gmtoff: std::ffi::c_long,
        zone: *const std::ffi::c_char,
    }
    unsafe extern "C" {
        fn tzset();
        fn localtime_r(time: *const i64, out: *mut Tm) -> *mut Tm;
    }
    static TZSET: std::sync::Once = std::sync::Once::new();
    TZSET.call_once(|| unsafe { tzset() });
    let secs = at.div_euclid(1000);
    let mut tm = Tm { ints: [0; 9], gmtoff: 0, zone: std::ptr::null() };
    // SAFETY: both pointers are valid for the call; `localtime_r` writes only `tm`.
    let ok = unsafe { !localtime_r(&secs, &mut tm).is_null() };
    if ok { tm.gmtoff as i64 * 1000 } else { 0 }
}

#[cfg(not(unix))]
fn local_offset_ms(_at: i64) -> i64 {
    0
}

#[cfg(test)]
mod tests {
    use super::iso_ms;

    #[test]
    fn parses_iso() {
        assert_eq!(iso_ms("1970-01-01T00:00:00.000Z"), Some(0));
        assert_eq!(iso_ms("2026-11-06T09:47:25.5Z"), Some(1_793_958_445_500));
        assert_eq!(iso_ms("2000-02-29T12:00:00Z"), Some(951_825_600_000));
    }
}
