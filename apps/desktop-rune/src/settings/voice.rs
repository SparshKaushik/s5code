//! The native VoiceSettingsPanel, including the device-local audio and cleanup choices.
use super::{controls as c, permissions};
use crate::{
    App, Route, env,
    theme::{self, T},
};
use rune::{El, TextEdit, col, el, row, text};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::sync::mpsc;
use unicode_normalization::UnicodeNormalization;

const DESTINATION: &str = "runeVoiceDestination";
const CLEANUP: &str = "runeVoiceCleanup";
const PROVIDERS: [(&str, &str); 3] = [
    ("openai", "OpenAI"),
    ("xai", "xAI"),
    ("openrouter", "OpenRouter"),
];
const OPERATE: &str = "orchestration:operate";
pub const INFERENCE_TIMEOUT: u64 = 30 * 60;

#[derive(Default)]
pub struct Ui {
    env: Option<String>,
    connected: bool,
    pending: Vec<(String, u64, Query)>,
    models: Value,
    cloud_keys: Value,
    cloud_models: Value,
    status: Value,
    error: Option<String>,
    download: Option<String>,
    key_edits: HashMap<String, TextEdit>,
    devices: Vec<Value>,
    scan: Option<mpsc::Receiver<Vec<Value>>>,
}

enum Query {
    Models,
    Status,
    Keys,
    CloudModels,
    Download(String),
    Select,
    Mutation,
}

pub fn destination(s: &App) -> Value {
    super::value(s, DESTINATION)
}

pub fn cleanup_environment(s: &App) -> Option<String> {
    let value = super::value(s, CLEANUP);
    let key = env_key(s, value.as_str()?)?;
    permissions::can_on(s, &key, OPERATE).then_some(key)
}

pub fn env_key(s: &App, id: &str) -> Option<String> {
    env::keys(s)
        .into_iter()
        .find(|key| env::connected(s, key) && env::environment_id(s, key).as_deref() == Some(id))
}

fn request(s: &mut App, method: &str, path: &str, payload: Value, query: Query) {
    let env = permissions::target(s);
    let seconds = if matches!(query, Query::Download(_)) {
        INFERENCE_TIMEOUT
    } else {
        30
    };
    if let Some(net) = env::net_of(s, &env) {
        let id = net.voice_request(method, path, &[], seconds, payload);
        s.ui.settings.voice.pending.push((env, id, query));
    }
}

fn refresh(s: &mut App) {
    request(s, "GET", "/api/voice/status", Value::Null, Query::Status);
    request(s, "GET", "/api/voice/models", Value::Null, Query::Models);
    request(s, "GET", "/api/voice/cloud/keys", Value::Null, Query::Keys);
    request(
        s,
        "GET",
        "/api/voice/cloud/openrouter/models",
        Value::Null,
        Query::CloudModels,
    );
}

fn scan(s: &mut App) {
    let (tx, rx) = mpsc::channel();
    let wake = s.ui.panel.waker.clone();
    s.ui.settings.voice.scan = Some(rx);
    std::thread::spawn(move || {
        let _ = tx.send(crate::speech::microphones());
        if let Some(wake) = wake {
            wake();
        }
    });
}

