//! Persisted settings, stored in `OpenRGB.json` under `HassPlugin` with the same field names as
//! the C++ plugin, so an existing configuration carries over.

use crate::light::LightInfo;
use crate::sensors::{Registration, Server};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use url::Url;

pub const MIN_INTERVAL_FLOOR_MS: i64 = 50;
pub const MIN_INTERVAL_CEILING_MS: i64 = 10_000;

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "independent user checkboxes persisted as flat JSON fields"
)]
pub struct Settings {
    pub server_url: String,
    /// Long-lived access token.
    pub access_token: String,
    /// Only send the sensors of other plugins: no lights, no permanent connection.
    pub sensors_only: bool,
    /// Per-light minimum time between commands.
    pub min_interval_ms: i64,
    /// Mirror changes made in Home Assistant into OpenRGB.
    pub sync_from_hass: bool,
    /// Black = `turn_off`, otherwise the dimmest "on" state.
    pub black_turns_off: bool,
    /// Check the server's TLS certificate for `https://` URLs. Off accepts self-signed ones.
    pub verify_tls: bool,
    /// Lights the user hid.
    pub excluded: BTreeSet<String>,
    /// Hidden-by-default lights the user chose to show.
    pub included: BTreeSet<String>,
    /// Show lights that appear in Home Assistant for the first time. Off hides them until ticked.
    pub auto_enable_new: bool,
    /// Every light seen so far, so a light that comes back is not treated as new.
    pub known: BTreeSet<String>,
    /// Tab layout: widths of the Connection and Lights columns, as last dragged; empty until
    /// the handle is first moved.
    pub tab_columns: Vec<u32>,
    /// This PC in Home Assistant, once another plugin's sensors were sent there.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub registration: Option<Registration>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            server_url: "http://homeassistant.local:8123".into(),
            access_token: String::new(),
            sensors_only: false,
            min_interval_ms: 500,
            sync_from_hass: true,
            black_turns_off: true,
            verify_tls: true,
            excluded: BTreeSet::new(),
            included: BTreeSet::new(),
            auto_enable_new: true,
            known: BTreeSet::new(),
            tab_columns: Vec::new(),
            registration: None,
        }
    }
}

// Hand-written so the access token never ends up in a log line.
impl std::fmt::Debug for Settings {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Settings")
            .field("server_url", &self.server_url)
            .field("access_token", &"<redacted>")
            .field("sensors_only", &self.sensors_only)
            .field("min_interval_ms", &self.min_interval_ms)
            .field("sync_from_hass", &self.sync_from_hass)
            .field("black_turns_off", &self.black_turns_off)
            .field("verify_tls", &self.verify_tls)
            .field("excluded", &self.excluded)
            .field("included", &self.included)
            .field("auto_enable_new", &self.auto_enable_new)
            .field("known", &self.known)
            .field("tab_columns", &self.tab_columns)
            .field("registration", &self.registration)
            .finish()
    }
}

/// Clamps a command interval to the supported range.
pub fn clamp_interval(ms: i64) -> u64 {
    // The clamp makes the value positive, so the conversion cannot fail.
    u64::try_from(ms.clamp(MIN_INTERVAL_FLOOR_MS, MIN_INTERVAL_CEILING_MS)).unwrap_or(500)
}

impl Settings {
    /// Trims strings, clamps the interval and drops empty entity ids, like the C++ `fromJson`.
    #[must_use]
    pub fn normalized(mut self) -> Self {
        self.server_url = self.server_url.trim().to_owned();
        self.access_token = self.access_token.trim().to_owned();
        self.min_interval_ms = self
            .min_interval_ms
            .clamp(MIN_INTERVAL_FLOOR_MS, MIN_INTERVAL_CEILING_MS);
        self.excluded.retain(|e| !e.is_empty());
        self.included.retain(|e| !e.is_empty());
        self.known.retain(|e| !e.is_empty());
        self
    }

