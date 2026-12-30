//! Pure mouse-delta → joystick-axis behaviour. No device I/O, so it is unit tested.

use evdev::{KeyCode, RelativeAxisCode};

use crate::config::Settings;

/// uinput absolute axis range (standard 16-bit joystick axis).
pub const AXIS_MIN: i32 = -32768;
pub const AXIS_MAX: i32 = 32767;

/// Axis units per mouse count at sensitivity 1.0 — 2048 counts ≈ full deflection.
const UNITS_PER_COUNT: f64 = 16.0;
/// Magnitude mapped to full deflection; matches the larger negative side of the axis range.
const FULL_SCALE: f64 = 32768.0;
/// Polling rate at which `center_speed` and `smoothing` are defined.
const REFERENCE_HZ: f64 = 60.0;

/// Mouse buttons mapped to buttons on the emulated Xbox 360 pad.
pub const BUTTON_MAP: [(KeyCode, KeyCode); 5] = [
    (KeyCode::BTN_LEFT, KeyCode::BTN_SOUTH),
    (KeyCode::BTN_RIGHT, KeyCode::BTN_EAST),
    (KeyCode::BTN_MIDDLE, KeyCode::BTN_NORTH),
    (KeyCode::BTN_SIDE, KeyCode::BTN_WEST),
    (KeyCode::BTN_EXTRA, KeyCode::BTN_TL),
];

pub fn joystick_button(mouse_button: KeyCode) -> Option<KeyCode> {
    BUTTON_MAP
        .iter()
        .find(|(mouse, _)| *mouse == mouse_button)
        .map(|(_, joystick)| *joystick)
}

pub struct Stick {
    x: f64,
    y: f64,
    out_x: f64,
    out_y: f64,
    sens_x: f64,
    sens_y: f64,
    invert_x: bool,
    invert_y: bool,
    deadzone: f64,
    coupled: bool,
    center_factor_x: f64,
    center_factor_y: f64,
    smooth_factor: f64,
}

impl Stick {
    pub fn new(settings: &Settings) -> Self {
        let ratio = REFERENCE_HZ / f64::from(settings.polling_hz);
        Self {
            x: 0.0,
            y: 0.0,
            out_x: 0.0,
            out_y: 0.0,
            sens_x: settings.sensitivity_x,
            sens_y: settings.sensitivity_y,
            invert_x: settings.invert_x,
            invert_y: settings.invert_y,
            deadzone: settings.deadzone,
            coupled: settings.coupled,
            // Rate-independent equivalents of the 60 Hz per-tick values.
            center_factor_x: 1.0 - (1.0 - settings.center_speed_x).powf(ratio),
            center_factor_y: 1.0 - (1.0 - settings.center_speed_y).powf(ratio),
            smooth_factor: settings.smoothing.powf(ratio),
        }
    }

    pub fn reset(&mut self) {
        self.x = 0.0;
        self.y = 0.0;
        self.out_x = 0.0;
        self.out_y = 0.0;
    }

    /// Applies a mouse delta to the raw deflection. Returns false for unmapped axes.
    /// Mouse down (`REL_Y` positive) maps to positive `ABS_Y` = stick back.
    pub fn add_motion(&mut self, axis: RelativeAxisCode, delta: i32) -> bool {
        let (pos, sens) = match axis {
            RelativeAxisCode::REL_X => (&mut self.x, self.sens_x),
            RelativeAxisCode::REL_Y => (&mut self.y, self.sens_y),
            _ => return false,
        };
        *pos = (*pos + f64::from(delta) * UNITS_PER_COUNT * sens)
            .clamp(f64::from(AXIS_MIN), f64::from(AXIS_MAX));
        true
    }

    /// Advances one polling tick: coupled spring-back, shaping and output smoothing.
    pub fn tick(&mut self) -> (i32, i32) {
        if self.coupled {
            self.x *= 1.0 - self.center_factor_x;
            self.y *= 1.0 - self.center_factor_y;
            if self.x.abs() < 0.5 {
                self.x = 0.0;
            }
            if self.y.abs() < 0.5 {
                self.y = 0.0;
            }
        }

        let target_x = self.shape(self.x, self.invert_x);
        let target_y = self.shape(self.y, self.invert_y);
        let smooth = 1.0 - self.smooth_factor;
        self.out_x += (target_x - self.out_x) * smooth;
        self.out_y += (target_y - self.out_y) * smooth;

        (round_axis(self.out_x), round_axis(self.out_y))
    }

