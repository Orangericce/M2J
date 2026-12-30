# M2J — Mouse 2 Joystick

Turn your mouse into a virtual joystick on Linux, so it can be used as a flight stick in games
like DCS — and any other game that reads joystick input, including Steam (native and Proton).

**Status: pre-alpha.** The project is being set up; nothing is implemented yet. See [Roadmap](#roadmap).

## Goals

- **Real joystick output**: the mouse becomes a virtual joystick device (`/dev/input/js*`) that
  every game and Steam recognizes — no per-game plugins, no X11-only tricks.
- **Extremely lightweight**: minimal RAM, CPU, GPU and disk usage. Idle cost of a background
  daemon, not a compositor.
- **Native Linux, Wayland-first**: works under Hyprland, GNOME Wayland, KDE and X11 alike.
- **Configurable**: response curves, deadzones, sensitivity, axis assignment.

## How it works

M2J reads raw mouse events from the kernel input layer (evdev) and re-emits them as a virtual
joystick (uinput):

```
physical mouse ──evdev grab──▶ M2J ──mapping/curves──▶ uinput virtual joystick ──▶ game / Steam
```

Because it operates below the display server, it is compositor-agnostic — Hyprland quirks with
window resizing affect only the UI layer, never the input pipeline. While M2J holds the mouse,
events are captured exclusively (the cursor stops moving your desktop) until you toggle back.

The UI is built with [Rune](https://github.com/anomalyco/rune), a GPU-rendered Rust UI framework
that draws nothing when idle — 0% GPU while the overlay is hidden.

## Requirements (Arch Linux)

```
sudo pacman -S --needed rust base-devel
```

Access to uinput requires a udev rule (planned to ship with the repo). Membership in the `input`
group is needed to read mouse devices.

## Usage

Not implemented yet — this is the intended usage once the skeleton exists:

```
git clone git@github.com:Orangericce/M2J.git
cd M2J
cargo run --release
```

## Roadmap

- [x] Repository setup
- [ ] Cargo workspace skeleton with Rune
- [ ] Mouse capture (evdev, exclusive grab)
- [ ] Virtual joystick output (uinput)
- [ ] Axis mapping: curves, deadzones, sensitivity
- [ ] Rune UI (config / overlay)
- [ ] Hyprland polish (floating rules, resize quirks)
- [ ] udev rule + packaging (AUR)
- [ ] First release

## Notes

- DCS World on Linux runs through Proton; Proton games see uinput joysticks like any real stick.
- Steam: virtual joysticks appear under "Detected controllers" and work with any Steam Input title.

## License

[MIT](LICENSE)