pub fn poll(s: &mut App) -> bool {
    let open = matches!(&s.route, Route::Settings(page) if page == "voice");
    let changed_scope = open && s.ui.settings.voice.env.as_ref() != Some(&permissions::target(s));
    let connected = open && env::connected(s, &permissions::target(s));
    let refresh_connected = connected && !s.ui.settings.voice.connected;
    s.ui.settings.voice.connected = connected;
    if changed_scope {
        let target = permissions::target(s);
        let voice = &mut s.ui.settings.voice;
        let pending = std::mem::take(&mut voice.pending);
        *voice = Ui {
            env: Some(target),
            connected,
            pending,
            ..Ui::default()
        };
        let active_model = super::value(s, "speechModelId");
        s.ui.settings
            .form
            .insert("form.voiceModel".into(), active_model);
        scan(s);
        if connected {
            refresh(s);
        }
    } else if refresh_connected {
        refresh(s);
    } else if !open {
        s.ui.settings.voice.env = None;
        s.ui.settings.voice.key_edits.clear();
    }
    let mut changed = changed_scope;
    let voice = &mut s.ui.settings.voice;
    if let Some(devices) = voice.scan.as_ref().and_then(|rx| rx.try_recv().ok()) {
        voice.devices = devices;
        voice.scan = None;
        changed = true;
    }
    let mut pending = std::mem::take(&mut voice.pending);
    pending.retain(|(env, id, query)| {
        let Some(reply) = take_reply(s, env, *id) else {
            return env::source(s, env).is_some();
        };
        if s.ui.settings.voice.env.as_ref() != Some(env) {
            return false;
        }
        changed = true;
        let voice = &mut s.ui.settings.voice;
        match query {
            Query::Status => voice.status = reply.unwrap_or_default(),
            Query::Keys => voice.cloud_keys = reply.unwrap_or_default(),
            Query::CloudModels => voice.cloud_models = reply.unwrap_or_default(),
            Query::Models => voice.models = reply.unwrap_or_default(),
            Query::Download(model) => {
                voice.download = None;
                match reply {
                    Ok(result) => {
                        let install = result["cancelled"] != true
                            && result["models"]
                                .as_array()
                                .into_iter()
                                .flatten()
                                .any(|item| {
                                    item["id"] == model.as_str()
                                        && item["state"] == "installed"
                                        && item["active"] != true
                                });
                        voice.models = result;
                        if install {
                            model_action(s, "select", model, Query::Select);
                        }
                    }
                    Err(cause) => voice.error = Some(failure(&cause)),
                }
            }
            Query::Select | Query::Mutation => {
                if let Err(cause) = reply {
                    voice.error = Some(failure(&cause));
                }
                refresh(s);
            }
        }
        false
    });
    s.ui.settings.voice.pending.extend(pending);
    changed
}

pub fn take_reply(s: &mut App, key: &str, id: u64) -> Option<s5_net::Reply> {
    s.src
        .net()
        .and_then(|net| net.take_reply(id))
        .or_else(|| env::net_of(s, key)?.take_reply(id))
}

fn failure(cause: &Value) -> String {
    crate::shell::palette::error_message(cause, "The voice request failed. Try again.")
}

pub fn update_model_setting(s: &mut App, key: &str, value: Value) {
    if permissions::row_lock(s, key).is_some() || s.ui.settings.project.is_some() {
        return;
    }
    let (path, field) = if key == "speechAcceleration" {
        ("/api/voice/acceleration", "acceleration")
    } else {
        ("/api/voice/model-unload-timeout", "timeout")
    };
    request(s, "POST", path, json!({field:value}), Query::Mutation);
}

fn model_action(s: &mut App, action: &str, model: &str, query: Query) {
    if permissions::row_lock(s, "speechModelId").is_some() || s.ui.settings.project.is_some() {
        return;
    }
    s.ui.settings.voice.error = None;
    if matches!(query, Query::Download(_)) {
        s.ui.settings.voice.download = Some(model.into());
    }
    request(
        s,
        "POST",
        &format!("/api/voice/models/{action}"),
        json!({"modelId":model}),
        query,
    );
}

fn destinations(s: &App) -> Vec<(Value, String)> {
    let mut options = vec![(Value::Null, "Off".into())];
    if crate::speech::apple_available() {
        options.push((json!({"kind":"device"}), "This Mac (Apple Speech)".into()));
    }
    for key in env::keys(s) {
        if !env::connected(s, &key) || !permissions::can_on(s, &key, OPERATE) {
            continue;
        }
        let Some(id) = env::environment_id(s, &key) else {
            continue;
        };
        let label = env::label(s, &key);
        options.push((
            json!({"kind":"environment","environmentId":id}),
            label.clone(),
        ));
        if s.ui.settings.voice.env.as_ref() != Some(&key) {
            continue;
        }
        let voice = &s.ui.settings.voice;
        for (provider, name) in PROVIDERS {
            if voice.cloud_keys[provider] != true {
                continue;
            }
            if provider == "openrouter" {
                for model in voice.cloud_models["models"]
                    .as_array()
                    .into_iter()
                    .flatten()
                {
                    options.push((json!({"kind":"cloud","environmentId":id,"provider":provider,"model":model["id"]}),
                        format!("OpenRouter · {} via {label}", model["name"].as_str().unwrap_or("Model"))));
                }
            } else {
                options.push((
                    json!({"kind":"cloud","environmentId":id,"provider":provider}),
                    format!("{name} via {label}"),
                ));
            }
        }
    }
    let current = destination(s);
    if !options.iter().any(|(value, _)| *value == current) {
        options.push((current, "Chosen destination".into()));
    }
    options
}

