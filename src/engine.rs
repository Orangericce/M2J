//! Shared input engine: trigger matching, mouse grab/release and joystick output.
//!
//! Both the headless loop and the UI background worker drive this same state machine.

use std::collections::HashSet;
use std::time::Duration;

use anyhow::{Context, Result};
use evdev::uinput::VirtualDevice;
use evdev::{AbsoluteAxisCode, Device, EventSummary, EventType, InputEvent, KeyCode};

use crate::config::{Settings, TriggerMode};
use crate::mapping::{self, Stick};
use crate::trigger::{Trigger, combo_complete};

/// Discrete status changes produced while handling input, consumed by the caller.
pub enum Notice {
    Active { label: String },
    Inactive { label: String },
    GrabFailed { error: String },
    UngrabFailed { error: String },
}

pub struct Engine {
    trigger: Trigger,
    mode: TriggerMode,
    label: String,
    active: bool,
    combo_was_down: bool,
    stick: Stick,
    joystick_buttons: HashSet<KeyCode>,
    last_out: (i32, i32),
    notices: Vec<Notice>,
}

impl Engine {
    pub fn new(settings: &Settings, trigger: Trigger) -> Self {
        Self {
            label: trigger.label(),
            trigger,
            mode: settings.trigger_mode,
            active: false,
            combo_was_down: false,
            stick: Stick::new(settings),
            joystick_buttons: HashSet::new(),
            last_out: (0, 0),
            notices: Vec::new(),
        }
    }

    pub fn is_active(&self) -> bool {
        self.active
    }

    pub fn mode(&self) -> TriggerMode {
        self.mode
    }

    pub fn combo_was_down(&self) -> bool {
        self.combo_was_down
    }

    pub fn set_combo_was_down(&mut self, down: bool) {
        self.combo_was_down = down;
    }

    pub fn trigger_keys(&self) -> &[KeyCode] {
        self.trigger.keys()
    }

    pub fn set_trigger(&mut self, trigger: Trigger) {
        self.label = trigger.label();
        self.trigger = trigger;
        self.combo_was_down = false;
    }

    /// Applies settings without discarding the current stick deflection.
    pub fn apply_settings(&mut self, settings: &Settings) {
        self.mode = settings.trigger_mode;
        self.stick.apply_settings(settings);
    }

    pub fn stick_output(&self) -> [f32; 2] {
        self.stick.output_unit()
    }

    pub fn take_notices(&mut self) -> Vec<Notice> {
        std::mem::take(&mut self.notices)
    }

    pub fn handle_event(
        &mut self,
        device_index: usize,
        event: InputEvent,
        pressed_sets: &mut [HashSet<KeyCode>],
        mouse: &mut Device,
        joystick: &mut VirtualDevice,
    ) -> Result<()> {
        match event.destructure() {
            EventSummary::Key(_, key, value) => {
                if self.trigger.is_trigger_key(key) {
                    match value {
                        1 => {
                            pressed_sets[device_index].insert(key);
                        }
                        0 => {
                            pressed_sets[device_index].remove(&key);
                        }
                        _ => {}
                    }
                    let combo_now = combo_complete(self.trigger.keys(), pressed_sets);
                    let want_active = match self.mode {
                        TriggerMode::Toggle => {
                            if combo_now && !self.combo_was_down {
                                !self.active
                            } else {
                                self.active
                            }
                        }
                        TriggerMode::Hold => combo_now,
                    };
                    self.combo_was_down = combo_now;
                    if want_active != self.active {
                        if want_active {
                            self.activate(mouse, joystick)?;
                        } else {
                            self.deactivate(mouse, joystick, true)?;
                        }
                    }
                } else if device_index == 0
                    && self.active
                    && let Some(button) = mapping::joystick_button(key)
                {
                    match value {
                        1 => {
                            self.joystick_buttons.insert(button);
                            emit_key(joystick, button, 1)?;
                        }
                        0 => {
                            self.joystick_buttons.remove(&button);
                            emit_key(joystick, button, 0)?;
                        }
                        _ => {}
                    }
                }
            }
            EventSummary::RelativeAxis(_, axis, delta) if device_index == 0 => {
                self.stick.add_motion(axis, delta);
            }
            _ => {}
        }
        Ok(())
    }

    pub fn activate(&mut self, mouse: &mut Device, joystick: &mut VirtualDevice) -> Result<()> {
        if let Err(err) = mouse.grab() {
            self.notices.push(Notice::GrabFailed {
                error: err.to_string(),
            });
            return Ok(());
        }
        self.active = true;
        self.stick.reset();
        self.joystick_buttons.clear();
        self.last_out = (0, 0);
        joystick
            .emit(&[
                InputEvent::new(EventType::ABSOLUTE.0, AbsoluteAxisCode::ABS_X.0, 0),
                InputEvent::new(EventType::ABSOLUTE.0, AbsoluteAxisCode::ABS_Y.0, 0),
            ])
            .context("failed to emit joystick events")?;
        self.notices.push(Notice::Active {
            label: self.label.clone(),
        });
        Ok(())
    }

