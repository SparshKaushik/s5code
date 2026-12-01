//! `SidebarHostPressureWarning` and `SidebarThreadHostPressure`: one footer notice for every
//! connected machine whose memory, disk, CPU or storage is severely strained, and a badge on the
//! threads whose agents weigh most there. Only severe pressure warns: busy is working as intended.

use std::cell::RefCell;

use rune::{Cursor, El, col, el, icon, row, text};
use serde_json::{Value, json};

use crate::icons as i;
use crate::theme::{self, AlphaMul, T, layout};
use crate::{App, kit};

/// Most actionable first: memory and disk failures end turns, overload only slows them.
const KINDS: [&str; 4] = ["memory", "disk", "cpu", "io"];
const DISMISSALS_KEY: &str = "hostPressureDismissals";
const HOUR_MS: i64 = 3_600_000;
const DAY_MS: i64 = 24 * HOUR_MS;

/// One machine's warning of one kind, hidden on this device.
#[derive(Clone, Debug, PartialEq)]
pub struct Dismissal {
    environment_id: String,
    kind: String,
    /// The episode's `severeSince`; null from a server that does not send it.
    since: Option<i64>,
    /// When it may show again; null hides it until the episode ends.
    until: Option<i64>,
}

#[derive(Clone, Copy, PartialEq)]
pub enum Hide {
    UntilClear,
    Hour,
    Tomorrow,
}

pub struct Strained<'a> {
    key: String,
    environment_id: String,
    label: String,
    pressure: &'a Value,
    /// Severe kinds this device has not hidden, most actionable first.
    kinds: Vec<&'static str>,
}

impl Dismissal {
    fn read(v: &Value) -> Option<Dismissal> {
        Some(Dismissal {
            environment_id: v["environmentId"].as_str()?.to_owned(),
            kind: v["kind"].as_str()?.to_owned(),
            since: v["since"].as_i64(),
            until: v["until"].as_i64(),
        })
    }

    fn json(&self) -> Value {
        json!({"environmentId": self.environment_id, "kind": self.kind, "since": self.since, "until": self.until})
    }
}

thread_local! {
    static DISMISSALS: RefCell<Option<Vec<Dismissal>>> = const { RefCell::new(None) };
}

fn prefs() -> rune::prefs::Prefs {
    if rune::is_headless() || cfg!(test) {
        return rune::prefs::Prefs::memory();
    }
    rune::prefs::Prefs::at(crate::host::t3_home().join("userdata").join("desktop-rune-ui.json"))
}

fn dismissals() -> Vec<Dismissal> {
    DISMISSALS.with(|d| {
        d.borrow_mut()
            .get_or_insert_with(|| prefs().get::<Vec<Value>>(DISMISSALS_KEY).unwrap_or_default().iter().filter_map(Dismissal::read).collect())
            .clone()
    })
}

fn store(next: Vec<Dismissal>) {
    let _ = prefs().set(DISMISSALS_KEY, &next.iter().map(Dismissal::json).collect::<Vec<_>>());
    DISMISSALS.with(|d| *d.borrow_mut() = Some(next));
}

fn severe(pressure: &Value) -> Vec<&'static str> {
    KINDS.into_iter().filter(|k| pressure[*k] == "severe").collect()
}

fn episode(pressure: &Value, kind: &str) -> Option<i64> {
    pressure["severeSince"][kind].as_i64()
}

/// `shownHostPressureKinds`: a timed hide lasts until its time; "until it clears" covers one
/// episode, so the problem returning shows it again.
fn shown(dismissals: &[Dismissal], environment_id: &str, pressure: &Value, now: i64) -> Vec<&'static str> {
    severe(pressure)
        .into_iter()
        .filter(|kind| {
            !dismissals.iter().any(|d| {
                d.environment_id == environment_id
                    && d.kind == *kind
                    && match d.until {
                        None => d.since == episode(pressure, kind),
                        Some(until) => now < until,
                    }
            })
        })
        .collect()
}

/// Without episode times the end of a problem is unknowable, so only timed hides are offered.
fn can_hide_until_clear(strained: &[Strained]) -> bool {
    strained.iter().all(|s| s.pressure.get("severeSince").is_some_and(Value::is_object))
}

/// 9:00 the next local day, the default "Tomorrow" snooze.
fn tomorrow_morning(now: i64, zone: crate::data::Zone) -> i64 {
    let day = zone.wall(now).div_euclid(DAY_MS) * DAY_MS;
    zone.instant(day + DAY_MS + 9 * HOUR_MS)
}

