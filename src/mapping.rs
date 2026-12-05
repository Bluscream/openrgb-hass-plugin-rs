//! Translates an OpenRGB colour into the best `light.turn_on` / `light.turn_off` call a light
//! supports:
//!
//! - colour lights: `rgb_color` at full saturation + brightness (= brightest channel)
//! - colour temperature only: closest colour temperature in the light's range + brightness
//! - brightness only: brightness (= brightest channel)
//! - on/off only: on when any channel is lit
//!
//! Every `turn_on` uses transition 0 so lights follow effects instead of fading behind them.

use crate::light::{Capability, LightInfo, channel, kelvin_to_rgb};
use openrgb_plugin::Color;
use serde_json::{Map, Value, json};

const KELVIN_STEP: usize = 50;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Service {
    TurnOn,
    TurnOff,
}

impl Service {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::TurnOn => "turn_on",
            Self::TurnOff => "turn_off",
        }
    }
}

/// One light service call, without the target.
#[derive(Debug, Clone, PartialEq)]
pub struct LightCommand {
    pub service: Service,
    /// `service_data` without `entity_id`
    pub data: Map<String, Value>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MappingOptions {
    /// false: black becomes the dimmest "on" state instead of off
    pub black_turns_off: bool,
}

impl Default for MappingOptions {
    fn default() -> Self {
        Self {
            black_turns_off: true,
        }
    }
}

/// Colour with the brightest channel pushed to 255, so hue and brightness are separate.
fn normalized(c: Color) -> Color {
    let peak = f64::from(c.max_channel());
    if peak == 0.0 {
        return Color::BLACK;
    }
    let up = |v: u8| channel(f64::from(v) * 255.0 / peak);
    Color::new(up(c.r), up(c.g), up(c.b))
}

/// Position on the warm (-1, red) to cold (+1, blue) axis, the only axis a colour-temperature
/// light can move along.
fn coolness(c: Color) -> f64 {
    let peak = c.max_channel();
    if peak == 0 {
        0.0
    } else {
        (f64::from(c.b) - f64::from(c.r)) / f64::from(peak)
    }
}

fn turn_on(brightness: u8) -> Map<String, Value> {
    let mut data = Map::new();
    data.insert("brightness".into(), json!(brightness.max(1)));
    data.insert("transition".into(), json!(0));
    data
}

/// Colour temperature in `[min, max]` whose white point best matches the hue of `color`.
pub fn closest_kelvin(color: Color, min: u32, max: u32) -> u32 {
    let target = coolness(color);
    let (min, max) = (min.min(max), min.max(max));
    let mut best = max;
    let mut best_distance = f64::MAX;
    for k in (min..=max).step_by(KELVIN_STEP) {
        let d = (target - coolness(kelvin_to_rgb(k))).abs();
        if d < best_distance {
            best_distance = d;
            best = k;
        }
    }
    best
}

pub fn map_color(color: Color, light: &LightInfo, options: MappingOptions) -> LightCommand {
    let peak = color.max_channel();
    if peak == 0 {
        if options.black_turns_off || light.capability == Capability::OnOff {
            let mut data = Map::new();
            data.insert("transition".into(), json!(0));
            return LightCommand {
                service: Service::TurnOff,
                data,
            };
        }
        return LightCommand {
            service: Service::TurnOn,
            data: turn_on(1),
        };
    }

    let data = match light.capability {
        Capability::Color => {
            let full = normalized(color);
            let mut data = turn_on(peak);
            data.insert("rgb_color".into(), json!([full.r, full.g, full.b]));
            data
        }
        Capability::ColorTemp => {
            let mut data = turn_on(peak);
            let kelvin = closest_kelvin(color, light.min_kelvin, light.max_kelvin);
            data.insert("color_temp_kelvin".into(), json!(kelvin));
            data
        }
        Capability::Brightness => turn_on(peak),
        Capability::OnOff => Map::new(),
    };
    LightCommand {
        service: Service::TurnOn,
        data,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn light(capability: Capability) -> LightInfo {
        LightInfo {
            entity_id: "light.test".into(),
            capability,
            ..LightInfo::default()
        }
    }

    fn map(c: Color, cap: Capability, black_turns_off: bool) -> LightCommand {
        map_color(c, &light(cap), MappingOptions { black_turns_off })
    }

    #[test]
    fn color_light_splits_hue_and_brightness() {
        let cmd = map(Color::new(100, 50, 0), Capability::Color, true);
        assert_eq!(cmd.service, Service::TurnOn);
        assert_eq!(
            Value::Object(cmd.data),
            json!({"brightness": 100, "rgb_color": [255, 128, 0], "transition": 0})
        );
    }

    #[test]
    fn black_turns_off_by_default() {
        let cmd = map(Color::BLACK, Capability::Color, true);
        assert_eq!(cmd.service, Service::TurnOff);
        assert_eq!(Value::Object(cmd.data), json!({"transition": 0}));
    }

    #[test]
    fn black_can_dim_instead() {
        let cmd = map(Color::BLACK, Capability::Brightness, false);
        assert_eq!(cmd.service, Service::TurnOn);
        assert_eq!(cmd.data["brightness"], json!(1));
    }

    #[test]
    fn on_off_light_always_turns_off_on_black() {
        assert_eq!(
            map(Color::BLACK, Capability::OnOff, false).service,
            Service::TurnOff
        );
        let on = map(Color::new(10, 0, 0), Capability::OnOff, true);
        assert_eq!(on.service, Service::TurnOn);
        assert!(on.data.is_empty());
    }

    #[test]
    fn brightness_only_uses_peak_channel() {
        let cmd = map(Color::new(20, 200, 40), Capability::Brightness, true);
        assert_eq!(cmd.data["brightness"], json!(200));
        assert!(!cmd.data.contains_key("rgb_color"));
    }

    #[test]
    fn color_temp_picks_warm_for_orange() {
        let cmd = map(Color::new(255, 140, 40), Capability::ColorTemp, true);
        let kelvin = cmd.data["color_temp_kelvin"].as_u64().unwrap();
        assert!(kelvin < 3000, "{kelvin}");
    }

    #[test]
    fn color_temp_picks_cold_for_blueish_white() {
        assert!(closest_kelvin(Color::new(200, 220, 255), 2000, 6500) > 5500);
    }

    #[test]
    fn color_temp_stays_in_range() {
        assert_eq!(closest_kelvin(Color::new(0, 0, 255), 2700, 4000), 4000);
        assert_eq!(closest_kelvin(Color::new(255, 0, 0), 2700, 4000), 2700);
        assert_eq!(
            closest_kelvin(Color::new(255, 0, 0), 4000, 2700),
            2700,
            "swapped range"
        );
    }
}
