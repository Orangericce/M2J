//! Pure mouse-delta → joystick-axis behaviour. No device I/O, so it is unit tested.

use evdev::{KeyCode, RelativeAxisCode};

use crate::config::Settings;

/// uinput absolute axis range (standard 16-bit joystick axis).
pub const AXIS_MIN: i32 = -32768;
pub const AXIS_MAX: i32 = 32767;

/// Magnitude mapped to full deflection; matches the larger negative side of the axis range.
const FULL_SCALE: f64 = 32768.0;
/// Mouse counts for full deflection at sensitivity 1.0.
const FULL_DEFLECTION_COUNTS: f64 = 2048.0;
const UNITS_PER_COUNT: f64 = FULL_SCALE / FULL_DEFLECTION_COUNTS;

/// Mouse buttons mapped to standard Linux joystick buttons.
pub const BUTTON_MAP: [(KeyCode, KeyCode); 5] = [
    (KeyCode::BTN_LEFT, KeyCode::BTN_TRIGGER),
    (KeyCode::BTN_RIGHT, KeyCode::BTN_THUMB),
    (KeyCode::BTN_MIDDLE, KeyCode::BTN_THUMB2),
    (KeyCode::BTN_SIDE, KeyCode::BTN_TOP),
    (KeyCode::BTN_EXTRA, KeyCode::BTN_TOP2),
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
    center_speed_x: f64,
    center_speed_y: f64,
    smoothing: f64,
}

/// General center speed scaled by one axis percentage, clamped to the valid 0..=1 range
/// (the tick math needs a non-negative base).
pub(crate) fn effective_center_speed(settings: &Settings, pct: f64) -> f64 {
    (settings.center_speed * pct / 100.0).clamp(0.0, 1.0)
}

/// The per-axis percentage that actually applies: the stored one while the Individual flag is
/// on, 100 otherwise so the general value covers both axes. The stored pct is kept either way,
/// so re-enabling the flag resumes the last per-axis values.
fn applied_pct(pct: f64, individual: bool) -> f64 {
    if individual { pct } else { 100.0 }
}

impl Stick {
    pub fn new(settings: &Settings) -> Self {
        Self {
            x: 0.0,
            y: 0.0,
            out_x: 0.0,
            out_y: 0.0,
            sens_x: settings.sensitivity
                * applied_pct(settings.sensitivity_x_pct, settings.sensitivity_individual)
                / 100.0,
            sens_y: settings.sensitivity
                * applied_pct(settings.sensitivity_y_pct, settings.sensitivity_individual)
                / 100.0,
            invert_x: settings.invert_x,
            invert_y: settings.invert_y,
            deadzone: settings.deadzone,
            coupled: settings.coupled,
            center_speed_x: effective_center_speed(
                settings,
                applied_pct(
                    settings.center_speed_x_pct,
                    settings.center_speed_individual,
                ),
            ),
            center_speed_y: effective_center_speed(
                settings,
                applied_pct(
                    settings.center_speed_y_pct,
                    settings.center_speed_individual,
                ),
            ),
            smoothing: settings.smoothing,
        }
    }

    pub fn reset(&mut self) {
        self.x = 0.0;
        self.y = 0.0;
        self.out_x = 0.0;
        self.out_y = 0.0;
    }

    /// Updates behaviour settings without discarding the current deflection.
    pub fn apply_settings(&mut self, settings: &Settings) {
        self.sens_x = settings.sensitivity
            * applied_pct(settings.sensitivity_x_pct, settings.sensitivity_individual)
            / 100.0;
        self.sens_y = settings.sensitivity
            * applied_pct(settings.sensitivity_y_pct, settings.sensitivity_individual)
            / 100.0;
        self.invert_x = settings.invert_x;
        self.invert_y = settings.invert_y;
        self.deadzone = settings.deadzone;
        self.coupled = settings.coupled;
        self.center_speed_x = effective_center_speed(
            settings,
            applied_pct(
                settings.center_speed_x_pct,
                settings.center_speed_individual,
            ),
        );
        self.center_speed_y = effective_center_speed(
            settings,
            applied_pct(
                settings.center_speed_y_pct,
                settings.center_speed_individual,
            ),
        );
        self.smoothing = settings.smoothing;
    }

