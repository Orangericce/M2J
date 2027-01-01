//! Minimal functional Rune UI for M2J.
//!
//! The layout and visual language are intentionally simple: Phase 3 proves the controls and
//! live data plumbing work; the final look is decided afterwards.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use rune::tok::{radius, space};
use rune::{
    Align, App, AppSpec, Cx, El, Key, KeyEvent, Live, LiveText, ScrollSpec, TextEdit, Tx, col, el,
    row, text,
};
use rune_kit::{
    Badge, BadgeVariant, Button, ButtonVariant, Callout, CalloutVariant, Field, Kit,
    SegmentedControl, Select, SelectAppearance, SelectOption, SelectState, Slider, Switch,
    TextInput,
};

use crate::config::{Config, SavedMouse, Settings, TriggerMode};
use crate::worker::{self, Command, SaveMode, WorkerHandle};

/// Travel of the visualizer dot at full deflection, in points.
pub const DOT_RANGE: f32 = 56.0;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MouseEntry {
    pub path: String,
    pub name: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NoticeKind {
    Info,
    Warning,
    Danger,
}

#[derive(Debug)]
pub enum UiUpdate {
    Status {
        status: String,
        notice: Option<String>,
        kind: NoticeKind,
    },
    Settings(Settings),
    Mice {
        mice: Vec<MouseEntry>,
        selected_path: Option<String>,
        selected_name: Option<String>,
        error: Option<String>,
    },
    Presets(Vec<String>),
    Joystick {
        error: Option<String>,
    },
    Capture {
        active: bool,
        message: String,
    },
}

#[derive(Clone)]
pub struct SharedLive {
    pub dot_offset: Live<[f32; 2]>,
    /// False while the window is hidden or minimized: the worker then skips axis publishes.
    pub visible: Arc<AtomicBool>,
    pub axes_text: LiveText,
    pub combo_text: LiveText,
}

impl Default for SharedLive {
    fn default() -> Self {
        Self {
            dot_offset: Live::new([0.0, 0.0]),
            visible: Arc::new(AtomicBool::new(true)),
            axes_text: LiveText::new("X +0.00  Y +0.00"),
            combo_text: LiveText::new("Press keys or buttons"),
        }
    }
}

pub struct UiState {
    pub config_path: PathBuf,
    pub settings: Settings,
    pub mice: Vec<MouseEntry>,
    pub mouse_path: Option<String>,
    pub mouse_name: Option<String>,
    pub mouse_error: Option<String>,
    pub presets: Vec<String>,
    pub preset_selected: Option<String>,
    pub preset_name: TextEdit,
    pub import_path: TextEdit,
    pub mouse_picker: SelectState,
    pub preset_picker: SelectState,
    pub status: String,
    pub notice: Option<String>,
    pub notice_kind: NoticeKind,
    pub joystick_error: Option<String>,
    pub capture_active: bool,
    pub capture_message: String,
    pub live: SharedLive,
    pub worker: Option<WorkerHandle>,
}

impl UiState {
    pub fn new(
        config_path: PathBuf,
        settings: Settings,
        presets: Vec<String>,
        saved_mouse: Option<SavedMouse>,
        live: SharedLive,
        worker: Option<WorkerHandle>,
    ) -> Self {
        let label = crate::trigger::Trigger::parse(&settings.trigger)
            .map(|trigger| trigger.label())
            .unwrap_or_else(|_| settings.trigger.clone());
        let saved_entry = saved_mouse.map(|mouse| MouseEntry {
            path: mouse.path,
            name: mouse.name,
        });
        let mouse_path = saved_entry.as_ref().map(|entry| entry.path.clone());
        let mouse_name = saved_entry.as_ref().map(|entry| entry.name.clone());
        let mice = saved_entry.into_iter().collect();
        Self {
            config_path,
            settings,
            mice,
            mouse_path,
            mouse_name,
            mouse_error: None,
            presets,
            preset_selected: None,
            preset_name: TextEdit::new(""),
            import_path: TextEdit::new(""),
            mouse_picker: SelectState::new(),
            preset_picker: SelectState::new(),
            status: format!("Inactive — mouse free (trigger {label})"),
            notice: None,
            notice_kind: NoticeKind::Info,
            joystick_error: None,
            capture_active: false,
            capture_message: "Press keys or buttons".to_string(),
            live,
            worker,
        }
    }
}

pub fn apply_update(state: &mut UiState, update: UiUpdate) {
    match update {
        UiUpdate::Status {
            status,
            notice,
            kind,
        } => {
            state.status = status;
            state.notice = notice;
            state.notice_kind = kind;
        }
        UiUpdate::Settings(settings) => state.settings = settings,
        UiUpdate::Mice {
            mice,
            selected_path,
            selected_name,
            error,
        } => {
            state.mice = mice;
            state.mouse_path = selected_path;
            state.mouse_name = selected_name;
            state.mouse_error = error;
        }
        UiUpdate::Presets(presets) => {
            state.presets = presets;
            if state
                .preset_selected
                .as_ref()
                .is_some_and(|selected| !state.presets.contains(selected))
            {
                state.preset_selected = None;
            }
        }
        UiUpdate::Joystick { error } => state.joystick_error = error,
        UiUpdate::Capture { active, message } => {
            state.capture_active = active;
            state.capture_message = message;
        }
    }
}

pub fn run(
    config_path: PathBuf,
    config: Config,
    settings: Settings,
    device: Option<String>,
    rune_args: Vec<String>,
    rune_headless: bool,
) {
    let presets: Vec<String> = config.presets.keys().cloned().collect();
    let saved_mouse = config.mouse.clone();
    let mut spec = AppSpec::without_init("M2J", (680.0, 760.0), view);
    spec.min_size = Some((480.0, 400.0));
    spec.on_key = Some(on_key);
    let app = App::new(spec).args(rune_args);
    let handle = app.handle();
    let app = app
        .init(move || {
            let live = SharedLive::default();
            let worker = if rune_headless {
                None
            } else {
                Some(worker::spawn(
                    config_path.clone(),
                    config,
                    settings.clone(),
                    device,
                    handle,
                    live.clone(),
                ))
            };
            UiState::new(config_path, settings, presets, saved_mouse, live, worker)
        })
        .on_close(on_close)
        .on_quit(on_close)
        .on_visibility(on_visibility);
    app.run();
}

fn on_close(s: &mut UiState, _: &mut Tx) {
    if let Some(worker) = &s.worker {
        worker.send(Command::Shutdown);
    }
}

fn on_visibility(s: &mut UiState, visible: bool, _: &mut Tx) {
    s.live.visible.store(visible, Ordering::Relaxed);
}

fn on_key(s: &mut UiState, ev: &KeyEvent, _: &mut Tx) -> bool {
    if ev.key == Key::Escape && s.capture_active {
        cancel_capture(s);
        true
    } else {
        false
    }
}

fn send_command(s: &UiState, command: Command) {
    if let Some(worker) = &s.worker {
        worker.send(command);
    }
}

fn send_settings(s: &mut UiState, save: SaveMode) {
    match s.settings.validate() {
        Ok(()) => send_command(
            s,
            Command::SetSettings {
                settings: s.settings.clone(),
                save,
            },
        ),
        Err(err) => {
            s.notice = Some(format!("{err:#}"));
            s.notice_kind = NoticeKind::Danger;
        }
    }
}

fn save_mode(done: bool) -> SaveMode {
    if done {
        SaveMode::Immediate
    } else {
        SaveMode::Debounced
    }
}

fn toggle_coupled(s: &mut UiState) {
    s.settings.coupled = !s.settings.coupled;
    send_settings(s, SaveMode::Immediate);
}

fn toggle_invert_x(s: &mut UiState) {
    s.settings.invert_x = !s.settings.invert_x;
    send_settings(s, SaveMode::Immediate);
}

fn toggle_invert_y(s: &mut UiState) {
    s.settings.invert_y = !s.settings.invert_y;
    send_settings(s, SaveMode::Immediate);
}

fn pick_trigger_mode(s: &mut UiState, index: usize, _: &mut Tx) {
    s.settings.trigger_mode = if index == 0 {
        TriggerMode::Toggle
    } else {
        TriggerMode::Hold
    };
    send_settings(s, SaveMode::Immediate);
}

fn begin_capture(s: &mut UiState) {
    send_command(s, Command::BeginCapture);
}

fn cancel_capture(s: &mut UiState) {
    send_command(s, Command::CancelCapture);
}

fn choose_mouse(s: &mut UiState, id: &str, _: &mut Tx) {
    send_command(
        s,
        Command::SelectMouse {
            path: id.to_owned(),
        },
    );
}

fn rescan_mice(s: &mut UiState) {
    send_command(s, Command::RescanMice);
}

fn select_preset(s: &mut UiState, id: &str, _: &mut Tx) {
    s.preset_selected = Some(id.to_owned());
}

fn save_preset(s: &mut UiState) {
    let name = s.preset_name.text.trim().to_owned();
    if name.is_empty() {
        s.notice = Some("Preset name cannot be empty".to_string());
        s.notice_kind = NoticeKind::Danger;
        return;
    }
    send_command(s, Command::SavePreset { name });
}

fn load_preset(s: &mut UiState) {
    if let Some(name) = s.preset_selected.clone() {
        send_command(s, Command::LoadPreset { name });
    }
}

fn delete_preset(s: &mut UiState) {
    if let Some(name) = s.preset_selected.clone() {
        send_command(s, Command::DeletePreset { name });
    }
}

fn import_preset(s: &mut UiState) {
    let raw = s.import_path.text.trim();
    if raw.is_empty() {
        s.notice = Some("Import path cannot be empty".to_string());
        s.notice_kind = NoticeKind::Danger;
        return;
    }
    send_command(
        s,
        Command::ImportPreset {
            path: PathBuf::from(raw),
        },
    );
}

fn preset_name_edit(s: &mut UiState) -> &mut TextEdit {
    &mut s.preset_name
}

fn import_path_edit(s: &mut UiState) -> &mut TextEdit {
    &mut s.import_path
}

fn view(s: &UiState, cx: &mut Cx<UiState>) -> El {
    let dark = cx.system_dark();
    let mut k = Kit::neutral(dark);
    k.c.border_focus = k.c.bg_accent;
    let c = k.c;
    let mut overlays = Vec::new();
    let mouse_select = mouse_picker(&k, s, &mut overlays);
    let preset_select = preset_picker(&k, s, &mut overlays);

    let mut header = row().key("header").gap(space::S3).center_y().w_full();
    header = header
        .child(
            text("M2J")
                .key("title")
                .font(k.ty.body_medium)
                .color(c.text_base),
        )
        .child(
            Badge::new(if s.status.starts_with("Active") {
                "Active"
            } else {
                "Inactive"
            })
            .variant(if s.status.starts_with("Active") {
                BadgeVariant::Success
            } else {
                BadgeVariant::Neutral
            })
            .build(&k),
        );
    header = header.child(
        text(s.status.clone())
            .key("status")
            .role("status")
            .font(k.ty.ui)
            .color(c.text_muted),
    );

    let mut children = vec![header];
    if let Some(notice) = &s.notice {
        let (variant, title) = match s.notice_kind {
            NoticeKind::Info => (CalloutVariant::Info, "Info"),
            NoticeKind::Warning => (CalloutVariant::Warning, "Warning"),
            NoticeKind::Danger => (CalloutVariant::Danger, "Error"),
        };
        children.push(
            Callout::new()
                .variant(variant)
                .title(title)
                .description(notice.clone())
                .role(if s.notice_kind == NoticeKind::Danger {
                    "alert"
                } else {
                    "status"
                })
                .build(&k),
        );
    }
    if let Some(error) = &s.joystick_error {
        children.push(
            Callout::new()
                .variant(CalloutVariant::Danger)
                .title("Joystick unavailable")
                .description(error.clone())
                .role("alert")
                .build(&k),
        );
    }

    children.push(section(
        &k,
        "visualizer-section",
        "Joystick",
        vec![visualizer(&k, s)],
    ));

    let mut mouse_children = vec![
        Field::new()
            .label("Mouse device")
            .prefix("Pick the mouse to grab when the trigger activates.")
            .control(mouse_select)
            .build(&k),
        row()
            .key("mouse-actions")
            .gap(space::S2)
            .center_y()
            .child(
                Button::new("Rescan")
                    .variant(ButtonVariant::Outline)
                    .on_press(rescan_mice)
                    .build(&k)
                    .key("rescan-mice"),
            )
            .child(
                text(match (&s.mouse_name, &s.mouse_path) {
                    (Some(name), Some(path)) => format!("Selected: {name} ({path})"),
                    _ => "Choose device".to_string(),
                })
                .key("mouse-selected")
                .font(k.ty.small)
                .color(c.text_muted),
            ),
    ];
    if let Some(error) = &s.mouse_error {
        mouse_children.push(
            Callout::new()
                .variant(CalloutVariant::Danger)
                .title("Mouse error")
                .description(error.clone())
                .role("alert")
                .build(&k),
        );
    } else if s.mouse_path.is_none() {
        mouse_children.push(
            Callout::new()
                .variant(CalloutVariant::Warning)
                .title("Choose device")
                .description("No mouse is selected. Pick one above or rescan devices.")
                .role("status")
                .build(&k),
        );
    }
    children.push(section(&k, "mouse-section", "Mouse", mouse_children));

    let trigger_label = crate::trigger::Trigger::parse(&s.settings.trigger)
        .map(|trigger| trigger.label())
        .unwrap_or_else(|_| s.settings.trigger.clone());
    let mut trigger_children = vec![labeled_row(
        &k,
        "Trigger",
        text(trigger_label)
            .key("trigger-label")
            .font(k.ty.mono)
            .color(c.text_base),
    )];
    if s.capture_active {
        trigger_children.push(
            row()
                .key("capture-active")
                .gap(space::S3)
                .center_y()
                .w_full()
                .child(
                    Button::new("Cancel capture")
                        .variant(ButtonVariant::Outline)
                        .on_press(cancel_capture)
                        .build(&k)
                        .key("cancel-capture"),
                )
                .child(
                    col()
                        .gap(space::S1)
                        .grow(1.0)
                        .child(
                            text(s.capture_message.clone())
                                .font(k.ty.ui)
                                .color(c.text_base),
                        )
                        .child(
                            text("Press keys or buttons")
                                .key("capture-combo")
                                .font(k.ty.mono)
                                .color(c.text_accent)
                                .live_text(&s.live.combo_text),
                        ),
                ),
        );
    } else {
        trigger_children.push(
            row()
                .key("capture-idle")
                .gap(space::S3)
                .center_y()
                .w_full()
                .child(
                    Button::new("Set trigger")
                        .variant(ButtonVariant::Submit)
                        .on_press(begin_capture)
                        .build(&k)
                        .key("set-trigger"),
                )
                .child(
                    text("Press any key, mouse button or combo; Escape cancels.")
                        .font(k.ty.small)
                        .color(c.text_muted),
                ),
        );
    }
    let mode_index = usize::from(s.settings.trigger_mode == TriggerMode::Hold);
    trigger_children.push(labeled_row(
        &k,
        "Trigger mode",
        SegmentedControl::new(&["Toggle", "Hold"], Some(mode_index))
            .key("trigger-mode")
            .label("Trigger mode")
            .fit()
            .on_pick(pick_trigger_mode)
            .build(&k),
    ));
    children.push(section(&k, "trigger-section", "Trigger", trigger_children));

    children.push(section(
        &k,
        "settings-section",
        "Settings",
        vec![
            Switch::new(s.settings.coupled)
                .key("coupled")
                .label("Coupled")
                .description("Spring the stick back toward center while active.")
                .on_toggle(toggle_coupled)
                .build(&k),
            slider_row(
                &k,
                "center-speed-x",
                "Center speed X",
                format!("{:.2}/s", s.settings.center_speed_x),
                Slider::new("center-speed-x", s.settings.center_speed_x as f32)
                    .range(0.0..=1.0)
                    .step(0.01)
                    .label("Center speed X")
                    .hide_label()
                    .value_text(format!("{:.2}/s", s.settings.center_speed_x))
                    .width(220.0)
                    .on_change(|s: &mut UiState, v, done| {
                        s.settings.center_speed_x = f64::from(v);
                        send_settings(s, save_mode(done));
                    })
                    .build(&k),
            ),
            slider_row(
                &k,
                "center-speed-y",
                "Center speed Y",
                format!("{:.2}/s", s.settings.center_speed_y),
                Slider::new("center-speed-y", s.settings.center_speed_y as f32)
                    .range(0.0..=1.0)
                    .step(0.01)
                    .label("Center speed Y")
                    .hide_label()
                    .value_text(format!("{:.2}/s", s.settings.center_speed_y))
                    .width(220.0)
                    .on_change(|s: &mut UiState, v, done| {
                        s.settings.center_speed_y = f64::from(v);
                        send_settings(s, save_mode(done));
                    })
                    .build(&k),
            ),
            slider_row(
                &k,
                "sensitivity-x",
                "Sensitivity X",
                format!("{:.2}×", s.settings.sensitivity_x),
                Slider::new("sensitivity-x", s.settings.sensitivity_x as f32)
                    .range(0.01..=10.0)
                    .step(0.01)
                    .label("Sensitivity X")
                    .hide_label()
                    .value_text(format!("{:.2}×", s.settings.sensitivity_x))
                    .width(220.0)
                    .on_change(|s: &mut UiState, v, done| {
                        s.settings.sensitivity_x = f64::from(v);
                        send_settings(s, save_mode(done));
                    })
                    .build(&k),
            ),
            slider_row(
                &k,
                "sensitivity-y",
                "Sensitivity Y",
                format!("{:.2}×", s.settings.sensitivity_y),
                Slider::new("sensitivity-y", s.settings.sensitivity_y as f32)
                    .range(0.01..=10.0)
                    .step(0.01)
                    .label("Sensitivity Y")
                    .hide_label()
                    .value_text(format!("{:.2}×", s.settings.sensitivity_y))
                    .width(220.0)
                    .on_change(|s: &mut UiState, v, done| {
                        s.settings.sensitivity_y = f64::from(v);
                        send_settings(s, save_mode(done));
                    })
                    .build(&k),
            ),
            slider_row(
                &k,
                "deadzone",
                "Deadzone",
                format!("{:.2}", s.settings.deadzone),
                Slider::new("deadzone", s.settings.deadzone as f32)
                    .range(0.0..=0.95)
                    .step(0.01)
                    .label("Deadzone")
                    .hide_label()
                    .value_text(format!("{:.2}", s.settings.deadzone))
                    .width(220.0)
                    .on_change(|s: &mut UiState, v, done| {
                        s.settings.deadzone = f64::from(v);
                        send_settings(s, save_mode(done));
                    })
                    .build(&k),
            ),
            Switch::new(s.settings.invert_x)
                .key("invert-x")
                .label("Invert X")
                .on_toggle(toggle_invert_x)
                .build(&k),
            Switch::new(s.settings.invert_y)
                .key("invert-y")
                .label("Invert Y")
                .on_toggle(toggle_invert_y)
                .build(&k),
            slider_row(
                &k,
                "smoothing",
                "Smoothing",
                format!("{:.2}", s.settings.smoothing),
                Slider::new("smoothing", s.settings.smoothing as f32)
                    .range(0.0..=0.99)
                    .step(0.01)
                    .label("Smoothing")
                    .hide_label()
                    .value_text(format!("{:.2}", s.settings.smoothing))
                    .width(220.0)
                    .on_change(|s: &mut UiState, v, done| {
                        s.settings.smoothing = f64::from(v);
                        send_settings(s, save_mode(done));
                    })
                    .build(&k),
            ),
            slider_row(
                &k,
                "polling-hz",
                "Polling rate",
                format!("{} Hz", s.settings.polling_hz),
                Slider::new("polling-hz", s.settings.polling_hz as f32)
                    .range(1.0..=1000.0)
                    .step(1.0)
                    .label("Polling rate")
                    .hide_label()
                    .value_text(format!("{} Hz", s.settings.polling_hz))
                    .width(220.0)
                    .on_change(|s: &mut UiState, v, done| {
                        s.settings.polling_hz = (v.round() as u32).clamp(1, 1000);
                        send_settings(s, save_mode(done));
                    })
                    .build(&k),
            ),
        ],
    ));

    let preset_name_control = TextInput::new(&s.preset_name)
        .label("Preset name")
        .placeholder("e.g. DCS")
        .width(None)
        .on_edit(preset_name_edit)
        .build(&k);
    let import_control = TextInput::new(&s.import_path)
        .label("Import preset file")
        .placeholder("path/to/preset.toml")
        .width(None)
        .on_edit(import_path_edit)
        .build(&k);
    children.push(section(
        &k,
        "presets-section",
        "Presets",
        vec![
            Field::new()
                .label("Preset name")
                .prefix("Save the current settings as a named preset.")
                .control(preset_name_control)
                .build(&k),
            row()
                .key("preset-save-row")
                .gap(space::S2)
                .center_y()
                .child(
                    Button::new("Save preset")
                        .variant(ButtonVariant::Submit)
                        .on_press(save_preset)
                        .build(&k)
                        .key("save-preset"),
                ),
            Field::new()
                .label("Preset")
                .prefix("Load or delete a saved preset.")
                .control(preset_select)
                .build(&k),
            row()
                .key("preset-actions")
                .gap(space::S2)
                .center_y()
                .child(
                    Button::new("Load preset")
                        .variant(ButtonVariant::Submit)
                        .disabled(s.preset_selected.is_none())
                        .on_press(load_preset)
                        .build(&k)
                        .key("load-preset"),
                )
                .child(
                    Button::new("Delete preset")
                        .variant(ButtonVariant::Danger)
                        .disabled(s.preset_selected.is_none())
                        .on_press(delete_preset)
                        .build(&k)
                        .key("delete-preset"),
                ),
            Field::new()
                .label("Import preset file")
                .prefix("Import a settings TOML file as a preset named after its file stem.")
                .control(import_control)
                .build(&k),
            row()
                .key("preset-import-row")
                .gap(space::S2)
                .center_y()
                .child(
                    Button::new("Import preset")
                        .variant(ButtonVariant::Outline)
                        .on_press(import_preset)
                        .build(&k)
                        .key("import-preset"),
                ),
        ],
    ));

    children.push(
        text(format!("Config: {}", s.config_path.display()))
            .key("config-path")
            .font(k.ty.small)
            .color(c.text_faint),
    );

    let body = col().key("window").role("window").fill(c.page).child(
        col()
            .key("content")
            .grow(1.0)
            .min_h(0.0)
            .w_full()
            .scroll(ScrollSpec::default())
            .padding(space::S6)
            .gap(space::S6)
            .children(children),
    );
    rune_kit::root(body, overlays)
}

fn section(k: &Kit, key: &str, title: &str, children: Vec<El>) -> El {
    let c = &k.c;
    let mut card = col()
        .key("card")
        .w_full()
        .padding(space::S3)
        .gap(space::S2)
        .fill(c.bg_base)
        .radius(radius::MD)
        .border(1.0, c.border_base);
    for child in children {
        card = card.child(child);
    }
    col()
        .key(key)
        .w_full()
        .gap(space::S2)
        .child(
            text(title)
                .key("header")
                .font(k.ty.ui_medium)
                .color(c.text_muted),
        )
        .child(card)
}

fn labeled_row(k: &Kit, label: &str, control: El) -> El {
    row()
        .key(format!("row-{label}"))
        .w_full()
        .gap(space::S3)
        .center_y()
        .justify_between()
        .child(text(label).font(k.ty.ui).color(k.c.text_base).a11y_hidden())
        .child(control)
}

fn slider_row(k: &Kit, key: &str, label: &str, value: String, slider: El) -> El {
    row()
        .key(key)
        .w_full()
        .gap(space::S3)
        .center_y()
        .justify_between()
        .child(text(label).font(k.ty.ui).color(k.c.text_base).a11y_hidden())
        .child(
            row().gap(space::S2).center_y().child(slider).child(
                text(value)
                    .key("value")
                    .font(k.ty.small)
                    .color(k.c.text_muted)
                    // Fixed width: a variable-width value would shove the slider around.
                    .w(64.0)
                    .align(Align::End)
                    .a11y_hidden(),
            ),
        )
}

fn mouse_picker(k: &Kit, s: &UiState, overlays: &mut Vec<El>) -> El {
    let options: Vec<SelectOption> = s
        .mice
        .iter()
        .map(|mouse| {
            SelectOption::new(
                mouse.path.clone(),
                format!("{} — {}", mouse.name, mouse.path),
            )
        })
        .collect();
    Select::options("mouse-device", &options)
        .label("Mouse device")
        .placeholder("Choose device")
        .current(s.mouse_path.as_deref())
        .current_label(s.mouse_name.as_deref())
        .open_state(&s.mouse_picker, |s: &mut UiState| &mut s.mouse_picker)
        .on_choose(choose_mouse)
        .appearance(SelectAppearance::Field)
        .fill()
        .build(k, overlays)
}

fn preset_picker(k: &Kit, s: &UiState, overlays: &mut Vec<El>) -> El {
    let options: Vec<SelectOption> = s
        .presets
        .iter()
        .map(|name| SelectOption::new(name.clone(), name.clone()))
        .collect();
    Select::options("preset", &options)
        .label("Preset")
        .placeholder("Choose preset")
        .current(s.preset_selected.as_deref())
        .open_state(&s.preset_picker, |s: &mut UiState| &mut s.preset_picker)
        .on_choose(select_preset)
        .appearance(SelectAppearance::Field)
        .fill()
        .build(k, overlays)
}

fn visualizer(k: &Kit, s: &UiState) -> El {
    let c = &k.c;
    let pad = el()
        .key("pad")
        .role("img")
        .label("Live joystick position")
        .size(148.0, 148.0)
        .radius(16.0)
        .fill(c.layer_01)
        .border(1.0, c.border_base)
        .child(
            el().key("vline")
                .size(1.0, 124.0)
                .absolute(73.5, 12.0)
                .fill(c.border_muted)
                .a11y_hidden(),
        )
        .child(
            el().key("hline")
                .size(124.0, 1.0)
                .absolute(12.0, 73.5)
                .fill(c.border_muted)
                .a11y_hidden(),
        )
        .child(
            el().key("dot")
                .size(16.0, 16.0)
                .radius(8.0)
                .absolute(66.0, 66.0)
                .fill(c.bg_accent)
                .live_offset(&s.live.dot_offset)
                .a11y_hidden(),
        );
    row()
        .key("visualizer")
        .gap(space::S6)
        .center_y()
        .child(pad)
        .child(
            col()
                .gap(space::S1)
                .child(text("Axes").font(k.ty.small).color(c.text_muted))
                .child(
                    text("X +0.00  Y +0.00")
                        .key("axes-readout")
                        .font(k.ty.mono)
                        .color(c.text_base)
                        .live_text(&s.live.axes_text),
                ),
        )
}

/// Constructs a UI state for headless tests with a controllable command queue.
#[cfg(test)]
fn test_state(settings: Settings, worker: Option<WorkerHandle>) -> UiState {
    UiState::new(
        PathBuf::from("/tmp/test-config.toml"),
        settings,
        Vec::new(),
        None,
        SharedLive::default(),
        worker,
    )
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;
    use std::sync::{Arc, Mutex};

    use rune::{Env, Runtime};

    use super::*;

    fn test_runtime(settings: Settings, worker: Option<WorkerHandle>) -> Runtime<UiState> {
        Runtime::new(
            test_state(settings, worker),
            view,
            (680.0, 1400.0),
            Env::new(true, 1.0),
        )
    }

    #[test]
    fn controls_update_settings_and_send_commands() {
        let commands = Arc::new(Mutex::new(VecDeque::new()));
        let handle = WorkerHandle::from_queue(Arc::clone(&commands));
        let mut rt = test_runtime(Settings::default(), Some(handle));
        rt.frame(0.0);

        // Switch toggles and sends an immediate save command.
        rt.click("coupled");
        rt.frame(0.0);
        assert!(!rt.state.settings.coupled);
        assert!(matches!(
            commands.lock().unwrap().pop_front(),
            Some(Command::SetSettings {
                save: SaveMode::Immediate,
                ..
            })
        ));

        // Trigger capture and mouse selection send commands.
        rt.click("set-trigger");
        rt.frame(0.0);
        assert!(matches!(
            commands.lock().unwrap().pop_front(),
            Some(Command::BeginCapture)
        ));

        // A preset save reads the text field and validates a non-empty name.
        rt.update(|s, _| s.preset_name.replace_text("dcs"));
        rt.frame(0.0);
        rt.click("save-preset");
        rt.frame(0.0);
        assert!(matches!(
            commands.lock().unwrap().pop_front(),
            Some(Command::SavePreset { name }) if name == "dcs"
        ));
    }

    #[test]
    fn trigger_capture_escape_cancels_and_worker_updates_render() {
        let commands = Arc::new(Mutex::new(VecDeque::new()));
        let handle = WorkerHandle::from_queue(Arc::clone(&commands));
        let mut rt = test_runtime(Settings::default(), Some(handle));
        rt.update(|s, _| {
            apply_update(
                s,
                UiUpdate::Capture {
                    active: true,
                    message: "Release held keys".to_string(),
                },
            );
        });
        rt.frame(0.0);
        assert!(rt.find("capture-active").is_some());
        rt.update(|s, tx| {
            assert!(on_key(
                s,
                &KeyEvent {
                    key: Key::Escape,
                    mods: rune::Mods::default(),
                },
                tx,
            ));
        });
        rt.frame(0.0);
        assert!(matches!(
            commands.lock().unwrap().pop_front(),
            Some(Command::CancelCapture)
        ));
    }

    #[test]
    fn updates_mouse_presets_and_settings() {
        let mut state = test_state(Settings::default(), None);
        apply_update(
            &mut state,
            UiUpdate::Mice {
                mice: vec![MouseEntry {
                    path: "/dev/input/event1".to_string(),
                    name: "Mouse".to_string(),
                }],
                selected_path: None,
                selected_name: None,
                error: Some("no mouse found".to_string()),
            },
        );
        assert_eq!(state.mice.len(), 1);
        assert_eq!(state.mouse_error.as_deref(), Some("no mouse found"));
        apply_update(&mut state, UiUpdate::Presets(vec!["dcs".to_string()]));
        state.preset_selected = Some("missing".to_string());
        apply_update(&mut state, UiUpdate::Presets(vec!["dcs".to_string()]));
        assert_eq!(state.preset_selected, None);
    }
}
