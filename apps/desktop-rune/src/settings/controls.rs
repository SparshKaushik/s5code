use super::{update, value};
use crate::theme::{self, AlphaMul, T};
use crate::{App, icons};
use rune::{El, col, el, row, text};
use serde_json::{Value, json};

pub fn button(label: &str, t: &T) -> El {
    crate::kit::Button::new(label)
        .variant("outline")
        .size("compact")
        .build(t)
}

/// `on_press` when `allowed`; otherwise dimmed like a disabled kit button and unreachable.
pub fn press_if(control: El, allowed: bool, f: impl Fn(&mut App) + 'static) -> El {
    if allowed { control.on_press(f) } else { control.disabled(true).inert().opacity(0.64) }
}

/// Web `SettingResetButton`'s accessible name: "Reset chat width to default", from the row
/// title in lower case unless it opens with an acronym.
pub(super) fn reset_label(title: &str) -> String {
    let mut chars = title.chars();
    let lowered = match (chars.next(), chars.next()) {
        (Some(first), Some(second)) if !second.is_uppercase() => first.to_lowercase().chain(title[first.len_utf8()..].chars()).collect(),
        _ => title.to_owned(),
    };
    format!("Reset {lowered} to default")
}

/// Web `SettingResetButton`: the undo icon with its tooltip, which reads "Reset to inherited
/// value" where a project override is cleared.
pub(super) fn reset_button(t: &T, label: String, inherited: bool) -> El {
    crate::kit::Button::new(label)
        .variant("ghost-muted")
        .size("icon-micro")
        .icon(&icons::UNDO_2)
        .build(t)
        .help(if inherited { "Reset to inherited value" } else { "Reset to default" })
}

pub(super) fn activate_on_return(control: El, press: impl Fn(&mut App) + Clone + 'static) -> El {
    control.on_press(press.clone()).on_key(move |s: &mut App, event, tx| {
        if event.key != rune::Key::Enter || event.mods != rune::Mods::default() {
            return false;
        }
        if !tx.key_repeat() {
            press(s);
        }
        true
    })
}

pub fn switch(s: &App, t: &T, key: &str, label: &str) -> El {
    let current = value(s, key);
    let on = if key == "sidebarProjectGroupingMode" {
        current.as_str() != Some("separate")
    } else if key == "boringSidebarEnabled" {
        // The sidebar treats the legacy flag as the boring sidebar too.
        current == true || value(s, "legacySidebarEnabled") == true
    } else {
        current.as_bool().unwrap_or(false)
    };
    let owned = key.to_owned();
    crate::kit::Switch::new(on)
        .label(label)
        .hide_label()
        .on_toggle(move |s: &mut App| {
            let key = owned.as_str();
            let v = if key == "sidebarProjectGroupingMode" {
                json!(toggle_grouping(value(s, key).as_str().unwrap_or("repository"), on))
            } else {
                json!(!on)
            };
            update(s, key, v);
            if key == "boringSidebarEnabled" {
                update(s, "legacySidebarEnabled", json!(false));
            }
        })
        .build(&crate::kit::theme(t))
        .key(format!("setting-{key}"))
}

/// `projectGroupingModeFromToggle`: grouping switched back on restores the mode it was switched
/// off from, which the web keeps in local storage.
fn grouping_from_toggle(enabled: bool, last: &str) -> &'static str {
    match (enabled, last) {
        (false, _) => "separate",
        (true, "repository_path") => "repository_path",
        _ => "repository",
    }
}

fn toggle_grouping(current: &str, on: bool) -> &'static str {
    let path = (!cfg!(test)).then(|| crate::settings::client::sibling_path("last-project-grouping-mode"));
    if on && current != "separate" && let Some(p) = &path {
        let _ = p.parent().map(std::fs::create_dir_all);
        let _ = std::fs::write(p, current);
    }
    let last = path.and_then(|p| std::fs::read_to_string(p).ok()).unwrap_or_default();
    grouping_from_toggle(!on, last.trim())
}

pub fn select_width(key: &str) -> f32 {
    match key {
        "notificationMode" | "sourceControlWritingStyle.mode" | super::providers::IDLE_KEY => 224.0,
        "sidebarProjectSortOrder" => 176.0,
        // Web `sm:w-48`.
        "screenReaderAnnouncements" => 192.0,
        // Web `w-auto`: the trigger fits the current label.
        "sendShortcut" | "followUpBehavior" | "sideThreadOpenTarget" => 0.0,
        k if k.starts_with("snooze::when::") => 128.0,
        k if k.starts_with("snooze::unit::") => 112.0,
        // Web `w-22`: the font size trigger beside its family field.
        k if k.starts_with("fontSize") => 88.0,
        // Web `w-64`: a source control host's account picker.
        k if k.starts_with("schost::") => 256.0,
        _ => 160.0,
    }
}

