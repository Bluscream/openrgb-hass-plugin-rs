//! My OpenRGB plugin: one virtual LED strip and a small settings tab.

use openrgb_plugin::ui::{Event, Form, Item, Update};
use openrgb_plugin::{
    Color, Device, DeviceHandler, DeviceSpec, DeviceType, Host, LogLevel, Plugin, PluginInfo,
    ZoneSpec, export_plugin,
};
use serde::{Deserialize, Serialize};
use std::sync::{Arc, Mutex, PoisonError};

/// Stored in OpenRGB.json under the settings key from `PluginInfo`.
#[derive(Default, Serialize, Deserialize)]
struct Settings {
    greeting: String,
}

/// Hears about colour changes made in OpenRGB (any thread, often).
struct Strip {
    host: Host,
}

impl DeviceHandler for Strip {
    fn on_colors(&self, colors: &[Color]) {
        let first = colors.first().copied().unwrap_or_default();
        self.host.log(
            LogLevel::Debug,
            format!("[My Plugin] LED 1 is now {first:?}"),
        );
    }
}

#[derive(Default)]
struct MyPlugin {
    state: Mutex<Option<(Host, Device)>>,
}

impl MyPlugin {
    fn with_state(&self, f: impl FnOnce(&Host, &Device)) {
        if let Some((host, device)) = self
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
        {
            f(host, device);
        }
    }
}

impl Plugin for MyPlugin {
    fn info(&self) -> PluginInfo {
        PluginInfo {
            description: "An OpenRGB plugin written in Rust".into(),
            version: env!("CARGO_PKG_VERSION").into(),
            ..PluginInfo::new("MyPlugin", "My Plugin")
        }
    }

    fn load(&self, host: Host) {
        let spec = DeviceSpec {
            name: "My Strip".into(),
            vendor: "My Plugin".into(),
            serial: "my-plugin-strip".into(), // keep stable: profiles find devices by it
            device_type: DeviceType::Ledstrip,
            zones: vec![ZoneSpec::linear("Strip", 8)],
            ..DeviceSpec::default()
        };
        match host.create_device(&spec, Arc::new(Strip { host: host.clone() })) {
            Ok(device) => {
                *self.state.lock().unwrap_or_else(PoisonError::into_inner) = Some((host, device));
            }
            Err(e) => host.log(LogLevel::Error, format!("[My Plugin] {e}")),
        }
    }

    fn unload(&self) {
        // Dropping the device removes it from OpenRGB.
        self.state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
    }

    fn ui(&self) -> Option<Form> {
        let mut greeting = String::new();
        self.with_state(|host, _| {
            greeting = host.settings::<Settings>().unwrap_or_default().greeting;
        });
        Some(Form {
            items: vec![
                Item::Text {
                    id: "greeting".into(),
                    label: "Greeting".into(),
                    value: greeting,
                    placeholder: "Hello".into(),
                    tooltip: String::new(),
                },
                Item::Button {
                    id: "save".into(),
                    label: "Save".into(),
                },
                Item::Label {
                    id: "status".into(),
                    text: String::new(),
                },
            ],
        })
    }

    fn on_ui_event(&self, event: Event) {
        if event.id != "save" {
            return;
        }
        let settings = Settings {
            greeting: event.text("greeting").unwrap_or_default().to_owned(),
        };
        self.with_state(|host, _| {
            let status = match host.save_settings(&settings) {
                Ok(()) => format!("Saved: {}", settings.greeting),
                Err(e) => format!("Not saved: {e}"),
            };
            host.update_ui(&Update::text("status", status));
        });
    }
}

export_plugin!(MyPlugin::default());
