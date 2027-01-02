//! One virtual one-LED OpenRGB device per shown Home Assistant light.

use crate::light::LightInfo;
use crate::mapping::{MappingOptions, map_color};
use crate::queue::CommandQueue;
use openrgb_plugin::{Color, Device, DeviceHandler, DeviceSpec, DeviceType, Host, ZoneSpec};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

fn spec(info: &LightInfo) -> DeviceSpec {
    DeviceSpec {
        name: info.name.clone(),
        vendor: "Home Assistant".into(),
        description: format!("Home Assistant light ({})", info.capability.name()),
        version: env!("CARGO_PKG_VERSION").into(),
        serial: info.entity_id.clone(),
        location: format!("Home Assistant: {}", info.entity_id),
        device_type: DeviceType::Light,
        zones: vec![ZoneSpec {
            name: "Light".into(),
            led_names: vec![info.name.clone()],
            ..ZoneSpec::single("Light")
        }],
        ..DeviceSpec::default()
    }
}

/// Turns OpenRGB colour changes into queued commands. Called from any OpenRGB thread, so it
/// only touches its own state and the (thread-safe) queue.
struct Handler {
    queue: Arc<CommandQueue>,
    state: Mutex<(LightInfo, MappingOptions)>,
}

impl Handler {
    fn lock(&self) -> MutexGuard<'_, (LightInfo, MappingOptions)> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl DeviceHandler for Handler {
    fn on_colors(&self, colors: &[Color]) {
        let Some(&color) = colors.first() else {
            return;
        };
        let (info, options) = self.lock().clone();
        if info.available {
            self.queue
                .submit(&info.entity_id, map_color(color, &info, options));
        }
    }
}

pub struct LightDevice {
    device: Device,
    handler: Arc<Handler>,
}

impl LightDevice {
    /// Registers the device in OpenRGB, showing the light's current colour.
    ///
    /// # Errors
    /// When OpenRGB rejects the device.
    pub fn create(
        host: &Host,
        queue: Arc<CommandQueue>,
        info: &LightInfo,
        options: MappingOptions,
    ) -> Result<Self, openrgb_plugin::Error> {
        let handler = Arc::new(Handler {
            queue,
            state: Mutex::new((info.clone(), options)),
        });
        let device = host.create_device(&spec(info), handler.clone())?;
        device.set_colors(&[info.color]);
        Ok(Self { device, handler })
    }

    /// New state from Home Assistant; `mirror` shows its colour in OpenRGB.
    pub fn apply_state(&self, info: &LightInfo, mirror: bool) {
        let changed = {
            let mut state = self.handler.lock();
            let changed = state.0.name != info.name || state.0.capability != info.capability;
            state.0 = info.clone();
            changed
        };
        if changed {
            self.device.update(&spec(info));
        }
        if mirror || changed {
            // set_colors does not call the handler, so this does not echo back to HA.
            self.device.set_colors(&[info.color]);
        }
        if mirror {
            // HA changed the light: the next OpenRGB colour must go out even if it repeats.
            self.handler.queue.invalidate(&info.entity_id);
        }
    }

    pub fn set_options(&self, options: MappingOptions) {
        self.handler.lock().1 = options;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::light::Capability;

    #[test]
    fn spec_describes_a_single_led_light() {
        let info = LightInfo {
            entity_id: "light.desk".into(),
            name: "Desk".into(),
            capability: Capability::ColorTemp,
            ..LightInfo::default()
        };
        let s = spec(&info);
        assert_eq!(s.led_count(), 1);
        assert_eq!(s.serial, "light.desk");
        assert_eq!(s.device_type, DeviceType::Light);
        assert_eq!(s.description, "Home Assistant light (colour temperature)");
        assert_eq!(s.zones[0].led_names, vec!["Desk".to_owned()]);
    }

    #[test]
    fn handler_queues_mapped_colours_only_for_available_lights() {
        let queue = Arc::new(CommandQueue::new(500));
        let info = LightInfo {
            entity_id: "light.a".into(),
            capability: Capability::Brightness,
            ..LightInfo::default()
        };
        let handler = Handler {
            queue: queue.clone(),
            state: Mutex::new((info.clone(), MappingOptions::default())),
        };
        handler.on_colors(&[Color::new(0, 80, 0)]);
        let due = queue.take_due(0);
        assert_eq!(due.len(), 1);
        assert_eq!(due[0].command.data["brightness"], 80);

        handler.lock().0.available = false;
        handler.on_colors(&[Color::new(0, 90, 0)]);
        handler.on_colors(&[]);
        assert_eq!(queue.take_due(10_000), vec![]);
    }
}
