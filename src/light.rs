//! A Home Assistant light entity as far as this plugin cares, parsed from a HA state object.

use openrgb_plugin::Color;
use serde_json::Value;

/// What a light can do, derived from its `supported_color_modes` attribute.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Capability {
    /// hs / rgb / rgbw / rgbww / xy: full colour
    Color,
    /// `color_temp` only: white with adjustable temperature
    ColorTemp,
    /// brightness only
    Brightness,
    /// onoff only (or unknown)
    #[default]
    OnOff,
}

impl Capability {
    fn from_modes(modes: Option<&Value>) -> Self {
        let modes: Vec<&str> = modes
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(Value::as_str).collect())
            .unwrap_or_default();
        if modes
            .iter()
            .any(|m| matches!(*m, "hs" | "rgb" | "rgbw" | "rgbww" | "xy"))
        {
            Self::Color
        } else if modes.contains(&"color_temp") {
            Self::ColorTemp
        } else if modes.iter().any(|m| matches!(*m, "brightness" | "white")) {
            Self::Brightness
        } else {
            Self::OnOff
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Color => "colour",
            Self::ColorTemp => "colour temperature",
            Self::Brightness => "brightness",
            Self::OnOff => "on/off",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LightInfo {
    /// `light.kitchen`
    pub entity_id: String,
    /// `friendly_name`, falls back to the entity id
    pub name: String,
    pub capability: Capability,
    pub min_kelvin: u32,
    pub max_kelvin: u32,
    /// Integration from the entity registry ("hue", "openrgb", ...)
    pub platform: String,
    /// HA light group or Hue/ZHA group
    pub is_group: bool,
    /// State is not "unavailable"/"unknown"
    pub available: bool,
    pub is_on: bool,
    /// Current colour scaled by brightness (black when off)
    pub color: Color,
}

impl Default for LightInfo {
    fn default() -> Self {
        Self {
            entity_id: String::new(),
            name: String::new(),
            capability: Capability::OnOff,
            min_kelvin: 2000,
            max_kelvin: 6500,
            platform: String::new(),
            is_group: false,
            available: true,
            is_on: false,
            color: Color::BLACK,
        }
    }
}

/// Rounds and clamps to a colour channel.
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "the value is clamped to 0..=255 and rounded first"
)]
pub fn channel(value: f64) -> u8 {
    value.clamp(0.0, 255.0).round() as u8
}

fn scaled(c: Color, brightness: i64) -> Color {
    #[allow(
        clippy::cast_precision_loss,
        reason = "brightness is clamped to 0..=255"
    )]
    let f = brightness.clamp(0, 255) as f64 / 255.0;
    Color::new(
        channel(f64::from(c.r) * f),
        channel(f64::from(c.g) * f),
        channel(f64::from(c.b) * f),
    )
}

fn rgb_attribute(attrs: &Value) -> Option<Color> {
    let rgb = attrs.get("rgb_color")?.as_array()?;
    if rgb.len() != 3 {
        return None;
    }
    let ch = |i: usize| channel(rgb[i].as_f64().unwrap_or(0.0));
    Some(Color::new(ch(0), ch(1), ch(2)))
}

fn current_color(attrs: &Value, capability: Capability) -> Color {
    let brightness = attrs
        .get("brightness")
        .and_then(Value::as_i64)
        .unwrap_or(255);
    if capability == Capability::Color
        && let Some(rgb) = rgb_attribute(attrs)
    {
        return scaled(rgb, brightness);
    }
    if matches!(capability, Capability::Color | Capability::ColorTemp)
        && let Some(kelvin) = u32_attr(attrs, "color_temp_kelvin").filter(|k| *k > 0)
    {
        return scaled(kelvin_to_rgb(kelvin), brightness);
    }
    scaled(Color::new(255, 255, 255), brightness)
}

fn u32_attr(attrs: &Value, key: &str) -> Option<u32> {
    attrs
        .get(key)
        .and_then(Value::as_u64)
        .and_then(|v| u32::try_from(v).ok())
}

impl LightInfo {
    /// Parses `{"entity_id": ..., "state": ..., "attributes": {...}}`; `None` for non-lights.
    pub fn from_state(state: &Value) -> Option<Self> {
        let entity_id = state.get("entity_id")?.as_str()?;
        if !entity_id.starts_with("light.") {
            return None;
        }
        let attrs = state.get("attributes").cloned().unwrap_or(Value::Null);
        let st = state.get("state").and_then(Value::as_str).unwrap_or("");
        let defaults = Self::default();
        let capability = Capability::from_modes(attrs.get("supported_color_modes"));
        let min = u32_attr(&attrs, "min_color_temp_kelvin").unwrap_or(defaults.min_kelvin);
        let max = u32_attr(&attrs, "max_color_temp_kelvin").unwrap_or(defaults.max_kelvin);
        let is_on = st == "on";
        Some(Self {
            entity_id: entity_id.to_owned(),
            name: attrs
                .get("friendly_name")
                .and_then(Value::as_str)
                .unwrap_or(entity_id)
                .to_owned(),
            capability,
            min_kelvin: min.min(max),
            max_kelvin: min.max(max),
            platform: String::new(),
            is_group: attrs.get("entity_id").is_some_and(Value::is_array)
                || attrs
                    .get("is_hue_group")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
            available: st != "unavailable" && st != "unknown",
            is_on,
            color: if is_on {
                current_color(&attrs, capability)
            } else {
                Color::BLACK
            },
        })
    }