    fn shape(&self, raw: f64, invert: bool) -> f64 {
        let dead = self.deadzone * FULL_SCALE;
        let magnitude = raw.abs();
        let scaled = if magnitude <= dead {
            0.0
        } else {
            ((magnitude - dead) / (FULL_SCALE - dead) * FULL_SCALE).min(FULL_SCALE)
        };
        let signed = if raw < 0.0 { -scaled } else { scaled };
        if invert { -signed } else { signed }
    }
}

fn round_axis(value: f64) -> i32 {
    (value.round() as i32).clamp(AXIS_MIN, AXIS_MAX)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_stick(configure: impl FnOnce(&mut Settings)) -> Stick {
        let mut settings = Settings {
            coupled: false,
            ..Settings::default()
        };
        configure(&mut settings);
        Stick::new(&settings)
    }

    #[test]
    fn accumulates_and_clamps() {
        let mut stick = make_stick(|_| {});
        assert!(stick.add_motion(RelativeAxisCode::REL_X, 100));
        assert_eq!(stick.tick(), (1600, 0));
        assert!(stick.add_motion(RelativeAxisCode::REL_X, 100));
        assert_eq!(stick.tick(), (3200, 0));
        assert!(stick.add_motion(RelativeAxisCode::REL_X, 100_000));
        assert_eq!(stick.tick(), (AXIS_MAX, 0));
        assert!(stick.add_motion(RelativeAxisCode::REL_X, -100_000));
        assert_eq!(stick.tick(), (AXIS_MIN, 0));
    }

    #[test]
    fn mouse_down_is_stick_back() {
        let mut stick = make_stick(|_| {});
        stick.add_motion(RelativeAxisCode::REL_Y, 10);
        assert_eq!(stick.tick(), (0, 160));
        stick.add_motion(RelativeAxisCode::REL_X, 0);
        assert_eq!(stick.tick(), (0, 160));
    }

    #[test]
    fn sensitivity_scales_each_axis_independently() {
        let mut stick = make_stick(|s| {
            s.sensitivity_x = 2.0;
            s.sensitivity_y = 0.5;
        });
        stick.add_motion(RelativeAxisCode::REL_X, 10);
        stick.add_motion(RelativeAxisCode::REL_Y, 10);
        assert_eq!(stick.tick(), (320, 80));
    }

    #[test]
    fn ignores_unmapped_axes() {
        let mut stick = make_stick(|_| {});
        assert!(!stick.add_motion(RelativeAxisCode::REL_WHEEL, 1));
        assert!(stick.add_motion(RelativeAxisCode::REL_X, 0));
        assert_eq!(stick.tick(), (0, 0));
    }

    #[test]
    fn deadzone_zeroes_center_and_rescales_beyond_it() {
        let mut stick = make_stick(|s| s.deadzone = 0.1);
        let dead = 0.1 * FULL_SCALE;

        stick.add_motion(RelativeAxisCode::REL_X, 100); // raw 1600 < 3276.8
        assert_eq!(stick.tick(), (0, 0));

        stick.add_motion(RelativeAxisCode::REL_X, 156); // raw 4096
        let expected = ((4096.0 - dead) / (FULL_SCALE - dead) * FULL_SCALE).round() as i32;
        assert_eq!(stick.tick(), (expected, 0));
        assert!(expected > 0);
    }

    #[test]
    fn invert_flips_output_sign() {
        let mut stick = make_stick(|s| {
            s.invert_x = true;
            s.invert_y = true;
        });
        stick.add_motion(RelativeAxisCode::REL_X, 10);
        stick.add_motion(RelativeAxisCode::REL_Y, 10);
        assert_eq!(stick.tick(), (-160, -160));
    }

    #[test]
    fn smoothing_lags_toward_target() {
        let mut stick = make_stick(|s| {
            s.polling_hz = 60;
            s.smoothing = 0.5;
        });
        stick.add_motion(RelativeAxisCode::REL_X, 100);
        assert_eq!(stick.tick(), (800, 0));
        assert_eq!(stick.tick(), (1200, 0));
        assert_eq!(stick.tick(), (1400, 0));

        let mut immediate = make_stick(|_| {});
        immediate.add_motion(RelativeAxisCode::REL_X, 100);
        assert_eq!(immediate.tick(), (1600, 0));
    }

    #[test]
    fn coupled_springs_back_and_snaps_to_center() {
        let settings = Settings {
            polling_hz: 60,
            center_speed_x: 0.04,
            center_speed_y: 0.04,
            ..Settings::default()
        };
        let mut stick = Stick::new(&settings);
        stick.add_motion(RelativeAxisCode::REL_X, 100);
        assert_eq!(stick.tick(), (1536, 0));
        assert_eq!(stick.tick(), (1475, 0));
        for _ in 0..1000 {
            if stick.tick() == (0, 0) {
                return;
            }
        }
        panic!("coupled stick never reached center");
    }

    #[test]
    fn uncoupled_holds_position_and_reset_centers() {
        let mut stick = make_stick(|_| {});
        stick.add_motion(RelativeAxisCode::REL_X, 100);
        assert_eq!(stick.tick(), (1600, 0));
        assert_eq!(stick.tick(), (1600, 0));
        stick.reset();
        assert_eq!(stick.tick(), (0, 0));
    }

    #[test]
    fn center_speed_scales_axes_independently() {
        let settings = Settings {
            polling_hz: 60,
            center_speed_x: 0.5,
            center_speed_y: 0.0,
            ..Settings::default()
        };
        let mut stick = Stick::new(&settings);
        stick.add_motion(RelativeAxisCode::REL_X, 100);
        stick.add_motion(RelativeAxisCode::REL_Y, 100);
        assert_eq!(stick.tick(), (800, 1600));
        assert_eq!(stick.tick(), (400, 1600));
    }

    #[test]
    fn center_speed_one_snaps_in_one_tick() {
        let settings = Settings {
            center_speed_x: 1.0,
            center_speed_y: 1.0,
            ..Settings::default()
        };
        let mut stick = Stick::new(&settings);
        stick.add_motion(RelativeAxisCode::REL_X, 100);
        stick.add_motion(RelativeAxisCode::REL_Y, 100);
        assert_eq!(stick.tick(), (0, 0));
    }

    #[test]
    fn centering_and_smoothing_are_polling_rate_independent() {
        let slow_settings = Settings {
            polling_hz: 60,
            center_speed_x: 0.1,
            center_speed_y: 0.1,
            smoothing: 0.99,
            ..Settings::default()
        };
        let fast_settings = Settings {
            polling_hz: 500,
            ..slow_settings.clone()
        };

        let mut slow = Stick::new(&slow_settings);
        let mut fast = Stick::new(&fast_settings);
        slow.add_motion(RelativeAxisCode::REL_X, 100);
        fast.add_motion(RelativeAxisCode::REL_X, 100);

        let mut slow_out = (0, 0);
        let mut fast_out = (0, 0);
        for _ in 0..60 {
            slow_out = slow.tick();
        }
        for _ in 0..500 {
            fast_out = fast.tick();
        }
        assert!(
            (slow_out.0 - fast_out.0).abs() <= 5,
            "{slow_out:?} vs {fast_out:?}"
        );
        assert_eq!(slow_out.1, 0);
        assert_eq!(fast_out.1, 0);
    }

    #[test]
    fn buttons_map_to_joystick_buttons() {
        assert_eq!(joystick_button(KeyCode::BTN_LEFT), Some(KeyCode::BTN_SOUTH));
        assert_eq!(joystick_button(KeyCode::BTN_RIGHT), Some(KeyCode::BTN_EAST));
        assert_eq!(joystick_button(KeyCode::KEY_A), None);
    }
}
