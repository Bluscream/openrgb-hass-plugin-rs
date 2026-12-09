//! The settings tab: connection settings, status, and one table row per light.

use crate::light::LightInfo;
use crate::settings::{MIN_INTERVAL_CEILING_MS, MIN_INTERVAL_FLOOR_MS, Settings};
use openrgb_plugin::ui::{Event, Form, Item, Row, Split};

pub const URL: &str = "url";
pub const TOKEN: &str = "token";
pub const INTERVAL: &str = "interval";
pub const SYNC: &str = "sync";
pub const BLACK_OFF: &str = "black_off";
pub const VERIFY_TLS: &str = "verify_tls";
pub const AUTO_ENABLE: &str = "auto_enable";
pub const SAVE: &str = "save";
pub const STATUS: &str = "status";
pub const LIGHTS: &str = "lights";
/// Splitter between the Connection column and the Lights table.
pub const COLUMNS: &str = "columns";

/// Smallest widths of the Connection column and the Lights table.
const MIN_COLUMNS: [u32; 2] = [260, 360];

/// Copies the connection inputs of any tab event into `settings`.
pub fn apply_inputs(settings: &mut Settings, event: &Event) {
    if let Some(v) = event.text(URL) {
        v.trim().clone_into(&mut settings.server_url);
    }
    if let Some(v) = event.text(TOKEN) {
        v.trim().clone_into(&mut settings.access_token);
    }
    if let Some(v) = event.int(INTERVAL) {
        settings.min_interval_ms = v.clamp(MIN_INTERVAL_FLOOR_MS, MIN_INTERVAL_CEILING_MS);
    }
    if let Some(v) = event.check(SYNC) {
        settings.sync_from_hass = v;
    }
    if let Some(v) = event.check(BLACK_OFF) {
        settings.black_turns_off = v;
    }
    if let Some(v) = event.check(VERIFY_TLS) {
        settings.verify_tls = v;
    }
    if let Some(v) = event.check(AUTO_ENABLE) {
        settings.auto_enable_new = v;
    }
}

/// Lights sorted by name, case-insensitively.
pub fn sorted<'a>(lights: impl IntoIterator<Item = &'a LightInfo>) -> Vec<&'a LightInfo> {
    let mut list: Vec<_> = lights.into_iter().collect();
    list.sort_by_cached_key(|l| (l.name.to_lowercase(), l.entity_id.clone()));
    list
}

pub fn light_rows<'a>(
    settings: &Settings,
    lights: impl IntoIterator<Item = &'a LightInfo>,
) -> Vec<Row> {
    sorted(lights)
        .into_iter()
        .map(|light| {
            let state = if !light.available {
                "unavailable"
            } else if light.is_on {
                "on"
            } else {
                "off"
            };
            let name = if light.is_openrgb_loop() {
                format!("{} (from OpenRGB)", light.name)
            } else if light.is_group {
                format!("{} (group)", light.name)
            } else {
                light.name.clone()
            };
            Row {
                key: light.entity_id.clone(),
                checked: Some(settings.is_shown(light)),
                cells: vec![
                    name,
                    light.entity_id.clone(),
                    light.capability.name().into(),
                    state.into(),
                ],
                tooltip: if light.is_openrgb_loop() {
                    "Created by Home Assistant's OpenRGB integration from an OpenRGB device. \
                     Showing it here sends its colours back to OpenRGB in a loop."
                        .into()
                } else {
                    String::new()
                },
            }
        })
        .collect()
}

fn connection_group(s: &Settings, status: &str) -> Item {
    Item::Group {
        title: "Connection".into(),
        form: true,
        stretch: false,
        items: vec![
            Item::Text {
                id: URL.into(),
                label: "Server URL".into(),
                value: s.server_url.clone(),
                placeholder: "http://homeassistant.local:8123".into(),
                tooltip: String::new(),
            },
            Item::Password {
                id: TOKEN.into(),
                label: "Access token".into(),
                value: s.access_token.clone(),
                placeholder: "Profile > Security > Long-lived access tokens".into(),
                tooltip: String::new(),
            },
            Item::Int {
                id: INTERVAL.into(),
                label: "Command interval".into(),
                value: s.min_interval_ms,
                min: MIN_INTERVAL_FLOOR_MS,
                max: MIN_INTERVAL_CEILING_MS,
                step: 50,
                suffix: " ms".into(),
                tooltip: "Minimum time between two commands to the same light. Zigbee and cloud \
                          lights need about 500-1000 ms; Wi-Fi/ESPHome lights cope with 100 ms."
                    .into(),
            },
            Item::Check {
                id: SYNC.into(),
                label: "Show changes made in Home Assistant in OpenRGB".into(),
                value: s.sync_from_hass,
                tooltip: String::new(),
            },
            Item::Check {
                id: BLACK_OFF.into(),
                label: "Black turns the light off (otherwise: dimmest setting)".into(),
                value: s.black_turns_off,
                tooltip: String::new(),
            },
            Item::Check {
                id: VERIFY_TLS.into(),
                label: "Verify the server certificate (https)".into(),
                value: s.verify_tls,
                tooltip: "Untick to connect to a server with a self-signed certificate. The \
                          connection stays encrypted, but the server's identity is not checked."
                    .into(),
            },
            Item::Check {
                id: AUTO_ENABLE.into(),
                label: "Automatically enable new lights".into(),
                value: s.auto_enable_new,
                tooltip: "Untick to keep lights that newly appear in Home Assistant hidden \
                          until you tick them in the list."
                    .into(),
            },
            Item::Button {
                id: SAVE.into(),
                label: "Save && connect".into(),
            },
            Item::Label {
                id: STATUS.into(),
                text: status.into(),
            },
        ],
    }
}

