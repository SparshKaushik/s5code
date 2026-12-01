//! ComposerSpeechButton, useDictationShortcut and VoiceInputSession for native drafts.
use super::{act, active_key, asking, draft, drawing, editing_run, env_key, icon_button};
use crate::{
    App, Route, env, icons,
    settings::{self, voice},
    speech,
    theme::{self, T},
};
use rune::{El, Key, KeyEvent, Mods, TextEdit, col, row, text};
use serde_json::{Value, json};
use std::collections::HashSet;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
    mpsc,
};
use std::time::{Duration, Instant};
use unicode_normalization::UnicodeNormalization;

#[derive(Default)]
pub struct Dictation {
    session: Option<Session>,
    press: Option<Press>,
    abandoned: Vec<(String, u64)>,
    scene_recording: bool,
}

struct Session {
    key: String,
    draft_env: String,
    side: Option<String>,
    route: Route,
    destination: Value,
    cleanup: Option<String>,
    options: Value,
    cleanup_options: Value,
    stopped: bool,
    send: Option<(bool, bool)>,
    cancelled: Arc<AtomicBool>,
    phase: Phase,
    streaming: Option<(String, u64)>,
    audio: Option<speech::Recording>,
}

enum Phase {
    Prepare(String, u64),
    Capture(speech::Capture, bool),
    Inference(String, u64),
    Streaming(String, u64),
    Apple(mpsc::Receiver<Result<String, String>>),
    Cleanup(String, u64, String),
    Error(String),
}

struct Press {
    key: Key,
    mods: Mods,
    started: Instant,
    mode: Value,
}

fn can_start(s: &App) -> bool {
    matches!(s.route, Route::Home { .. } | Route::Thread(_))
        && !super::project_required(s)
        && !asking(s)
        && editing_run(s).is_none()
        && crate::chat::can_operate(s)
        && !s.ui.chat.composer.picker.open
}

fn permitted(s: &App, destination: &Value) -> bool {
    if destination["kind"] == "device" {
        return speech::apple_available();
    }
    let Some(env) = destination["environmentId"]
        .as_str()
        .and_then(|id| voice::env_key(s, id))
    else {
        return false;
    };
    settings::permissions::can_on(s, &env, "orchestration:operate")
}

fn matches_target(s: &App, session: &Session) -> bool {
    active_key(s) == session.key && env_key(s) == session.draft_env
}

