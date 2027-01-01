//! Background evdev worker for the windowed UI.
//!
//! Owns the mouse, trigger watchers, uinput joystick, capture state machine and debounced config
//! saves. UI commands arrive through a mutex queue woken by an eventfd; discrete UI state goes
//! back through `AppHandle::update`, while high-frequency axes use shared `Live` values.

use std::collections::{HashSet, VecDeque};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use evdev::uinput::VirtualDevice;
use evdev::{Device, EventSummary, InputEvent, KeyCode};
use rune::AppHandle;

use crate::capture;
use crate::config::{Config, SavedMouse, Settings, TriggerMode};
use crate::engine::{Engine, Notice, poll_timeout_ms};
use crate::output;
use crate::trigger::{Trigger, combo_complete, format_keys};
use crate::ui::{DOT_RANGE, MouseEntry, NoticeKind, SharedLive, UiState, UiUpdate, apply_update};

const SAVE_DEBOUNCE: Duration = Duration::from_millis(300);
const PUBLISH_INTERVAL: Duration = Duration::from_millis(16);

/// The trigger clause of a status line; an empty trigger label means none is set.
pub(crate) fn trigger_detail(label: &str) -> String {
    if label.is_empty() {
        "no trigger set".to_string()
    } else {
        format!("trigger {label}")
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SaveMode {
    Debounced,
    Immediate,
}

#[derive(Debug)]
pub enum Command {
    SetSettings { settings: Settings, save: SaveMode },
    BeginCapture,
    CancelCapture,
    SelectMouse { path: String },
    RescanMice,
    SavePreset { name: String },
    LoadPreset { name: String },
    DeletePreset { name: String },
    ImportPreset { path: PathBuf },
    Shutdown,
}

#[derive(Clone)]
pub struct WorkerHandle {
    commands: Arc<Mutex<VecDeque<Command>>>,
    wake: Option<Arc<OwnedFd>>,
}

impl WorkerHandle {
    #[cfg(test)]
    pub fn from_queue(commands: Arc<Mutex<VecDeque<Command>>>) -> Self {
        Self {
            commands,
            wake: None,
        }
    }

    pub fn send(&self, command: Command) {
        let mut queue = self.commands.lock().unwrap_or_else(|err| err.into_inner());
        queue.push_back(command);
        drop(queue);
        if let Some(wake) = &self.wake {
            wake_eventfd(wake);
        }
    }
}

fn create_eventfd() -> OwnedFd {
    let fd = unsafe { libc::eventfd(0, libc::EFD_NONBLOCK | libc::EFD_CLOEXEC) };
    if fd < 0 {
        panic!("cannot create eventfd: {}", std::io::Error::last_os_error());
    }
    unsafe { OwnedFd::from_raw_fd(fd) }
}

fn wake_eventfd(fd: &OwnedFd) {
    let value: u64 = 1;
    let _ = unsafe {
        libc::write(
            fd.as_raw_fd(),
            &value as *const u64 as *const libc::c_void,
            std::mem::size_of::<u64>(),
        )
    };
}

fn drain_eventfd(fd: &OwnedFd) {
    loop {
        let mut value: u64 = 0;
        let read = unsafe {
            libc::read(
                fd.as_raw_fd(),
                &mut value as *mut u64 as *mut libc::c_void,
                std::mem::size_of::<u64>(),
            )
        };
        if read <= 0 {
            break;
        }
    }
}

pub fn spawn(
    config_path: PathBuf,
    config: Config,
    settings: Settings,
    device: Option<String>,
    handle: AppHandle<UiState>,
    live: SharedLive,
) -> WorkerHandle {
    let commands = Arc::new(Mutex::new(VecDeque::new()));
    let wake = Arc::new(create_eventfd());
    let ui_handle = WorkerHandle {
        commands: Arc::clone(&commands),
        wake: Some(Arc::clone(&wake)),
    };
    let thread_wake = Arc::clone(&wake);
    thread::Builder::new()
        .name("m2j-worker".to_owned())
        .spawn(move || {
            let mut worker = Worker::new(config_path, config, settings, handle, live);
            worker.start(device.as_deref());
            worker.run(commands, thread_wake);
        })
        .expect("cannot spawn m2j worker thread");
    ui_handle
}

fn list_mice() -> Vec<MouseEntry> {
    let mut mice: Vec<MouseEntry> = capture::list_devices()
        .into_iter()
        .filter(|info| info.is_mouse)
        .map(|info| MouseEntry {
            path: info.path.to_string_lossy().into_owned(),
            name: info.name,
        })
        .collect();
    mice.sort_by(|a, b| a.name.cmp(&b.name).then(a.path.cmp(&b.path)));
    mice
}

fn drain_device(device: &mut Device) {
    loop {
        match device
            .fetch_events()
            .map(Iterator::collect::<Vec<InputEvent>>)
        {
            Ok(events) if events.is_empty() => break,
            Ok(_) => continue,
            Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => break,
            Err(_) => break,
        }
    }
}

fn seed_keys(device: &Device, set: &mut HashSet<KeyCode>) {
    if let Ok(state) = device.get_key_state() {
        for key in state.iter() {
            set.insert(key);
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
enum CaptureAction {
    None,
    Cancel,
    Commit(Vec<KeyCode>),
    /// Del pressed while capturing: drop the trigger entirely ("no trigger set").
    Clear,
}

#[derive(Debug)]
struct CaptureLogic {
    pressed_sets: Vec<HashSet<KeyCode>>,
    armed: bool,
    keys: Vec<KeyCode>,
    held: Vec<KeyCode>,
}

impl CaptureLogic {
    fn new(pressed_sets: Vec<HashSet<KeyCode>>) -> Self {
        let armed = pressed_sets.iter().all(HashSet::is_empty);
        Self {
            pressed_sets,
            armed,
            keys: Vec::new(),
            held: Vec::new(),
        }
    }

    fn handle_key(&mut self, device_index: usize, key: KeyCode, value: i32) -> CaptureAction {
        if value == 1 && key == KeyCode::KEY_ESC {
            return CaptureAction::Cancel;
        }
        let Some(set) = self.pressed_sets.get_mut(device_index) else {
            return CaptureAction::None;
        };
        match value {
            1 => {
                if key == KeyCode::KEY_DELETE && self.armed {
                    // Del clears the binding; Escape cancels. Del cannot itself be a trigger.
                    return CaptureAction::Clear;
                }
                set.insert(key);
                if self.armed {
                    if !self.keys.contains(&key) {
                        self.keys.push(key);
                    }
                    if !self.held.contains(&key) {
                        self.held.push(key);
                    }
                }
            }
            0 => {
                set.remove(&key);
                if self.armed {
                    let still_pressed = self.pressed_sets.iter().any(|set| set.contains(&key));
                    if !still_pressed {
                        self.held.retain(|held| *held != key);
                    }
                    if self.held.is_empty() && !self.keys.is_empty() {
                        return CaptureAction::Commit(std::mem::take(&mut self.keys));
                    }
                } else if self.pressed_sets.iter().all(HashSet::is_empty) {
                    self.armed = true;
                }
            }
            _ => {}
        }
        CaptureAction::None
    }

    fn combo_text(&self) -> String {
        if !self.armed {
            "Release held keys".to_string()
        } else if self.held.is_empty() {
            "Press keys or buttons".to_string()
        } else {
            format_keys(&self.held)
        }
    }

    fn message(&self) -> &'static str {
        if !self.armed {
            "Release held keys to arm capture; Esc cancels, Del clears"
        } else if self.keys.is_empty() {
            "Hold keys or buttons, release to set trigger; Esc cancels, Del clears"
        } else {
            "Release to set trigger; Esc cancels, Del clears"
        }
    }
}

struct Capture {
    devices: Vec<Device>,
    logic: CaptureLogic,
}

struct Worker {
    config_path: PathBuf,
    config: Config,
    settings: Settings,
    engine: Engine,
    handle: AppHandle<UiState>,
    live: SharedLive,
    status: String,
    notice: Option<String>,
    notice_kind: NoticeKind,
    mouse: Option<Device>,
    mouse_path: Option<PathBuf>,
    mouse_name: Option<String>,
    mouse_error: Option<String>,
    mice: Vec<MouseEntry>,
    joystick: Option<VirtualDevice>,
    joystick_error: Option<String>,
    watchers: Vec<Device>,
    pressed_sets: Vec<HashSet<KeyCode>>,
    poll_interval: Duration,
    last_tick: Instant,
    next_tick: Instant,
    last_publish: Instant,
    pending_save: Option<Instant>,
    capture: Option<Capture>,
}

impl Worker {
    fn new(
        config_path: PathBuf,
        config: Config,
        settings: Settings,
        handle: AppHandle<UiState>,
        live: SharedLive,
    ) -> Self {
        let trigger = Trigger::parse(&settings.trigger).expect("settings were validated");
        let label = trigger.label();
        let poll_interval = Duration::from_secs_f64(1.0 / f64::from(settings.polling_hz));
        let now = Instant::now();
        Self {
            config_path,
            config,
            settings: settings.clone(),
            engine: Engine::new(&settings, trigger),
            handle,
            live,
            status: format!("Inactive — mouse free ({})", trigger_detail(&label)),
            notice: None,
            notice_kind: NoticeKind::Info,
            mouse: None,
            mouse_path: None,
            mouse_name: None,
            mouse_error: None,
            mice: Vec::new(),
            joystick: None,
            joystick_error: None,
            watchers: Vec::new(),
            pressed_sets: vec![HashSet::new()],
            poll_interval,
            last_tick: now,
            next_tick: now + poll_interval,
            last_publish: now,
            pending_save: None,
            capture: None,
        }
    }

    fn send(&self, update: UiUpdate) {
        self.handle
            .update(move |state, _| apply_update(state, update));
    }

    fn send_status(&self) {
        self.send(UiUpdate::Status {
            status: self.status.clone(),
            notice: self.notice.clone(),
            kind: self.notice_kind,
        });
    }

    fn send_mice(&self) {
        self.send(UiUpdate::Mice {
            mice: self.mice.clone(),
            selected_path: self
                .mouse_path
                .as_ref()
                .map(|path| path.to_string_lossy().into_owned()),
            selected_name: self.mouse_name.clone(),
            error: self.mouse_error.clone(),
        });
    }

    fn send_presets(&self) {
        // Self-heal: a stale `loaded_preset` whose preset is gone behaves as none loaded.
        let loaded = self
            .config
            .loaded_preset
            .as_deref()
            .filter(|name| self.config.presets.contains_key(*name))
            .map(str::to_owned);
        let baseline = loaded
            .as_deref()
            .and_then(|name| self.config.presets.get(name))
            .cloned()
            .unwrap_or_default();
        self.send(UiUpdate::Presets {
            presets: self.config.presets.keys().cloned().collect(),
            loaded,
            baseline,
        });
    }

    fn send_joystick(&self) {
        self.send(UiUpdate::Joystick {
            error: self.joystick_error.clone(),
        });
    }

    fn send_capture(&self) {
        if let Some(capture) = &self.capture {
            self.send(UiUpdate::Capture {
                active: true,
                message: capture.logic.message().to_string(),
            });
        } else {
            self.send(UiUpdate::Capture {
                active: false,
                message: "Press keys or buttons".to_string(),
            });
        }
    }

    fn publish_axes(&self, axes: [f32; 2]) {
        // While the window is hidden there is nothing to update; `last_publish` still
        // advances in `tick`, so re-showing refreshes within one publish interval.
        if !self.live.visible.load(Ordering::Relaxed) {
            return;
        }
        let offset = [axes[0] * DOT_RANGE, axes[1] * DOT_RANGE];
        self.live.dot_offset.set(offset);
        self.live
            .axes_text
            .set(format!("X {:+.2}  Y {:+.2}", axes[0], axes[1]));
    }

    fn publish_combo(&self) {
        if let Some(capture) = &self.capture {
            self.live.combo_text.set(capture.logic.combo_text());
        } else {
            self.live.combo_text.set("Press keys or buttons");
        }
    }

    fn set_notice(&mut self, text: impl Into<String>, kind: NoticeKind) {
        self.notice = Some(text.into());
        self.notice_kind = kind;
    }

    fn report_error(&mut self, prefix: &str, err: impl std::fmt::Display) {
        self.set_notice(format!("{prefix}: {err}"), NoticeKind::Danger);
        self.send_status();
    }

    fn handle_notice(&mut self, notice: Notice) {
        match notice {
            Notice::Active { label } => {
                let now = Instant::now();
                self.status = format!("Active — mouse grabbed ({})", trigger_detail(&label));
                self.notice = None;
                self.publish_axes([0.0, 0.0]);
                self.last_tick = now;
                self.next_tick = now + self.poll_interval;
                self.last_publish = now;
                self.send_status();
            }
            Notice::Inactive { label } => {
                self.publish_axes([0.0, 0.0]);
                self.last_publish = Instant::now();
                self.status = format!("Inactive — mouse released ({})", trigger_detail(&label));
                self.notice = None;
                self.send_status();
            }
            Notice::GrabFailed { error } => {
                self.set_notice(
                    format!("Cannot grab mouse ({error}); staying inactive"),
                    NoticeKind::Danger,
                );
                self.send_status();
            }
            Notice::UngrabFailed { error } => {
                self.set_notice(
                    format!("Failed to release mouse grab ({error})"),
                    NoticeKind::Warning,
                );
                self.send_status();
            }
        }
    }

    fn drain_notices(&mut self) {
        for notice in self.engine.take_notices() {
            self.handle_notice(notice);
        }
    }

    fn save_config(&mut self) -> bool {
        self.pending_save = None;
        match self.config.save(&self.config_path) {
            Ok(()) => true,
            Err(err) => {
                self.set_notice(format!("Cannot save config: {err}"), NoticeKind::Danger);
                self.send_status();
                false
            }
        }
    }

    fn reopen_watchers(&mut self) {
        self.watchers.clear();
        self.pressed_sets = vec![HashSet::new()];
        if self.capture.is_none() && self.joystick.is_some() && self.mouse.is_some() {
            let keys = self.engine.trigger_keys().to_vec();
            let mut watchers = capture::open_trigger_devices_opt(self.mouse_path.as_deref(), &keys);
            for device in &mut watchers {
                if let Err(err) = device.set_nonblocking(true) {
                    self.set_notice(
                        format!("Cannot set trigger device non-blocking: {err}"),
                        NoticeKind::Warning,
                    );
                }
            }
            self.watchers = watchers;
            self.pressed_sets = vec![HashSet::new(); 1 + self.watchers.len()];
        }
        self.engine.set_combo_was_down(false);
        if self.engine.mode() == TriggerMode::Hold && self.engine.is_active() {
            self.deactivate_active();
        }
    }

    fn deactivate_active(&mut self) {
        if !self.engine.is_active() {
            return;
        }
        let result =
            if let (Some(mouse), Some(joystick)) = (self.mouse.as_mut(), self.joystick.as_mut()) {
                Some(self.engine.deactivate(mouse, joystick, true))
            } else {
                None
            };
        if let Some(Err(err)) = result {
            self.report_error("Failed to emit joystick events", err);
        }
        self.drain_notices();
    }

    fn start(&mut self, device: Option<&str>) {
        self.mice = list_mice();
        self.send_mice();
        self.send_presets();

        let saved = self
            .config
            .mouse
            .as_ref()
            .map(|saved| (saved.path.as_str(), saved.name.as_str()));
        match capture::open_mouse(device, saved) {
            Ok((path, mouse)) => {
                let name = mouse.name().unwrap_or("(unknown)").to_string();
                match mouse.set_nonblocking(true) {
                    Ok(()) => {
                        let canonical =
                            std::fs::canonicalize(&path).unwrap_or_else(|_| path.clone());
                        let selection = SavedMouse {
                            path: canonical.to_string_lossy().into_owned(),
                            name: name.clone(),
                        };
                        if self.config.mouse.as_ref() != Some(&selection) {
                            self.config.mouse = Some(selection);
                            self.save_config();
                        }
                        self.mouse = Some(mouse);
                        self.mouse_path = Some(canonical);
                        self.mouse_name = Some(name);
                        self.mouse_error = None;
                    }
                    Err(err) => {
                        self.mouse_error = Some(format!("Cannot set mouse non-blocking: {err}"));
                    }
                }
            }
            Err(err) => {
                self.mouse_error = Some(format!("{err:#}"));
            }
        }
        self.send_mice();

        match output::create_joystick() {
            Ok(joystick) => {
                self.joystick = Some(joystick);
                self.joystick_error = None;
            }
            Err(err) => {
                self.joystick_error = Some(format!("{err:#}"));
            }
        }
        self.send_joystick();

        self.reopen_watchers();
        self.send_status();
        self.send_capture();
    }

    fn apply_settings_internal(&mut self, settings: Settings, save: SaveMode, echo: bool) -> bool {
        if let Err(err) = settings.validate() {
            self.set_notice(format!("Invalid settings: {err:#}"), NoticeKind::Danger);
            self.send_status();
            return false;
        }
        let trigger_changed = settings.trigger != self.settings.trigger;
        let mode_changed = settings.trigger_mode != self.settings.trigger_mode;
        let poll_changed = settings.polling_hz != self.settings.polling_hz;
        self.settings = settings.clone();
        self.config.settings = settings;
        self.engine.apply_settings(&self.settings);
        if trigger_changed {
            match Trigger::parse(&self.settings.trigger) {
                Ok(trigger) => self.engine.set_trigger(trigger),
                Err(err) => {
                    self.set_notice(format!("Invalid trigger: {err:#}"), NoticeKind::Danger);
                    self.send_status();
                    return false;
                }
            }
        }
        if poll_changed {
            self.poll_interval = Duration::from_secs_f64(1.0 / f64::from(self.settings.polling_hz));
            self.next_tick = self.last_tick + self.poll_interval;
        }
        if echo {
            self.send(UiUpdate::Settings(self.settings.clone()));
        }
        if trigger_changed {
            if self.capture.is_none() {
                self.reopen_watchers();
            } else {
                self.engine.set_combo_was_down(false);
            }
        }
        if mode_changed
            && self.settings.trigger_mode == TriggerMode::Hold
            && self.engine.is_active()
            && !self.engine.combo_was_down()
        {
            self.deactivate_active();
        }
        match save {
            SaveMode::Immediate => self.save_config(),
            SaveMode::Debounced => {
                self.pending_save = Some(Instant::now() + SAVE_DEBOUNCE);
                true
            }
        }
    }

    fn tick(&mut self, now: Instant) {
        let dt = now.duration_since(self.last_tick).as_secs_f64();
        let result = if let Some(joystick) = self.joystick.as_mut() {
            Some(self.engine.tick(joystick, dt))
        } else {
            None
        };
        if let Some(Err(err)) = result {
            self.report_error("Failed to emit joystick events", err);
        }
        self.last_tick = now;
        self.next_tick = now + self.poll_interval;
        if now.duration_since(self.last_publish) >= PUBLISH_INTERVAL {
            self.publish_axes(self.engine.stick_output());
            self.last_publish = now;
        }
        self.drain_notices();
    }

    fn begin_capture(&mut self) {
        if self.capture.is_some() {
            return;
        }
        self.deactivate_active();
        self.watchers.clear();
        self.pressed_sets = vec![HashSet::new()];
        let mut extras = capture::open_capture_devices(self.mouse_path.as_deref());
        for device in &mut extras {
            if let Err(err) = device.set_nonblocking(true) {
                self.set_notice(
                    format!("Cannot set capture device non-blocking: {err}"),
                    NoticeKind::Warning,
                );
            }
        }
        if let Some(mouse) = self.mouse.as_mut() {
            drain_device(mouse);
        }
        for device in &mut extras {
            drain_device(device);
        }
        let mut pressed_sets = vec![HashSet::new(); 1 + extras.len()];
        if let Some(mouse) = &self.mouse {
            seed_keys(mouse, &mut pressed_sets[0]);
        }
        for (index, device) in extras.iter().enumerate() {
            seed_keys(device, &mut pressed_sets[index + 1]);
        }
        let logic = CaptureLogic::new(pressed_sets);
        self.capture = Some(Capture {
            devices: extras,
            logic,
        });
        self.publish_combo();
        self.send_capture();
    }

    fn cancel_capture(&mut self) {
        if self.capture.take().is_none() {
            return;
        }
        if let Some(mouse) = self.mouse.as_mut() {
            drain_device(mouse);
        }
        self.publish_combo();
        self.send_capture();
        self.reopen_watchers();
    }

    fn commit_capture(&mut self, keys: Vec<KeyCode>) {
        self.capture = None;
        if let Some(mouse) = self.mouse.as_mut() {
            drain_device(mouse);
        }
        self.publish_combo();
        self.send_capture();
        let spec = format_keys(&keys);
        let trigger_unchanged = spec == self.settings.trigger;
        let mut settings = self.settings.clone();
        settings.trigger = spec.clone();
        let applied = self.apply_settings_internal(settings, SaveMode::Immediate, true);
        if trigger_unchanged || !applied {
            // begin_capture cleared the watchers; apply_settings_internal only reopens them when
            // the trigger changed, so an identical commit (or a failed apply) would leave the
            // trigger dead without this.
            self.reopen_watchers();
        }
        if applied {
            self.set_notice(format!("Trigger set to {spec}"), NoticeKind::Info);
            self.send_status();
        }
    }

    fn clear_capture(&mut self) {
        self.capture = None;
        if let Some(mouse) = self.mouse.as_mut() {
            drain_device(mouse);
        }
        self.publish_combo();
        self.send_capture();
        let mut settings = self.settings.clone();
        let trigger_cleared = !settings.trigger.is_empty();
        settings.trigger = String::new();
        let applied = self.apply_settings_internal(settings, SaveMode::Immediate, true);
        if !applied || !trigger_cleared {
            // begin_capture cleared the watchers; apply_settings_internal only reopens them
            // when the trigger changed, so an identical clear (or a failed apply) would leave
            // the pressed sets stale without this. With no trigger keys the reopen is a no-op.
            self.reopen_watchers();
        }
        if applied {
            self.set_notice("Trigger cleared — no trigger set", NoticeKind::Info);
            self.send_status();
        }
    }

    fn capture_handle_event(&mut self, index: usize, event: InputEvent) {
        let (action, message_changed) = match self.capture.as_mut() {
            Some(capture) => {
                let message_before = capture.logic.message();
                let action = match event.destructure() {
                    EventSummary::Key(_, key, value) => capture.logic.handle_key(index, key, value),
                    _ => CaptureAction::None,
                };
                (action, capture.logic.message() != message_before)
            }
            None => return,
        };
        self.publish_combo();
        if message_changed {
            self.send_capture();
        }
        match action {
            CaptureAction::None => {}
            CaptureAction::Cancel => self.cancel_capture(),
            CaptureAction::Commit(keys) => self.commit_capture(keys),
            CaptureAction::Clear => self.clear_capture(),
        }
    }

    fn handle_mouse_events(&mut self) {
        let fetched = match self.mouse.as_mut() {
            Some(mouse) => mouse
                .fetch_events()
                .map(Iterator::collect::<Vec<InputEvent>>),
            None => return,
        };
        match fetched {
            Ok(events) => {
                if self.capture.is_some() {
                    for event in events {
                        self.capture_handle_event(0, event);
                        if self.capture.is_none() {
                            break;
                        }
                    }
                } else {
                    let mut notices = Vec::new();
                    let mut error = None;
                    if let (Some(mouse), Some(joystick)) =
                        (self.mouse.as_mut(), self.joystick.as_mut())
                    {
                        for event in events {
                            if let Err(err) = self.engine.handle_event(
                                0,
                                event,
                                &mut self.pressed_sets,
                                mouse,
                                joystick,
                            ) {
                                error = Some(err);
                                break;
                            }
                            notices.extend(self.engine.take_notices());
                        }
                    }
                    for notice in notices {
                        self.handle_notice(notice);
                    }
                    if let Some(err) = error {
                        self.report_error("Failed to emit joystick events", err);
                    }
                }
            }
            Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {}
            Err(err) => self.mouse_disconnected(err),
        }
    }

    fn mouse_disconnected(&mut self, err: std::io::Error) {
        if self.capture.is_some() {
            self.cancel_capture();
        }
        self.deactivate_active();
        self.mouse = None;
        self.mouse_path = None;
        self.mouse_name = None;
        self.watchers.clear();
        self.pressed_sets = vec![HashSet::new()];
        self.mouse_error = Some(format!("Mouse disconnected ({err})"));
        self.mice = list_mice();
        self.set_notice("Mouse disconnected — choose a device", NoticeKind::Warning);
        self.send_mice();
        self.send_status();
    }

    fn handle_watchers(&mut self, fds: &[libc::pollfd], device_start: usize) {
        let mut batches = Vec::new();
        let mut dead = Vec::new();
        for index in 0..self.watchers.len() {
            if fds[device_start + index].revents == 0 {
                continue;
            }
            match self.watchers[index]
                .fetch_events()
                .map(Iterator::collect::<Vec<InputEvent>>)
            {
                Ok(events) => batches.push((index, events)),
                Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {}
                Err(_) => dead.push(index),
            }
        }

        let mut notices = Vec::new();
        let mut error = None;
        if let (Some(mouse), Some(joystick)) = (self.mouse.as_mut(), self.joystick.as_mut()) {
            'outer: for (index, events) in batches {
                for event in events {
                    if let Err(err) = self.engine.handle_event(
                        index + 1,
                        event,
                        &mut self.pressed_sets,
                        mouse,
                        joystick,
                    ) {
                        error = Some(err);
                        break 'outer;
                    }
                    notices.extend(self.engine.take_notices());
                }
            }
        }
        for notice in notices {
            self.handle_notice(notice);
        }
        if let Some(err) = error {
            self.report_error("Failed to emit joystick events", err);
        }

        if !dead.is_empty() {
            for index in dead.into_iter().rev() {
                self.watchers.remove(index);
                self.pressed_sets.remove(index + 1);
            }
            let combo_now = combo_complete(self.engine.trigger_keys(), &self.pressed_sets);
            self.engine.set_combo_was_down(combo_now);
            if self.engine.mode() == TriggerMode::Hold && self.engine.is_active() && !combo_now {
                self.deactivate_active();
            }
            self.set_notice("Trigger device disconnected", NoticeKind::Warning);
            self.send_status();
        }
    }

    fn handle_capture_devices(&mut self, fds: &[libc::pollfd], device_start: usize) {
        let mut batches = Vec::new();
        let mut dead = false;
        if let Some(capture) = &mut self.capture {
            for index in 0..capture.devices.len() {
                if fds[device_start + index].revents == 0 {
                    continue;
                }
                match capture.devices[index]
                    .fetch_events()
                    .map(Iterator::collect::<Vec<InputEvent>>)
                {
                    Ok(events) => batches.push((index, events)),
                    Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {}
                    Err(_) => dead = true,
                }
            }
        }
        if dead {
            self.cancel_capture();
            self.set_notice(
                "Input device disconnected; capture cancelled",
                NoticeKind::Warning,
            );
            self.send_status();
            return;
        }
        for (index, events) in batches {
            for event in events {
                self.capture_handle_event(index + 1, event);
                if self.capture.is_none() {
                    return;
                }
            }
        }
    }

    fn select_mouse(&mut self, path: &str) {
        if self.capture.is_some() {
            self.cancel_capture();
        }
        self.deactivate_active();
        self.mouse = None;
        self.mouse_path = None;
        self.mouse_name = None;
        self.watchers.clear();
        self.pressed_sets = vec![HashSet::new()];
        self.mice = list_mice();
        self.notice = None;
        match capture::open_mouse(Some(path), None) {
            Ok((path_buf, mouse)) => {
                let name = mouse.name().unwrap_or("(unknown)").to_string();
                match mouse.set_nonblocking(true) {
                    Ok(()) => {
                        let canonical = std::fs::canonicalize(&path_buf).unwrap_or(path_buf);
                        let selection = SavedMouse {
                            path: canonical.to_string_lossy().into_owned(),
                            name: name.clone(),
                        };
                        self.mouse = Some(mouse);
                        self.mouse_path = Some(canonical);
                        self.mouse_name = Some(name);
                        self.mouse_error = None;
                        self.config.mouse = Some(selection);
                        let saved = self.save_config();
                        if saved {
                            let selected = self
                                .mouse_name
                                .clone()
                                .unwrap_or_else(|| "(unknown)".to_string());
                            self.set_notice(
                                format!("Mouse selected: {selected}"),
                                NoticeKind::Info,
                            );
                            self.send_status();
                        }
                    }
                    Err(err) => {
                        self.mouse_error = Some(format!("Cannot set mouse non-blocking: {err}"));
                    }
                }
            }
            Err(err) => {
                self.mouse_error = Some(format!("{err:#}"));
            }
        }
        self.reopen_watchers();
        self.send_mice();
    }

    fn save_preset(&mut self, name: &str) {
        let trimmed = name.trim();
        match self.config.save_preset(trimmed, self.settings.clone()) {
            Ok(()) => {
                let saved = self.save_config();
                self.send_presets();
                if saved {
                    self.set_notice(format!("Saved preset {trimmed:?}"), NoticeKind::Info);
                    self.send_status();
                }
            }
            Err(err) => {
                self.set_notice(format!("Save preset failed: {err:#}"), NoticeKind::Danger);
                self.send_status();
            }
        }
    }

    fn load_preset(&mut self, name: &str) {
        match self.config.load_preset(name) {
            Ok(preset) => {
                if self.apply_settings_internal(preset, SaveMode::Immediate, true) {
                    self.config.loaded_preset = Some(name.to_owned());
                    self.save_config();
                    self.send_presets();
                    self.set_notice(format!("Loaded preset {name:?}"), NoticeKind::Info);
                    self.send_status();
                }
            }
            Err(err) => {
                self.set_notice(format!("Load preset failed: {err:#}"), NoticeKind::Danger);
                self.send_status();
            }
        }
    }

    fn delete_preset(&mut self, name: &str) {
        match self.config.delete_preset(name) {
            Ok(()) => {
                let saved = self.save_config();
                self.send_presets();
                if saved {
                    self.set_notice(format!("Deleted preset {name:?}"), NoticeKind::Info);
                    self.send_status();
                }
            }
            Err(err) => {
                self.set_notice(format!("Delete preset failed: {err:#}"), NoticeKind::Danger);
                self.send_status();
            }
        }
    }

    fn import_preset(&mut self, path: &std::path::Path) {
        match self.config.import_preset(path) {
            Ok(name) => {
                let saved = self.save_config();
                self.send_presets();
                if saved {
                    self.set_notice(format!("Imported preset {name:?}"), NoticeKind::Info);
                    self.send_status();
                }
            }
            Err(err) => {
                self.set_notice(format!("Import preset failed: {err:#}"), NoticeKind::Danger);
                self.send_status();
            }
        }
    }

    fn handle_command(&mut self, command: Command) {
        match command {
            Command::SetSettings { settings, save } => {
                self.apply_settings_internal(settings, save, false);
            }
            Command::BeginCapture => self.begin_capture(),
            Command::CancelCapture => self.cancel_capture(),
            Command::SelectMouse { path } => self.select_mouse(&path),
            Command::RescanMice => {
                self.mice = list_mice();
                self.send_mice();
            }
            Command::SavePreset { name } => self.save_preset(&name),
            Command::LoadPreset { name } => self.load_preset(&name),
            Command::DeletePreset { name } => self.delete_preset(&name),
            Command::ImportPreset { path } => self.import_preset(&path),
            Command::Shutdown => {}
        }
    }

    fn drain_commands(&mut self, commands: &Arc<Mutex<VecDeque<Command>>>) -> bool {
        let mut queue = commands.lock().unwrap_or_else(|err| err.into_inner());
        let drained: Vec<Command> = queue.drain(..).collect();
        drop(queue);
        let mut shutdown = false;
        for command in drained {
            if matches!(command, Command::Shutdown) {
                shutdown = true;
                break;
            }
            self.handle_command(command);
        }
        if shutdown {
            if self.pending_save.is_some() {
                self.save_config();
            }
            self.deactivate_active();
        }
        shutdown
    }

    fn run(&mut self, commands: Arc<Mutex<VecDeque<Command>>>, wake: Arc<OwnedFd>) {
        loop {
            if self.drain_commands(&commands) {
                break;
            }
            let now = Instant::now();
            if self.pending_save.is_some_and(|deadline| now >= deadline) {
                self.save_config();
            }
            // Always tick, even while inactive: `output_unit` only advances in the engine's
            // tick, and the visualizer preview must keep tracking the stick.
            if now >= self.next_tick {
                self.tick(now);
            }

            let now = Instant::now();
            let mut timeout = poll_timeout_ms(self.next_tick.saturating_duration_since(now));
            if let Some(deadline) = self.pending_save {
                let save_timeout = poll_timeout_ms(deadline.saturating_duration_since(now));
                timeout = timeout.min(save_timeout);
            }

            let capturing = self.capture.is_some();
            let mut fds = Vec::new();
            fds.push(libc::pollfd {
                fd: wake.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            });
            if let Some(mouse) = &self.mouse {
                fds.push(libc::pollfd {
                    fd: mouse.as_raw_fd(),
                    events: libc::POLLIN,
                    revents: 0,
                });
            }
            let device_start = fds.len();
            if capturing {
                if let Some(capture) = &self.capture {
                    for device in &capture.devices {
                        fds.push(libc::pollfd {
                            fd: device.as_raw_fd(),
                            events: libc::POLLIN,
                            revents: 0,
                        });
                    }
                }
            } else {
                for device in &self.watchers {
                    fds.push(libc::pollfd {
                        fd: device.as_raw_fd(),
                        events: libc::POLLIN,
                        revents: 0,
                    });
                }
            }

            let ready = unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as libc::nfds_t, timeout) };
            if ready < 0 {
                let err = std::io::Error::last_os_error();
                if err.kind() == std::io::ErrorKind::Interrupted {
                    continue;
                }
                self.report_error("Poll on input devices failed", err);
                break;
            }
            if ready > 0 && fds[0].revents & (libc::POLLIN | libc::POLLERR | libc::POLLHUP) != 0 {
                drain_eventfd(&wake);
                if self.drain_commands(&commands) {
                    break;
                }
                continue;
            }
            if ready > 0 {
                if self.mouse.is_some() && fds[1].revents != 0 {
                    self.handle_mouse_events();
                }
                if capturing {
                    self.handle_capture_devices(&fds, device_start);
                } else {
                    self.handle_watchers(&fds, device_start);
                }
            }
        }
        if self.pending_save.is_some() {
            self.save_config();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key_event(key: KeyCode, value: i32) -> InputEvent {
        InputEvent::new(evdev::EventType::KEY.0, key.0, value)
    }

    #[test]
    fn capture_waits_for_seeded_keys_to_release() {
        let mut sets = vec![HashSet::new(), HashSet::new()];
        sets[0].insert(KeyCode::KEY_LEFTALT);
        let mut logic = CaptureLogic::new(sets);
        assert!(!logic.armed);
        assert_eq!(logic.handle_key(0, KeyCode::KEY_A, 1), CaptureAction::None);
        assert!(!logic.armed);
        assert_eq!(
            logic.handle_key(0, KeyCode::KEY_LEFTALT, 0),
            CaptureAction::None
        );
        assert!(!logic.armed);
        assert_eq!(logic.handle_key(0, KeyCode::KEY_A, 0), CaptureAction::None);
        assert!(logic.armed);
    }

    #[test]
    fn capture_commits_held_combo_on_release() {
        let mut logic = CaptureLogic::new(vec![HashSet::new(), HashSet::new()]);
        assert!(logic.armed);
        assert_eq!(logic.handle_key(0, KeyCode::KEY_A, 1), CaptureAction::None);
        assert_eq!(
            logic.handle_key(1, KeyCode::BTN_SIDE, 1),
            CaptureAction::None
        );
        assert_eq!(logic.handle_key(0, KeyCode::KEY_A, 0), CaptureAction::None);
        assert_eq!(
            logic.handle_key(1, KeyCode::BTN_SIDE, 0),
            CaptureAction::Commit(vec![KeyCode::KEY_A, KeyCode::BTN_SIDE])
        );
    }

    #[test]
    fn capture_escape_cancels_and_repeats_ignore() {
        let mut logic = CaptureLogic::new(vec![HashSet::new(), HashSet::new()]);
        assert_eq!(
            logic.handle_key(0, KeyCode::KEY_ESC, 1),
            CaptureAction::Cancel
        );
        assert_eq!(logic.handle_key(0, KeyCode::KEY_A, 1), CaptureAction::None);
        assert_eq!(logic.handle_key(0, KeyCode::KEY_A, 2), CaptureAction::None);
        assert_eq!(
            logic.handle_key(0, KeyCode::KEY_A, 0),
            CaptureAction::Commit(vec![KeyCode::KEY_A])
        );
    }

    #[test]
    fn capture_del_clears_binding() {
        let mut logic = CaptureLogic::new(vec![HashSet::new(), HashSet::new()]);
        assert!(logic.armed);
        assert_eq!(logic.handle_key(0, KeyCode::KEY_A, 1), CaptureAction::None);
        // Del while armed clears, even mid-combo.
        assert_eq!(
            logic.handle_key(0, KeyCode::KEY_DELETE, 1),
            CaptureAction::Clear
        );

        // While a seeded key is still held (not armed), Del is tracked like any other key;
        // once everything is released, Del clears.
        let mut sets = vec![HashSet::new(), HashSet::new()];
        sets[0].insert(KeyCode::KEY_LEFTALT);
        let mut logic = CaptureLogic::new(sets);
        assert!(!logic.armed);
        assert_eq!(
            logic.handle_key(0, KeyCode::KEY_DELETE, 1),
            CaptureAction::None
        );
        assert_eq!(
            logic.handle_key(0, KeyCode::KEY_LEFTALT, 0),
            CaptureAction::None
        );
        assert!(!logic.armed); // Del is still held.
        assert_eq!(
            logic.handle_key(0, KeyCode::KEY_DELETE, 0),
            CaptureAction::None
        );
        assert!(logic.armed);
        assert_eq!(
            logic.handle_key(0, KeyCode::KEY_DELETE, 1),
            CaptureAction::Clear
        );
    }

    #[test]
    fn capture_mouse_button_uses_index_zero() {
        let mut logic = CaptureLogic::new(vec![HashSet::new(), HashSet::new()]);
        assert_eq!(
            logic.handle_key(0, KeyCode::BTN_SIDE, 1),
            CaptureAction::None
        );
        assert_eq!(
            logic.handle_key(0, KeyCode::BTN_SIDE, 0),
            CaptureAction::Commit(vec![KeyCode::BTN_SIDE])
        );
        // Unused helper to keep the test event constructor exercised.
        assert_eq!(key_event(KeyCode::BTN_SIDE, 1).value(), 1);
    }
}
