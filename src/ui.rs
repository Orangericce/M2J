//! Minimal functional Rune UI for M2J.
//!
//! The layout and visual language are intentionally simple: Phase 3 proves the controls and
//! live data plumbing work; the final look is decided afterwards.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use rune::tok::{radius, space};
use rune::{
    Align, App, AppSpec, Cx, El, FileDialogOptions, FileDialogResult, Icon, Key, KeyEvent, Live,
    LiveText, ScrollSpec, TextEdit, Tx, col, el, row, text,
};
use rune_kit::{
    Badge, BadgeVariant, Button, ButtonVariant, Callout, CalloutVariant, ControlSize, Field,
    IconButton, Kit, Placement, SegmentedControl, Select, SelectAppearance, SelectOption,
    SelectState, Slider, Switch, TextInput, glyphs,
};

use crate::config::{Config, SavedMouse, Settings, TriggerMode};
use crate::worker::{self, Command, SaveMode, WorkerHandle};

/// Travel of the visualizer dot at full deflection, in points.
pub const DOT_RANGE: f32 = 56.0;

/// Curved-backwards arrow: restores one setting to its default.
static ICON_RESET: Icon = Icon {
    name: "m2j-reset",
    view: 24.0,
    body: r#"<path d="M3 12a9 9 0 1 0 9-9 9.75 9.75 0 0 0-6.74 2.74L3 8" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"/><path d="M3 3v5h5" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"/>"#,
};

/// Which value readout was clicked open into a text input; `None` shows every readout.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ValueField {
    Sensitivity,
    SensXPct,
    SensYPct,
    CenterSpeed,
    CenterXPct,
    CenterYPct,
    Deadzone,
    Smoothing,
    Polling,
}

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
    Presets {
        presets: Vec<String>,
        /// The preset whose values are the reset baseline, if any. Changes autofill the name.
        loaded: Option<String>,
        /// Values reset controls restore: the loaded preset, or built-in defaults.
        baseline: Settings,
    },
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
    /// The loaded preset as the worker last reported it; a change autofills the name field.
    pub preset_loaded: Option<String>,
    /// Values reset controls restore: the loaded preset, or built-in defaults.
    pub baseline: Settings,
    /// True while the preset name textbox holds a name the last save rejected.
    pub preset_name_error: bool,
    pub preset_name: TextEdit,
    pub mouse_picker: SelectState,
    pub preset_picker: SelectState,
    pub status: String,
    pub notice: Option<String>,
    pub notice_kind: NoticeKind,
    pub joystick_error: Option<String>,
    pub capture_active: bool,
    pub capture_message: String,
    /// The value field whose readout was clicked open into a text input.
    pub editing: Option<ValueField>,
    /// Numeric inputs paired with each slider, kept in sync with `settings` on commit and
    /// on every settings update from the worker.
    pub sens_input: TextEdit,
    pub sens_x_pct_input: TextEdit,
    pub sens_y_pct_input: TextEdit,
    pub center_input: TextEdit,
    pub center_x_pct_input: TextEdit,
    pub center_y_pct_input: TextEdit,
    pub deadzone_input: TextEdit,
    pub smoothing_input: TextEdit,
    pub polling_input: TextEdit,
    pub live: SharedLive,
    pub worker: Option<WorkerHandle>,
}