fn vocabulary(s: &App) -> Value {
    let personal = settings::value(s, "speechCustomWords");
    let source = env::source(s, &env_key(s)).and_then(|src| src.state().config.as_ref());
    let server = source.map(|c| &c["settings"]).unwrap_or(&Value::Null);
    let project = super::ctx(s).project.and_then(|p| p["id"].as_str());
    let project_words = project
        .and_then(|p| server["projectSettingsOverrides"][p].get("speechProjectCustomWords"))
        .unwrap_or(&server["speechProjectCustomWords"]);

    let mut known = HashSet::new();
    let mut entries = Vec::new();
    // Project spellings take precedence over a personal spelling on collision.
    for entry in project_words
        .as_array()
        .into_iter()
        .flatten()
        .chain(personal.as_array().into_iter().flatten())
    {
        let Some(term) = entry["term"]
            .as_str()
            .filter(|term| !term.trim().is_empty())
        else {
            continue;
        };
        if entries.len() == 100
            || !known.insert(term.trim().nfc().collect::<String>().to_lowercase())
        {
            continue;
        }
        let aliases: Vec<_> = entry["aliases"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .filter(|alias| {
                !alias.trim().is_empty()
                    && known.insert(alias.trim().nfc().collect::<String>().to_lowercase())
            })
            .take(8)
            .collect();
        entries.push(json!({"term":term,"aliases":aliases}));
    }
    json!(entries)
}

fn start(s: &mut App) -> bool {
    let destination = voice::destination(s);
    if !can_start(s) || !permitted(s, &destination) {
        return false;
    }
    cancel(s);
    let words = vocabulary(s);
    let name = super::ctx(s)
        .project
        .and_then(|p| p["title"].as_str())
        .unwrap_or("")
        .trim();
    let mut options = json!({
        "speechLanguage": settings::value(s, "speechLanguage"),
        "speechTranslateToEnglish": settings::value(s, "speechTranslateToEnglish"),
        "speechCustomWords": words,
        "speechRemoveFillerWords": settings::value(s, "speechRemoveFillerWords"),
        "speechSilenceFiltering": settings::value(s, "speechSilenceFiltering"),
    });
    if !name.is_empty() && name.chars().count() <= 50 {
        options["speechHints"] = json!([name]);
    }
    let cleanup = voice::cleanup_environment(s);
    let mut cleanup_options = json!({
        "speechCustomWords": words,
        "speechPostProcessingPrompt": settings::value(s, "speechPostProcessingPrompt"),
    });
    if cleanup.is_some() {
        let cue = settings::value(s, "speechCorrectionWord");
        options["speechCorrectionWord"] = cue.clone();
        cleanup_options["speechCorrectionWord"] = cue;
    }
    let phase = if destination["kind"] == "device" {
        capture(s, &destination, &options, None)
    } else {
        let Some(key) = destination["environmentId"]
            .as_str()
            .and_then(|id| voice::env_key(s, id))
        else {
            return false;
        };
        let Some(net) = env::net_of(s, &key) else {
            return false;
        };
        let path = if destination["kind"] == "cloud" {
            "/api/voice/cloud/keys"
        } else {
            "/api/voice/status"
        };
        Phase::Prepare(key, net.http_request("GET", path, Value::Null))
    };
    s.ui.chat.composer.dictation.session = Some(Session {
        key: active_key(s),
        draft_env: env_key(s),
        side: drawing(s),
        route: super::route(s),
        destination,
        cleanup,
        options,
        cleanup_options,
        stopped: false,
        send: None,
        cancelled: Arc::new(AtomicBool::new(false)),
        phase,
        streaming: None,
        audio: None,
    });
    true
}

fn capture(
    s: &App,
    destination: &Value,
    options: &Value,
    stream: Option<s5_net::VoiceStream>,
) -> Phase {
    let order = settings::value(s, "voiceMicrophones");
    let options = (destination["kind"] != "device").then(|| options.clone());
    Phase::Capture(
        speech::Capture::start(order, options, stream, s.ui.panel.waker.clone()),
        false,
    )
}

fn stop(session: &mut Session) {
    session.stopped = true;
    if let Phase::Capture(capture, true) = &session.phase {
        capture.stop();
    }
}

pub fn cancel(s: &mut App) {
    let dictation = &mut s.ui.chat.composer.dictation;
    dictation.press = None;
    if let Some(session) = dictation.session.take() {
        session.cancelled.store(true, Ordering::Release);
        dictation.abandoned.extend(session.streaming);
        match session.phase {
            Phase::Prepare(key, id)
            | Phase::Inference(key, id)
            | Phase::Streaming(key, id)
            | Phase::Cleanup(key, id, _) => dictation.abandoned.push((key, id)),
            _ => {}
        }
    }
}

pub fn blocks_send(s: &App) -> bool {
    s.ui.chat
        .composer
        .dictation
        .session
        .as_ref()
        .is_some_and(|session| {
            matches_target(s, session) && !matches!(session.phase, Phase::Error(_))
        })
}

pub fn intercept_send(s: &mut App, alternate: bool, background: bool) -> bool {
    if !blocks_send(s) {
        return false;
    }
    if let Some(session) = &mut s.ui.chat.composer.dictation.session {
        session.send = Some((alternate, background));
        stop(session);
    }
    true
}

fn transcribe(s: &mut App, session: &mut Session) -> Result<(), String> {
    if voice::destination(s) != session.destination || !permitted(s, &session.destination) {
        return Err("The transcription destination is no longer available.".into());
    }
    match session.audio.as_ref().ok_or("No audio was recorded.")? {
        speech::Recording::Apple(samples) => {
            let samples = samples.clone();
            let language = session.options["speechLanguage"]
                .as_str()
                .unwrap_or("auto")
                .to_owned();
            let cancelled = session.cancelled.clone();
            let wake = s.ui.panel.waker.clone();
            let (tx, rx) = mpsc::channel();
            std::thread::spawn(move || {
                let _ = tx.send(speech::apple_transcribe(&samples, &language, &cancelled));
                if let Some(wake) = wake {
                    wake();
                }
            });
            session.phase = Phase::Apple(rx);
        }
        speech::Recording::Request(bytes) => {
            let env = session.destination["environmentId"]
                .as_str()
                .and_then(|id| voice::env_key(s, id))
                .ok_or("The transcription environment is disconnected.")?;
            let (path, timeout) = match session.destination["provider"].as_str() {
                Some("openai") => ("/api/voice/cloud/openai/transcribe", 130),
                Some("xai") => ("/api/voice/cloud/xai/transcribe", 130),
                Some("openrouter") => ("/api/voice/cloud/openrouter/transcribe", 130),
                _ => ("/api/voice/transcribe", voice::INFERENCE_TIMEOUT),
            };
            let query = session.destination["model"]
                .as_str()
                .map(|model| [("model", model)]);
            let net =
                env::net_of(s, &env).ok_or("The transcription environment is disconnected.")?;
            let id = net.voice_audio(
                path,
                query.as_ref().map_or(&[], |pairs| &pairs[..]),
                timeout,
                bytes.clone(),
                session.cancelled.clone(),
            );
            session.phase = Phase::Inference(env, id);
        }
    }
    Ok(())
}

fn finish(s: &mut App, session: Session, transcript: &str) {
    if transcript.trim().is_empty() {
        return;
    }
    let here = super::within(s, session.side.clone(), || {
        matches_target(s, &session) && can_start(s)
    });
    let drafts = &mut s.ui.chat.composer.drafts;
    // A finished recording must never replace a different draft after a route change.
    let edit = &mut drafts.entry(session.key).or_default().edit;
    insert(edit, transcript.trim());
    if let Some((alternate, background)) = session.send.filter(|_| here) {
        super::acting(s, session.side, |s| {
            super::send_with(s, alternate, background)
        });
    }
}

fn insert(edit: &mut TextEdit, transcript: &str) {
    let (start, end) = edit.range();
    let before = edit.text[..start].chars().next_back();
    let after = edit.text[end..].chars().next();
    let needs_gap = |c: char| !c.is_whitespace();
    let prefix = if before.is_some_and(needs_gap)
        && !transcript.starts_with(['.', ',', '?', '!', ':', ';'])
    {
        " "
    } else {
        ""
    };
    let suffix = if after.is_some_and(|c| needs_gap(c) && !".,?!:;)]}".contains(c)) {
        " "
    } else {
        ""
    };
    edit.insert(&format!("{prefix}{transcript}{suffix}"));
}

fn cleanup(s: &mut App, session: &mut Session, transcript: &str) -> bool {
    let Some(key) = session
        .cleanup
        .as_ref()
        .filter(|key| Some(*key) == voice::cleanup_environment(s).as_ref())
    else {
        return false;
    };
    let context =
        s.ui.chat
            .composer
            .drafts
            .get(&session.key)
            .map(|draft| cleanup_context(&draft.edit))
            .unwrap_or_else(|| json!({"text":"","selection":{"start":0,"end":0}}));
    let Some(net) = env::net_of(s, key) else {
        return false;
    };
    let id = net.voice_cleanup(
        json!({"transcript":transcript,"draft":context,"options":session.cleanup_options}),
        session.cancelled.clone(),
    );
    session.phase = Phase::Cleanup(key.clone(), id, transcript.to_owned());
    true
}

fn cleanup_context(edit: &TextEdit) -> Value {
    let (start, end) = edit.range();
    let left = edit.text[..start]
        .char_indices()
        .rev()
        .nth(1023)
        .map_or(0, |(i, _)| i);
    let take = |value: &str| value.chars().take(1024).collect::<String>();
    let middle = take(&edit.text[start..end]);
    let right = take(&edit.text[end..]);
    let before = &edit.text[left..start];
    let offset = before.encode_utf16().count();
    json!({"text":format!("{before}{middle}{right}"),"selection":{"start":offset,"end":offset + middle.encode_utf16().count()}})
}

fn skip_cleanup(s: &mut App) {
    let dictation = &mut s.ui.chat.composer.dictation;
    let Some(mut session) = dictation.session.take() else {
        return;
    };
    match std::mem::replace(&mut session.phase, Phase::Error(String::new())) {
        Phase::Cleanup(key, id, raw) => {
            session.cancelled.store(true, Ordering::Release);
            dictation.abandoned.push((key, id));
            finish(s, session, &raw);
        }
        phase => {
            session.phase = phase;
            dictation.session = Some(session);
        }
    }
}

fn open_stream(s: &mut App, session: &mut Session, status: &Value) -> Option<s5_net::VoiceStream> {
    let streaming = if status["supportsStreaming"] == true {
        s.client_settings.flag("speechStreaming")
    } else {
        status["supportsBufferedStreaming"] == true
    };
    if session.destination["kind"] != "environment" || !streaming {
        return None;
    }
    let key = voice::env_key(s, session.destination["environmentId"].as_str()?)?;
    let (id, stream) =
        env::net_of(s, &key)?.voice_stream(session.options.clone(), session.cancelled.clone());
    session.streaming = Some((key, id));
    Some(stream)
}

fn ready(destination: &Value, status: &Value) -> Result<(), String> {
    if let Some(provider) = destination["provider"].as_str() {
        return if status[provider] == true {
            Ok(())
        } else {
            Err("Add the provider’s API key in Settings → Voice.".into())
        };
    }
    if status["supported"] != true {
        return Err(status["reason"]
            .as_str()
            .unwrap_or("Speech is unavailable on this environment.")
            .into());
    }
    if status["state"] == "missing-model" {
        return Err("Install a transcription model in Settings → Voice.".into());
    }
    Ok(())
}

fn response(reply: s5_net::Reply) -> Result<String, String> {
    match reply {
        Ok(value) => value["text"]
            .as_str()
            .map(str::to_owned)
            .ok_or_else(|| "The environment returned an invalid transcript.".into()),
        Err(value) => Err(crate::shell::palette::error_message(
            &value,
            "Transcription failed. Try again.",
        )),
    }
}

pub fn poll(s: &mut App) -> bool {
    let mut abandoned = std::mem::take(&mut s.ui.chat.composer.dictation.abandoned);
    abandoned.retain(|(key, id)| {
        voice::take_reply(s, key, *id).is_none() && env::source(s, key).is_some()
    });
    s.ui.chat.composer.dictation.abandoned = abandoned;
    let Some(mut session) = s.ui.chat.composer.dictation.session.take() else {
        return false;
    };
    if voice::destination(s) != session.destination {
        s.ui.chat.composer.dictation.session = Some(session);
        cancel(s);
        return true;
    }
    if let Phase::Cleanup(key, _, _) = &session.phase
        && Some(key.as_str()) != voice::cleanup_environment(s).as_deref()
    {
        s.ui.chat.composer.dictation.session = Some(session);
        skip_cleanup(s);
        return true;
    }
    let mut changed = false;
    let result = match &mut session.phase {
        Phase::Prepare(key, id) => {
            let reply = voice::take_reply(s, key, *id).or_else(|| {
                (!env::connected(s, key))
                    .then(|| Err(json!({"message":"The transcription environment disconnected."})))
            });
            reply.and_then(|reply| {
                changed = true;
                let result = match reply {
                    Err(cause) => Err(crate::shell::palette::error_message(
                        &cause,
                        "Could not open voice input.",
                    )),
                    Ok(value) => ready(&session.destination, &value).map(|()| value),
                };
                match result {
                    Ok(status) => {
                        let stream = open_stream(s, &mut session, &status);
                        session.phase = capture(s, &session.destination, &session.options, stream);
                        None
                    }
                    Err(error) => Some(Err(error)),
                }
            })
        }
        Phase::Capture(capture, recording) => {
            let mut samples = None;
            while let Ok(event) = capture.events.try_recv() {
                changed = true;
                match event {
                    speech::Event::Started => {
                        *recording = true;
                        if session.stopped {
                            capture.stop();
                        }
                    }
                    speech::Event::Finished(result) => samples = Some(result),
                }
            }
            samples.and_then(|result| {
                let result = result.and_then(|recording| {
                    session.audio = Some(recording);
                    if let Some((key, id)) = session.streaming.take() {
                        session.phase = Phase::Streaming(key, id);
                        Ok(())
                    } else {
                        transcribe(s, &mut session)
                    }
                });
                if result.is_err() {
                    s.ui.chat
                        .composer
                        .dictation
                        .abandoned
                        .extend(session.streaming.take());
                }
                result.err().map(Err)
            })
        }
        Phase::Inference(key, id) => voice::take_reply(s, key, *id).map(response).or_else(|| {
            env::source(s, key)
                .is_none()
                .then(|| Err("The transcription environment disconnected.".into()))
        }),
        Phase::Streaming(key, id) => {
            let reply = voice::take_reply(s, key, *id).map(response).or_else(|| {
                env::source(s, key)
                    .is_none()
                    .then(|| Err("The transcription environment disconnected.".into()))
            });
            reply.and_then(|result| {
                changed = true;
                match result {
                    Ok(text) if !text.trim().is_empty() => Some(Ok(text)),
                    _ => transcribe(s, &mut session).err().map(Err),
                }
            })
        }
        Phase::Apple(rx) => rx.try_recv().ok(),
        Phase::Cleanup(key, id, raw) => {
            let result = voice::take_reply(s, key, *id).map(response).or_else(|| {
                env::source(s, key)
                    .is_none()
                    .then(|| Err("The cleanup environment disconnected.".into()))
            });
            if let Some(result) = result {
                let transcript = match result {
                    Ok(text)
                        if Some(key.as_str()) == voice::cleanup_environment(s).as_deref()
                            && !text.trim().is_empty() =>
                    {
                        text
                    }
                    Err(error) => {
                        crate::shell::palette::toast(s, "Transcript cleanup failed", Some(&error));
                        raw.clone()
                    }
                    _ => raw.clone(),
                };
                finish(s, session, &transcript);
                return true;
            }
            None
        }
        Phase::Error(_) => None,
    };
    if let Some(result) = result {
        changed = true;
        match result {
            Ok(transcript) if transcript.trim().is_empty() => {
                session.phase = Phase::Error("No speech was recognized.".into())
            }
            Ok(transcript) => {
                if !cleanup(s, &mut session, &transcript) {
                    finish(s, session, &transcript);
                    return true;
                }
                session.audio = None;
            }
            Err(error) => session.phase = Phase::Error(error),
        }
    }
    s.ui.chat.composer.dictation.session = Some(session);
    changed
}

fn toggle(s: &mut App) -> bool {
    let Some(mut session) = s.ui.chat.composer.dictation.session.take() else {
        return start(s);
    };
    match session.phase {
        Phase::Prepare(..) | Phase::Capture(..) => stop(&mut session),
        Phase::Error(_) if matches_target(s, &session) && session.audio.is_some() => {
            if let Err(error) = transcribe(s, &mut session) {
                session.phase = Phase::Error(error);
            }
        }
        Phase::Error(_) => return start(s),
        _ => {}
    }
    s.ui.chat.composer.dictation.session = Some(session);
    true
}

pub fn on_key(s: &mut App, e: &KeyEvent, repeat: bool) -> bool {
    if e.key == Key::Escape && s.ui.chat.composer.dictation.session.is_some() {
        cancel(s);
        return true;
    }
    if !crate::panel::shortcut(s, e, "composer.dictation") {
        return false;
    }
    if !can_start(s) && s.ui.chat.composer.dictation.session.is_none() {
        return false;
    }
    if repeat || s.ui.chat.composer.dictation.press.is_some() {
        return true;
    }
    let was_idle = s
        .ui
        .chat
        .composer
        .dictation
        .session
        .as_ref()
        .is_none_or(|session| matches!(session.phase, Phase::Error(_)) && session.audio.is_none());
    if !toggle(s) {
        return false;
    }
    if was_idle {
        s.ui.chat.composer.dictation.press = Some(Press {
            key: e.key.clone(),
            mods: e.mods,
            started: Instant::now(),
            mode: settings::value(s, "voiceShortcutMode"),
        });
    }
    true
}

fn ends_on_release(mode: &Value, elapsed: Duration) -> bool {
    mode == "hold" || (mode == "auto" && elapsed >= Duration::from_millis(300))
}

fn released_key(pressed: &Key, released: &Key) -> bool {
    fn letter(key: &Key) -> Option<char> {
        match key {
            Key::Command(c) => Some(*c),
            Key::Text(text) if text.chars().count() == 1 => text.chars().next(),
            _ => None,
        }
        .map(|c| c.to_ascii_lowercase())
    }
    pressed == released
        || letter(pressed)
            .zip(letter(released))
            .is_some_and(|(a, b)| a == b)
}

pub fn on_key_up(s: &mut App, e: &KeyEvent) -> bool {
    let Some(press) = s.ui.chat.composer.dictation.press.as_ref() else {
        return false;
    };
    if !released_key(&press.key, &e.key) && !matches!(e.key, Key::Modifier { .. }) {
        return false;
    }
    if matches!(e.key, Key::Modifier { .. }) && e.mods == press.mods {
        return false;
    }
    release(s);
    true
}

pub fn release(s: &mut App) {
    let dictation = &mut s.ui.chat.composer.dictation;
    if let Some(press) = dictation.press.take()
        && ends_on_release(&press.mode, press.started.elapsed())
        && let Some(session) = &mut dictation.session
    {
        stop(session);
    }
}

pub fn button(s: &App, t: &T) -> Option<El> {
    let dictation = &s.ui.chat.composer.dictation;
    let session = dictation
        .session
        .as_ref()
        .filter(|session| matches_target(s, session));
    if dictation.scene_recording {
        return Some(recording_button(s, t));
    }
    match session.map(|s| &s.phase) {
        Some(Phase::Capture(_, true)) if !session.is_some_and(|s| s.stopped) => {
            Some(recording_button(s, t))
        }
        Some(Phase::Error(_)) => Some(
            icon_button(t, &speech::MIC, "Retry dictation", false, t.c.destructive).on_press(act(
                s,
                |s| {
                    toggle(s);
                },
            )),
        ),
        Some(_) => Some(
            icon_button(
                t,
                &icons::X,
                "Cancel dictation",
                false,
                t.c.muted_foreground,
            )
            .on_press(cancel),
        ),
        None if can_start(s) && dictation.session.is_none() && !voice::destination(s).is_null() => {
            let shortcut = crate::shell::palette::shortcut_label(s, "composer.dictation");
            let help = if shortcut.is_empty() {
                "Start dictation".into()
            } else {
                format!("Start dictation · {shortcut}")
            };
            Some(
                icon_button(
                    t,
                    &speech::MIC,
                    "Start dictation",
                    false,
                    t.c.muted_foreground,
                )
                .key("composer-dictation")
                .help(help)
                .on_press(act(s, |s| {
                    if !start(s) {
                        crate::shell::palette::toast(
                            s,
                            "Voice input unavailable",
                            Some("Check the transcription destination in Settings → Voice."),
                        );
                    }
                })),
            )
        }
        _ => None,
    }
}

fn recording_button(s: &App, t: &T) -> El {
    icon_button(t, &icons::SQUARE, "Stop dictation", false, t.c.destructive)
        .key("composer-dictation-stop")
        .on_press(act(s, |s| {
            toggle(s);
        }))
}

fn status(session: &Session) -> &str {
    match &session.phase {
        Phase::Prepare(..) => "Preparing voice input…",
        Phase::Capture(_, _) if session.stopped => "Stopping recording…",
        Phase::Capture(_, false) => "Opening microphone…",
        Phase::Capture(_, true) => "Recording",
        Phase::Inference(..) | Phase::Streaming(..) | Phase::Apple(_) => "Transcribing…",
        Phase::Cleanup(..) => "Cleaning up transcript…",
        Phase::Error(error) => error,
    }
}

pub fn indicator(s: &App, t: &T) -> Option<El> {
    let dictation = &s.ui.chat.composer.dictation;
    if dictation.scene_recording {
        return Some(indicator_row(t, "Recording"));
    }
    let session = dictation
        .session
        .as_ref()
        .filter(|session| matches_target(s, session))?;
    Some(session_indicator(t, session))
}

fn indicator_row(t: &T, label: &str) -> El {
    row()
        .w_full()
        .px(16.0)
        .pt(8.0)
        .gap(8.0)
        .center_y()
        .role("status")
        .child(
            text(label)
                .font(theme::TEXT_SM)
                .color(t.c.foreground)
                .wrap()
                .grow(1.0),
        )
        .child(crate::settings::controls::button("Cancel", t).on_press(cancel))
}

fn session_indicator(t: &T, session: &Session) -> El {
    let line = indicator_row(t, status(session));
    if matches!(session.phase, Phase::Cleanup(..)) {
        return line
            .child(crate::settings::controls::button("Skip cleanup", t).on_press(skip_cleanup));
    }
    line
}

pub fn global(s: &App, t: &T) -> Option<El> {
    let session = s.ui.chat.composer.dictation.session.as_ref()?;
    let visible = matches!(s.route, Route::Thread(_) | Route::Home { .. })
        && (session.side.is_none() || crate::chat::side::open_beside(s) == session.side.as_deref())
        && super::within(s, session.side.clone(), || matches_target(s, session));
    if visible {
        return None;
    }
    let route = session.route.clone();
    let draft_env = session.draft_env.clone();
    let mut actions = row().px(16.0).pt(8.0).center_y().gap(8.0).child(
        crate::settings::controls::button("Return to draft", t).on_press(move |s: &mut App| {
            s.navigate_in(route.clone(), Some(&draft_env));
        }),
    );
    if matches!(session.phase, Phase::Capture(_, true)) && !session.stopped {
        actions = actions.child(
            crate::settings::controls::button("Stop dictation", t).on_press(|s: &mut App| {
                if let Some(session) = &mut s.ui.chat.composer.dictation.session {
                    stop(session);
                }
            }),
        );
    }
    Some(
        col()
            .w(330.0)
            .pin(None, Some(16.0), None, Some(16.0))
            .pb(8.0)
            .radius(12.0)
            .border(1.0, t.c.border)
            .fill(t.c.background)
            .child(session_indicator(t, session))
            .child(actions),
    )
}

pub fn scene(s: &mut App) {
    s.ui.chat.composer.dictation.scene_recording = true;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hold_and_auto_release_keep_tap_and_hold_distinct() {
        let elapsed = Duration::from_millis;
        assert!(ends_on_release(&json!("hold"), elapsed(50)));
        assert!(!ends_on_release(&json!("auto"), elapsed(299)));
        assert!(ends_on_release(&json!("auto"), elapsed(300)));
        assert!(!ends_on_release(&json!("toggle"), elapsed(500)));
        assert!(released_key(&Key::Command('d'), &Key::Text("D".into())));
        assert!(!released_key(&Key::Command('d'), &Key::Text("e".into())));
    }

    #[test]
    fn rejects_unready_destinations_before_opening_the_microphone() {
        let environment = json!({"kind":"environment"});
        assert!(
            ready(
                &environment,
                &json!({"supported":true,"state":"missing-model"})
            )
            .is_err()
        );
        assert!(ready(&environment, &json!({"supported":true,"state":"ready"})).is_ok());
        let cloud = json!({"kind":"cloud","provider":"openai"});
        assert!(ready(&cloud, &json!({"openai":false,"xai":true})).is_err());
        assert!(ready(&cloud, &json!({"openai":true})).is_ok());
    }

    #[test]
    fn transcript_returns_to_the_original_draft_after_navigation() {
        let mut app = App::new();
        app.route = Route::Thread("other-thread".into());
        super::super::set_text(&mut app, "Other prompt");
        let target = Session {
            key: "original-thread".into(),
            draft_env: env_key(&app),
            side: None,
            route: Route::Thread("original-thread".into()),
            destination: Value::Null,
            cleanup: None,
            options: Value::Null,
            cleanup_options: Value::Null,
            stopped: true,
            send: Some((false, false)),
            cancelled: Arc::new(AtomicBool::new(false)),
            phase: Phase::Error(String::new()),
            streaming: None,
            audio: None,
        };
        finish(&mut app, target, "Draft transcript");
        assert_eq!(
            app.ui.chat.composer.drafts["original-thread"].edit.text,
            "Draft transcript"
        );
        assert_eq!(super::super::draft(&app).unwrap().edit.text, "Other prompt");
    }

    #[test]
    fn insert_replaces_selection_without_disturbing_neighboring_text() {
        let mut edit = TextEdit::new("Héllo old, world");
        edit.set_selection("Héllo ".len(), "Héllo old".len());
        assert_eq!(
            cleanup_context(&edit)["selection"],
            json!({"start":6,"end":9})
        );
        insert(&mut edit, "new");
        assert_eq!(edit.text, "Héllo new, world");
        assert_eq!(edit.focus, "Héllo new".len());
    }
}