fn microphone_options(s: &App) -> Vec<(Value, String)> {
    let saved = super::value(s, "voiceMicrophones");
    let mut entries = s.ui.settings.voice.devices.clone();
    if entries.is_empty() {
        entries.push(json!({"kind":"default"}));
    }
    // Preserve other clients' entries when changing Rune's preferred device.
    entries
        .into_iter()
        .map(|entry| {
            let label = entry["label"]
                .as_str()
                .unwrap_or("System default")
                .to_owned();
            let order: Vec<_> = std::iter::once(entry.clone())
                .chain(
                    saved
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter(|value| **value != entry)
                        .cloned(),
                )
                .collect();
            (json!(order), label)
        })
        .collect()
}

fn key_controls(s: &App, t: &T) -> El {
    let mut body = col().w_full().gap(8.0).pt(8.0).pb(8.0);
    if permissions::row_lock(s, "cloudSpeechCredentials").is_some()
        || s.ui.settings.project.is_some()
    {
        return body;
    }
    for (provider, label) in PROVIDERS {
        let edit =
            s.ui.settings
                .voice
                .key_edits
                .get(provider)
                .cloned()
                .unwrap_or_else(|| TextEdit::new("").secure());
        let configured = s.ui.settings.voice.cloud_keys[provider] == true;
        let input = rune::text_input(&edit, theme::TEXT_SM)
            .key(format!("voice-key-{provider}"))
            .label(format!("{label} API key"))
            .secure()
            .single_line()
            .grow(1.0)
            .min_w(0.0)
            .h(28.0)
            .px(8.0)
            .border(1.0, t.c.input)
            .radius(6.0)
            .color(t.c.foreground)
            .placeholder(
                if configured { "Key saved" } else { "API key" },
                t.c.muted_foreground,
            )
            .on_edit(move |s: &mut App| {
                s.ui.settings
                    .voice
                    .key_edits
                    .entry(provider.into())
                    .or_insert_with(|| edit.clone())
            })
            .on_submit(move |s: &mut App, _| set_key(s, provider, false));
        let mut entry = row()
            .w_full()
            .center_y()
            .gap(8.0)
            .child(text(label).font(theme::TEXT_SM).w(80.0))
            .child(input)
            .child(
                c::button("Save key", t).on_press(move |s: &mut App| set_key(s, provider, false)),
            );
        if configured {
            entry = entry.child(
                c::button("Remove", t).on_press(move |s: &mut App| set_key(s, provider, true)),
            );
        }
        body = body.child(entry);
    }
    body
}

fn set_key(s: &mut App, provider: &str, remove: bool) {
    if permissions::row_lock(s, "cloudSpeechCredentials").is_some()
        || s.ui.settings.project.is_some()
    {
        return;
    }
    let credential = if remove {
        Value::Null
    } else {
        let Some(edit) = s.ui.settings.voice.key_edits.get_mut(provider) else {
            return;
        };
        let key = edit.text.trim().to_owned();
        if key.is_empty() {
            return;
        }
        edit.replace_text("");
        json!(key)
    };
    s.ui.settings.voice.error = None;
    request(
        s,
        "POST",
        &format!("/api/voice/cloud/{provider}/key"),
        json!({"key":credential}),
        Query::Mutation,
    );
}

