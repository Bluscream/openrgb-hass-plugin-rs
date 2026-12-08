//! What an OpenRGB profile stores for this plugin when it is ticked under "Include In Profile":
//! which lights are shown and how they are driven. Never the connection (server URL, access
//! token, TLS check): a profile is a lighting scene, and profile files get shared.

use crate::settings::{MIN_INTERVAL_CEILING_MS, MIN_INTERVAL_FLOOR_MS, Settings};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeSet;

/// Bumped when the layout changes incompatibly; older versions are ignored, not migrated.
pub const VERSION: u32 = 1;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ProfileData {
    version: u32,
    excluded: BTreeSet<String>,
    included: BTreeSet<String>,
    min_interval_ms: i64,
    sync_from_hass: bool,
    black_turns_off: bool,
}

/// The profile payload for `settings`.
pub fn save(settings: &Settings) -> Value {
    let data = ProfileData {
        version: VERSION,
        excluded: settings.excluded.clone(),
        included: settings.included.clone(),
        min_interval_ms: settings.min_interval_ms,
        sync_from_hass: settings.sync_from_hass,
        black_turns_off: settings.black_turns_off,
    };
    serde_json::to_value(data).unwrap_or(Value::Null)
}

/// `current` with the profile's values applied, keeping the connection fields as they are.
///
/// # Errors
/// A message for the log when `data` is not a profile this version understands; the caller
/// then leaves the settings alone. `Value::Null` (plugin not in the profile) is an error too.
pub fn apply(data: &Value, current: &Settings) -> Result<Settings, String> {
    if data.is_null() {
        return Err("profile has no Home Assistant data".into());
    }
    let version = data.get("version").and_then(Value::as_u64);
    if version != Some(u64::from(VERSION)) {
        return Err(format!("unsupported profile data version {version:?}"));
    }
    let data: ProfileData =
        serde_json::from_value(data.clone()).map_err(|e| format!("invalid profile data: {e}"))?;
    Ok(Settings {
        excluded: data.excluded,
        included: data.included,
        min_interval_ms: data
            .min_interval_ms
            .clamp(MIN_INTERVAL_FLOOR_MS, MIN_INTERVAL_CEILING_MS),
        sync_from_hass: data.sync_from_hass,
        black_turns_off: data.black_turns_off,
        ..current.clone()
    }
    .normalized())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn configured() -> Settings {
        Settings {
            server_url: "http://ha.invalid:8123".into(),
            access_token: "secret-token".into(),
            min_interval_ms: 750,
            sync_from_hass: false,
            black_turns_off: false,
            verify_tls: false,
            excluded: ["light.a".into()].into(),
            included: ["light.group".into()].into(),
            ..Settings::default()
        }
    }

    #[test]
    fn round_trip_restores_profile_fields_only() {
        let saved = save(&configured());
        let other = Settings {
            server_url: "http://other.invalid".into(),
            access_token: "other-token".into(),
            ..Settings::default()
        };
        let loaded = apply(&saved, &other).unwrap();
        assert_eq!(loaded.excluded, configured().excluded);
        assert_eq!(loaded.included, configured().included);
        assert_eq!(loaded.min_interval_ms, 750);
        assert!(!loaded.sync_from_hass && !loaded.black_turns_off);
        // The connection stays the one currently configured.
        assert_eq!(loaded.server_url, "http://other.invalid");
        assert_eq!(loaded.access_token, "other-token");
        assert!(loaded.verify_tls);
    }

    #[test]
    fn secrets_and_connection_are_never_saved() {
        let saved = save(&configured());
        let keys: BTreeSet<&str> = saved
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        assert_eq!(
            keys,
            [
                "black_turns_off",
                "excluded",
                "included",
                "min_interval_ms",
                "sync_from_hass",
                "version"
            ]
            .into()
        );
        let text = saved.to_string();
        assert!(!text.contains("secret-token") && !text.contains("ha.invalid"));
    }

    #[test]
    fn invalid_data_is_rejected() {
        let current = configured();
        let full = save(&current);
        let mut wrong_type = full.clone();
        wrong_type["excluded"] = json!(5);
        let mut smuggled = full.clone();
        smuggled["access_token"] = json!("x");
        for bad in [
            Value::Null,
            json!("text"),
            json!([]),
            json!({}),
            json!({"version": 0}),
            json!({"version": 2}),
            json!({"version": 1}),
            wrong_type,
            smuggled,
        ] {
            assert!(apply(&bad, &current).is_err(), "{bad}");
        }
    }

    #[test]
    fn interval_is_clamped() {
        let mut data = save(&configured());
        data["min_interval_ms"] = json!(1);
        assert_eq!(
            apply(&data, &configured()).unwrap().min_interval_ms,
            MIN_INTERVAL_FLOOR_MS
        );
    }
}
