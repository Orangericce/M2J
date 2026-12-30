# M2J — Mouse 2 Joystick

Turn your mouse into a virtual joystick on Linux, so it can be used as a flight stick in games
like DCS — and any other game that reads joystick input, including Steam (native and Proton).

**Status: pre-alpha.** Phase 1 (headless input pipeline) works. See [Roadmap](#roadmap).

## Goals

- **Real joystick output**: the mouse becomes a virtual joystick device (`/dev/input/js*`) that
  every game and Steam recognizes — no per-game plugins, no X11-only tricks.
- **As lightweight as possible** — but never at the expense of features or UI quality/smoothness.
- **Native Linux, Wayland-first**: works under Hyprland, GNOME Wayland, KDE and X11 alike.
- **Configurable**: sensitivity, deadzone, centering, trigger, presets.

## How it works

M2J reads raw mouse events from the kernel input layer (evdev) and re-emits them as a virtual
joystick (uinput):

```
physical mouse ──evdev grab──▶ M2J ──mapping──▶ uinput virtual joystick ──▶ game / Steam
```

Because it operates below the display server, it is compositor-agnostic — Hyprland quirks with
window resizing affect only the UI layer, never the input pipeline.

A **trigger** (any key, mouse button or combo, captured in the app) toggles joystick mode from
anywhere — even while unfocused — via an evdev watcher, so it works on every compositor. In
joystick mode the mouse is grabbed exclusively (the cursor stops moving) and its motion becomes
joystick deflection: mouse down = stick back, left/right natural. Deactivating re-centers the stick.

The UI is built with [Rune](https://github.com/anomalyco/rune), a GPU-rendered Rust UI framework
that draws nothing when idle.

## Features (planned, settled)

**Joystick behaviour**
- Identifies as an Xbox 360 controller (`045e:028e`) so SDL, Steam and games recognise it as a
  gamepad
- Mouse buttons mapped to Xbox buttons (LMB = A, RMB = B, MMB = X, side = Y, extra = LB)
- Coupled (stick returns to center at *Center speed*) / Uncoupled (stays where you left it)
- Trigger toggle: Toggle (press on / press off) or Hold (on while held)
- Sensitivity X / Y (default 1.0) with optional Per-axis sensitivity
- Deadzone, Invert X / Invert Y, Smoothing, Polling rate (default 500 Hz)
- Deactivating returns the stick to center

**UI**
- Live joystick visualizer, always shown while the window is visible
- Settings and trigger capture widget ("set trigger": press any key, mouse button or combo)
- Presets: named, saved/loaded, import; all settings included
- Every setting auto-saved and restored on next launch

**Quality of life**
- Minimize to tray; tray menu (Show / Toggle joystick mode / Quit) and state icon
- Start minimized to tray; Launch at login (XDG autostart, works across desktops)
- Single instance
- Crash-safe: grab and virtual device die with the process
- Mouse disconnect → joystick mode deactivates automatically

**Parked for later**
- Response curve (exponent)
- Configurable button mapping
- Per-app auto preset, preset export, CLI verbs, packaging (AUR), UI layout/look

## Requirements (Arch Linux)

```
sudo pacman -S --needed rust base-devel
```

Reading input devices and writing `/dev/uinput` requires membership in the `input` group:

```
sudo usermod -aG input $USER   # log out/in afterwards
```

## Usage

```
git clone git@github.com:Orangericce/M2J.git
cd M2J
cargo run --release -- --list        # list input devices, marks the mouse that will be used
cargo run --release                  # grab the default mouse and emit a virtual joystick
```

Headless core options (Phase 1): `--list`, `--device <PATH|NAME>`, `--sensitivity <F>` (default
1.0), `--help`. While running, the mouse is grabbed — the cursor stops moving and its motion and
buttons drive a virtual joystick named **M2J Virtual Joystick**, presenting itself to SDL/Steam as
an Xbox 360 controller (`evtest` or a game will see it). Ctrl+C releases the mouse. The windowed UI
arrives in Phase 3.

## Roadmap

- [x] Repository setup (README, license)
- [x] Phase 1 — headless pipeline proof: evdev mouse → uinput joystick (axis + buttons, udev-tagged
      joystick, fake-mouse end-to-end test). Steam detects and opens it as an Xbox 360 controller;
      in-game War Thunder check is manual
- [ ] Phase 2 — behaviour core: trigger, toggle/hold, coupled/uncoupled + center speed, deadzone,
      sensitivity, invert, smoothing, polling rate, TOML config, presets
- [ ] Phase 3 — Rune UI: visualizer, settings, trigger capture widget, preset manager
- [ ] Phase 4 — tray, launch at login, Hyprland polish, udev rule, packaging (AUR)
- [ ] First release

## Notes

- DCS World on Linux runs through Proton; Proton games see uinput joysticks like any real stick.
- Steam: virtual joysticks appear under "Detected controllers" and work with any Steam Input title.
- Trigger detection is an evdev watcher, so the trigger combo also reaches the focused app when
  pressed — pick a combo your games don't use.

## License

[MIT](LICENSE)