fn current_label(s: &App, key: &str, options: &[(Value, String)]) -> String {
    if key == "sourceControlWritingStyle.mode" && super::scope::mixed(s, key) {
        return "Mixed".to_owned();
    }
    // `WorktreeSubmodulesRow` with no environment to resolve against.
    if key == "worktreeSubmodules" && s.state().config.is_none() {
        return "Unavailable".to_owned();
    }
    let current = match value(s, key) {
        // Unset values resolve to their built-in defaults (`resolveProjectSettings`).
        Value::Null if key == "defaultThreadEnvMode" => json!("local"),
        Value::Null if key == "worktreeSubmodules" => json!("recursive"),
        current => current,
    };
    options
        .iter()
        .find(|(v, _)| *v == current)
        // `CHAT_WIDTH_LABELS` and `EFFORT_DISPLAY_LABELS`: the closed select drops the menu's note.
        .map(|(_, l)| if matches!(key, "chatWidth" | "effortDisplay") { l.trim_end_matches(" (default)").to_owned() } else { l.clone() })
        .unwrap_or_else(|| current.as_str().unwrap_or("Default").to_owned())
}

fn labels(options: &[(Value, String)]) -> Vec<String> {
    options.iter().map(|(_, l)| l.clone()).collect()
}

/// The setting's `kit::Select` trigger; its list mounts in the settings overlay (`select_menu`).
pub fn select(
    s: &App,
    t: &T,
    key: &str,
    title: &str,
    options: &[(Value, String)],
    width: f32,
) -> El {
    let open = s.ui.settings.open_select.as_deref() == Some(key);
    let owned = key.to_owned();
    let choices = options.to_vec();
    // The kit wraps its trigger in a `self_start` row; this row lets the setting row centre it.
    let mut select = crate::kit::Select::new(format!("setting-{key}"), &labels(options)).current(Some(&current_label(s, key, options)));
    match (key, value(s, key).as_str()) {
        // `DiffColorSchemeRow`: the scheme's two dots, and the name without "(default)".
        ("diffColorScheme", scheme) => {
            let blue = scheme == Some("blue-orange");
            let dot = |c: rune::Color| el().size(8.0, 8.0).radius(4.0).fill(c);
            let dots = row().gap(4.0).child(dot(if blue { t.c.diff_addition } else { t.c.diff_deletion })).child(dot(if blue { t.c.diff_deletion } else { t.c.diff_addition }));
            select = select.leading(dots, 20.0).display(if blue { "Blue & orange" } else { "Red & green" });
        }
        ("defaultRuntimeMode", Some(mode)) => {
            if let Some((.., glyph)) = crate::chat::composer::RUNTIME_MODES.iter().find(|m| m.0 == mode) {
                select = select.leading(rune::icon(*glyph, 14.0).color(t.c.muted_foreground), 14.0);
            }
        }
        _ => {}
    }
    row().child(select
        .label(title)
        .width(width)
        .size("sm")
        .on_toggle(move |s: &mut App| {
            s.ui.settings.open_select = if open { None } else { Some(owned.clone()) };
            s.ui.settings.select_options = choices.clone();
        })
        .trigger(&crate::kit::theme(t)))
}

/// The open select's list, anchored to the trigger `select` mounted.
pub fn select_menu(s: &App, t: &T, key: &str, options: &[(Value, String)], width: f32, layer: &mut Vec<El>) {
    let (owned, choices) = (key.to_owned(), options.to_vec());
    let mut select = crate::kit::Select::new(format!("setting-{key}"), &labels(options));
    if key == "defaultRuntimeMode" {
        for (_, label, description, glyph) in crate::chat::composer::RUNTIME_MODES {
            select = select.option_detail(label, glyph, description);
        }
    }
    // A server from before idle compaction modes only has the on/off switch.
    if key == super::providers::IDLE_KEY && super::providers::idle_never_unavailable(s) {
        select = select.disabled_option("Never");
    }
    let _trigger = select
        .current(Some(&current_label(s, key, options)))
        .width(width)
        .size("sm")
        .align_end()
        .open(true)
        .on_choose(move |s: &mut App, label: &str, tx: &mut rune::Tx| {
            if let Some((v, _)) = choices.iter().find(|(_, l)| l == label) {
                if owned == super::fonts::ZOOM_KEY {
                    tx.instant();
                }
                update(s, &owned, v.clone());
            }
            s.ui.settings.open_select = None;
        })
        .on_close(|s: &mut App| s.ui.settings.open_select = None)
        .build(&crate::kit::theme(t), layer);
}

/// Markdown `[label](href)` links in a description: the plain copy and each label's byte range.
fn links(copy: &str) -> (String, Vec<(std::ops::Range<usize>, String)>) {
    let mut plain = String::new();
    let mut links = Vec::new();
    let mut rest = copy;
    while let Some(open) = rest.find('[') {
        let Some((label, after)) = rest[open + 1..].split_once("](") else { break };
        let Some((href, tail)) = after.split_once(')') else { break };
        plain.push_str(&rest[..open]);
        let start = plain.len();
        plain.push_str(label);
        links.push((start..plain.len(), href.to_owned()));
        rest = tail;
    }
    plain.push_str(rest);
    (plain, links)
}