/// Column widths to start with: the saved ones when complete (kept above the minimums), else
/// none, so Qt sizes the columns from their contents.
fn column_sizes(saved: &[u32]) -> Vec<u32> {
    if saved.len() == MIN_COLUMNS.len() && saved.iter().all(|s| *s > 0) {
        saved
            .iter()
            .zip(MIN_COLUMNS)
            .map(|(s, m)| (*s).max(m))
            .collect()
    } else {
        Vec::new()
    }
}

/// The column widths a `resized` event of the splitter reports, if there is one per column.
pub fn resized(event: &Event) -> Option<Vec<u32>> {
    let sizes: Vec<u32> = event
        .value
        .as_ref()?
        .as_array()?
        .iter()
        .filter_map(|v| v.as_u64().and_then(|s| u32::try_from(s).ok()))
        .collect();
    (sizes.len() == MIN_COLUMNS.len()).then_some(sizes)
}

pub fn build<'a>(
    settings: &Settings,
    status: &str,
    lights: impl IntoIterator<Item = &'a LightInfo>,
) -> Form {
    // Settings on the left, the light table on the right; the handle between them drags and
    // the widths it rests at are kept in the settings.
    Form {
        items: vec![Item::Split(Split {
            id: COLUMNS.into(),
            sizes: column_sizes(&settings.tab_columns),
            min_sizes: MIN_COLUMNS.to_vec(),
            vertical: false,
            stretch: true,
            items: vec![
                connection_group(settings, status),
                Item::Group {
                    title: "Lights".into(),
                    form: false,
                    stretch: true,
                    items: vec![
                        Item::Label {
                            id: String::new(),
                            text: "Untick a light to hide it from OpenRGB, e.g. lights OpenRGB \
                               already controls directly. Groups and lights that come from \
                               OpenRGB start hidden."
                                .into(),
                        },
                        Item::Table {
                            id: LIGHTS.into(),
                            columns: vec![
                                "Show".into(),
                                "Name".into(),
                                "Entity".into(),
                                "Supports".into(),
                                "State".into(),
                            ],
                            rows: light_rows(settings, lights),
                            stretch: true,
                        },
                    ],
                },
            ],
        })],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn light(id: &str, name: &str) -> LightInfo {
        LightInfo {
            entity_id: id.into(),
            name: name.into(),
            ..LightInfo::default()
        }
    }

    #[test]
    fn columns_split_and_keep_saved_sizes_above_the_minimum() {
        let value = |s: &Settings| serde_json::to_value(build(s, "", [])).unwrap();
        let fresh = value(&Settings::default());
        let split = &fresh["items"][0];
        assert_eq!(split["kind"], "split");
        assert_eq!(split["id"], COLUMNS);
        assert_eq!(
            split["sizes"],
            serde_json::json!([]),
            "Qt sizes a fresh tab"
        );
        assert_eq!(split["items"][0]["title"], "Connection");
        assert_eq!(split["items"][1]["title"], "Lights");
        let saved = Settings {
            tab_columns: vec![10, 900],
            ..Settings::default()
        };
        assert_eq!(
            value(&saved)["items"][0]["sizes"],
            serde_json::json!([260, 900])
        );
    }

    #[test]
    fn inputs_are_applied_trimmed_and_clamped() {
        let event: Event = serde_json::from_str(
            r#"{"id":"save","event":"clicked","values":{"url":" http://ha:8123 ",
                "token":" t ","interval":5,"sync":false,"black_off":false,
                "verify_tls":false,"auto_enable":false}}"#,
        )
        .unwrap();
        let mut s = Settings::default();
        apply_inputs(&mut s, &event);
        assert_eq!(s.server_url, "http://ha:8123");
        assert_eq!(s.access_token, "t");
        assert_eq!(s.min_interval_ms, 50);
        assert!(!s.sync_from_hass && !s.black_turns_off && !s.verify_tls && !s.auto_enable_new);
    }

    #[test]
    fn rows_are_sorted_and_marked() {
        let group = LightInfo {
            is_group: true,
            is_on: true,
            ..light("light.g", "all")
        };
        let looped = LightInfo {
            platform: "openrgb".into(),
            available: false,
            ..light("light.l", "PC")
        };
        let lights = [light("light.b", "bed"), group, looped];
        let rows = light_rows(&Settings::default(), &lights);
        let keys: Vec<_> = rows.iter().map(|r| r.key.as_str()).collect();
        assert_eq!(keys, ["light.g", "light.b", "light.l"]);
        assert_eq!(rows[0].cells[0], "all (group)");
        assert_eq!(rows[0].cells[3], "on");
        assert_eq!(rows[0].checked, Some(false));
        assert_eq!(rows[1].checked, Some(true));
        assert_eq!(rows[2].cells[0], "PC (from OpenRGB)");
        assert_eq!(rows[2].cells[3], "unavailable");
        assert_ne!(rows[2].tooltip, "");
    }

    #[test]
    fn token_field_is_masked() {
        let form = build(&Settings::default(), "", &[]);
        let json = serde_json::to_value(&form.items[0]).unwrap();
        let token = json["items"][0]["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|i| i["id"] == TOKEN)
            .unwrap();
        assert_eq!(token["kind"], "password");
    }
}
