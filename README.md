# OpenRGB Rust plugin template

Starting point for an [OpenRGB](https://openrgb.org) plugin written in safe Rust with
[openrgb-plugin-rs](https://github.com/Bluscream/openrgb-plugin-rs). Click **Use this template** on
GitHub (name the new repository with an `-rs` suffix, e.g. `openrgb-my-plugin-rs`, so Rust
plugins are told apart from C++ ones), then rename:

1. `Cargo.toml`: package `name` and `[lib] name` (the plugin file is named after the latter),
2. `build.rs`: the plugin id (unique among OpenRGB plugins) and display name,
3. `src/lib.rs`: `PluginInfo::new(<settings key>, <name>)` and the device names.

The template plugin adds a virtual 8-LED strip, logs colour changes made in OpenRGB, and has a tab
with a text field that is saved in OpenRGB's settings.

## Build

Needs the MSVC Rust toolchain on Windows (GCC/Clang on Linux) and **Qt 6 matching your OpenRGB**
(official OpenRGB 1.1 for Windows: Qt 6.8.3, `win64_msvc2022_64`):

```sh
QMAKE=/path/to/Qt/6.8.3/<kit>/bin/qmake cargo build --release
```

Copy `target/release/openrgb_my_plugin.dll` (Linux: `libopenrgb_my_plugin.so`) into
`%APPDATA%\OpenRGB\plugins` (Linux: `~/.config/OpenRGB/plugins`) and restart OpenRGB.

Check before committing: `cargo fmt --check`, `cargo clippy --all-targets` (pedantic).

## License

GPL-2.0-or-later, like OpenRGB.