    /// Current output axes normalized to `-1.0..=1.0`, for the live UI visualizer.
    pub fn output_unit(&self) -> [f32; 2] {
        [
            (self.out_x / FULL_SCALE).clamp(-1.0, 1.0) as f32,
            (self.out_y / FULL_SCALE).clamp(-1.0, 1.0) as f32,
        ]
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

    /// Advances the stick by `dt_seconds` of real time: coupled spring-back, shaping and
    /// output smoothing. The exponential factors use elapsed time, so feel does not depend
    /// on the polling rate or timer jitter.
    pub fn tick(&mut self, dt_seconds: f64) -> (i32, i32) {
        let dt = dt_seconds.max(0.0);
        if self.coupled {
            self.x *= (1.0 - self.center_speed_x).powf(dt);
            self.y *= (1.0 - self.center_speed_y).powf(dt);
            if self.x.abs() < 0.5 {
                self.x = 0.0;
            }
            if self.y.abs() < 0.5 {
                self.y = 0.0;
            }
        }

        let target_x = self.shape(self.x, self.invert_x);
        let target_y = self.shape(self.y, self.invert_y);
        let smooth = 1.0 - self.smoothing.powf(dt);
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
        assert_eq!(stick.tick(1.0), (1600, 0));
        assert!(stick.add_motion(RelativeAxisCode::REL_X, 100));
        assert_eq!(stick.tick(1.0), (3200, 0));
        assert!(stick.add_motion(RelativeAxisCode::REL_X, 100_000));
        assert_eq!(stick.tick(1.0), (AXIS_MAX, 0));
        assert!(stick.add_motion(RelativeAxisCode::REL_X, -100_000));
        assert_eq!(stick.tick(1.0), (AXIS_MIN, 0));
    }

    #[test]
    fn mouse_down_is_stick_back() {
        let mut stick = make_stick(|_| {});
        stick.add_motion(RelativeAxisCode::REL_Y, 10);
        assert_eq!(stick.tick(1.0), (0, 160));
        stick.add_motion(RelativeAxisCode::REL_X, 0);
        assert_eq!(stick.tick(1.0), (0, 160));
    }

    #[test]
    fn sensitivity_scales_each_axis_independently() {
        let mut stick = make_stick(|s| {
            s.sensitivity = 2.0;
            s.sensitivity_y_pct = 25.0;
        });
        stick.add_motion(RelativeAxisCode::REL_X, 10);
        stick.add_motion(RelativeAxisCode::REL_Y, 10);
        assert_eq!(stick.tick(1.0), (320, 80));
    }

    #[test]
    fn ignores_unmapped_axes() {
        let mut stick = make_stick(|_| {});
        assert!(!stick.add_motion(RelativeAxisCode::REL_WHEEL, 1));
        assert!(stick.add_motion(RelativeAxisCode::REL_X, 0));
        assert_eq!(stick.tick(1.0), (0, 0));
    }

    #[test]
    fn deadzone_zeroes_center_and_rescales_beyond_it() {
        let mut stick = make_stick(|s| s.deadzone = 0.1);
        let dead = 0.1 * FULL_SCALE;

        stick.add_motion(RelativeAxisCode::REL_X, 100); // raw 1600 < 3276.8
        assert_eq!(stick.tick(1.0), (0, 0));

        stick.add_motion(RelativeAxisCode::REL_X, 156); // raw 4096
        let expected = ((4096.0 - dead) / (FULL_SCALE - dead) * FULL_SCALE).round() as i32;
        assert_eq!(stick.tick(1.0), (expected, 0));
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
        assert_eq!(stick.tick(1.0), (-160, -160));
    }

    #[test]
    fn smoothing_lags_toward_target() {
        let mut stick = make_stick(|s| s.smoothing = 0.5);
        stick.add_motion(RelativeAxisCode::REL_X, 100);
        assert_eq!(stick.tick(1.0), (800, 0));
        assert_eq!(stick.tick(1.0), (1200, 0));
        assert_eq!(stick.tick(1.0), (1400, 0));

        let mut immediate = make_stick(|_| {});
        immediate.add_motion(RelativeAxisCode::REL_X, 100);
        assert_eq!(immediate.tick(1.0), (1600, 0));
    }

    #[test]
    fn coupled_springs_back_and_snaps_to_center() {
        let settings = Settings {
            center_speed: 0.5,
            ..Settings::default()
        };
        let mut stick = Stick::new(&settings);
        stick.add_motion(RelativeAxisCode::REL_X, 100);
        assert_eq!(stick.tick(1.0), (800, 0));
        assert_eq!(stick.tick(1.0), (400, 0));
        for _ in 0..1000 {
            if stick.tick(1.0) == (0, 0) {
                return;
            }
        }
        panic!("coupled stick never reached center");
    }

    #[test]
    fn uncoupled_holds_position_and_reset_centers() {
        let mut stick = make_stick(|_| {});
        stick.add_motion(RelativeAxisCode::REL_X, 100);
        assert_eq!(stick.tick(1.0), (1600, 0));
        assert_eq!(stick.tick(1.0), (1600, 0));
        stick.reset();
        assert_eq!(stick.tick(1.0), (0, 0));
    }

    #[test]
    fn center_speed_scales_axes_independently() {
        let settings = Settings {
            center_speed: 0.5,
            center_speed_y_pct: 0.0,
            ..Settings::default()
        };
        let mut stick = Stick::new(&settings);
        stick.add_motion(RelativeAxisCode::REL_X, 100);
        stick.add_motion(RelativeAxisCode::REL_Y, 100);
        assert_eq!(stick.tick(1.0), (800, 1600));
        assert_eq!(stick.tick(1.0), (400, 1600));
    }

    #[test]
    fn individual_off_applies_general_sensitivity_to_both_axes() {
        let mut stick = make_stick(|s| {
            s.sensitivity = 2.0;
            s.sensitivity_y_pct = 25.0;
            s.sensitivity_individual = false;
        });
        stick.add_motion(RelativeAxisCode::REL_X, 10);
        stick.add_motion(RelativeAxisCode::REL_Y, 10);
        assert_eq!(stick.tick(1.0), (320, 320));
    }

    #[test]
    fn re_enabling_individual_restores_the_stored_percentages() {
        let mut stick = make_stick(|s| {
            s.sensitivity = 2.0;
            s.sensitivity_y_pct = 25.0;
            s.sensitivity_individual = false;
        });
        stick.add_motion(RelativeAxisCode::REL_X, 10);
        stick.add_motion(RelativeAxisCode::REL_Y, 10);
        assert_eq!(stick.tick(1.0), (320, 320));

        // Flipping the flag back on resumes the stored 25% y axis; the pct value was never
        // overwritten while the flag was off.
        let updated = Settings {
            coupled: false,
            sensitivity: 2.0,
            sensitivity_y_pct: 25.0,
            sensitivity_individual: true,
            ..Settings::default()
        };
        stick.apply_settings(&updated);
        stick.add_motion(RelativeAxisCode::REL_Y, 10);
        // y = 320 + 10 * 16 * (2.0 * 0.25) = 400; x holds its 320.
        assert_eq!(stick.tick(1.0), (320, 400));
    }

    #[test]
    fn individual_off_applies_general_center_speed_to_both_axes() {
        let settings = Settings {
            center_speed: 0.5,
            center_speed_y_pct: 0.0,
            center_speed_individual: false,
            ..Settings::default()
        };
        let mut stick = Stick::new(&settings);
        stick.add_motion(RelativeAxisCode::REL_X, 100);
        stick.add_motion(RelativeAxisCode::REL_Y, 100);
        // Both axes center at the general 0.5 rate instead of y holding at 0%.
        assert_eq!(stick.tick(1.0), (800, 800));
    }

    #[test]
    fn center_speed_one_snaps_in_one_tick() {
        let settings = Settings {
            center_speed: 1.0,
            ..Settings::default()
        };
        let mut stick = Stick::new(&settings);
        stick.add_motion(RelativeAxisCode::REL_X, 100);
        stick.add_motion(RelativeAxisCode::REL_Y, 100);
        assert_eq!(stick.tick(1.0 / 60.0), (0, 0));
    }

    #[test]
    fn centering_and_smoothing_are_polling_rate_independent() {
        let settings = Settings {
            center_speed: 0.5,
            smoothing: 0.5,
            ..Settings::default()
        };

        let mut slow = Stick::new(&settings);
        let mut fast = Stick::new(&settings);
        slow.add_motion(RelativeAxisCode::REL_X, 100);
        fast.add_motion(RelativeAxisCode::REL_X, 100);

        let mut slow_out = (0, 0);
        let mut fast_out = (0, 0);
        for _ in 0..60 {
            slow_out = slow.tick(1.0 / 60.0);
        }
        for _ in 0..500 {
            fast_out = fast.tick(1.0 / 500.0);
        }
        assert!(
            (slow_out.0 - fast_out.0).abs() <= 5,
            "{slow_out:?} vs {fast_out:?}"
        );
        assert_eq!(slow_out.1, 0);
        assert_eq!(fast_out.1, 0);
    }

    #[test]
    fn apply_settings_updates_behaviour_and_preserves_deflection() {
        let mut stick = make_stick(|s| {
            s.sensitivity = 1.0;
        });
        stick.add_motion(RelativeAxisCode::REL_X, 10);
        assert_eq!(stick.tick(1.0), (160, 0));
        assert_eq!(stick.output_unit(), [160.0 / FULL_SCALE as f32, 0.0]);

        let updated = Settings {
            coupled: false,
            sensitivity: 2.0,
            invert_x: true,
            ..Settings::default()
        };
        stick.apply_settings(&updated);
        // Existing deflection is preserved, but the next tick applies the new shaping.
        assert_eq!(stick.tick(1.0), (-160, 0));
        assert_eq!(stick.output_unit()[0], -160.0 / FULL_SCALE as f32);
        stick.add_motion(RelativeAxisCode::REL_X, 10);
        assert_eq!(stick.tick(1.0), (-480, 0));
    }

    #[test]
    fn buttons_map_to_joystick_buttons() {
        assert_eq!(
            joystick_button(KeyCode::BTN_LEFT),
            Some(KeyCode::BTN_TRIGGER)
        );
        assert_eq!(
            joystick_button(KeyCode::BTN_RIGHT),
            Some(KeyCode::BTN_THUMB)
        );
        assert_eq!(joystick_button(KeyCode::KEY_A), None);
    }
}