    pub fn deactivate(
        &mut self,
        mouse: &mut Device,
        joystick: &mut VirtualDevice,
        release_grab: bool,
    ) -> Result<()> {
        let mut batch = vec![
            InputEvent::new(EventType::ABSOLUTE.0, AbsoluteAxisCode::ABS_X.0, 0),
            InputEvent::new(EventType::ABSOLUTE.0, AbsoluteAxisCode::ABS_Y.0, 0),
        ];
        for button in self.joystick_buttons.drain() {
            batch.push(InputEvent::new(EventType::KEY.0, button.0, 0));
        }
        joystick
            .emit(&batch)
            .context("failed to emit joystick events")?;
        self.active = false;
        self.stick.reset();
        self.last_out = (0, 0);
        if release_grab && let Err(err) = mouse.ungrab() {
            self.notices.push(Notice::UngrabFailed {
                error: err.to_string(),
            });
        }
        self.notices.push(Notice::Inactive {
            label: self.label.clone(),
        });
        Ok(())
    }

    pub fn tick(&mut self, joystick: &mut VirtualDevice, dt: f64) -> Result<()> {
        // Physics advances even while inactive so the visualizer preview tracks the stick;
        // only emitting to the joystick stays gated on `active`.
        let (x, y) = self.stick.tick(dt);
        if !self.active {
            return Ok(());
        }
        let mut batch = Vec::with_capacity(2);
        if x != self.last_out.0 {
            batch.push(InputEvent::new(
                EventType::ABSOLUTE.0,
                AbsoluteAxisCode::ABS_X.0,
                x,
            ));
            self.last_out.0 = x;
        }
        if y != self.last_out.1 {
            batch.push(InputEvent::new(
                EventType::ABSOLUTE.0,
                AbsoluteAxisCode::ABS_Y.0,
                y,
            ));
            self.last_out.1 = y;
        }
        if !batch.is_empty() {
            joystick
                .emit(&batch)
                .context("failed to emit joystick events")?;
        }
        Ok(())
    }
}

fn emit_key(joystick: &mut VirtualDevice, button: KeyCode, value: i32) -> Result<()> {
    joystick
        .emit(&[InputEvent::new(EventType::KEY.0, button.0, value)])
        .context("failed to emit joystick events")
}

pub fn poll_timeout_ms(remaining: Duration) -> libc::c_int {
    let micros = remaining.as_micros();
    if micros == 0 {
        return 0;
    }
    micros.div_ceil(1000).min(libc::c_int::MAX as u128) as libc::c_int
}

#[cfg(test)]
mod tests {
    use std::thread;
    use std::time::Instant;

    use super::*;
    use evdev::{AbsInfo, AttributeSet, BusType, InputId, RelativeAxisCode, UinputAbsSetup};

    /// A fake mouse plus its open device handle, mirroring tests/pipeline.rs (udev needs a
    /// moment to make fresh nodes openable).
    fn fake_mouse() -> (VirtualDevice, Device) {
        let mut buttons = AttributeSet::<KeyCode>::new();
        buttons.insert(KeyCode::BTN_LEFT);
        let mut axes = AttributeSet::<RelativeAxisCode>::new();
        axes.insert(RelativeAxisCode::REL_X);
        axes.insert(RelativeAxisCode::REL_Y);
        let mut mouse = VirtualDevice::builder()
            .unwrap()
            .name("M2J Engine Test Mouse")
            .input_id(InputId::new(BusType::BUS_USB, 0x1234, 0x5678, 1))
            .with_keys(&buttons)
            .unwrap()
            .with_relative_axes(&axes)
            .unwrap()
            .build()
            .unwrap();
        let path = mouse
            .enumerate_dev_nodes_blocking()
            .unwrap()
            .next()
            .unwrap()
            .unwrap();
        let start = Instant::now();
        loop {
            if let Ok(device) = Device::open(&path) {
                return (mouse, device);
            }
            assert!(
                start.elapsed() < Duration::from_secs(5),
                "fake mouse never became openable"
            );
            thread::sleep(Duration::from_millis(20));
        }
    }

    fn fake_joystick() -> VirtualDevice {
        let axis = AbsInfo::new(0, mapping::AXIS_MIN, mapping::AXIS_MAX, 0, 0, 0);
        VirtualDevice::builder()
            .unwrap()
            .name("M2J Engine Test Joystick")
            .input_id(InputId::new(BusType::BUS_USB, 0x1234, 0x5680, 1))
            .with_absolute_axis(&UinputAbsSetup::new(AbsoluteAxisCode::ABS_X, axis))
            .unwrap()
            .with_absolute_axis(&UinputAbsSetup::new(AbsoluteAxisCode::ABS_Y, axis))
            .unwrap()
            .build()
            .unwrap()
    }

    #[test]
    fn inactive_motion_drives_preview_without_emitting() {
        let settings = Settings {
            coupled: false,
            ..Settings::default()
        };
        let mut engine = Engine::new(&settings, Trigger::parse(&settings.trigger).unwrap());
        let (_mouse_device, mut mouse) = fake_mouse();
        let mut joystick = fake_joystick();
        let mut pressed = vec![HashSet::new()];
        let motion = InputEvent::new(EventType::RELATIVE.0, RelativeAxisCode::REL_X.0, 100);

        engine
            .handle_event(0, motion, &mut pressed, &mut mouse, &mut joystick)
            .unwrap();
        assert!(!engine.is_active());
        engine.tick(&mut joystick, 1.0).unwrap();

        // The preview follows the stick while inactive ...
        assert!(engine.stick_output()[0] > 0.0);
        // ... but nothing is emitted to the joystick.
        assert_eq!(engine.last_out, (0, 0));

        engine.activate(&mut mouse, &mut joystick).unwrap();
        engine
            .handle_event(0, motion, &mut pressed, &mut mouse, &mut joystick)
            .unwrap();
        engine.tick(&mut joystick, 1.0).unwrap();
        assert_ne!(engine.last_out.0, 0);
    }
}