/// Web's follow-up copy names the shortcut that flips queue/steer under the chosen send key.
fn follow_up_description(send_shortcut: Option<&str>, modifier: &str) -> String {
    let flip = match send_shortcut {
        Some("mod-enter-multiline") => {
            format!("Press {modifier} + Enter for single-line prompts or {modifier} + Shift + Enter for multiline prompts to do the opposite for one message.")
        }
        Some("mod-enter") => format!("Press {modifier} + Shift + Enter to do the opposite for one message."),
        _ => format!("Press {modifier} + Enter to do the opposite for one message."),
    };
    format!("Queue follow-ups while the agent runs or steer the current run. {flip}")
}

/// Web's side thread copy names the modifier that opens the other place. Rune has no middle-click
/// handler, and its panel holds side chats only, so the copy names what this client does.
fn side_thread_description(target: Option<&str>, modifier: &str) -> String {
    let other = if target == Some("main") { "in the side panel" } else { "in the main view" };
    format!("Where a click opens a side chat of the open thread. {modifier}-click opens it {other} instead.")
}

/// The project-scope wording web's project rows switch to.
fn project_description(key: &str) -> Option<&'static str> {
    Some(match key {
        "defaultRuntimeMode" => "Permissions for new threads in this project.",
        "defaultAutoPull" => "Keeps this project's default branch current when the checkout has no local changes or commits.",
        "pullRequestMergeMethod" => "Pull requests in this project start with this method.",
        "enableAgentBrowserAccess" => "Allow agents in this project to use the shared browser. Applies when the agent session next starts.",
        _ => return None,
    })
}

/// Web `SettingsRow`'s reason a row's control is inert: an administrator's lock, then a
/// connection that may not write settings, then a project scope over an environment-wide key.
fn row_lock(s: &App, key: &str) -> Option<String> {
    let client = s.client_settings.values.contains_key(key) || key == "appearance" || key.starts_with("speechPostProcessingPrompt.");
    if key.starts_with("project::") {
        return (!super::permissions::can(s, "orchestration:operate")).then(|| super::projects::CANNOT_CHANGE.to_owned());
    }
    if client {
        return None;
    }
    let environment_wide = s.ui.settings.project.is_some() && !super::scope::project_key(key);
    super::permissions::row_lock(s, key)
        .or_else(|| environment_wide.then(|| "Environment-wide setting. Select an environment to change it.".to_owned()))
}

