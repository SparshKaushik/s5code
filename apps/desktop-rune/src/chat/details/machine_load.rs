//! ThreadDetailsMachineLoad: CPU, memory and disk on the machine the thread runs on, colored by
//! whether work there stalls. Off until "Machine load" is shown; while it shows, the snapshot
//! (`serverEnvironment.liveHostResources`) refreshes every five seconds.

use rune::El;
use serde_json::{Value, json};

use super::usage::{Row, Tone};
use crate::App;
use crate::data;
use crate::theme::T;

const REFRESH_MS: i64 = 5_000;

#[derive(Default)]
pub struct State {
    /// The environment the sample is of, and `server.getHostResources`'s last answer there.
    sample: Option<(String, Value)>,
    /// The request out, and the environment it went to.
    pending: Option<(u64, String)>,
    asked_at: i64,
    /// Scenes: a recorded snapshot.
    pub fixture: Option<Value>,
}

fn shown(s: &App) -> bool {
    super::shows(s, "machineLoad")
}

/// Asks for a snapshot while the block shows and the last one is stale.
pub fn watch(s: &mut App) {
    if !shown(s) || s.ui.chat.details.machine_load.pending.is_some() {
        return;
    }
    let env = s.ui.env.active.clone();
    let now = data::now_ms();
    let state = &s.ui.chat.details.machine_load;
    let fresh = state.sample.as_ref().is_some_and(|(at, _)| *at == env) && now - state.asked_at < REFRESH_MS;
    if fresh {
        return;
    }
    let Some(id) = s.src.net().map(|net| net.request("server.getHostResources", json!({}))) else { return };
    let state = &mut s.ui.chat.details.machine_load;
    state.pending = Some((id, env));
    state.asked_at = now;
}

pub fn poll(s: &mut App) -> bool {
    let Some((id, env)) = s.ui.chat.details.machine_load.pending.clone() else { return false };
    let Some(reply) = s.src.net().and_then(|net| net.take_reply(id)) else { return false };
    let state = &mut s.ui.chat.details.machine_load;
    state.pending = None;
    // A failed read keeps nothing: web shows the block only with a live sample.
    state.sample = reply.ok().map(|v| (env, v));
    true
}

/// `toneOf` a host pressure level.
fn tone(level: Option<&str>) -> Tone {
    match level {
        Some("severe") => Tone::Error,
        Some("elevated") => Tone::Warning,
        _ => Tone::Plain,
    }
}

fn worst<'a>(levels: impl IntoIterator<Item = &'a str>) -> Option<&'a str> {
    let rank = |l: &str| match l {
        "severe" => 2,
        "elevated" => 1,
        _ => 0,
    };
    levels.into_iter().max_by_key(|l| rank(l))
}

fn percent(fraction: f64) -> f64 {
    (fraction.clamp(0.0, 1.0) * 100.0).round()
}

/// The CPU, Memory and Disk rows; `pressure` is the server's `hostPressure`, when it reports one.
fn rows(snapshot: &Value, pressure: Option<&Value>) -> Vec<Row> {
    let level = |kind: &str| pressure.and_then(|p| p[kind].as_str());
    let bytes = |v: f64| crate::settings::diagnostics::format_bytes(v);
    let cpu = snapshot["cpuUtilization"].as_f64();
    // CPU and storage stalls both slow work down, so the CPU row carries the worse of the two.
    let cpu_level = pressure.and_then(|_| worst([level("cpu").unwrap_or("none"), level("io").unwrap_or("none")]));
    let cpu_count = snapshot["cpuCount"].as_i64().unwrap_or(0);
    let mut out = vec![Row {
        label: "CPU".into(),
        fill: cpu.map(percent),
        tone: tone(cpu_level),
        tick: None,
        value: cpu.map_or_else(|| "Unavailable".into(), |c| format!("{}%", percent(c))),
        help: vec![match cpu_level {
            Some("elevated" | "severe") => "Work waits for a free CPU or for the disk, so agents run slowly.".into(),
            _ if cpu_count == 1 => "1 CPU".into(),
            _ => format!("{cpu_count} CPUs"),
        }],
        muted: true,
    }];
    let total = snapshot["totalMemoryBytes"].as_f64().unwrap_or(0.0);
    let available = snapshot["availableMemoryBytes"].as_f64().unwrap_or(0.0);
    let used = total - available;
    out.push(Row {
        label: "Memory".into(),
        fill: (total > 0.0).then(|| percent(used / total)),
        tone: tone(level("memory")),
        tick: None,
        value: format!("{} / {}", bytes(used), bytes(total)),
        help: vec![match level("memory") {
            None | Some("none") => format!("{} available", bytes(available)),
            _ => "Agents keep waiting while the system frees up memory.".into(),
        }],
        muted: true,
    });
    if let (Some(free), Some(disk)) = (snapshot["diskFreeBytes"].as_f64(), snapshot["diskTotalBytes"].as_f64().filter(|t| *t > 0.0)) {
        out.push(Row {
            label: "Disk".into(),
            fill: Some(percent((disk - free) / disk)),
            tone: tone(level("disk")),
            tick: None,
            value: format!("{} free", bytes(free)),
            help: vec!["Where T3 Code keeps its data and worktrees".into()],
            muted: true,
        });
    }
    out
}

