//! Pure mouse-delta → joystick-axis mapping. No device I/O, so it is unit tested.

use evdev::{KeyCode, RelativeAxisCode};

/// uinput absolute axis range (standard 16-bit joystick axis).
pub const AXIS_MIN: i32 = -32768;
pub const AXIS_MAX: i32 = 32767;

/// Axis units per mouse count at sensitivity 1.0 — 2048 counts ≈ full deflection.
const UNITS_PER_COUNT: f64 = 16.0;

/// Mouse buttons mapped to joystick buttons while joystick mode is active.
/// (Also what makes udev classify the virtual device as a joystick.)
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

pub struct Mapping {
    x: f64,
    y: f64,
    sens_x: f64,
    sens_y: f64,
}

impl Mapping {
    pub fn new(sens_x: f64, sens_y: f64) -> Self {
        Self {
            x: 0.0,
            y: 0.0,
            sens_x,
            sens_y,
        }
    }

    /// Applies a mouse delta. Returns the new axis value, or `None` for unmapped axes.
    /// Mouse down (`REL_Y` positive) maps to positive `ABS_Y` = stick back.
    pub fn apply(&mut self, axis: RelativeAxisCode, delta: i32) -> Option<i32> {
        let (pos, sens) = match axis {
            RelativeAxisCode::REL_X => (&mut self.x, self.sens_x),
            RelativeAxisCode::REL_Y => (&mut self.y, self.sens_y),
            _ => return None,
        };
        *pos = (*pos + f64::from(delta) * UNITS_PER_COUNT * sens)
            .clamp(f64::from(AXIS_MIN), f64::from(AXIS_MAX));
        Some(pos.round() as i32)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accumulates_and_clamps() {
        let mut m = Mapping::new(1.0, 1.0);
        assert_eq!(m.apply(RelativeAxisCode::REL_X, 100), Some(1600));
        assert_eq!(m.apply(RelativeAxisCode::REL_X, 100), Some(3200));
        assert_eq!(m.apply(RelativeAxisCode::REL_X, 100_000), Some(AXIS_MAX));
        assert_eq!(m.apply(RelativeAxisCode::REL_X, -100_000), Some(AXIS_MIN));
    }

    #[test]
    fn mouse_down_is_stick_back() {
        let mut m = Mapping::new(1.0, 1.0);
        assert_eq!(m.apply(RelativeAxisCode::REL_Y, 10), Some(160));
        assert_eq!(m.apply(RelativeAxisCode::REL_X, 0), Some(0));
    }

    #[test]
    fn sensitivity_scales_each_axis_independently() {
        let mut m = Mapping::new(2.0, 0.5);
        assert_eq!(m.apply(RelativeAxisCode::REL_X, 10), Some(320));
        assert_eq!(m.apply(RelativeAxisCode::REL_Y, 10), Some(80));
    }

    #[test]
    fn ignores_unmapped_axes() {
        let mut m = Mapping::new(1.0, 1.0);
        assert_eq!(m.apply(RelativeAxisCode::REL_WHEEL, 1), None);
        assert_eq!(m.apply(RelativeAxisCode::REL_X, 0), Some(0));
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
