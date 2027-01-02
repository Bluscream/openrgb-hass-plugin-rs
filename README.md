<p align="center"><img src="docs/banner.png" alt="OpenRGB Home Assistant Plugin (Rust)" width="100%"></p>

<p align="center">
  <a href="https://github.com/Bluscream/openrgb-hass-plugin-rs/releases/latest"><img src="https://img.shields.io/github/v/release/Bluscream/openrgb-hass-plugin-rs" alt="Latest release"></a>
  <a href="https://github.com/Bluscream/openrgb-hass-plugin-rs/releases"><img src="https://img.shields.io/github/downloads/Bluscream/openrgb-hass-plugin-rs/total" alt="Downloads"></a>
  <a href="LICENSE"><img src="https://img.shields.io/github/license/Bluscream/openrgb-hass-plugin-rs" alt="Licence"></a>
  <a href="https://github.com/Bluscream/openrgb-hass-plugin-rs/commits/main"><img src="https://img.shields.io/github/last-commit/Bluscream/openrgb-hass-plugin-rs" alt="Last commit"></a>
  <a href="https://www.rust-lang.org"><img src="https://img.shields.io/badge/Rust-2024_edition-CE422B?logo=rust" alt="Rust"></a>
  <a href="https://openrgb.org"><img src="https://img.shields.io/badge/OpenRGB_plugin_API-5-5B2C83" alt="OpenRGB plugin API 5"></a>
  <a href="#install"><img src="https://img.shields.io/badge/platform-Windows_x64_(Linux_pending)-0078D6" alt="Platform: Windows x64, Linux pending"></a>
</p>

# OpenRGB Home Assistant Plugin (Rust)