    /// Records lights not seen before; with `auto_enable_new` off they start hidden. Returns
    /// whether anything changed, so the caller knows to save.
    pub fn adopt_new_lights<'a>(
        &mut self,
        lights: impl IntoIterator<Item = &'a LightInfo>,
    ) -> bool {
        let mut changed = false;
        for light in lights {
            if !self.known.insert(light.entity_id.clone()) {
                continue;
            }
            changed = true;
            if !self.auto_enable_new && !self.included.contains(&light.entity_id) {
                self.set_shown(light, false);
            }
        }
        changed
    }

    /// `ws://host:port/api/websocket` (`wss://` for https), or `None` if the URL is unusable.
    pub fn web_socket_url(&self) -> Option<Url> {
        let mut url = Url::parse(self.server_url.trim()).ok()?;
        if url.host_str().is_none_or(str::is_empty) {
            return None;
        }
        let scheme = match url.scheme() {
            "https" | "wss" => "wss",
            "http" | "ws" => "ws",
            _ => return None,
        };
        url.set_scheme(scheme).ok()?;
        let path = format!("{}/api/websocket", url.path().trim_end_matches('/'));
        url.set_path(&path);
        url.set_query(None);
        url.set_fragment(None);
        Some(url)
    }

    /// The server for plain HTTP requests, or `None` while the connection is not set up.
    pub fn server(&self) -> Option<Server> {
        if !self.is_complete() {
            return None;
        }
        let mut url = self.web_socket_url()?;
        let scheme = if url.scheme() == "wss" {
            "https"
        } else {
            "http"
        };
        url.set_scheme(scheme).ok()?;
        Some(Server {
            url: url.as_str().strip_suffix("/api/websocket")?.to_owned(),
            token: self.access_token.clone(),
            verify_tls: self.verify_tls,
        })
    }

    pub fn is_complete(&self) -> bool {
        self.web_socket_url().is_some() && !self.access_token.is_empty()
    }

    /// Light groups (they repeat their member lights) and lights HA's OpenRGB integration made
    /// from OpenRGB devices (they would loop) start hidden.
    pub fn hidden_by_default(light: &LightInfo) -> bool {
        light.is_group || light.is_openrgb_loop()
    }

    pub fn is_shown(&self, light: &LightInfo) -> bool {
        if self.excluded.contains(&light.entity_id) {
            return false;
        }
        !Self::hidden_by_default(light) || self.included.contains(&light.entity_id)
    }

    pub fn set_shown(&mut self, light: &LightInfo, shown: bool) {
        self.excluded.remove(&light.entity_id);
        self.included.remove(&light.entity_id);
        let hidden = Self::hidden_by_default(light);
        if shown && hidden {
            self.included.insert(light.entity_id.clone());
        } else if !shown && !hidden {
            self.excluded.insert(light.entity_id.clone());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn from(value: serde_json::Value) -> Settings {
        serde_json::from_value::<Settings>(value)
            .unwrap()
            .normalized()
    }

    fn light(id: &str) -> LightInfo {
        LightInfo {
            entity_id: id.into(),
            ..LightInfo::default()
        }
    }

    #[test]
    fn round_trip_with_cpp_field_names() {
        let s = Settings {
            server_url: "http://192.168.2.4:8123".into(),
            access_token: "abc".into(),
            sensors_only: false,
            min_interval_ms: 750,
            sync_from_hass: false,
            black_turns_off: false,
            verify_tls: false,
            excluded: ["light.b".into(), "light.a".into()].into(),
            included: ["light.group".into()].into(),
            auto_enable_new: false,
            known: ["light.a".into()].into(),
            tab_columns: vec![420, 900],
            registration: None,
        };
        let json = serde_json::to_value(&s).unwrap();
        assert_eq!(
            json,
            json!({"server_url": "http://192.168.2.4:8123", "access_token": "abc",
                   "sensors_only": false, "min_interval_ms": 750, "sync_from_hass": false, "black_turns_off": false,
                   "verify_tls": false,
                   "excluded": ["light.a", "light.b"], "included": ["light.group"],
                   "auto_enable_new": false, "known": ["light.a"], "tab_columns": [420, 900]})
        );
        assert_eq!(from(json), s);
    }

    #[test]
    fn defaults_from_empty_json() {
        let s = from(json!({}));
        assert_eq!(s.min_interval_ms, 500);
        assert!(s.sync_from_hass && s.black_turns_off && s.auto_enable_new);
        assert!(s.excluded.is_empty() && s.included.is_empty() && s.known.is_empty());
        assert!(!s.is_complete(), "no token");
    }

    #[test]
    fn normalizes_like_the_cpp_plugin() {
        let s = from(
            json!({"server_url": " http://ha:8123 ", "access_token": " t ",
                            "excluded": ["", "light.a"]}),
        );
        assert_eq!(s.server_url, "http://ha:8123");
        assert_eq!(s.access_token, "t");
        assert_eq!(s.excluded, ["light.a".to_owned()].into());
        assert!(s.is_complete());
    }

    #[test]
    fn clamps_interval() {
        assert_eq!(from(json!({"min_interval_ms": 1})).min_interval_ms, 50);
        assert_eq!(
            from(json!({"min_interval_ms": 999_999})).min_interval_ms,
            10_000
        );
        assert_eq!(clamp_interval(-5), 50);
    }

    #[test]
    fn debug_hides_the_token() {
        let s = Settings {
            access_token: "secret-token".into(),
            ..Settings::default()
        };
        assert!(!format!("{s:?}").contains("secret-token"));
    }

    #[test]
    fn default_visibility() {
        let plain = light("light.plain");
        let group = LightInfo {
            is_group: true,
            ..light("light.group")
        };
        let looped = LightInfo {
            platform: "openrgb".into(),
            ..light("light.loop")
        };
        let s = Settings::default();
        assert!(s.is_shown(&plain));
        assert!(!s.is_shown(&group));
        assert!(!s.is_shown(&looped));
    }

    #[test]
    fn user_overrides_either_way() {
        let plain = light("light.plain");
        let group = LightInfo {
            is_group: true,
            ..light("light.group")
        };
        let mut s = Settings::default();
        s.set_shown(&plain, false);
        s.set_shown(&group, true);
        assert!(!s.is_shown(&plain));
        assert!(s.is_shown(&group));
        assert_eq!(s.excluded, ["light.plain".to_owned()].into());
        assert_eq!(s.included, ["light.group".to_owned()].into());

        // Back to the defaults leaves no stale entries behind.
        s.set_shown(&plain, true);
        s.set_shown(&group, false);
        assert!(s.is_shown(&plain));
        assert!(!s.is_shown(&group));
        assert!(s.excluded.is_empty() && s.included.is_empty());
    }

    #[test]
    fn new_lights_follow_auto_enable() {
        let old = light("light.old");
        let fresh = light("light.fresh");
        let mut s = Settings::default();
        assert!(s.adopt_new_lights([&old]));
        assert!(s.is_shown(&old), "auto-enable on shows new lights");

        s.auto_enable_new = false;
        assert!(s.adopt_new_lights([&old, &fresh]));
        assert!(s.is_shown(&old), "known lights are untouched");
        assert!(!s.is_shown(&fresh), "new lights start hidden");
        assert!(
            !s.adopt_new_lights([&old, &fresh]),
            "nothing new the second time"
        );

        // Ticking it later sticks, and it stays known after it disappears and comes back.
        s.set_shown(&fresh, true);
        assert!(!s.adopt_new_lights([&fresh]));
        assert!(s.is_shown(&fresh));
    }

    #[test]
    fn http_server() {
        let mut s = Settings {
            server_url: "https://x.org/ha/?a".into(),
            ..Settings::default()
        };
        assert!(s.server().is_none(), "no token");
        s.access_token = "t".into();
        assert_eq!(s.server().unwrap().url, "https://x.org/ha");
        s.server_url = "ws://192.0.2.4:8123".into();
        assert_eq!(s.server().unwrap().url, "http://192.0.2.4:8123");
    }

    #[test]
    fn web_socket_url() {
        let cases = [
            (
                "http://192.168.2.4:8123",
                "ws://192.168.2.4:8123/api/websocket",
            ),
            ("http://ha.local:8123/", "ws://ha.local:8123/api/websocket"),
            (
                "https://ha.example.org",
                "wss://ha.example.org/api/websocket",
            ),
            ("https://x.org/ha/", "wss://x.org/ha/api/websocket"),
            ("ws://ha:8123", "ws://ha:8123/api/websocket"),
            ("http://ha:8123/?a=b#c", "ws://ha:8123/api/websocket"),
            ("192.168.2.4:8123", ""),
            ("ftp://ha", ""),
            ("", ""),
        ];
        for (server, expected) in cases {
            let s = Settings {
                server_url: server.into(),
                ..Settings::default()
            };
            let got = s.web_socket_url().map(String::from).unwrap_or_default();
            assert_eq!(got, expected, "{server}");
        }
    }
}