/// `hideHostPressure`: hides the kinds the notice displayed and drops hides that have expired.
fn hidden(current: Vec<Dismissal>, strained: &[(String, Value, Vec<&'static str>)], hide: Hide, now: i64, zone: crate::data::Zone) -> Vec<Dismissal> {
    let added: Vec<Dismissal> = strained
        .iter()
        .flat_map(|(environment_id, pressure, kinds)| {
            kinds.iter().map(move |kind| {
                let since = episode(pressure, kind);
                let until = match hide {
                    Hide::Tomorrow => Some(tomorrow_morning(now, zone)),
                    Hide::Hour => Some(now + HOUR_MS),
                    Hide::UntilClear => since.is_none().then_some(now + HOUR_MS),
                };
                Dismissal { environment_id: environment_id.clone(), kind: (*kind).to_owned(), since, until }
            })
        })
        .collect();
    let replaced = |d: &Dismissal| added.iter().any(|a| a.environment_id == d.environment_id && a.kind == d.kind);
    current.into_iter().filter(|d| !replaced(d) && d.until.is_none_or(|u| now < u)).chain(added.iter().cloned()).collect()
}

/// A connected machine's latest sample; a disconnected one's is stale, not a current warning.
fn pressure_on<'a>(s: &'a App, key: &str) -> Option<&'a Value> {
    if !crate::env::connected(s, key) {
        return None;
    }
    crate::env::source(s, key)?.state().config.as_ref().map(|c| &c["hostPressure"]).filter(|p| p.is_object())
}

fn strained(s: &App, now: i64) -> Vec<Strained<'_>> {
    let dismissals = dismissals();
    crate::env::keys(s)
        .into_iter()
        .filter_map(|key| {
            let pressure = pressure_on(s, &key)?;
            let environment_id = crate::env::environment_id(s, &key).unwrap_or_else(|| key.clone());
            let kinds = shown(&dismissals, &environment_id, pressure, now);
            (!kinds.is_empty()).then(|| Strained { label: crate::env::label(s, &key), key, environment_id, pressure, kinds })
        })
        .collect()
}

/// Overload covers both CPU and storage stalls, which share one title.
fn title_group(kind: &str) -> &str {
    if kind == "io" { "cpu" } else { kind }
}

fn kind_title(kind: &str, name: Option<&str>) -> String {
    match (title_group(kind), name) {
        ("memory", None) => "Memory is slowing agents down".into(),
        ("memory", Some(n)) => format!("Memory is slowing agents on {n}"),
        ("disk", None) => "Almost out of disk space".into(),
        ("disk", Some(n)) => format!("{n} is almost out of disk space"),
        (_, None) => "Machine overloaded".into(),
        (_, Some(n)) => format!("{n} is overloaded"),
    }
}

fn machines_title(strained: &[Strained]) -> String {
    let count = strained.len();
    let mut groups: Vec<&str> = strained.iter().map(|s| title_group(s.kinds[0])).collect();
    groups.dedup();
    groups.sort_unstable();
    groups.dedup();
    match groups.as_slice() {
        ["memory"] => format!("Memory is slowing agents on {count} machines"),
        ["disk"] => format!("{count} machines are almost out of disk space"),
        [_] => format!("{count} machines are overloaded"),
        _ => format!("{count} machines need attention"),
    }
}

/// Without a single machine's reading, the disk explanation leaves out the free space.
fn kind_explanation(kind: &str, pressure: Option<&Value>) -> String {
    match kind {
        "memory" => "Agents keep waiting while the system frees up memory, so they may stop responding. Stopping the largest agent helps the rest.".into(),
        "disk" => match pressure.and_then(|p| p["diskFreeBytes"].as_f64()) {
            Some(free) => format!("{} left where S5 Code keeps its data and worktrees. Agents fail once it is full. Remove worktrees you no longer need.", crate::settings::diagnostics::format_bytes(free)),
            None => "Agents fail once the disk is full. Remove worktrees you no longer need.".into(),
        },
        "cpu" => "Work waits for a free CPU most of the time, so agents and builds run slowly.".into(),
        _ => "Work waits on disk reads and writes most of the time, so agents run slowly.".into(),
    }
}

/// `hostPressureRanking`: the more pressured of memory and CPU, memory on a tie.
fn ranked_by_cpu(pressure: &Value) -> bool {
    let rank = |v: &Value| match v.as_str() {
        Some("severe") => 2,
        Some("elevated") => 1,
        _ => 0,
    };
    rank(&pressure["cpu"]) > rank(&pressure["memory"])
}