pub fn control(s: &App, t: &T, kind: &str, key: &str) -> (El, Option<El>) {
    let voice = &s.ui.settings.voice;
    let error = || {
        voice.error.as_ref().map(|error| {
            text(error)
                .color(t.c.destructive)
                .font(theme::TEXT_SM)
                .wrap()
        })
    };
    match kind {
        "voice-destination" => (
            c::select(s, t, key, "Transcribe with", &destinations(s), 238.0),
            None,
        ),
        "voice-cleanup" => {
            let mut options = vec![(Value::Null, "Off".into())];
            options.extend(
                env::keys(s)
                    .into_iter()
                    .filter(|key| env::connected(s, key) && permissions::can_on(s, key, OPERATE))
                    .filter_map(|key| {
                        Some((json!(env::environment_id(s, &key)?), env::label(s, &key)))
                    }),
            );
            (
                c::select(s, t, key, "Clean up transcripts", &options, 238.0),
                None,
            )
        }
        "voice-microphones" => {
            let options = microphone_options(s);
            let menu = row()
                .gap(6.0)
                .child(c::select(s, t, key, "Microphone", &options, 180.0))
                .child(c::button("Refresh", t).on_press(scan));
            (menu, None)
        }
        "voice-keys" => (el(), Some(key_controls(s, t).children(error()))),
        "voice-model" => {
            let catalog = voice.models["models"].as_array().into_iter().flatten();
            let options: Vec<_> = catalog
                .clone()
                .filter_map(|model| {
                    let name = model["name"].as_str()?;
                    let state = if model["active"] == true {
                        " · Active"
                    } else if model["state"] == "installed" {
                        " · Installed"
                    } else {
                        ""
                    };
                    Some((model["id"].clone(), format!("{name}{state}")))
                })
                .collect();
            let choice = super::value(s, "form.voiceModel");
            let chosen = catalog.into_iter().find(|model| model["id"] == choice);
            let mut actions = row().center_y().gap(8.0).pt(8.0).pb(8.0);
            if let Some(model) = &voice.download {
                let model = model.clone();
                actions = actions
                    .child(text("Downloading speech model…").font(theme::TEXT_SM))
                    .child(
                        c::button("Cancel download", t).on_press(move |s: &mut App| {
                            model_action(s, "cancel", &model, Query::Mutation)
                        }),
                    );
            } else if let Some(model) = chosen
                && let Some(id) = model["id"].as_str()
                && permissions::row_lock(s, "speechModelId").is_none()
                && s.ui.settings.project.is_none()
            {
                let id = id.to_owned();
                if model["active"] != true || model["state"] != "installed" {
                    let target = id.clone();
                    let installed = model["state"] == "installed";
                    actions = actions.child(
                        c::button(if installed { "Select" } else { "Download" }, t).on_press(
                            move |s: &mut App| {
                                if installed {
                                    model_action(s, "select", &target, Query::Select);
                                } else {
                                    model_action(
                                        s,
                                        "download",
                                        &target,
                                        Query::Download(target.clone()),
                                    );
                                }
                            },
                        ),
                    );
                }
                if model["state"] == "installed" {
                    actions = actions.child(c::button("Remove", t).on_press(move |s: &mut App| {
                        model_action(s, "remove", &id, Query::Mutation)
                    }));
                }
            }
            let mut detail = col().w_full().children(error());
            if voice.status["supported"] == false {
                detail = detail.child(
                    text(
                        voice.status["reason"]
                            .as_str()
                            .unwrap_or("Speech models are unavailable on this environment."),
                    )
                    .font(theme::TEXT_SM)
                    .wrap(),
                );
            }
            if options.is_empty() {
                actions = actions.child(c::button("Refresh models", t).on_press(refresh));
            }
            let control = c::select(
                s,
                t,
                "form.voiceModel",
                "Transcription model",
                &options,
                238.0,
            );
            (control, Some(detail.child(actions)))
        }
        "voice-hardware" => {
            let mut options = vec![
                (json!("auto"), "Automatic".into()),
                (json!("cpu"), "CPU".into()),
            ];
            options.extend(
                voice.status["gpuDevices"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|gpu| {
                        Some((
                            json!(format!("gpu:{}", gpu["id"].as_str()?)),
                            gpu["name"].as_str()?.to_owned(),
                        ))
                    }),
            );
            (
                c::select(s, t, key, "Hardware acceleration", &options, 238.0),
                None,
            )
        }
        _ => (el(), None),
    }
}

pub fn dictionary_text(value: &Value) -> String {
    value
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|item| {
            let term = item["term"].as_str()?;
            let terms = std::iter::once(term).chain(
                item["aliases"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str),
            );
            Some(terms.collect::<Vec<_>>().join(" | "))
        })
        .collect::<Vec<_>>()
        .join("\n")
}

pub fn parse_dictionary(input: &str) -> Option<Value> {
    let mut known = HashSet::new();
    let mut entries = Vec::new();
    for line in input.lines().filter(|line| !line.trim().is_empty()) {
        let words: Vec<_> = line.split('|').map(str::trim).collect();
        if words.len() > 9
            || entries.len() == 100
            || words.iter().any(|word| {
                word.is_empty()
                    || word.chars().count() > 50
                    || !known.insert(word.nfc().collect::<String>().to_lowercase())
            })
        {
            return None;
        }
        entries.push(json!({"term":words[0], "aliases":words[1..]}));
    }
    Some(json!(entries))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dictionary_keeps_aliases_and_rejects_equivalent_spellings() {
        let dictionary = parse_dictionary("Rune | Roon\nS5 Code").unwrap();
        assert_eq!(dictionary[0], json!({"term":"Rune", "aliases":["Roon"]}));
        assert_eq!(dictionary_text(&dictionary), "Rune | Roon\nS5 Code");
        assert!(parse_dictionary("Café\ncafe\u{301}").is_none());
    }
}