    /// Lights HA's own OpenRGB integration creates from OpenRGB devices. Exposing them in
    /// OpenRGB again would make every colour change loop back to itself.
    pub fn is_openrgb_loop(&self) -> bool {
        self.platform == "openrgb"
    }
}

/// Approximate sRGB colour of a black-body source (Tanner Helland, valid 1000 K - 40000 K).
pub fn kelvin_to_rgb(kelvin: u32) -> Color {
    let t = f64::from(kelvin.clamp(1000, 40_000)) / 100.0;
    let red = if t <= 66.0 {
        255.0
    } else {
        329.698_727_446 * (t - 60.0).powf(-0.133_204_759_2)
    };
    let green = if t <= 66.0 {
        99.470_802_586_1 * t.ln() - 161.119_568_166_1
    } else {
        288.122_169_528_3 * (t - 60.0).powf(-0.075_514_849_2)
    };
    let blue = if t >= 66.0 {
        255.0
    } else if t <= 19.0 {
        0.0
    } else {
        138.517_731_223_1 * (t - 10.0).ln() - 305.044_792_730_7
    };
    Color::new(channel(red), channel(green), channel(blue))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn parse(v: &Value) -> LightInfo {
        LightInfo::from_state(v).unwrap()
    }

    #[test]
    fn ignores_non_lights() {
        assert!(
            LightInfo::from_state(&json!({"entity_id": "switch.fan", "state": "on"})).is_none()
        );
        assert!(LightInfo::from_state(&json!({"state": "on"})).is_none());
    }

    #[test]
    fn parses_color_light() {
        let l = parse(&json!({"entity_id": "light.desk", "state": "on",
            "attributes": {"friendly_name": "Desk", "supported_color_modes": ["color_temp", "xy"],
                           "rgb_color": [255, 0, 0], "brightness": 128}}));
        assert_eq!(l.name, "Desk");
        assert_eq!(l.capability, Capability::Color);
        assert!(l.is_on);
        assert_eq!(l.color, Color::new(128, 0, 0), "scaled by brightness");
    }

    #[test]
    fn parses_color_temp_only() {
        let l = parse(&json!({"entity_id": "light.hall", "state": "off",
            "attributes": {"supported_color_modes": ["color_temp"],
                           "min_color_temp_kelvin": 2200, "max_color_temp_kelvin": 4000}}));
        assert_eq!(l.capability, Capability::ColorTemp);
        assert_eq!((l.min_kelvin, l.max_kelvin), (2200, 4000));
        assert_eq!(l.name, "light.hall", "no friendly_name");
        assert_eq!(l.color, Color::BLACK, "off -> black");
    }

    #[test]
    fn color_temp_light_shows_its_white() {
        let l = parse(&json!({"entity_id": "light.w", "state": "on",
            "attributes": {"supported_color_modes": ["color_temp"], "color_temp_kelvin": 6600}}));
        assert_eq!(l.color, Color::new(255, 255, 255));
    }

    #[test]
    fn swapped_kelvin_range_is_fixed() {
        let l = parse(&json!({"entity_id": "light.s", "state": "on",
            "attributes": {"min_color_temp_kelvin": 5000, "max_color_temp_kelvin": 3000}}));
        assert_eq!((l.min_kelvin, l.max_kelvin), (3000, 5000));
    }

    #[test]
    fn brightness_and_on_off() {
        let cap = |modes: Value| {
            parse(&json!({"entity_id": "light.a", "state": "on",
                          "attributes": {"supported_color_modes": modes}}))
            .capability
        };
        assert_eq!(cap(json!(["brightness"])), Capability::Brightness);
        assert_eq!(cap(json!(["onoff"])), Capability::OnOff);
        assert_eq!(
            parse(&json!({"entity_id": "light.c", "state": "on"})).capability,
            Capability::OnOff
        );
    }

    #[test]
    fn detects_groups() {
        assert!(
            parse(&json!({"entity_id": "light.all", "state": "on",
            "attributes": {"entity_id": ["light.a", "light.b"]}}))
            .is_group
        );
        assert!(
            parse(&json!({"entity_id": "light.hue", "state": "on",
            "attributes": {"is_hue_group": true}}))
            .is_group
        );
        assert!(!parse(&json!({"entity_id": "light.one", "state": "on"})).is_group);
    }

    #[test]
    fn unavailable() {
        assert!(!parse(&json!({"entity_id": "light.x", "state": "unavailable"})).available);
        assert!(!parse(&json!({"entity_id": "light.x", "state": "unknown"})).available);
        assert!(parse(&json!({"entity_id": "light.x", "state": "off"})).available);
    }

    #[test]
    fn kelvin_endpoints() {
        let warm = kelvin_to_rgb(2000);
        let cold = kelvin_to_rgb(10_000);
        assert_eq!(warm.r, 255);
        assert!(warm.b < warm.g);
        assert!(cold.b == 255 && cold.r < 255);
        assert_eq!(kelvin_to_rgb(6600), Color::new(255, 255, 255));
    }
}