/// Memory or cores, whichever the server ranked agents by.
fn usage(agent: &Value, by_cpu: bool) -> String {
    match agent["cpuCores"].as_f64().filter(|_| by_cpu) {
        Some(cores) => format!("{} core{}", trim(cores), if cores == 1.0 { "" } else { "s" }),
        None => crate::settings::diagnostics::format_bytes(agent["memoryBytes"].as_f64().unwrap_or(0.0)),
    }
}

fn trim(v: f64) -> String {
    let s = format!("{v:.2}");
    s.trim_end_matches('0').trim_end_matches('.').to_owned()
}

/// `hostPressureCulprit`: the thread's agent when it is among the heaviest while memory or CPU is
/// severe, as the note its row and hover card show.
pub fn thread_note(s: &App, key: &str, thread: &str) -> Option<String> {
    let pressure = pressure_on(s, key)?;
    if pressure["memory"] != "severe" && pressure["cpu"] != "severe" {
        return None;
    }
    let agent = pressure["heaviestAgents"].as_array()?.iter().find(|a| a["threadId"] == thread)?;
    let by_cpu = ranked_by_cpu(pressure);
    let usage = usage(agent, by_cpu);
    Some(if by_cpu {
        format!("Using {usage} while this machine is overloaded. Stopping it helps the rest.")
    } else {
        format!("Using {usage} while memory is slowing agents down. Stopping it helps the rest.")
    })
}

/// The row badge `SidebarThreadHostPressureIcon`.
pub fn thread_icon(s: &App, t: &T, key: &str, thread: &str) -> Option<El> {
    let note = thread_note(s, key, thread)?;
    Some(icon(&i::TRIANGLE_ALERT, 12.0).color(t.sb.warning_foreground).shrink().key(format!("sb-host-pressure-{thread}")).role("img").label(note.clone()).help(note))
}

/// The footer notice and, while open, its popover.
pub fn warning(s: &App, t: &T, layer: &mut Vec<El>) -> Option<El> {
    let now = crate::data::now_ms();
    let strained = strained(s, now);
    if strained.is_empty() {
        return None;
    }
    let only = (strained.len() == 1).then(|| &strained[0]);
    let spans = crate::env::keys(s).len() > 1;
    let title = match only {
        Some(one) => kind_title(one.kinds[0], spans.then_some(one.label.as_str())),
        None => machines_title(&strained),
    };
    let open = s.ui.shell.sidebar.pressure_open;
    let pill = row()
        .key("sb-host-pressure")
        .w_full()
        .h(24.0)
        .px(7.0)
        .gap(4.0)
        .center_y()
        .radius(layout::CONTROL_RADIUS)
        .fill(t.c.warning_surface)
        .border(1.0, t.c.warning.alpha_mul(0.32))
        .hover(t.c.warning.alpha_mul(0.16))
        .cursor(Cursor::Pointer)
        .role("button")
        .label(title.clone())
        .child(icon(&i::TRIANGLE_ALERT, 14.0).color(t.c.warning_foreground).shrink())
        .child(text(title).font(theme::XS_MEDIUM).color(t.c.warning_foreground).truncate().shrink())
        .on_press(|s: &mut App| s.ui.shell.sidebar.pressure_open ^= true);
    let mut body = col().gap(0.0).w(272.0);
    body = match only {
        Some(one) => body.children(explanations(t, &one.kinds, Some(one.pressure), spans.then_some(one.label.as_str()))).children(agents(s, t, one)),
        None => {
            let kinds: Vec<&'static str> = KINDS.into_iter().filter(|k| strained.iter().any(|e| e.kinds.contains(k))).collect();
            let mut body = body.children(explanations(t, &kinds, None, None));
            for entry in &strained {
                let mut section = col().key(format!("sb-host-pressure-machine-{}", entry.key)).mt(12.0).pt(8.0).border_sides([1.0, 0.0, 0.0, 0.0], t.c.border.alpha_mul(0.6)).min_w(0.0);
                section = section.child(text(entry.label.clone()).font(theme::XS_MEDIUM).color(t.c.foreground).truncate());
                if kinds.len() > 1 {
                    let mut titles: Vec<String> = entry.kinds.iter().map(|k| kind_title(k, None)).collect();
                    titles.dedup();
                    section = section.child(text(titles.join(" · ")).font(theme::TEXT_2XS).color(t.c.muted_foreground).mt(2.0).wrap());
                }
                body = body.child(section.children(agents(s, t, entry)));
            }
            body
        }
    };
    let link = |key: &str, label: &str, hide: Hide| {
        text(label.to_owned())
            .key(key.to_owned())
            .font(theme::XS_MEDIUM)
            .color(t.c.foreground)
            .cursor(Cursor::Pointer)
            .role("button")
            .label(label.to_owned())
            .on_press(move |s: &mut App| hide_shown(s, hide))
    };
    let mut dismiss = row().mt(12.0).pt(8.0).gap(12.0).center_y().flex_wrap().border_sides([1.0, 0.0, 0.0, 0.0], t.c.border.alpha_mul(0.6));
    dismiss = dismiss.child(text("Dismiss notice").font(theme::TEXT_XS).color(t.c.muted_foreground));
    if can_hide_until_clear(&strained) {
        dismiss = dismiss.child(link("sb-host-pressure-until-clear", "Until it clears", Hide::UntilClear));
    }
    dismiss = dismiss.child(link("sb-host-pressure-hour", "For 1 hour", Hide::Hour)).child(link("sb-host-pressure-tomorrow", "Until tomorrow", Hide::Tomorrow));
    let trigger = kit::Popover::new("sb-host-pressure")
        .label("Machine load")
        .placement(kit::Placement::TopStart)
        .padding(12.0)
        .trigger(pill)
        .child(body.child(dismiss))
        .open(open)
        .on_close(|s: &mut App| s.ui.shell.sidebar.pressure_open = false)
        .build(&kit::theme(t), layer);
    Some(el().w_full().px(8.0).pt(8.0).child(trigger.w_full()))
}