impl UiState {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        config_path: PathBuf,
        settings: Settings,
        presets: Vec<String>,
        loaded: Option<String>,
        baseline: Settings,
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
        let preset_name = loaded.clone().unwrap_or_default();
        Self {
            config_path,
            mice,
            mouse_path,
            mouse_name,
            mouse_error: None,
            presets,
            preset_selected: loaded.clone(),
            preset_loaded: loaded,
            baseline,
            preset_name_error: false,
            preset_name: TextEdit::new(preset_name),
            mouse_picker: SelectState::new(),
            preset_picker: SelectState::new(),
            status: format!(
                "Inactive — mouse free ({})",
                crate::worker::trigger_detail(&label)
            ),
            notice: None,
            notice_kind: NoticeKind::Info,
            joystick_error: None,
            capture_active: false,
            capture_message: "Press keys or buttons".to_string(),
            editing: None,
            sens_input: TextEdit::new(format!("{:.2}", settings.sensitivity)),
            sens_x_pct_input: TextEdit::new(format!("{}", settings.sensitivity_x_pct)),
            sens_y_pct_input: TextEdit::new(format!("{}", settings.sensitivity_y_pct)),
            center_input: TextEdit::new(format!("{:.2}", settings.center_speed)),
            center_x_pct_input: TextEdit::new(format!("{}", settings.center_speed_x_pct)),
            center_y_pct_input: TextEdit::new(format!("{}", settings.center_speed_y_pct)),
            deadzone_input: TextEdit::new(format!("{:.2}", settings.deadzone)),
            smoothing_input: TextEdit::new(format!("{:.2}", settings.smoothing)),
            polling_input: TextEdit::new(format!("{}", settings.polling_hz)),
            live,
            worker,
            // Moved last: the numeric inputs above borrow `settings` first.
            settings,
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
        UiUpdate::Settings(settings) => {
            state.settings = settings;
            refresh_value_inputs(state);
        }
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
        UiUpdate::Presets {
            presets,
            loaded,
            baseline,
        } => {
            state.presets = presets;
            state.baseline = baseline;
            // Only a change of the loaded preset refills the name field, so unrelated preset
            // list updates never clobber what the user is typing.
            if loaded != state.preset_loaded {
                state.preset_loaded = loaded.clone();
                state.preset_selected = loaded.clone();
                state
                    .preset_name
                    .replace_text(loaded.as_deref().unwrap_or(""));
                state.preset_name_error = false;
            }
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
    let loaded = config.loaded_preset.clone();
    let baseline = loaded
        .as_deref()
        .and_then(|name| config.presets.get(name))
        .cloned()
        .unwrap_or_default();
    let saved_mouse = config.mouse.clone();
    let mut spec = AppSpec::without_init("M2J", (680.0, 760.0), view);
    spec.min_size = Some((480.0, 400.0));
    spec.on_key = Some(on_key);
    let app = App::new(spec).args(rune_args).on_key_capture(space_guard);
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
            UiState::new(
                config_path,
                settings,
                presets,
                loaded,
                baseline,
                saved_mouse,
                live,
                worker,
            )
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

/// While trigger capture listens, Space belongs to the trigger: consuming it here stops a
/// focused control (switch, button) from toggling instead of firing the trigger.
fn space_guard(s: &mut UiState, ev: &KeyEvent, _: &mut Tx) -> bool {
    s.capture_active && ev.key == Key::Text(" ".to_owned())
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
    if crate::config::validate_preset_name(&name).is_err() {
        s.preset_name_error = true;
        return;
    }
    s.preset_name_error = false;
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

fn import_preset(_s: &mut UiState, tx: &mut Tx) {
    let options = FileDialogOptions {
        title: "Import preset".to_string(),
        ..Default::default()
    }
    .filter("TOML", &["toml"]);
    tx.open_file(options, import_preset_result);
}

fn import_preset_result(s: &mut UiState, result: FileDialogResult, _: &mut Tx) {
    match result {
        Ok(Some(path)) => send_command(s, Command::ImportPreset { path }),
        Ok(None) => {}
        Err(err) => {
            s.notice = Some(format!("{err:#}"));
            s.notice_kind = NoticeKind::Danger;
        }
    }
}

fn export_preset(_s: &mut UiState, tx: &mut Tx) {
    let options = FileDialogOptions {
        title: "Export preset".to_string(),
        file_name: Some("m2j-preset.toml".to_string()),
        ..Default::default()
    }
    .filter("TOML", &["toml"]);
    tx.save_file(options, export_preset_result);
}

fn export_preset_result(s: &mut UiState, result: FileDialogResult, _: &mut Tx) {
    match result {
        Ok(Some(path)) => match s.settings.to_preset_toml() {
            Ok(toml) => match std::fs::write(&path, toml) {
                Ok(()) => {
                    s.notice = Some(format!("Exported preset to {}", path.display()));
                    s.notice_kind = NoticeKind::Info;
                }
                Err(err) => {
                    s.notice = Some(format!("cannot write {}: {err}", path.display()));
                    s.notice_kind = NoticeKind::Danger;
                }
            },
            Err(err) => {
                s.notice = Some(format!("{err:#}"));
                s.notice_kind = NoticeKind::Danger;
            }
        },
        Ok(None) => {}
        Err(err) => {
            s.notice = Some(format!("{err:#}"));
            s.notice_kind = NoticeKind::Danger;
        }
    }
}

fn reveal_config_location(s: &mut UiState, tx: &mut Tx) {
    if let Err(err) = tx.reveal_path(&s.config_path) {
        s.notice = Some(format!("cannot open file location: {err}"));
        s.notice_kind = NoticeKind::Danger;
    }
}

fn preset_name_edit(s: &mut UiState) -> &mut TextEdit {
    s.preset_name_error = false;
    &mut s.preset_name
}

fn toggle_sens_individual(s: &mut UiState) {
    s.settings.sensitivity_individual = !s.settings.sensitivity_individual;
    send_settings(s, SaveMode::Immediate);
}

fn toggle_center_individual(s: &mut UiState) {
    s.settings.center_speed_individual = !s.settings.center_speed_individual;
    send_settings(s, SaveMode::Immediate);
}

/// Restores every setting, the trigger included, to the loaded preset's values, or the built-in
/// defaults when no preset is loaded.
fn reset_defaults(s: &mut UiState) {
    s.settings = s.baseline.clone();
    s.editing = None;
    refresh_value_inputs(s);
    send_settings(s, SaveMode::Immediate);
}

/// Restores the one setting a value control belongs to to its preset value and resyncs the
/// input.
fn reset_value(s: &mut UiState, field: ValueField) {
    let baseline = s.baseline.clone();
    match field {
        ValueField::Sensitivity => s.settings.sensitivity = baseline.sensitivity,
        ValueField::SensXPct => s.settings.sensitivity_x_pct = baseline.sensitivity_x_pct,
        ValueField::SensYPct => s.settings.sensitivity_y_pct = baseline.sensitivity_y_pct,
        ValueField::CenterSpeed => s.settings.center_speed = baseline.center_speed,
        ValueField::CenterXPct => s.settings.center_speed_x_pct = baseline.center_speed_x_pct,
        ValueField::CenterYPct => s.settings.center_speed_y_pct = baseline.center_speed_y_pct,
        ValueField::Deadzone => s.settings.deadzone = baseline.deadzone,
        ValueField::Smoothing => s.settings.smoothing = baseline.smoothing,
        ValueField::Polling => s.settings.polling_hz = baseline.polling_hz,
    }
    s.editing = None;
    refresh_value_inputs(s);
    send_settings(s, SaveMode::Immediate);
}

/// Parses a numeric input on Enter, clamping out-of-range values to the slider's range;
/// unparsable text keeps the current value.
fn parse_clamped(edit: &mut TextEdit, current: f64, min: f64, max: f64) -> f64 {
    edit.text
        .trim()
        .parse::<f64>()
        .unwrap_or(current)
        .clamp(min, max)
}

fn sens_edit(s: &mut UiState) -> &mut TextEdit {
    &mut s.sens_input
}

fn sens_x_pct_edit(s: &mut UiState) -> &mut TextEdit {
    &mut s.sens_x_pct_input
}

fn sens_y_pct_edit(s: &mut UiState) -> &mut TextEdit {
    &mut s.sens_y_pct_input
}

fn center_edit(s: &mut UiState) -> &mut TextEdit {
    &mut s.center_input
}

fn center_x_pct_edit(s: &mut UiState) -> &mut TextEdit {
    &mut s.center_x_pct_input
}

fn center_y_pct_edit(s: &mut UiState) -> &mut TextEdit {
    &mut s.center_y_pct_input
}

fn deadzone_edit(s: &mut UiState) -> &mut TextEdit {
    &mut s.deadzone_input
}

fn smoothing_edit(s: &mut UiState) -> &mut TextEdit {
    &mut s.smoothing_input
}

fn polling_edit(s: &mut UiState) -> &mut TextEdit {
    &mut s.polling_input
}

fn commit_sensitivity(s: &mut UiState, _: &mut Tx) {
    let value = parse_clamped(&mut s.sens_input, s.settings.sensitivity, 0.01, 10.0);
    s.settings.sensitivity = value;
    s.sens_input.replace_text(format!("{value:.2}"));
    s.editing = None;
    send_settings(s, SaveMode::Immediate);
}

fn commit_sensitivity_x_pct(s: &mut UiState, _: &mut Tx) {
    let value = parse_clamped(
        &mut s.sens_x_pct_input,
        s.settings.sensitivity_x_pct,
        0.0,
        200.0,
    );
    s.settings.sensitivity_x_pct = value;
    s.sens_x_pct_input.replace_text(format!("{value:.0}"));
    s.editing = None;
    send_settings(s, SaveMode::Immediate);
}

fn commit_sensitivity_y_pct(s: &mut UiState, _: &mut Tx) {
    let value = parse_clamped(
        &mut s.sens_y_pct_input,
        s.settings.sensitivity_y_pct,
        0.0,
        200.0,
    );
    s.settings.sensitivity_y_pct = value;
    s.sens_y_pct_input.replace_text(format!("{value:.0}"));
    s.editing = None;
    send_settings(s, SaveMode::Immediate);
}

fn commit_center_speed(s: &mut UiState, _: &mut Tx) {
    let value = parse_clamped(&mut s.center_input, s.settings.center_speed, 0.0, 1.0);
    s.settings.center_speed = value;
    s.center_input.replace_text(format!("{value:.2}"));
    s.editing = None;
    send_settings(s, SaveMode::Immediate);
}

fn commit_center_x_pct(s: &mut UiState, _: &mut Tx) {
    let value = parse_clamped(
        &mut s.center_x_pct_input,
        s.settings.center_speed_x_pct,
        0.0,
        200.0,
    );
    s.settings.center_speed_x_pct = value;
    s.center_x_pct_input.replace_text(format!("{value:.0}"));
    s.editing = None;
    send_settings(s, SaveMode::Immediate);
}

fn commit_center_y_pct(s: &mut UiState, _: &mut Tx) {
    let value = parse_clamped(
        &mut s.center_y_pct_input,
        s.settings.center_speed_y_pct,
        0.0,
        200.0,
    );
    s.settings.center_speed_y_pct = value;
    s.center_y_pct_input.replace_text(format!("{value:.0}"));
    s.editing = None;
    send_settings(s, SaveMode::Immediate);
}

fn commit_deadzone(s: &mut UiState, _: &mut Tx) {
    let value = parse_clamped(&mut s.deadzone_input, s.settings.deadzone, 0.0, 0.95);
    s.settings.deadzone = value;
    s.deadzone_input.replace_text(format!("{value:.2}"));
    s.editing = None;
    send_settings(s, SaveMode::Immediate);
}

fn commit_smoothing(s: &mut UiState, _: &mut Tx) {
    let value = parse_clamped(&mut s.smoothing_input, s.settings.smoothing, 0.0, 0.99);
    s.settings.smoothing = value;
    s.smoothing_input.replace_text(format!("{value:.2}"));
    s.editing = None;
    send_settings(s, SaveMode::Immediate);
}

fn commit_polling(s: &mut UiState, _: &mut Tx) {
    let value = parse_clamped(
        &mut s.polling_input,
        s.settings.polling_hz as f64,
        1.0,
        1000.0,
    );
    s.settings.polling_hz = value.round() as u32;
    s.polling_input
        .replace_text(format!("{}", s.settings.polling_hz));
    s.editing = None;
    send_settings(s, SaveMode::Immediate);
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
    let trigger_empty = trigger_label.is_empty();
    let mut trigger_children = vec![labeled_row(
        &k,
        "Trigger",
        text(if trigger_empty {
            "no trigger set"
        } else {
            &trigger_label
        })
        .key("trigger-label")
        .font(k.ty.mono)
        .color(if trigger_empty {
            c.text_muted
        } else {
            c.text_base
        }),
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
                    text("Press any key, mouse button or combo.")
                        .font(k.ty.small)
                        .color(c.text_muted),
                ),
        );
    }
    let mode_index = usize::from(s.settings.trigger_mode == TriggerMode::Hold);
    trigger_children.push(
        row()
            .key("row-Trigger mode")
            .gap(space::S3)
            .center_y()
            .child(
                text("Trigger mode")
                    .font(k.ty.ui)
                    .color(c.text_base)
                    .a11y_hidden(),
            )
            .child(
                SegmentedControl::new(&["Toggle", "Hold"], Some(mode_index))
                    .key("trigger-mode")
                    .fit()
                    .aria_disabled(s.capture_active)
                    .on_pick(pick_trigger_mode)
                    .build(&k),
            ),
    );
    children.push(section(&k, "trigger-section", "Trigger", trigger_children));

    let capture = s.capture_active;
    let mut setting_children = vec![
        switch_labeled(
            &k,
            "coupled",
            "Coupled",
            Some("Spring the stick back toward center while active."),
            s.settings.coupled,
            capture,
            toggle_coupled,
        ),
        slider_row(
            &k,
            "sensitivity",
            "Sensitivity",
            Some(switch_labeled(
                &k,
                "sens-individual",
                "Individual",
                None,
                s.settings.sensitivity_individual,
                capture,
                toggle_sens_individual,
            )),
            vec![
                value_reset_button(
                    &k,
                    "reset-sensitivity",
                    "Sensitivity",
                    ValueField::Sensitivity,
                    capture,
                    s.settings.sensitivity != s.baseline.sensitivity,
                ),
                Slider::new("sensitivity", s.settings.sensitivity as f32)
                    .range(0.01..=10.0)
                    .step(0.01)
                    .label("Sensitivity")
                    .hide_label()
                    .width(220.0)
                    .disabled(capture)
                    .on_change(|s: &mut UiState, v, done| {
                        s.settings.sensitivity = f64::from(v);
                        s.sens_input
                            .replace_text(format!("{:.2}", s.settings.sensitivity));
                        send_settings(s, save_mode(done));
                    })
                    .build(&k),
                value_control(
                    &k,
                    "sensitivity",
                    "Sensitivity",
                    ValueField::Sensitivity,
                    s.editing == Some(ValueField::Sensitivity),
                    capture,
                    format!("{:.2}", s.settings.sensitivity),
                    72.0,
                    &s.sens_input,
                    sens_edit,
                    commit_sensitivity,
                ),
            ],
        ),
    ];
    if s.settings.sensitivity_individual {
        for (axis, pct, eff) in [
            (
                "x",
                s.settings.sensitivity_x_pct,
                s.settings.sensitivity * s.settings.sensitivity_x_pct / 100.0,
            ),
            (
                "y",
                s.settings.sensitivity_y_pct,
                s.settings.sensitivity * s.settings.sensitivity_y_pct / 100.0,
            ),
        ] {
            let pct_input = if axis == "x" {
                &s.sens_x_pct_input
            } else {
                &s.sens_y_pct_input
            };
            let field = if axis == "x" {
                ValueField::SensXPct
            } else {
                ValueField::SensYPct
            };
            let name = format!("Sensitivity {}", axis.to_uppercase());
            let show_reset = if axis == "x" {
                pct != s.baseline.sensitivity_x_pct
            } else {
                pct != s.baseline.sensitivity_y_pct
            };
            setting_children.push(slider_row(
                &k,
                &format!("sensitivity-{axis}"),
                &name,
                None,
                vec![
                    value_reset_button(
                        &k,
                        &format!("reset-sensitivity-{axis}"),
                        &name,
                        field,
                        capture,
                        show_reset,
                    ),
                    Slider::new(format!("sensitivity-{axis}"), pct as f32)
                        .range(0.0..=200.0)
                        .step(1.0)
                        .label("Sensitivity percentage")
                        .hide_label()
                        .width(220.0)
                        .disabled(capture)
                        .on_change(move |s: &mut UiState, v, done| {
                            let pct = f64::from(v);
                            if axis == "x" {
                                s.settings.sensitivity_x_pct = pct;
                            } else {
                                s.settings.sensitivity_y_pct = pct;
                            }
                            send_settings(s, save_mode(done));
                        })
                        .build(&k),
                    value_control(
                        &k,
                        &format!("sensitivity-{axis}"),
                        &format!("{name} percentage"),
                        field,
                        s.editing == Some(field),
                        capture,
                        format!("{pct:.0}% · {eff:.2}"),
                        104.0,
                        pct_input,
                        if axis == "x" {
                            sens_x_pct_edit
                        } else {
                            sens_y_pct_edit
                        },
                        if axis == "x" {
                            commit_sensitivity_x_pct
                        } else {
                            commit_sensitivity_y_pct
                        },
                    ),
                ],
            ));
        }
    }
    setting_children.push(slider_row(
        &k,
        "center-speed",
        "Center speed",
        Some(switch_labeled(
            &k,
            "center-individual",
            "Individual",
            None,
            s.settings.center_speed_individual,
            capture,
            toggle_center_individual,
        )),
        vec![
            value_reset_button(
                &k,
                "reset-center-speed",
                "Center speed",
                ValueField::CenterSpeed,
                capture,
                s.settings.center_speed != s.baseline.center_speed,
            ),
            Slider::new("center-speed", s.settings.center_speed as f32)
                .range(0.0..=1.0)
                .step(0.01)
                .label("Center speed")
                .hide_label()
                .width(220.0)
                .disabled(capture)
                .on_change(|s: &mut UiState, v, done| {
                    s.settings.center_speed = f64::from(v);
                    s.center_input
                        .replace_text(format!("{:.2}", s.settings.center_speed));
                    send_settings(s, save_mode(done));
                })
                .build(&k),
            value_control(
                &k,
                "center-speed",
                "Center speed",
                ValueField::CenterSpeed,
                s.editing == Some(ValueField::CenterSpeed),
                capture,
                format!("{:.2}", s.settings.center_speed),
                72.0,
                &s.center_input,
                center_edit,
                commit_center_speed,
            ),
        ],
    ));
    if s.settings.center_speed_individual {
        for (axis, pct) in [
            ("x", s.settings.center_speed_x_pct),
            ("y", s.settings.center_speed_y_pct),
        ] {
            let eff = crate::mapping::effective_center_speed(&s.settings, pct);
            let pct_input = if axis == "x" {
                &s.center_x_pct_input
            } else {
                &s.center_y_pct_input
            };
            let field = if axis == "x" {
                ValueField::CenterXPct
            } else {
                ValueField::CenterYPct
            };
            let name = format!("Center speed {}", axis.to_uppercase());
            let show_reset = if axis == "x" {
                pct != s.baseline.center_speed_x_pct
            } else {
                pct != s.baseline.center_speed_y_pct
            };
            setting_children.push(slider_row(
                &k,
                &format!("center-speed-{axis}"),
                &name,
                None,
                vec![
                    value_reset_button(
                        &k,
                        &format!("reset-center-speed-{axis}"),
                        &name,
                        field,
                        capture,
                        show_reset,
                    ),
                    Slider::new(format!("center-speed-{axis}"), pct as f32)
                        .range(0.0..=200.0)
                        .step(1.0)
                        .label("Center speed percentage")
                        .hide_label()
                        .width(220.0)
                        .disabled(capture)
                        .on_change(move |s: &mut UiState, v, done| {
                            let pct = f64::from(v);
                            if axis == "x" {
                                s.settings.center_speed_x_pct = pct;
                            } else {
                                s.settings.center_speed_y_pct = pct;
                            }
                            send_settings(s, save_mode(done));
                        })
                        .build(&k),
                    value_control(
                        &k,
                        &format!("center-speed-{axis}"),
                        &format!("{name} percentage"),
                        field,
                        s.editing == Some(field),
                        capture,
                        format!("{pct:.0}% · {eff:.2}"),
                        104.0,
                        pct_input,
                        if axis == "x" {
                            center_x_pct_edit
                        } else {
                            center_y_pct_edit
                        },
                        if axis == "x" {
                            commit_center_x_pct
                        } else {
                            commit_center_y_pct
                        },
                    ),
                ],
            ));
        }
    }
    setting_children.push(slider_row(
        &k,
        "deadzone",
        "Deadzone",
        None,
        vec![
            value_reset_button(
                &k,
                "reset-deadzone",
                "Deadzone",
                ValueField::Deadzone,
                capture,
                s.settings.deadzone != s.baseline.deadzone,
            ),
            Slider::new("deadzone", s.settings.deadzone as f32)
                .range(0.0..=0.95)
                .step(0.01)
                .label("Deadzone")
                .hide_label()
                .width(220.0)
                .disabled(capture)
                .on_change(|s: &mut UiState, v, done| {
                    s.settings.deadzone = f64::from(v);
                    s.deadzone_input
                        .replace_text(format!("{:.2}", s.settings.deadzone));
                    send_settings(s, save_mode(done));
                })
                .build(&k),
            value_control(
                &k,
                "deadzone",
                "Deadzone",
                ValueField::Deadzone,
                s.editing == Some(ValueField::Deadzone),
                capture,
                format!("{:.2}", s.settings.deadzone),
                72.0,
                &s.deadzone_input,
                deadzone_edit,
                commit_deadzone,
            ),
        ],
    ));
    setting_children.push(switch_labeled(
        &k,
        "invert-x",
        "Invert X",
        None,
        s.settings.invert_x,
        capture,
        toggle_invert_x,
    ));
    setting_children.push(switch_labeled(
        &k,
        "invert-y",
        "Invert Y",
        None,
        s.settings.invert_y,
        capture,
        toggle_invert_y,
    ));
    setting_children.push(slider_row(
        &k,
        "smoothing",
        "Smoothing",
        None,
        vec![
            value_reset_button(
                &k,
                "reset-smoothing",
                "Smoothing",
                ValueField::Smoothing,
                capture,
                s.settings.smoothing != s.baseline.smoothing,
            ),
            Slider::new("smoothing", s.settings.smoothing as f32)
                .range(0.0..=0.99)
                .step(0.01)
                .label("Smoothing")
                .hide_label()
                .width(220.0)
                .disabled(capture)
                .on_change(|s: &mut UiState, v, done| {
                    s.settings.smoothing = f64::from(v);
                    s.smoothing_input
                        .replace_text(format!("{:.2}", s.settings.smoothing));
                    send_settings(s, save_mode(done));
                })
                .build(&k),
            value_control(
                &k,
                "smoothing",
                "Smoothing",
                ValueField::Smoothing,
                s.editing == Some(ValueField::Smoothing),
                capture,
                format!("{:.2}", s.settings.smoothing),
                72.0,
                &s.smoothing_input,
                smoothing_edit,
                commit_smoothing,
            ),
        ],
    ));
    setting_children.push(slider_row(
        &k,
        "polling-hz",
        "Polling rate",
        None,
        vec![
            value_reset_button(
                &k,
                "reset-polling-hz",
                "Polling rate",
                ValueField::Polling,
                capture,
                s.settings.polling_hz != s.baseline.polling_hz,
            ),
            Slider::new("polling-hz", s.settings.polling_hz as f32)
                .range(1.0..=1000.0)
                .step(1.0)
                .label("Polling rate")
                .hide_label()
                .width(220.0)
                .disabled(capture)
                .on_change(|s: &mut UiState, v, done| {
                    s.settings.polling_hz = (v.round() as u32).clamp(1, 1000);
                    s.polling_input
                        .replace_text(format!("{}", s.settings.polling_hz));
                    send_settings(s, save_mode(done));
                })
                .build(&k),
            value_control(
                &k,
                "polling-hz",
                "Polling rate",
                ValueField::Polling,
                s.editing == Some(ValueField::Polling),
                capture,
                format!("{}", s.settings.polling_hz),
                72.0,
                &s.polling_input,
                polling_edit,
                commit_polling,
            ),
        ],
    ));
    children.push(section(
        &k,
        "settings-section",
        "Settings",
        setting_children,
    ));

    let preset_name_control = TextInput::new(&s.preset_name)
        .label("Preset name")
        .placeholder("e.g. DCS")
        .width(Some(240.0))
        .disabled(s.capture_active)
        .on_edit(preset_name_edit)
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
        ]
        .into_iter()
        .chain(s.preset_name_error.then(|| {
            text("Invalid name")
                .key("preset-name-error")
                .font(k.ty.small)
                .color(k.c.danger.fg)
        }))
        .chain([
            row()
                .key("preset-save-row")
                .gap(space::S2)
                .center_y()
                .child(
                    Button::new("Save preset")
                        .variant(ButtonVariant::Submit)
                        .disabled(s.capture_active)
                        .on_press(save_preset)
                        .build(&k)
                        .key("save-preset"),
                )
                .child(
                    IconButton::new(&glyphs::FOLDER)
                        .help("Reveal the config folder")
                        .disabled(s.capture_active)
                        .on_press(reveal_config_location)
                        .build(&k)
                        .key("reveal-config"),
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
                        .disabled(s.preset_selected.is_none() || s.capture_active)
                        .on_press(load_preset)
                        .build(&k)
                        .key("load-preset"),
                )
                .child(
                    Button::new("Delete preset")
                        .variant(ButtonVariant::Danger)
                        .disabled(s.preset_selected.is_none() || s.capture_active)
                        .on_press(delete_preset)
                        .build(&k)
                        .key("delete-preset"),
                )
                .child(
                    Button::new("Reset preset defaults")
                        .variant(ButtonVariant::Outline)
                        .help("Restore every setting, the trigger included, to the loaded preset (built-in defaults when none is loaded)")
                        .disabled(s.capture_active)
                        .on_press(reset_defaults)
                        .build(&k)
                        .key("reset-defaults"),
                ),
            row()
                .key("preset-transfer-row")
                .gap(space::S2)
                .center_y()
                .child(
                    Button::new("Import preset")
                        .variant(ButtonVariant::Outline)
                        .disabled(s.capture_active)
                        .on_press(import_preset)
                        .build(&k)
                        .key("import-preset"),
                )
                .child(
                    Button::new("Export preset")
                        .variant(ButtonVariant::Outline)
                        .disabled(s.capture_active)
                        .on_press(export_preset)
                        .build(&k)
                        .key("export-preset"),
                ),
        ]),
    ));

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

fn section(k: &Kit, key: &str, title: &str, children: impl IntoIterator<Item = El>) -> El {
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

fn slider_row(k: &Kit, key: &str, label: &str, beside: Option<El>, controls: Vec<El>) -> El {
    let mut label_cell = row()
        .key(format!("row-{key}-label"))
        .gap(space::S2)
        .center_y()
        .child(text(label).font(k.ty.ui).color(k.c.text_base).a11y_hidden());
    if let Some(beside) = beside {
        label_cell = label_cell.child(beside);
    }
    row()
        .key(key)
        .w_full()
        .gap(space::S3)
        .center_y()
        .justify_between()
        .child(label_cell)
        .child(row().gap(space::S2).center_y().children(controls))
}

/// A label with a compact switch beside it. `hide_label` keeps the switch's accessible name
/// while shrinking its root to the track, so only hovering the track toggles it.
fn switch_labeled(
    k: &Kit,
    key: &str,
    label: &str,
    description: Option<&str>,
    on: bool,
    disabled: bool,
    toggle: fn(&mut UiState),
) -> El {
    let mut label_cell = row()
        .gap(space::S2)
        .center_y()
        .child(text(label).font(k.ty.ui).color(k.c.text_base).a11y_hidden());
    if let Some(d) = description {
        label_cell = label_cell.child(text(d).font(k.ty.small).color(k.c.text_muted).a11y_hidden());
    }
    row()
        .key(format!("row-{key}"))
        .gap(space::S2)
        .center_y()
        .child(label_cell)
        .child(
            Switch::new(on)
                .key(key)
                .label(label)
                .hide_label()
                .disabled(disabled)
                .on_toggle(toggle)
                .build(k),
        )
}

/// Small icon button restoring one setting to its preset value. While the value already matches
/// the baseline a keyless spacer takes its place, so the row keeps its layout and the hidden
/// button drops out of `find` and the a11y tree.
fn value_reset_button(
    k: &Kit,
    key: &str,
    label: &str,
    field: ValueField,
    disabled: bool,
    show: bool,
) -> El {
    if !show {
        // shortcut: hardcodes the ControlSize::Small square (20 pt); re-check if the kit metrics change.
        return el().size(20.0, 20.0);
    }
    IconButton::new(&ICON_RESET)
        .control_size(ControlSize::Small)
        .help(format!("Reset {label} to its preset value"))
        .disabled(disabled)
        .on_press(move |s: &mut UiState| reset_value(s, field))
        .build(k)
        .key(key)
}

/// The merged value control: a fixed-width readout that swaps for a numeric text input when
/// clicked. Enter or blur commits through `commit_fn` (clamp, rewrite, save) and closes editing.
#[allow(clippy::too_many_arguments)]
fn value_control(
    k: &Kit,
    key: &str,
    label: &str,
    field: ValueField,
    editing: bool,
    disabled: bool,
    readout: String,
    width: f32,
    edit: &TextEdit,
    edit_fn: fn(&mut UiState) -> &mut TextEdit,
    commit_fn: fn(&mut UiState, &mut Tx),
) -> El {
    if editing {
        TextInput::new(edit)
            .width(Some(width))
            .label(label)
            .disabled(disabled)
            .select_all_on_focus(true)
            .on_edit(edit_fn)
            .on_submit(commit_fn)
            .on_blur(commit_fn)
            .build(k)
            .key(format!("{key}-input"))
    } else {
        let input_key = format!("{key}-input");
        text(readout)
            .key(format!("{key}-value"))
            .role("button")
            .label(format!("{label} value, click to type a new one"))
            .help("Click to type a value")
            .font(k.ty.small)
            .color(k.c.text_muted)
            .w(width)
            .align(Align::End)
            .disabled(disabled)
            .on_press(move |s: &mut UiState, tx: &mut Tx| {
                s.editing = Some(field);
                tx.focus(input_key.clone(), true);
            })
    }
}

/// Re-syncs every numeric input from `settings` after a settings update from the worker.
fn refresh_value_inputs(s: &mut UiState) {
    s.sens_input
        .replace_text(format!("{:.2}", s.settings.sensitivity));
    s.sens_x_pct_input
        .replace_text(format!("{}", s.settings.sensitivity_x_pct));
    s.sens_y_pct_input
        .replace_text(format!("{}", s.settings.sensitivity_y_pct));
    s.center_input
        .replace_text(format!("{:.2}", s.settings.center_speed));
    s.center_x_pct_input
        .replace_text(format!("{}", s.settings.center_speed_x_pct));
    s.center_y_pct_input
        .replace_text(format!("{}", s.settings.center_speed_y_pct));
    s.deadzone_input
        .replace_text(format!("{:.2}", s.settings.deadzone));
    s.smoothing_input
        .replace_text(format!("{:.2}", s.settings.smoothing));
    s.polling_input
        .replace_text(format!("{}", s.settings.polling_hz));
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
        .placement(Placement::BottomStart)
        .disabled(s.capture_active)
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
        .placement(Placement::BottomStart)
        .disabled(s.capture_active)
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
        Settings::default(),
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
        let presets = |presets: Vec<&str>, loaded: Option<&str>| UiUpdate::Presets {
            presets: presets.into_iter().map(String::from).collect(),
            loaded: loaded.map(String::from),
            baseline: Settings::default(),
        };
        apply_update(&mut state, presets(vec!["dcs"], None));
        state.preset_selected = Some("missing".to_string());
        apply_update(&mut state, presets(vec!["dcs"], None));
        assert_eq!(state.preset_selected, None);
    }

    #[test]
    fn loaded_preset_change_autofills_name_and_stores_baseline() {
        let mut state = test_state(Settings::default(), None);
        let preset = Settings {
            sensitivity: 4.0,
            ..Settings::default()
        };
        apply_update(
            &mut state,
            UiUpdate::Presets {
                presets: vec!["dcs".to_string()],
                loaded: Some("dcs".to_string()),
                baseline: preset.clone(),
            },
        );
        assert_eq!(state.preset_name.text, "dcs");
        assert_eq!(state.preset_selected.as_deref(), Some("dcs"));
        assert_eq!(state.baseline, preset);
        // An unrelated update with the same loaded preset must not clobber typing.
        state.preset_name.replace_text("typing");
        apply_update(
            &mut state,
            UiUpdate::Presets {
                presets: vec!["dcs".to_string(), "war".to_string()],
                loaded: Some("dcs".to_string()),
                baseline: preset,
            },
        );
        assert_eq!(state.preset_name.text, "typing");
        // The loaded preset going away clears the autofill, the selection and the baseline.
        apply_update(
            &mut state,
            UiUpdate::Presets {
                presets: vec!["war".to_string()],
                loaded: None,
                baseline: Settings::default(),
            },
        );
        assert_eq!(state.preset_name.text, "");
        assert_eq!(state.preset_selected, None);
        assert_eq!(state.baseline, Settings::default());
    }

    #[test]
    fn save_preset_flags_invalid_names_without_sending() {
        let commands = Arc::new(Mutex::new(VecDeque::new()));
        let handle = WorkerHandle::from_queue(Arc::clone(&commands));
        let mut rt = test_runtime(Settings::default(), Some(handle));
        rt.frame(0.0);
        // Empty and overlong names show the inline error and send nothing.
        for name in ["", "   ", &"x".repeat(51)] {
            rt.update(|s, _| s.preset_name.replace_text(name));
            rt.frame(0.0);
            rt.click("save-preset");
            rt.frame(0.0);
            assert!(rt.state.preset_name_error, "{name:?} should be invalid");
            assert!(rt.find("preset-name-error").is_some());
            assert!(commands.lock().unwrap().is_empty());
        }
        // Editing clears the error, and a valid name saves.
        rt.update(|s, _| {
            preset_name_edit(s);
        });
        rt.frame(0.0);
        assert!(!rt.state.preset_name_error);
        assert!(rt.find("preset-name-error").is_none());
        rt.update(|s, _| s.preset_name.replace_text("dcs"));
        rt.click("save-preset");
        rt.frame(0.0);
        assert!(matches!(
            commands.lock().unwrap().pop_front(),
            Some(Command::SavePreset { name }) if name == "dcs"
        ));
    }

    #[test]
    fn reset_arrows_only_show_when_value_differs_from_baseline() {
        let commands = Arc::new(Mutex::new(VecDeque::new()));
        let handle = WorkerHandle::from_queue(Arc::clone(&commands));
        let mut rt = test_runtime(Settings::default(), Some(handle));
        rt.frame(0.0);
        // Everything matches the baseline: no arrows anywhere.
        assert!(rt.find("reset-sensitivity").is_none());
        assert!(rt.find("reset-sensitivity-x").is_none());
        assert!(rt.find("reset-deadzone").is_none());
        // Changing one value shows only its arrow.
        rt.update(|s, _| s.settings.sensitivity = 3.0);
        rt.frame(0.0);
        assert!(rt.find("reset-sensitivity").is_some());
        assert!(rt.find("reset-deadzone").is_none());
        // Resetting the value hides the arrow again.
        rt.click("reset-sensitivity");
        rt.frame(0.0);
        assert!(rt.find("reset-sensitivity").is_none());
    }

    #[test]
    fn resets_target_the_loaded_preset_not_the_built_in_defaults() {
        let preset = Settings {
            sensitivity: 4.0,
            deadzone: 0.3,
            ..Settings::default()
        };
        let mut state = test_state(Settings::default(), None);
        apply_update(
            &mut state,
            UiUpdate::Presets {
                presets: vec!["dcs".to_string()],
                loaded: Some("dcs".to_string()),
                baseline: preset.clone(),
            },
        );
        state.settings.sensitivity = 9.0;
        state.settings.deadzone = 0.8;
        reset_defaults(&mut state);
        assert_eq!(state.settings.sensitivity, preset.sensitivity);
        assert_eq!(state.settings.deadzone, preset.deadzone);
        // The single-field reset uses the same baseline.
        state.settings.smoothing = 0.5;
        reset_value(&mut state, ValueField::Smoothing);
        assert_eq!(state.settings.smoothing, preset.smoothing);
    }

    #[test]
    fn space_guard_consumes_space_only_while_capturing() {
        let commands = Arc::new(Mutex::new(VecDeque::new()));
        let handle = WorkerHandle::from_queue(Arc::clone(&commands));
        let mut rt = test_runtime(Settings::default(), Some(handle));
        let space = || KeyEvent {
            key: Key::Text(" ".to_string()),
            mods: rune::Mods::default(),
        };
        // Idle: Space belongs to whatever control has focus.
        rt.update(|s, tx| {
            assert!(!space_guard(s, &space(), tx));
        });
        // Capturing: Space is consumed so a focused control cannot toggle it instead.
        rt.update(|s, tx| {
            s.capture_active = true;
            assert!(space_guard(s, &space(), tx));
        });
    }

    #[test]
    fn numeric_inputs_clamp_to_slider_ranges_on_commit() {
        let commands = Arc::new(Mutex::new(VecDeque::new()));
        let handle = WorkerHandle::from_queue(Arc::clone(&commands));
        let mut rt = test_runtime(Settings::default(), Some(handle));
        // Over-range sensitivity clamps to the slider max and the field shows it.
        rt.update(|s, tx| {
            s.sens_input.replace_text("42");
            commit_sensitivity(s, tx);
        });
        rt.frame(0.0);
        assert_eq!(rt.state.settings.sensitivity, 10.0);
        assert_eq!(rt.state.sens_input.text, "10.00");
        // Under-range percentage clamps to 0.
        rt.update(|s, tx| {
            s.sens_x_pct_input.replace_text("-5");
            commit_sensitivity_x_pct(s, tx);
        });
        rt.frame(0.0);
        assert_eq!(rt.state.settings.sensitivity_x_pct, 0.0);
        // Unparsable text keeps the current value.
        rt.update(|s, tx| {
            s.deadzone_input.replace_text("abc");
            commit_deadzone(s, tx);
        });
        rt.frame(0.0);
        assert_eq!(rt.state.settings.deadzone, Settings::default().deadzone);
    }

    #[test]
    fn reset_defaults_restores_every_setting() {
        let commands = Arc::new(Mutex::new(VecDeque::new()));
        let handle = WorkerHandle::from_queue(Arc::clone(&commands));
        let settings = Settings {
            sensitivity: 7.5,
            deadzone: 0.5,
            trigger: "KEY_A".to_string(),
            ..Settings::default()
        };
        let mut rt = test_runtime(settings, Some(handle));
        rt.frame(0.0);
        rt.click("reset-defaults");
        rt.frame(0.0);
        assert_eq!(rt.state.settings, Settings::default());
        assert_eq!(rt.state.sens_input.text, "1.00");
        assert!(matches!(
            commands.lock().unwrap().pop_front(),
            Some(Command::SetSettings {
                save: SaveMode::Immediate,
                ..
            })
        ));
    }

    #[test]
    fn per_setting_reset_restores_only_that_setting() {
        let commands = Arc::new(Mutex::new(VecDeque::new()));
        let handle = WorkerHandle::from_queue(Arc::clone(&commands));
        let settings = Settings {
            sensitivity: 7.5,
            smoothing: 0.4,
            ..Settings::default()
        };
        let mut rt = test_runtime(settings, Some(handle));
        rt.frame(0.0);
        rt.click("reset-sensitivity");
        rt.frame(0.0);
        assert_eq!(
            rt.state.settings.sensitivity,
            Settings::default().sensitivity
        );
        assert_eq!(rt.state.settings.smoothing, 0.4);
        assert!(matches!(
            commands.lock().unwrap().pop_front(),
            Some(Command::SetSettings {
                save: SaveMode::Immediate,
                ..
            })
        ));
    }

    #[test]
    fn individual_toggle_persists_and_shows_axis_rows() {
        let commands = Arc::new(Mutex::new(VecDeque::new()));
        let handle = WorkerHandle::from_queue(Arc::clone(&commands));
        let mut rt = test_runtime(Settings::default(), Some(handle));
        rt.frame(0.0);
        // Default: individual on, per-axis rows visible.
        assert!(rt.state.settings.sensitivity_individual);
        assert!(rt.find("sensitivity-x").is_some());
        rt.click("sens-individual");
        rt.frame(0.0);
        assert!(!rt.state.settings.sensitivity_individual);
        assert!(rt.find("sensitivity-x").is_none());
        assert!(matches!(
            commands.lock().unwrap().pop_front(),
            Some(Command::SetSettings {
                save: SaveMode::Immediate,
                ..
            })
        ));
        // Re-enabling restores the rows and the stored percentages.
        rt.click("sens-individual");
        rt.frame(0.0);
        assert!(rt.state.settings.sensitivity_individual);
        assert!(rt.find("sensitivity-x").is_some());
    }

    #[test]
    fn value_readout_click_opens_input_and_commit_closes_it() {
        let commands = Arc::new(Mutex::new(VecDeque::new()));
        let handle = WorkerHandle::from_queue(Arc::clone(&commands));
        let mut rt = test_runtime(Settings::default(), Some(handle));
        rt.frame(0.0);
        // The readout shows, the text input does not exist yet.
        assert!(rt.find("sensitivity-value").is_some());
        assert!(rt.find("sensitivity-input").is_none());
        rt.click("sensitivity-value");
        rt.frame(0.0);
        assert_eq!(rt.state.editing, Some(ValueField::Sensitivity));
        assert!(rt.find("sensitivity-input").is_some());
        // Committing clamps, saves and puts the readout back.
        rt.update(|s, tx| {
            s.sens_input.replace_text("3.5");
            commit_sensitivity(s, tx);
        });
        rt.frame(0.0);
        assert_eq!(rt.state.settings.sensitivity, 3.5);
        assert_eq!(rt.state.editing, None);
        assert!(rt.find("sensitivity-value").is_some());
        assert!(rt.find("sensitivity-input").is_none());
    }
}