pub fn setting_row(s: &App, cx: &rune::Cx<App>, t: &T, spec: &Value) -> El {
    let key = spec["key"].as_str().unwrap_or("");
    let title = spec["title"].as_str().unwrap_or(key);
    let dynamic = super::models::description(s, key).or_else(|| {
        if key == "followUpBehavior" {
            let modifier = if cfg!(target_os = "macos") { "⌘" } else { "Ctrl" };
            return Some(follow_up_description(value(s, "sendShortcut").as_str(), modifier));
        }
        if key == "sideThreadOpenTarget" {
            let modifier = if cfg!(target_os = "macos") { "⌘" } else { "Ctrl" };
            return Some(side_thread_description(value(s, key).as_str(), modifier));
        }
        if s.ui.settings.project.is_some()
            && let Some(text) = project_description(key)
        {
            return Some(text.to_owned());
        }
        let text = match (key, value(s, key).as_str()) {
            ("agentFeedback.mode", Some("on-request")) => {
                "When you ask, agents show you a short report about T3 Code and send it to the T3 team if you approve."
            }
            ("agentFeedback.mode", Some("auto")) => "Agents also report T3 Code problems they hit on their own, such as a T3 tool that failed.",
            ("responseStreamingMode", Some("turn")) => "Text appears once the agent finishes its turn.",
            ("responseStreamingMode", _) => "Each paragraph or code block appears as soon as it is complete.",
            ("sourceControlWritingStyle.mode", Some("conventional_commits")) => {
                "Use Conventional Commit prefixes and keep change request text concise."
            }
            ("sourceControlWritingStyle.mode", Some("custom")) => {
                "Use your instructions for change descriptions and change requests in every project."
            }
            ("sourceControlWritingStyle.mode", _) => {
                "In each project, matches recent change descriptions and change request titles."
            }
            _ => return None,
        };
        Some(text.to_owned())
    });
    let project_description = spec["projectDescription"].as_str().filter(|_| s.ui.settings.project.is_some());
    let description = dynamic.as_deref().or(project_description).unwrap_or_else(|| spec["description"].as_str().unwrap_or(""));
    let search_title = spec["searchTitle"].as_str().unwrap_or(title);
    let mut heading = row()
        .gap(6.0)
        .center_y()
        .child(
            text(title.to_owned())
                .key(super::title_key(search_title))
                .font(theme::SM_MEDIUM)
                .color(t.c.foreground),
        )
        .children(super::scope::marker(s, t, key));
    // Web resets the auto-settle day count from its switch row only, and has no reset for the
    // Separate fonts switch or a dedicated model, whose own switch turns it off; a font row
    // resets its family and size together.
    let size_key = spec["size"].as_str().filter(|_| spec["kind"] == "font").map(str::to_owned);
    let customized = if key == "threadDetailsItems" {
        super::thread_details::customized(s)
    } else {
        super::scope::customized(s, key) || size_key.as_deref().is_some_and(|k| super::scope::customized(s, k))
    };
    let lock = row_lock(s, key);
    // Web's project-scoped Workspace row has no reset either.
    let project_workspace = key == "defaultThreadEnvMode" && s.ui.settings.project.is_some();
    // Nor do Labs, Legacy and Notifications rows.
    let no_reset = matches!(
        key,
        "sidebarAutoSettleAfterDays"
            | "typographyAdvanced"
            | "sourceControlWriterModelSelection"
            | "reviewGuideModelSelection"
            | "notificationMode"
            | "inAppNotificationsEnabled"
            | "boringSidebarEnabled"
            | "boringSidebarMultilineRows"
            | "guestSharingEnabled"
            | "linkedEnvironmentsEnabled"
            | "workflowsEnabled"
            | "simlockDeviceHostsEnabled"
            | "speechModelId"
            | "cloudSpeechCredentials"
            | "promptSuggestionsEnabled"
            | "fastWorktreeCheckout"
            | "agentFeedback.mode"
            | "planModeEnabled"
            | "contextWindowMeterEnabled"
    );
    if !no_reset
        && !project_workspace && customized && lock.is_none() {
        let owned = key.to_owned();
        let size_key = size_key.clone();
        // A project override's reset names the row as titled; web's own reset buttons lower it.
        let inherited = s.ui.settings.project.is_some() && super::scope::project_key(key);
        let label = match spec["resetLabel"].as_str() {
            Some(l) if !inherited => format!("Reset {l} to default"),
            _ if inherited => format!("Reset {title} to default"),
            _ => reset_label(title),
        };
        heading = heading.child(
            reset_button(t, label, inherited)
                .on_press_tx(move |s: &mut App, tx: &mut rune::Tx| {
                    if owned == "threadDetailsItems" {
                        return super::thread_details::reset(s);
                    }
                    super::scope::reset(s, &owned);
                    if let Some(size) = &size_key {
                        if size == super::fonts::ZOOM_KEY {
                            tx.instant();
                        }
                        super::scope::reset(s, size);
                    }
                }),
        );
    }
    let mut copy = col()
        .key(format!("copy-{key}"))
        .grow(1.0)
        .min_w(0.0)
        .gap(4.0)
        .child(heading);
    if !description.is_empty() {
        let (plain, links) = links(description);
        let mut body = text(super::balance::description(
            &plain,
            cx.layout(&format!("copy-{key}"))
                .map(|r| r[2])
                .unwrap_or(558.0)
                .min(672.0),
        ))
        .font(theme::TEXT_XS.lh(18.0))
        .color(t.c.muted_foreground)
        .wrap();
        if !links.is_empty() {
            let underline = t.c.muted_foreground.alpha_mul(0.5);
            body = body.spans(
                links
                    .iter()
                    .map(|(r, _)| rune::Span::new(r.start, r.end).underline(underline))
                    .collect::<Vec<_>>(),
            );
            for (range, href) in links {
                body = body.link(
                    rune::Link::new(range, href)
                        .hover(rune::LinkPaint::new().color(t.c.foreground).underline(t.c.foreground)),
                );
            }
            body = body.on_link(|s: &mut App, href: &str, _tx: &mut rune::Tx| match href.strip_prefix("/settings/") {
                Some(page) => s.navigate(crate::Route::Settings(page.into())),
                None => super::auth::open_url(s, href),
            });
        }
        copy = copy.child(body);
    }
    if let Some(status) = status(s, key) {
        copy = copy.child(text(status).font(theme::TEXT_XS).color(t.c.muted_foreground).wrap().pt(2.0));
    }
    let (ctrl, children) = match spec["kind"].as_str() {
        Some(kind) if kind.starts_with("voice-") => super::voice::control(s, t, kind, key),
        Some("thread-details") => (super::thread_details::control(s, t), None),
        Some("snooze") => super::snooze::parts(s, t),
        Some("profiles") => super::browser_profiles::parts(s, t),
        Some("textarea") => (el(), Some(textarea(s, t, key, title, spec["placeholder"].as_str().unwrap_or("")))),
        Some("font") => (font(s, t, key, title, spec), super::fonts::preview(s, t, key)),
        kind => (match kind {
        Some("switch") => row()
            .w(160.0)
            .child(el().grow(1.0))
            .child(switch(s, t, key, spec["ariaLabel"].as_str().unwrap_or(title))),
        Some("select") => {
            let options: Vec<_> = if key == "browserDefaultViewport" {
                super::browser_profiles::viewport_options(&value(s, key))
            } else {
                spec["options"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(|o| (o[0].clone(), o[1].as_str().unwrap_or("").to_owned()))
                    .collect()
            };
            let control = select(s, t, key, spec["ariaLabel"].as_str().unwrap_or(title), &options, select_width(key));
            if key == "browserDefaultViewport" { super::browser_profiles::viewport_control(s, t, control) } else { control }
        }
        Some("slider") => slider(s, t, key, spec["ariaLabel"].as_str().unwrap_or(title)),
        Some("model") => super::models::control(s, t, key),
        Some("secret") => super::providers::secret_control(s, t, key, title, spec["placeholder"].as_str().unwrap_or("")),
        _ => input(
            s,
            t,
            key,
            spec["width"].as_f64().map_or(208.0, |w| w as f32),
            spec["placeholder"].as_str().unwrap_or(""),
            spec["size"] == "default",
        )
        // Web's free-text settings (URLs, paths, prefixes, provider fields) all set spellCheck={false}.
        .spellcheck(false),
    }, None),
    };
    // A field that belongs under the control, like web's custom instructions under the mode.
    let area = &spec["textarea"];
    // Web's mixed writing style trades the instructions field for one draft sent to every environment.
    let mixed_style = key == "sourceControlWritingStyle.mode" && super::scope::mixed(s, "sourceControlWritingStyle");
    let children = if mixed_style { Some(super::scope::all_instructions(s, t)) } else { children };
    let children = children.or_else(|| {
        (area["key"].is_string() && visible(s, area)).then(|| {
            textarea(
                s,
                t,
                area["key"].as_str().unwrap_or(""),
                area["label"].as_str().unwrap_or(title),
                area["placeholder"].as_str().unwrap_or(""),
            )
        })
    });
    let ctrl = row().key(super::focus_key(search_title)).center_y().child(super::permissions::gate(key, ctrl, lock));
    let line = row().w_full().gap(32.0).center_y().child(copy).child(ctrl);
    // `SettingsRow` children sit under the copy and control: `pt-3 pb-1` instead of `py-3`.
    let row = match children {
        Some(children) => col().key(format!("row-{key}")).w_full().px(16.0).pt(12.0).pb(4.0).child(line).child(children),
        None => line.key(format!("row-{key}")).px(16.0).py(12.0),
    };
    let hover_key = key.to_owned();
    let row = row.on_hover_change(move |s: &mut App, on, _: &mut rune::Tx| {
        let hovered = &mut s.ui.settings.hover_row;
        if on {
            *hovered = Some(hover_key.clone());
        } else if hovered.as_deref() == Some(hover_key.as_str()) {
            *hovered = None;
        }
    });
    super::pulsed(s, t, search_title, row)
}

/// Web `FontFamilySettingsRow`'s control: the family field (`w-44`, placeholder the default
/// family) and its `N px` size select.
fn font(s: &App, t: &T, key: &str, title: &str, spec: &Value) -> El {
    let size = spec["size"].as_str().unwrap_or("");
    let (min, max) = (spec["min"].as_u64().unwrap_or(10), spec["max"].as_u64().unwrap_or(20));
    let options: Vec<(Value, String)> = (min..=max).map(|px| (json!(px), format!("{px} px"))).collect();
    let placeholder = default_family(s, spec);
    // `FontFamilyPicker` once the installed families are known; until then, or when none were
    // found, web's free-text field.
    let family = match super::font_picker::families(s) {
        Some(families) => super::font_picker::picker(s, t, key, title, &placeholder, &families, &mut Vec::new()),
        None => input(s, t, key, 176.0, &placeholder, false).spellcheck(false),
    };
    let control = row()
        .gap(8.0)
        .center_y()
        .child(family)
        // Web names the code size after its setting, whichever row shows it.
        .child(select(s, t, size, &if size == "fontSizeCode" { "Code font size".to_owned() } else { format!("{title} size") }, &options, select_width(size)));
    let hint = matches!(key, "fontFamilySans" | "fontFamilyCode" | "fontFamilyComposer").then(|| super::fonts::pending(value(s, key).as_str().unwrap_or(""))).flatten();
    match hint {
        Some(hint) => col().gap(4.0).items_end().child(control).child(text(hint).font(theme::TEXT_XS).color(t.c.muted_foreground)),
        None => control,
    }
}

/// The family a font row falls back to when its setting is empty.
pub(super) fn default_family(s: &App, spec: &Value) -> String {
    font_placeholder(&value(s, "fontFamilySans"), spec["placeholder"].as_str().unwrap_or(""))
}

/// The default family a font field falls back to: the platform's sans or monospace face, or
/// for the prompt, whatever the interface uses.
fn font_placeholder(interface: &Value, slot: &str) -> String {
    let sans = if cfg!(target_os = "macos") { "SF Pro" } else { "Inter" };
    match slot {
        "{interface}" => interface.as_str().map(str::trim).filter(|f| !f.is_empty()).unwrap_or(sans).to_owned(),
        "{sans}" => sans.to_owned(),
        "{mono}" => (if cfg!(target_os = "macos") { "SF Mono" } else { "System monospace" }).to_owned(),
        other => other.to_owned(),
    }
}

/// A row's `when` / `unless` condition, `[key, value]`: shown only while the setting equals
/// (or doesn't equal) the value. A `capability` row also needs the environment to report it.
pub fn visible(s: &App, spec: &Value) -> bool {
    let holds = |condition: &Value| {
        condition
            .as_array()
            .filter(|c| c.len() == 2)
            .map(|c| value(s, c[0].as_str().unwrap_or("")) == c[1])
    };
    holds(&spec["when"]).unwrap_or(true) && !holds(&spec["unless"]).unwrap_or(false) && supported(s.state().config.as_ref(), spec)
}

/// Web gates some rows on `serverConfig.environment.capabilities`, e.g. Keep threads with a PR on
/// `threadAutoSettlementScope`; and some sections on a connected server at all.
pub fn supported(config: Option<&Value>, spec: &Value) -> bool {
    let needs_server = spec["requiresServer"] == true || spec["capability"].is_string();
    let capable = spec["capability"].as_str().is_none_or(|name| config.is_some_and(|c| c["environment"]["capabilities"][name] == true));
    (!needs_server || config.is_some()) && capable
}

/// Web `Textarea` under a row: multi-line, committed when it loses focus (the settings poll's
/// `commit_edits`), never on Enter.
pub fn textarea(s: &App, t: &T, key: &str, label: &str, placeholder: &str) -> El {
    let current = value(s, key);
    let edit = s.ui.settings.edits.get(key).cloned().unwrap_or_else(|| rune::TextEdit::new(super::input_text_for(key, &current)));
    let owned = key.to_owned();
    let field = rune::text_input(&edit, theme::TEXT_SM)
        .key(format!("setting-{key}"))
        .label(label)
        .placeholder(placeholder, t.c.muted_foreground.alpha_mul(0.72))
        .w_full()
        .min_h(70.0)
        .max_h(256.0)
        .px(11.0)
        .py(5.0)
        .radius(8.0)
        .border(1.0, t.c.input)
        .fill(t.c.input.alpha_mul(if t.dark { 0.32 } else { 0.0 }))
        .color(t.c.foreground)
        .caret(t.c.foreground, t.c.primary.alpha_mul(0.3))
        .focus_ring(3.0, -3.0, t.c.ring.alpha_mul(0.24))
        .on_edit(move |s: &mut App| {
            s.ui.settings
                .edits
                .entry(owned.clone())
                .or_insert_with(|| edit.clone())
        });
    col().w_full().max_w(672.0).pt(12.0).pb(10.0).child(field)
}

/// A settings text field: edits stay local until Enter or blur commit them through `update`.
pub fn input(s: &App, t: &T, key: &str, width: f32, placeholder: &str, default_size: bool) -> El {
    let current = value(s, key);
    let edit = s.ui.settings.edits.get(key).cloned().unwrap_or_else(|| rune::TextEdit::new(super::input_text_for(key, &current)));
    let (k1, k2, k3) = (key.to_owned(), key.to_owned(), key.to_owned());
    let (height, pad) = if default_size { (32.0, 11.0) } else { (28.0, 9.0) };
    rune::text_input(&edit, theme::TEXT_SM)
        .key(format!("setting-{key}"))
        .placeholder(placeholder, t.c.muted_foreground.alpha_mul(0.72))
        .w(width)
        .h(height)
        .px(pad)
        .py((height - 20.0) / 2.0)
        .radius(8.0)
        .border(1.0, t.c.input)
        .fill(t.c.input.alpha_mul(if t.dark { 0.32 } else { 0.0 }))
        .color(t.c.foreground)
        .caret(t.c.foreground, t.c.primary.alpha_mul(0.3))
        .focus_ring(3.0, -3.0, t.c.ring.alpha_mul(0.24))
        .single_line()
        .on_edit(move |s: &mut App| {
            s.ui.settings
                .edits
                .entry(k1.clone())
                .or_insert_with(|| edit.clone())
        })
        .on_input_key(move |s: &mut App, e, _| {
            if e.key != rune::Key::Escape || !k3.starts_with("fontFamily") {
                return false;
            }
            let mut restored = rune::TextEdit::new(super::input_text(&value(s, &k3)));
            restored.focused = true;
            s.ui.settings.edits.insert(k3.clone(), restored);
            true
        })
        .on_submit(move |s: &mut App, tx| {
            if k2.starts_with("project::") && k2.ends_with("::title") {
                tx.blur();
            }
            if let Some(text) = s.ui.settings.edits.get(&k2).map(|e| e.text.clone()) {
                super::commit_text(s, &k2, &text);
            }
        })
}

pub fn section(title: &str, children: Vec<El>, t: &T) -> El {
    section_with_actions(title, vec![], children, t)
}

/// Web `SettingsSection` `headerAction`: buttons trail the title, `gap-2` apart.
/// The `SettingsSection` card alone (web `hideTitle`).
pub fn card(children: Vec<El>, t: &T) -> El {
    let mut group = col()
        .w_full()
        .padding(1.0)
        .radius(12.0)
        .border(1.0, t.c.border.alpha_mul(0.6))
        .fill(t.c.card.alpha_mul(0.4));
    for (i, child) in children.into_iter().enumerate() {
        if i > 0 {
            group = group.child(el().h(1.0).w_full().fill(t.c.border.alpha_mul(0.5)));
        }
        group = group.child(child);
    }
    group
}

pub fn section_with_actions(title: &str, actions: Vec<El>, children: Vec<El>, t: &T) -> El {
    col()
        .w_full()
        .gap(10.0)
        .child(
            row()
                .w_full()
                .h(28.0)
                .px(16.0)
                .gap(8.0)
                .center_y()
                .child(
                    text(title.to_owned())
                        .key(super::title_key(title))
                        .font(theme::weight(theme::TEXT_BASE, theme::SEMIBOLD))
                        .color(t.c.foreground)
                        .grow(1.0),
                )
                .children(actions),
        )
        .child(card(children, t))
}

fn slider(s: &App, t: &T, key: &str, title: &str) -> El {
    let n = value(s, key).as_f64().unwrap_or(100.0) as f32;
    let (min, max, step) = match key {
        "appearanceContrast" => (50.0, 200.0, 5.0),
        "glassOpacity" => (40.0, 100.0, 5.0),
        _ => (0.0, 400.0, 25.0),
    };
    let preview = (key == "panelAnimationDurationMs").then(|| panel_preview(s, t, n));
    let key = key.to_owned();
    let slider = row()
        .w(208.0)
        .center_y()
        .gap(12.0)
        .child(
            el().min_w(48.0).h(24.0).px(8.0).center().radius(6.0).fill(t.c.muted).child(text(format!(
                "{n}{}",
                if key == "panelAnimationDurationMs" {
                    " ms"
                } else {
                    "%"
                }
            ))
            .font(theme::weight(theme::MONO_XS, theme::MEDIUM))
            .color(t.c.foreground)),
        )
        .child(
            crate::kit::Slider::new(n)
                .range(min, max)
                .step(step)
                .width(148.0)
                .label(title)
                .on_change(move |s: &mut App, n, _| update(s, &key, json!(n)))
                .build(t),
        );
    match preview {
        Some(preview) => row().gap(16.0).center_y().child(preview).child(slider),
        None => slider,
    }
}

const PANEL_PREVIEW: &str = "form.panelPreviewClosed";

/// Web `PanelAnimationsPreview`: a press opens or closes its sketch's panels once, at the chosen
/// duration with CSS `ease-out`.
fn panel_preview(s: &App, t: &T, ms: f32) -> El {
    let open = value(s, PANEL_PREVIEW) != true;
    let bar = |w: f32, alpha: f32| el().h(2.0).w_frac(w).radius(1.0).fill(t.c.muted_foreground.alpha_mul(alpha));
    let mut footer = row().key("panel-preview-footer").w_full().h(if open { 8.0 } else { 0.0 }).px(8.0).center_y().fill(t.c.foreground.alpha_mul(0.05));
    if open {
        footer = footer.child(el().h(1.0).w_frac(0.66).radius(1.0).fill(t.c.muted_foreground.alpha_mul(0.25)));
    }
    row()
        .key("panel-animation-preview")
        .w(112.0)
        .h(40.0)
        .padding(4.0)
        .radius(8.0)
        .clip_rounded(8.0)
        .border(1.0, t.c.border)
        .fill(t.c.background)
        .focusable(true)
        .role("button")
        .label("Replay panel animation preview")
        .on_press_tx(move |s: &mut App, tx: &mut rune::Tx| {
            if ms > 0.0 {
                tx.motion_curve(rune::Curve::tween(ms / 1000.0, rune::Easing::cubic(0.0, 0.0, 0.58, 1.0)));
            } else {
                tx.instant();
            }
            let closed = value(s, PANEL_PREVIEW) == true;
            update(s, PANEL_PREVIEW, json!(!closed));
        })
        .child(el().key("panel-preview-sidebar").h_full().w(if open { 16.0 } else { 0.0 }).radius(6.0).fill(t.c.sidebar))
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .h_full()
                .px(4.0)
                .child(col().w_full().grow(1.0).min_h(0.0).gap(4.0).pt(4.0).child(bar(1.0, 0.25)).child(bar(0.8, 0.2)).child(bar(0.6, 0.15)))
                .child(footer),
        )
        .child(el().key("panel-preview-side").h_full().w(if open { 20.0 } else { 0.0 }).radius(6.0).fill(t.c.muted))
}

