//! startDocumentTitle: the native window title names the open thread and its project. With
//! `screenReaderWindowTitle` on it leads with the thread's status and name, which a screen reader
//! reads first on Alt+Tab.

use rune::Tx;

use crate::shell::sidebar::logic::{self, Status, Thread};
use crate::{App, Route};

pub const APP_NAME: &str = "S5 Code";

#[derive(Default)]
pub struct Ui {
    /// The title last set, so an unchanged one is not set again each poll.
    last: Option<String>,
}

/// `resolveWindowTitleThreadStatus`: what the title says the thread is doing, if anything.
/// A guest waiting doesn't hide that the agent is still working.
fn thread_status(mut thread: Thread) -> Option<&'static str> {
    thread.guests = 0;
    let running = thread.runtime.as_ref().is_some_and(|r| r.status == "running");
    match logic::status(&thread) {
        Status::Approval => Some("Needs approval"),
        Status::Input => Some("Needs your input"),
        Status::Working => Some("Working"),
        // Waiting on a child thread is still this turn, so it must not read as finished.
        Status::Waiting if running => Some("Working"),
        _ => None,
    }
}

/// `resolveWindowTitle` on desktop: `project / thread`, or with the screen reader title
/// `status: thread - project`.
fn resolve(project: &str, thread: &str, screen_reader: Option<Option<&str>>) -> String {
    let (project, thread) = (project.trim(), thread.trim());
    let status = screen_reader.flatten();
    if thread.is_empty() {
        return status.map_or_else(|| APP_NAME.to_owned(), |status| format!("{status}: {APP_NAME}"));
    }
    let context = match (project.is_empty(), screen_reader.is_some()) {
        (true, _) => thread.to_owned(),
        (false, true) => format!("{thread} - {project}"),
        (false, false) => format!("{project} / {thread}"),
    };
    status.map_or(context.clone(), |status| format!("{status}: {context}"))
}

fn title(s: &App) -> String {
    let Route::Thread(id) = s.frame_route() else { return APP_NAME.to_owned() };
    let state = s.state();
    let Some(shell) = state.threads.iter().find(|t| crate::data::s(t, "id") == id) else { return APP_NAME.to_owned() };
    let thread = Thread::from_shell(shell);
    let project = state.projects.iter().find(|p| crate::data::s(p, "id") == thread.project_id).map(|p| crate::data::s(p, "title")).unwrap_or("");
    let screen_reader = crate::settings::value(s, "screenReaderWindowTitle") == true;
    let name = thread.title.clone();
    resolve(project, &name, screen_reader.then(|| thread_status(thread)))
}

pub fn poll(s: &mut App, tx: &mut Tx) {
    let next = title(s);
    if s.ui.shell.title.last.as_deref() != Some(next.as_str()) {
        tx.set_title(next.clone());
        s.ui.shell.title.last = Some(next);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_title_names_the_thread_and_leads_with_its_status_for_screen_readers() {
        assert_eq!(resolve("", "", None), "S5 Code");
        assert_eq!(resolve("web", "Fix login", None), "web / Fix login");
        assert_eq!(resolve("", "Fix login", None), "Fix login");
        assert_eq!(resolve("web", "Fix login", Some(None)), "Fix login - web");
        assert_eq!(resolve("web", "Fix login", Some(Some("Needs approval"))), "Needs approval: Fix login - web");
        assert_eq!(resolve("web", " ", Some(Some("Working"))), "Working: S5 Code");
    }
}