Makes every [Home Assistant](https://www.home-assistant.io/) light an [OpenRGB](https://openrgb.org/) device.
Colour them from OpenRGB, save them in profiles, or drive them with effects, together with your PC hardware.

This is a Rust rewrite of the C++ plugin [openrgb-hass-plugin](https://github.com/Bluscream/openrgb-hass-plugin),
built on [openrgb-plugin-rs](https://github.com/Bluscream/openrgb-plugin-rs). It behaves the same and reads the
same settings; the differences are under the hood:

- The WebSocket client is [tokio-tungstenite](https://github.com/snapview/tokio-tungstenite) with rustls on its
  own thread, so the plugin needs **no extra DLL** (the C++ plugin ships `Qt6WebSockets.dll`). `https://` /
  `wss://` servers are supported. Certificates are checked against the Mozilla root store; for a server with a
  self-signed certificate, untick **Verify the server certificate** (the connection stays encrypted, but the
  server's identity is not checked).
- Logic (settings, state parsing, colour mapping, rate limiting, the WebSocket protocol) is plain Rust with unit
  tests; the C++ plugin's tests are ported.

<details><summary><b>Click to show the screenshots</b></summary>

<table>
<tr><td width="50%" valign="top"><sub>Plugin tab</sub><br><b>Home Assistant tab, connected to a mock server with made-up lights</b><br><a href="docs/screenshots/tab-home-assistant.png"><img src="docs/screenshots/tab-home-assistant.png" alt="Home Assistant tab, connected to a mock server with made-up lights" width="100%"></a></td><td width="50%" valign="top"><sub>OpenRGB</sub><br><b>The plugin's devices in OpenRGB's Devices tab</b><br><a href="docs/screenshots/devices.png"><img src="docs/screenshots/devices.png" alt="The plugin's devices in OpenRGB's Devices tab" width="100%"></a></td></tr>
<tr><td width="50%" valign="top"><sub>OpenRGB</sub><br><b>The plugin's entry in Settings > Plugins</b><br><a href="docs/screenshots/plugin-list.png"><img src="docs/screenshots/plugin-list.png" alt="The plugin's entry in Settings > Plugins" width="100%"></a></td></tr>
</table>

Regenerate with `pwsh tools/screenshots.ps1` after a release build. It runs a separate OpenRGB with a throwaway configuration and placeholder data (`tools/screenshots/`), so nothing personal shows up.

</details>

> [!NOTE]
> This project was written largely by AI coding agents (Anthropic's Claude) under the maintainer's direction and review. It has unit tests (see *Build*), but expect rough edges; issues and reports are welcome.

## Features

- Connects over the Home Assistant **WebSocket API** with a long-lived access token and reconnects on its own
  (1 s up to 30 s back-off). A rejected token stops retrying until you change the settings.
- Every `light.*` entity becomes a one-LED OpenRGB device of type *Light*, named after the entity.
- **Uses what each light can do** (`supported_color_modes`):

  | Light supports | OpenRGB colour becomes |
  |---|---|
  | colour (`hs`, `rgb`, `rgbw`, `rgbww`, `xy`) | `rgb_color` at full saturation + `brightness` from the brightest channel |
  | colour temperature only | the closest colour temperature in the light's range (warm for red/orange, cold for blue) + brightness |
  | brightness only | brightness from the brightest channel |
  | on/off only | on when any channel is lit |

  Black turns the light off (optional: dimmest setting instead). Every command uses `transition: 0`, so lights
  follow effects instead of fading behind them.
- **Rate-limited per light, latest colour wins.** The plugin keeps only the newest colour for each light, sends at
  most one command per light per interval (default 500 ms, 50-10000 ms) and skips repeats of what the light
  already shows. One slow light never delays the others.
- **Live state from Home Assistant**: lights added, removed or renamed in Home Assistant appear, disappear or
  change in OpenRGB, and changes made in Home Assistant show up in OpenRGB (optional).
- **You choose which lights appear.** Every light has a checkbox in the tab. Light groups and lights that Home
  Assistant's OpenRGB integration created from OpenRGB devices (recognised through the entity registry; they would
  loop) start hidden but can be shown.

## Sensors of other plugins

Other Rust plugins can bring sensors into Home Assistant through this one, without a login of their own.
The [battery plugin](https://github.com/Bluscream/openrgb-battery-plugin-rs) does, if you tick it there.

- This PC is then registered once in Home Assistant's Mobile App integration, as the phone app does it, and
  appears as the device "OpenRGB on <computer name>". A restart or reinstall uses the same device again. Give
  your PCs different names: two with the same one would take the device from each other.
- Home Assistant hands out a webhook id for it. Whoever has that id can change these sensors. It is stored in
  `OpenRGB.json` next to the access token, and never logged.
- Home Assistant also adds an empty device tracker to the person the access token belongs to.
- If you delete the device in Home Assistant, it stays deleted until you ask for it again.
- If you want only this and no lights in OpenRGB, tick "Only send sensors of other plugins, add no lights" and
  click "Save & connect".

## Install

**Install only one of the two plugins** (this one or the C++ one). Both would create a device for every light
and send every colour twice.

One line, from the latest release (Windows x64 builds only so far; on other systems the script
says so and stops):

```powershell
# PowerShell (Windows PowerShell 5.1 or PowerShell 7)
irm https://raw.githubusercontent.com/Bluscream/openrgb-hass-plugin-rs/main/tools/install.ps1 | iex
```

```sh
# sh (Git Bash / MSYS2 on Windows; Linux and macOS once builds exist)
curl -fsSL https://raw.githubusercontent.com/Bluscream/openrgb-hass-plugin-rs/main/tools/install.sh | sh
```

The scripts verify the download against the release's `SHA256SUMS` and copy the DLL into OpenRGB's
plugins folder (`%APPDATA%\OpenRGB\plugins`, elsewhere `$XDG_CONFIG_HOME/OpenRGB/plugins` or
`~/.config/OpenRGB/plugins`). If OpenRGB is running they ask whether to restart it (default no;
it is closed gracefully, then started again with the same arguments). Options:

| PowerShell | sh | Environment | Effect |
|---|---|---|---|
| `-PluginsDir <dir>` | `--plugins-dir <dir>` | `OPENRGB_PLUGINS_DIR` | install into another folder |
| `-Yes` | `--yes` | `OPENRGB_RESTART=yes` | restart a running OpenRGB without asking |
| `-NoRestart` | `--no-restart` | `OPENRGB_RESTART=no` | never restart; only warn |

Options with the one-liners: `& ([scriptblock]::Create((irm <url>))) -Yes` and
`curl -fsSL <url> | sh -s -- --yes`. Without a terminal (CI, no `/dev/tty`) they never ask.

Or by hand:

1. Download **[openrgb_hass_plugin-windows-x64.zip](https://github.com/Bluscream/openrgb-hass-plugin-rs/releases/latest/download/openrgb_hass_plugin-windows-x64.zip)**
   from the [latest release](https://github.com/Bluscream/openrgb-hass-plugin-rs/releases/latest) and put `openrgb_hass_plugin.dll` into
   `%APPDATA%\OpenRGB\plugins\`. Remove `OpenRGBHassPlugin.dll` (the C++ plugin) from there if you had it; its
   `Qt6WebSockets.dll` is no longer needed either.
2. Restart OpenRGB, open the **Home Assistant** tab, enter the server URL (e.g. `http://homeassistant.local:8123`)
   and a long-lived access token (*Profile → Security → Long-lived access tokens*), then click **Save & connect**.
   An administrator token also lets the plugin read the entity registry for the loop protection above.

Needs OpenRGB **1.1** (plugin API 5). The release is built with Qt 6.8.3 and MSVC, like official OpenRGB 1.1 for
Windows. Linux: build from source and copy `libopenrgb_hass_plugin.so` to `~/.config/OpenRGB/plugins/`.

## Settings

Stored in `OpenRGB.json` under `HassPlugin`, with the **same field names as the C++ plugin**, so switching keeps
your URL, token and light choices:

```json
"HassPlugin": {
    "server_url": "http://homeassistant.local:8123",
    "access_token": "…",
    "min_interval_ms": 500,
    "sync_from_hass": true,
    "black_turns_off": true,
    "verify_tls": true,
    "excluded": ["light.hidden_by_you"],
    "included": ["light.group_you_chose_to_show"]
}
```

The token is stored in plain text in `OpenRGB.json`, as OpenRGB has no secret store.

## Profiles

Tick the plugin under **Include In Profile** when saving an OpenRGB profile to store which lights are shown
(`excluded` / `included`), the command interval, *Show changes made in Home Assistant* and *Black turns the light
off*. Loading the profile restores them, adds or removes the light devices and saves them as the current settings.
The server URL, access token and certificate check are **never** written to a profile; the current connection is
kept. Profiles without Home Assistant data, or with data from an unknown version, are ignored (noted in the log).

## Limits

- **Rate**: Zigbee and cloud lights handle about one or two commands per second; effects run at 30-60 fps.
  Intermediate frames are dropped (latest wins), so fast effects look stepped on slow lights. Lower the interval
  for Wi-Fi/ESPHome lights (100 ms works).
- **SDK server**: devices created by plugins are not served to OpenRGB SDK clients by openrgb-plugin-rs, so tools
  that talk to OpenRGB over its SDK port do not see the Home Assistant lights.
- Each light is one LED: multi-segment lights (e.g. WLED segments) are driven as a whole.

## Build

Needs the MSVC Rust toolchain on Windows (GCC/Clang on Linux) and **Qt 6 matching your OpenRGB**:

```sh
QMAKE=/path/to/Qt/6.8.3/<kit>/bin/qmake cargo build --release
```

Checks: `cargo fmt --check`, `cargo clippy --all-targets` (pedantic, zero warnings), `cargo test`. The unit tests
link the Qt shim, so put Qt's `bin` directory on `PATH` when running them on Windows.

## Logos and trademarks

The plugin icon (`docs/icon.png`, regenerated by `tools/icon/make-icon.ps1`) combines:

- The Home Assistant logomark (`home-assistant-logomark-color-on-light.png` from [home-assistant/assets](https://github.com/home-assistant/assets/tree/master/logo)), unmodified apart from scaling. It is a trademark of the Open Home Foundation, used here only to identify the integration; this plugin is not affiliated with or endorsed by Home Assistant or the Open Home Foundation.
- The [Rust logo](https://github.com/rust-lang/rust-artwork/tree/master/logo) (`rust-logo.svg`) by the Rust Foundation, licensed [CC-BY 4.0](https://creativecommons.org/licenses/by/4.0/); changed: recoloured to Rust orange (#CE422B), rotated and scaled (`tools/icon/make-badge.ps1`). Rust and the Rust logo are trademarks of the Rust Foundation; this project is not official or endorsed by the Rust Project.

## License

The source is [0BSD](LICENSE): use it for anything, no attribution needed. The logos in `tools/icon` and `docs/icon.png` keep their own licences (see *Logos and trademarks*).

Built plugins are a different matter: the DLL / .so links OpenRGB's GPL-2.0-or-later plugin interface (vendored in [openrgb-plugin-rs](https://github.com/Bluscream/openrgb-plugin-rs)) and Qt (LGPL-3.0), and is loaded into OpenRGB (GPL-2.0-or-later). Whoever distributes a built plugin should treat the binary as GPL-2.0-or-later and comply with the Qt licence. This is a summary, not legal advice.