pub(crate) fn view(s: &App, t: &T, divided: bool) -> Option<El> {
    let state = &s.ui.chat.details.machine_load;
    let snapshot = state.fixture.as_ref().or_else(|| state.sample.as_ref().filter(|(env, _)| *env == s.ui.env.active).map(|(_, v)| v))?;
    let pressure = s.state().config.as_ref().map(|c| &c["hostPressure"]).filter(|p| p.is_object());
    super::usage::section(t, "details-machine-load", rows(snapshot, pressure), divided)
}

/// Scene: Machine load and Agent tasks shown, moved above the workspace rows, with a load
/// sample and a task list on the thread.
pub fn scene(s: &mut App) {
    let Some(thread) = super::scene_thread(s) else { return };
    s.client_settings.values.insert("threadDetailsItems".into(), json!({"machineLoad": true, "tasks": true}));
    s.client_settings.values.insert("threadDetailsOrder".into(), json!(["machineLoad", "tasks"]));
    s.ui.chat.details.machine_load.fixture = Some(json!({"cpuUtilization": 0.37, "cpuCount": 10, "totalMemoryBytes": 34_359_738_368u64,
        "availableMemoryBytes": 12_884_901_888u64, "diskFreeBytes": 214_748_364_800u64, "diskTotalBytes": 994_662_584_320u64}));
    if let data::Source::Fixture(state) = &mut s.src
        && let Some(view) = state.thread_views.get_mut(&thread)
    {
        view.projection["plans"] = json!([{"id": "scene-tasks", "kind": "todo_list", "status": "active", "runId": null, "steps": [
            {"id": "1", "text": "Read the settings contract", "status": "completed", "durationMs": 4200},
            {"id": "2", "text": "Port the timeline filter", "status": "running"},
            {"id": "3", "text": "Add a scene", "status": "pending"}
        ]}]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rows_read_the_snapshot_and_carry_pressure_tones() {
        let snapshot = json!({"cpuUtilization": 0.423, "cpuCount": 8, "totalMemoryBytes": 17_179_869_184u64, "availableMemoryBytes": 4_294_967_296u64, "diskFreeBytes": 107_374_182_400u64, "diskTotalBytes": 536_870_912_000u64});
        let calm = rows(&snapshot, None);
        assert_eq!(calm.iter().map(|r| r.label.as_str()).collect::<Vec<_>>(), ["CPU", "Memory", "Disk"]);
        assert_eq!((calm[0].value.as_str(), calm[0].fill, calm[0].tone), ("42%", Some(42.0), Tone::Plain));
        assert_eq!(calm[0].help, ["8 CPUs"]);
        assert_eq!(calm[1].value, "12.0 GB / 16.0 GB");
        assert_eq!(calm[1].help, ["4.00 GB available"]);
        assert_eq!(calm[2].value, "100 GB free");
        let pressure = json!({"cpu": "none", "io": "severe", "memory": "elevated", "disk": "none"});
        let busy = rows(&snapshot, Some(&pressure));
        assert_eq!((busy[0].tone, busy[1].tone, busy[2].tone), (Tone::Error, Tone::Warning, Tone::Plain));
        let bare = rows(&json!({"cpuUtilization": null, "cpuCount": 1, "totalMemoryBytes": 0, "availableMemoryBytes": 0}), None);
        assert_eq!((bare.len(), bare[0].value.as_str(), bare[0].fill), (2, "Unavailable", None));
    }
}