/// Web `SettingsRow`'s `status` line under the description.
fn status(s: &App, key: &str) -> Option<&'static str> {
    match key {
        "browserCustomSearchUrl" if !valid_search_template(value(s, key).as_str().unwrap_or("")) => {
            Some("Enter an http or https URL containing %s. Searches use DuckDuckGo until then.")
        }
        "branchNamingMode" if value(s, key) == "semantic" => {
            Some("The model chooses a prefix that describes the work, such as feat/add-search, fix/login-timeout, or refactor/auth.")
        }
        _ => None,
    }
}

/// Web `isValidSearchUrlTemplate`: an http(s) URL with `%s` where the query goes. `%s` in the
/// host or credentials is rejected, since two queries would then reach different authorities.
pub fn valid_search_template(template: &str) -> bool {
    if !template.contains("%s") {
        return false;
    }
    let a = authority(&template.replace("%s", "a"));
    a.is_some() && a == authority(&template.replace("%s", "b"))
}

/// What `new URL(url)` reads as `username:password@host` for an http(s) URL, or None when it
/// doesn't parse as one.
fn authority(url: &str) -> Option<String> {
    let url: String = url.trim_matches(|c: char| c <= ' ').chars().filter(|c| !matches!(c, '\t' | '\n' | '\r')).collect();
    let (scheme, rest) = url.split_once(':')?;
    if !matches!(scheme.to_ascii_lowercase().as_str(), "http" | "https") {
        return None;
    }
    // Special schemes skip any run of slashes before the authority.
    let rest = rest.trim_start_matches(['/', '\\']);
    let auth = &rest[..rest.find(['/', '\\', '?', '#']).unwrap_or(rest.len())];
    let (userinfo, hostport) = auth.rsplit_once('@').unwrap_or(("", auth));
    let (host, port) = match hostport.rsplit_once(':') {
        Some((host, port)) if !port.contains(']') => (host, port),
        _ => (hostport, ""),
    };
    let bracketed = host.len() > 2 && host.starts_with('[') && host.ends_with(']');
    if host.is_empty() || (!bracketed && host.chars().any(|c| c <= ' ' || "#%/:<>?@[\\]^|".contains(c))) {
        return None;
    }
    if !port.is_empty() && (!port.chars().all(|c| c.is_ascii_digit()) || port.parse::<u32>().map_or(true, |p| p > 65535)) {
        return None;
    }
    Some(format!("{userinfo}@{}:{port}", host.to_ascii_lowercase()))
}


