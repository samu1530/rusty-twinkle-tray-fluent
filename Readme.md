<div align="center">

<img src="assets/app.png" width="96" alt="">

# Rusty Twinkle Tray Fluent

Control the brightness of your external monitors from the Windows tray.

[![Latest release](https://img.shields.io/github/v/release/samu1530/rusty-twinkle-tray-fluent?label=latest%20release)](https://github.com/samu1530/rusty-twinkle-tray-fluent/releases/latest)
[![Build](https://github.com/samu1530/rusty-twinkle-tray-fluent/actions/workflows/build.yml/badge.svg)](https://github.com/samu1530/rusty-twinkle-tray-fluent/actions/workflows/build.yml)

### [⬇ Download the latest version](https://github.com/samu1530/rusty-twinkle-tray-fluent/releases/latest/download/rusty-twinkle-tray.exe)

<img src="assets/screenshots/flyout.png" width="402" alt="The flyout with a brightness slider for each of two monitors">

</div>

This is a fork of [Rusty Twinkle Tray](https://github.com/sidit77/rusty-twinkle-tray) by sidit77, a rewrite of [Twinkle Tray](https://github.com/xanderfrangos/twinkle-tray) in Rust. It starts quickly, so you can adjust your monitors right after logging in. The fork adds a Windows 11 style look and more settings.

## Features

**Brightness**
- A slider for each monitor, or link them to move all monitors with one
- Scroll over the tray icon or use your own hotkeys
- Set the brightness automatically at certain times of day, for all monitors or each one separately
- Restore the last levels after sleep or display changes¹

**Monitors**
- Contrast and volume sliders and a power button for each monitor, if it supports them
- A "Turn off displays" button, through Windows, DDC/CI or both
- Rename and reorder monitors

**App**
- Windows 11 style flyout and settings, in light and dark
- Custom slider and flyout background colors
- A single small executable built with native Windows controls instead of Electron
- As inactive as possible when not in use

¹ *Many monitors forget settings made over DDC/CI after losing power.*

## Screenshots

| Monitor features | Appearance |
|---|---|
| ![Settings page for the display power button and for contrast, volume and power controls](assets/screenshots/monitor-features.png) | ![Settings page for the slider color and flyout background](assets/screenshots/appearance.png) |

## Download

1. Download [**rusty-twinkle-tray.exe**](https://github.com/samu1530/rusty-twinkle-tray-fluent/releases/latest/download/rusty-twinkle-tray.exe). This link always gives you the latest release.
2. Put it in a folder where it can stay and run it. There is no installer.
3. Click the icon in the tray. If you don't see it, look behind the `^` arrow.

To start it with Windows, turn on **Run at startup** under **Settings > General**. Older versions are on the [releases page](https://github.com/samu1530/rusty-twinkle-tray-fluent/releases).

### If a monitor doesn't show up

The app uses DDC/CI, a standard for controlling a monitor over its video cable. Check that DDC/CI is turned on in the monitor's own menu, then right-click the tray icon and choose **Refresh monitors**. Built-in laptop screens are not supported.

## Building
This program is written in [Rust](https://www.rust-lang.org/) and requires a working Rust installation if you want to compile it yourself.

This program can be built by simply running the following:
```shell
cargo build --release
```

## Contributing

### Toolkit
This program uses the default [UWP Controls](https://learn.microsoft.com/en-us/uwp/api/windows.ui.xaml.controls?view=winrt-22621) hosted inside an XAML island.

Unfortunately, the Microsoft-provided [`windows-rs` crate](https://microsoft.github.io/windows-docs-rs/doc/windows/) does not include bindings for the `Window.UI.Xaml` namespace. To nevertheless use it with Rust, this project directly uses [`windows-bindgen`](https://crates.io/crates/windows-bindgen) to manually generate the missing bindings (`lib/windows-ext`). However, the generated bindings are quite large (~1.5m LOC; ~1m of that in a single file). To keep the IDE happy, this project additionally uses a post-processor (`/lib/codegen`) that deletes many unused functions. The file `lib/windows-ext/Codegen.toml` controls which functions are kept. To regenerate the bindings after editing this file, run `just update-bindings` (requires [just](https://github.com/casey/just)).

### Todos
- [ ] Improve the mess that is the current UI code
  - Implement a reactive system using something like [reactive_graph](https://lib.rs/crates/reactive_graph)?
- [x] Settings window
  - [x] Toggle autostart
  - [x] Toggle brightness restore
  - [x] Rename monitors
  - [x] Reorder monitors
  - [ ] Change various delays/timeouts
- [x] Hotkeys
  - [x] Allow for the customization of hotkeys
  - [ ] Refresh the monitor brightness when the hotkey is pressed
- [x] Fluent design for Windows 11+
- [x] Respect Dark/Light system setting
- [x] Attempt to restore brightness after waking up from sleep
- [ ] Support integrated laptop screens connected over I2C
- [x] Support monitor hot plugging
- [ ] Handle auto-hiding taskbar
- [ ] Improve themes
- [x] Adapt icon to system theme
- [x] Correctly handle display scaling

## Credits

- [sidit77](https://github.com/sidit77/rusty-twinkle-tray) made Rusty Twinkle Tray
- [Xander Frangos](https://github.com/xanderfrangos/twinkle-tray) made the original Twinkle Tray

## License

[MIT License](License.md)