fn explanations(t: &T, kinds: &[&'static str], pressure: Option<&Value>, name: Option<&str>) -> Vec<El> {
    kinds
        .iter()
        .enumerate()
        .map(|(n, kind)| {
            let mut block = col().gap(4.0).min_w(0.0);
            if n > 0 {
                block = block.mt(12.0);
            }
            if n == 0 || title_group(kinds[n - 1]) != title_group(kind) {
                block = block.child(text(kind_title(kind, name)).font(theme::weight(theme::TEXT_SM, 600.)).color(t.c.foreground));
            }
            block.child(text(kind_explanation(kind, pressure)).font(theme::TEXT_2XS).color(t.c.muted_foreground).wrap())
        })
        .collect()
}

fn agents(s: &App, t: &T, entry: &Strained) -> Option<El> {
    let list = entry.pressure["heaviestAgents"].as_array().filter(|a| !a.is_empty())?;
    let by_cpu = ranked_by_cpu(entry.pressure);
    let state = crate::env::source(s, &entry.key).map(|src| src.state());
    // Force stop takes its reply on the environment on screen.
    let can_stop = entry.key == s.ui.env.active && crate::chat::timeline::now::can_force_stop(s) && crate::settings::permissions::can_on(s, &entry.key, "orchestration:operate");
    let stopping = crate::chat::timeline::now::force_stopping(s);
    let mut out = col().mt(8.0).gap(4.0);
    for (n, agent) in list.iter().enumerate() {
        let driver = agent["agent"].as_str().unwrap_or("agent");
        let thread = agent["threadId"].as_str().map(str::to_owned);
        let title = thread.as_deref().and_then(|id| state?.threads.iter().find(|v| crate::data::s(v, "id") == id)).map(|v| crate::data::s(v, "title").to_owned()).filter(|t| !t.is_empty());
        let name = title.unwrap_or_else(|| if thread.is_none() { format!("{driver} (shared)") } else { driver.to_owned() });
        let mut line = row().key(format!("sb-host-pressure-agent-{}-{n}", entry.key)).gap(8.0).center_y().min_w(0.0);
        let label = text(name.clone()).font(theme::TEXT_XS).color(t.c.foreground).truncate().shrink();
        line = line.child(match &thread {
            Some(id) => {
                let (key, id) = (entry.key.clone(), id.clone());
                el().grow(1.0).shrink().min_w(0.0).child(label.cursor(Cursor::Pointer).role("button").label(name).on_press(move |s: &mut App| {
                    s.ui.shell.sidebar.pressure_open = false;
                    super::open_environment_thread(s, &key, &id);
                }))
            }
            None => el().grow(1.0).shrink().min_w(0.0).child(label),
        });
        line = line.child(text(usage(agent, by_cpu)).font(theme::TEXT_XS).color(t.c.muted_foreground).shrink());
        if let Some(id) = thread.filter(|_| can_stop) {
            let busy = stopping == Some(id.as_str());
            line = line.child(
                text(if busy { "Force stopping..." } else { "Force stop" })
                    .font(theme::TEXT_XS)
                    .color(t.c.muted_foreground)
                    .cursor(if stopping.is_some() { Cursor::Default } else { Cursor::Pointer })
                    .role("button")
                    .label("Force stop")
                    .on_press(move |s: &mut App| crate::chat::timeline::now::force_stop_thread(s, &id)),
            );
        }
        out = out.child(line);
    }
    Some(out)
}

fn hide_shown(s: &mut App, hide: Hide) {
    // The press time, not a frame tick, so an hour is a full hour.
    let now = crate::data::now_ms();
    let targets: Vec<(String, Value, Vec<&'static str>)> = strained(s, now).into_iter().map(|e| (e.environment_id, e.pressure.clone(), e.kinds)).collect();
    store(hidden(dismissals(), &targets, hide, now, crate::data::Zone::Local));
    s.ui.shell.sidebar.pressure_open = false;
}

/// A scene's machine under memory and disk pressure, with `thread` its heaviest agent.
pub fn fixture(thread: &str) -> Value {
    serde_json::json!({
        "memory": "severe", "cpu": "elevated", "io": "none", "disk": "severe",
        "diskFreeBytes": 2_147_483_648u64,
        "heaviestAgents": [
            {"threadId": thread, "agent": "claude", "memoryBytes": 6_442_450_944u64, "cpuCores": 1.5},
            {"threadId": null, "agent": "codex", "memoryBytes": 1_073_741_824u64, "cpuCores": null}
        ],
        "severeSince": {"memory": 1_000, "disk": 2_000}
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data::Zone;

    #[test]
    fn only_severe_kinds_warn_and_hides_last_a_time_or_an_episode() {
        let p = fixture("t1");
        assert_eq!(severe(&p), ["memory", "disk"]);
        assert_eq!(shown(&[], "e", &p, 0), ["memory", "disk"]);
        assert!(severe(&json!({"memory": "elevated", "cpu": "elevated", "io": "none", "disk": "none"})).is_empty());

        let targets = vec![("e".to_owned(), p.clone(), vec!["memory", "disk"])];
        let clear = hidden(vec![], &targets, Hide::UntilClear, 10, Zone::Fixed(0));
        assert!(shown(&clear, "e", &p, 10 + 10 * DAY_MS).is_empty(), "until it clears outlasts any time");
        let mut again = p.clone();
        again["severeSince"]["memory"] = json!(5_000);
        assert_eq!(shown(&clear, "e", &again, 20), ["memory"], "a new episode shows again");
        assert_eq!(shown(&clear, "other", &p, 20), ["memory", "disk"], "hides are per machine");

        let hour = hidden(vec![], &targets, Hide::Hour, 0, Zone::Fixed(0));
        assert!(shown(&hour, "e", &p, HOUR_MS - 1).is_empty());
        assert_eq!(shown(&hour, "e", &p, HOUR_MS), ["memory", "disk"]);
        // Re-hiding replaces the old hide, and expired ones are dropped.
        assert_eq!(hidden(hour.clone(), &targets, Hide::Hour, 2 * HOUR_MS, Zone::Fixed(0)).len(), 2);

        // Tomorrow is 9:00 the next local day: from 22:00 at UTC+2 that is 07:00 UTC next day.
        let ten_pm = 22 * HOUR_MS - 2 * HOUR_MS;
        assert_eq!(tomorrow_morning(ten_pm, Zone::Fixed(2 * HOUR_MS)), DAY_MS + 7 * HOUR_MS);

        // A server without episode times offers only timed hides; until-clear falls back to an hour.
        let old = json!({"memory": "severe", "cpu": "none", "io": "none", "disk": "none", "heaviestAgents": []});
        let fallback = hidden(vec![], &[("e".to_owned(), old.clone(), vec!["memory"])], Hide::UntilClear, 0, Zone::Fixed(0));
        assert_eq!(fallback[0].until, Some(HOUR_MS));
    }

    #[test]
    fn titles_usage_and_culprit_notes_follow_web() {
        assert_eq!(kind_title("io", Some("Box")), "Box is overloaded");
        assert_eq!(kind_title("disk", None), "Almost out of disk space");
        let p = fixture("t1");
        assert!(kind_explanation("disk", Some(&p)).starts_with("2.00 GB left"));
        assert!(!ranked_by_cpu(&p));
        assert_eq!(usage(&p["heaviestAgents"][0], false), "6.00 GB");
        assert_eq!(usage(&p["heaviestAgents"][0], true), "1.5 cores");
        assert_eq!(usage(&json!({"memoryBytes": 0, "cpuCores": 1.0}), true), "1 core");
        assert!(ranked_by_cpu(&json!({"memory": "elevated", "cpu": "severe"})));
    }
}
