//! Desktop notifications and Unity launcher counts on the user's D-Bus session.

use std::collections::HashMap;
use std::sync::{OnceLock, mpsc};
use std::time::Duration;

use futures_util::StreamExt;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use zbus::{Connection, Message, Proxy, Variant};

const NOTIFICATIONS: &str = "org.freedesktop.Notifications";
const NOTIFICATION_PATH: &str = "/org/freedesktop/Notifications";
const CALL_TIMEOUT: Duration = Duration::from_secs(2);

enum Command {
    Post { title: String, body: String, thread: String },
    Withdraw(Vec<String>),
    Badge(usize),
    Shutdown(mpsc::Sender<()>),
}

static QUEUE: OnceLock<UnboundedSender<Command>> = OnceLock::new();

fn send(command: Command) {
    let queue = QUEUE.get_or_init(|| {
        let (sender, receiver) = unbounded_channel();
        std::thread::spawn(move || {
            if let Ok(runtime) = tokio::runtime::Builder::new_current_thread().enable_all().build() {
                runtime.block_on(serve(receiver));
            }
        });
        sender
    });
    let _ = queue.send(command);
}

pub(super) fn notify(title: &str, body: &str, thread: &str) {
    send(Command::Post { title: title.into(), body: body.into(), thread: thread.into() });
}

pub(super) fn withdraw(threads: &[String]) {
    if !threads.is_empty() {
        send(Command::Withdraw(threads.to_vec()));
    }
}

pub(super) fn set_badge(count: usize) {
    send(Command::Badge(count));
}

pub(super) fn shutdown() {
    let Some(queue) = QUEUE.get() else { return };
    let (done, complete) = mpsc::channel();
    if queue.send(Command::Shutdown(done)).is_ok() {
        let _ = complete.recv_timeout(CALL_TIMEOUT);
    }
}

#[derive(Default)]
struct Shown(HashMap<String, u32>);

impl Shown {
    fn replacement(&self, thread: &str) -> u32 {
        self.0.get(thread).copied().unwrap_or(0)
    }

    fn record(&mut self, thread: String, id: u32) {
        self.0.retain(|_, assigned| *assigned != id);
        self.0.insert(thread, id);
    }

    fn take_id(&mut self, id: u32) -> Option<String> {
        let thread = self.0.iter().find_map(|(thread, &shown)| (shown == id).then(|| thread.clone()))?;
        self.0.remove(&thread);
        Some(thread)
    }

    fn withdraw(&mut self, threads: &[String]) -> Vec<u32> {
        threads.iter().filter_map(|thread| self.0.remove(thread)).collect()
    }
}

fn signal(shown: &mut Shown, signal: &Message) {
    let header = signal.header();
    match header.member().map(|member| member.as_str()) {
        Some("ActionInvoked") => {
            if let Ok((id, "default")) = signal.body().deserialize::<(u32, &str)>()
                && let Some(thread) = shown.take_id(id)
            {
                super::clicked(thread);
            }
        }
        Some("NotificationClosed") => {
            if let Ok((id, _)) = signal.body().deserialize::<(u32, u32)>() {
                shown.take_id(id);
            }
        }
        _ => {}
    }
}

async fn serve(mut commands: UnboundedReceiver<Command>) {
    let Ok(Ok(connection)) = tokio::time::timeout(CALL_TIMEOUT, Connection::session()).await else { return };
    let Ok(proxy) = Proxy::new(&connection, NOTIFICATIONS, NOTIFICATION_PATH, NOTIFICATIONS).await else { return };
    let Ok(mut signals) = proxy.receive_all_signals().await else { return };
    let Ok(mut owner) = proxy.receive_owner_changed().await else { return };
    let mut shown = Shown::default();
    let mut body_markup = supports_markup(&proxy).await;
    loop {
        tokio::select! {
            biased;
            changed = owner.next() => match changed {
                Some(_) => {
                    shown = Shown::default();
                    body_markup = supports_markup(&proxy).await;
                }
                None => break,
            },
            command = commands.recv() => match command {
                Some(Command::Post { title, body, thread }) => {
                    let id = shown.replacement(&thread);
                    if let Some(id) = post(&proxy, id, &title, &body, body_markup).await {
                        shown.record(thread, id);
                    }
                }
                Some(Command::Withdraw(threads)) => {
                    for id in shown.withdraw(&threads) {
                        let _ = tokio::time::timeout(CALL_TIMEOUT, proxy.call::<_, _, ()>("CloseNotification", &(id,))).await;
                    }
                }
                Some(Command::Badge(count)) => emit_badge(&connection, count).await,
                Some(Command::Shutdown(done)) => {
                    emit_badge(&connection, 0).await;
                    let _ = done.send(());
                    break;
                }
                None => break,
            },
            event = signals.next() => match event {
                Some(event) => signal(&mut shown, &event),
                None => break,
            },
        }
    }
}

async fn supports_markup(proxy: &Proxy<'_>) -> bool {
    tokio::time::timeout(CALL_TIMEOUT, proxy.call::<_, _, Vec<String>>("GetCapabilities", &())).await
        .is_ok_and(|result| result.is_ok_and(|caps| caps.iter().any(|cap| cap == "body-markup")))
}

async fn post(proxy: &Proxy<'_>, replace: u32, title: &str, body: &str, body_markup: bool) -> Option<u32> {
    let encoded;
    let body = if body_markup {
        encoded = body.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;");
        &encoded
    } else {
        body
    };
    let hints = HashMap::from([
        ("desktop-entry", Variant::from(crate::APP_ID)),
        ("suppress-sound", Variant::from(true)),
    ]);
    let action = ["default", "Open"];
    let arguments = ("S5 Code", replace, "", title, body, &action[..], hints, -1_i32);
    tokio::time::timeout(CALL_TIMEOUT, proxy.call("Notify", &arguments)).await.ok()?.ok()
}

fn badge(count: usize) -> (String, HashMap<&'static str, Variant<'static>>) {
    let properties = HashMap::from([
        ("count", Variant::from(count as i64)),
        ("count-visible", Variant::from(count > 0)),
    ]);
    (format!("application://{}.desktop", crate::APP_ID), properties)
}

async fn emit_badge(connection: &Connection, count: usize) {
    let _ = tokio::time::timeout(
        CALL_TIMEOUT,
        connection.emit_signal(
            None::<&str>,
            "/com/canonical/unity/launcherentry/s5code",
            "com.canonical.Unity.LauncherEntry",
            "Update",
            &badge(count),
        ),
    ).await;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_launcher_counts_unread_threads_and_hides_zero() {
        let (uri, properties) = badge(3);
        assert_eq!(uri, format!("application://{}.desktop", crate::APP_ID));
        assert_eq!(properties["count"], Variant::from(3_i64));
        assert_eq!(properties["count-visible"], Variant::from(true));
        assert_eq!(badge(0).1["count-visible"], Variant::from(false));
    }

    #[test]
    fn replacing_or_withdrawing_a_notification_retires_its_old_click_target() {
        let mut shown = Shown::default();
        assert_eq!(shown.replacement("t1"), 0);
        shown.record("t1".into(), 7);
        shown.record("t2".into(), 9);
        assert_eq!(shown.replacement("t1"), 7);
        shown.record("t1".into(), 8);
        assert!(shown.take_id(7).is_none());
        assert_eq!(shown.withdraw(&["t1".into()]), [8]);
        assert!(shown.take_id(8).is_none());
        assert_eq!(shown.take_id(9).as_deref(), Some("t2"));
    }
}
