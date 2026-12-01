//! ThreadDetailsTasks: the agent's latest task list. Collapsed it keeps only the current step;
//! off until "Agent tasks" is shown.

use rune::{Cursor, El, col, icon, row, text};
use serde_json::Value;

use crate::App;
use crate::data::s;
use crate::icons;
use crate::theme::{self, AlphaMul, T};

/// findLatestTaskList: the newest run's todo list that is not superseded, if it has steps.
pub(crate) fn latest(projection: &Value) -> Option<&Value> {
    let ordinal = |run: &str| {
        projection["runs"].as_array().into_iter().flatten().find(|r| s(r, "id") == run).and_then(|r| r["ordinal"].as_i64()).unwrap_or(-1)
    };
    let mut latest: Option<&Value> = None;
    for plan in projection["plans"].as_array().into_iter().flatten() {
        if s(plan, "kind") != "todo_list" || s(plan, "status") == "superseded" {
            continue;
        }
        if latest.is_none_or(|l| ordinal(s(plan, "runId")) >= ordinal(s(l, "runId"))) {
            latest = Some(plan);
        }
    }
    latest.filter(|plan| plan["steps"].as_array().is_some_and(|steps| !steps.is_empty()))
}

/// `formatDuration`.
fn duration(ms: i64) -> String {
    if ms < 1_000 {
        return format!("{}ms", ms.max(1));
    }
    if ms < 10_000 {
        let tenths = (ms as f64 / 100.0).round() / 10.0;
        return format!("{tenths}s");
    }
    let total = (ms as f64 / 1_000.0).round() as i64;
    if total < 60 {
        return format!("{total}s");
    }
    let (hours, minutes, seconds) = (total / 3_600, total % 3_600 / 60, total % 60);
    match (hours, minutes, seconds) {
        (0, m, s) => format!("{m}m {s}s"),
        (h, m, s) if m > 0 => format!("{h}h {m}m {s}s"),
        (h, 0, s) if s > 0 => format!("{h}h {s}s"),
        (h, ..) => format!("{h}h"),
    }
}

fn step_row(t: &T, step: &Value) -> El {
    let status = s(step, "status");
    let (glyph, ink) = match status {
        "completed" => (&icons::CHECK, t.c.success),
        "running" => (&icons::CIRCLE_DOT, t.c.primary),
        _ => (&icons::CIRCLE, t.c.muted_foreground.alpha_mul(0.4)),
    };
    let copy = match status {
        "completed" => t.c.muted_foreground.alpha_mul(0.6),
        "running" => t.c.foreground.alpha_mul(0.9),
        _ => t.c.muted_foreground,
    };
    let spoken = match status {
        "completed" => "Completed",
        "running" => "Running",
        _ => "Pending",
    };
    let mut line = row()
        .w_full()
        .px(10.0)
        .py(4.0)
        .gap(8.0)
        .label(format!("{spoken}: {}", s(step, "text")))
        .child(row().h(16.0).center_y().child(icon(glyph, 14.0).color(ink)))
        .child(text(s(step, "text").to_owned()).font(theme::TEXT_XS).color(copy).wrap().grow(1.0).shrink().min_w(0.0));
    if let Some(ms) = step["durationMs"].as_i64() {
        line = line.child(text(duration(ms)).font(theme::TEXT_3XS.lh(16.0).features("'tnum' 1")).color(t.c.muted_foreground.alpha_mul(0.5)));
    }
    line
}

pub(crate) fn view(s: &App, t: &T, projection: &Value, divided: bool) -> Option<El> {
    let plan = latest(projection)?;
    let steps = plan["steps"].as_array()?;
    let expanded = s.ui.chat.details.tasks_expanded;
    let done = steps.iter().filter(|step| crate::data::s(step, "status") == "completed").count();
    let current = steps.iter().find(|step| crate::data::s(step, "status") == "running").or_else(|| steps.iter().find(|step| crate::data::s(step, "status") == "pending"));
    let count_ink = if done == steps.len() { t.c.success_foreground } else { t.c.muted_foreground };
    let verb = if expanded { "Collapse" } else { "Expand" };
    let toggle = row()
        .key("details-tasks-toggle")
        .h(20.0)
        .px(6.0)
        .gap(4.0)
        .center_y()
        .radius(theme::radius::SM)
        .hover(t.c.accent)
        .cursor(Cursor::Pointer)
        .role("button")
        .expanded(expanded)
        .label(format!("{verb} tasks, {done} of {} completed", steps.len()))
        .child(text(format!("{done}/{}", steps.len())).font(theme::weight(theme::TEXT_2XS, theme::MEDIUM).features("'tnum' 1")).color(count_ink))
        .child(icon(if expanded { &icons::CHEVRON_DOWN } else { &icons::CHEVRON_RIGHT }, 12.0).color(t.c.muted_foreground))
        .on_press(move |s: &mut App| s.ui.chat.details.tasks_expanded = !expanded);
    let mut list = col().key("details-tasks").w_full();
    if !expanded && current.is_none() {
        list = list.child(row().px(10.0).py(4.0).child(text("All done").font(theme::TEXT_XS).color(t.c.muted_foreground.alpha_mul(0.6))));
    }
    let shown: Vec<&Value> = if expanded { steps.iter().collect() } else { current.into_iter().collect() };
    list = list.children(shown.into_iter().map(|step| step_row(t, step)));
    Some(super::section(t, "Tasks", Some(toggle), divided, list.max_h(192.0).scroll(rune::ScrollSpec { stick_bottom: false })))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn the_latest_runs_live_task_list_with_steps_is_shown() {
        let p = json!({
            "runs": [{"id": "r1", "ordinal": 1}, {"id": "r2", "ordinal": 2}],
            "plans": [
                {"id": "new", "kind": "todo_list", "status": "active", "runId": "r2", "steps": [{"id": "a", "text": "A", "status": "running"}]},
                {"id": "old", "kind": "todo_list", "status": "active", "runId": "r1", "steps": [{"id": "b", "text": "B", "status": "pending"}]},
                {"id": "gone", "kind": "todo_list", "status": "superseded", "runId": "r2", "steps": [{"id": "c", "text": "C", "status": "pending"}]},
                {"id": "plan", "kind": "proposed_plan", "status": "active", "runId": "r2"}
            ]
        });
        assert_eq!(latest(&p).map(|plan| s(plan, "id")), Some("new"));
        assert!(latest(&json!({"plans": [{"kind": "todo_list", "steps": []}]})).is_none());
    }

    #[test]
    fn step_durations_read_like_web() {
        assert_eq!(duration(400), "400ms");
        assert_eq!(duration(2_340), "2.3s");
        assert_eq!(duration(42_000), "42s");
        assert_eq!(duration(125_000), "2m 5s");
        assert_eq!(duration(3_600_000), "1h");
        assert_eq!(duration(3_605_000), "1h 5s");
    }
}