/// One keycap for a modifier: glyphs on macOS, names elsewhere ("Ctrl", "Shift", "Alt", "Super").
pub(crate) fn modifier_cap(modifier: &str, mac: bool) -> &'static str {
    match (modifier, mac) {
        ("meta", true) => "⌘",
        ("control", true) => "⌃",
        ("alt", true) => "⌥",
        (_, true) => "⇧",
        ("meta", false) if cfg!(windows) => "⊞",
        ("meta", false) => "Super",
        ("control", false) => "Ctrl",
        ("alt", false) => "Alt",
        (_, false) => "Shift",
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reset_labels_lower_the_title_like_web_unless_it_opens_with_an_acronym() {
        assert_eq!(reset_label("Chat width"), "Reset chat width to default");
        assert_eq!(reset_label("SSH timeout"), "Reset SSH timeout to default");
        assert_eq!(reset_label("t3.json"), "Reset t3.json to default");
    }

    #[test]
    fn a_custom_search_url_needs_the_query_after_an_http_authority() {
        for valid in [
            "https://s.example/?q=%s",
            "HTTPS://Example.com/search?q=%s",
            "http://localhost:8080/search/%s",
            "https:example.com/?q=%s",
            "  https://s.example/?q=%s  ",
            "https://s.example/#%s",
        ] {
            assert!(valid_search_template(valid), "{valid}");
        }
        for invalid in [
            "",
            "https://s.example/?q=",
            "https://%s.example/",
            "https://user:%s@s.example/",
            "https://s.example:%s/",
            "ftp://s.example/?q=%s",
            "s.example/?q=%s",
            "https:///?q=%s",
            "https://exa mple.com/?q=%s",
            "https://s.example:99999/?q=%s",
        ] {
            assert!(!valid_search_template(invalid), "{invalid}");
        }
    }

    #[test]
    fn worktree_submodules_read_recursive_when_unset_and_unavailable_without_an_environment() {
        let mut s = App::new();
        let options = [(json!("recursive"), "Recursive".to_owned()), (json!("top-level"), "Top level only".to_owned()), (json!("none"), "Skip".to_owned())];
        if value(&s, "worktreeSubmodules").is_null() {
            assert_eq!(current_label(&s, "worktreeSubmodules", &options), "Recursive", "FAILED: null inherits recursive");
        }
        if let crate::data::Source::Fixture(st) = &mut s.src {
            st.config = None;
        }
        assert_eq!(current_label(&s, "worktreeSubmodules", &options), "Unavailable");
    }

    #[test]
    fn grouping_back_on_restores_the_path_mode() {
        assert_eq!(grouping_from_toggle(false, "repository_path"), "separate");
        assert_eq!(grouping_from_toggle(true, "repository_path"), "repository_path");
        assert_eq!(grouping_from_toggle(true, "separate"), "repository");
        assert_eq!(grouping_from_toggle(true, ""), "repository");
    }

    #[test]
    fn follow_up_copy_names_the_opposite_shortcut_for_each_send_key() {
        let tail = |shortcut| follow_up_description(shortcut, "Ctrl").split_once("run. ").unwrap().1.to_owned();
        assert_eq!(tail(None), "Press Ctrl + Enter to do the opposite for one message.");
        assert_eq!(tail(Some("enter")), "Press Ctrl + Enter to do the opposite for one message.");
        assert_eq!(tail(Some("mod-enter")), "Press Ctrl + Shift + Enter to do the opposite for one message.");
        assert_eq!(
            tail(Some("mod-enter-multiline")),
            "Press Ctrl + Enter for single-line prompts or Ctrl + Shift + Enter for multiline prompts to do the opposite for one message."
        );
    }
    #[test]
    fn auto_settle_needs_a_server_and_keep_prs_its_scope_capability() {
        let section = json!({"requiresServer": true});
        let keep = json!({"capability": "threadAutoSettlementScope"});
        let scoped = json!({"environment": {"capabilities": {"threadAutoSettlementScope": true}}});
        let older = json!({"environment": {"capabilities": {"threadAutoSettlement": true}}});
        assert!(!supported(None, &section), "no connected environment hides Auto-settle");
        assert!(supported(Some(&older), &section));
        assert!(supported(Some(&scoped), &keep));
        assert!(!supported(Some(&older), &keep), "a server without the scope capability can't keep PR threads");
        assert!(supported(None, &json!({})), "ordinary rows need nothing");
    }
}
