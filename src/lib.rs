//! OpenRGB plugin that makes every Home Assistant light an OpenRGB device. A Rust port of
//! <https://github.com/Bluscream/openrgb-hass-plugin>.
//!
//! Threads: OpenRGB calls `load`/`ui`/`on_ui_event` on its GUI thread and device handlers from
//! any thread; the WebSocket client runs on its own thread and reports through [`Events`].
//! Sensors of other plugins go out on a third thread ([`sensors`]).
//! Lock order: `HassPlugin::client` is never taken while a client callback holds `State`, and
//! the client is joined without holding `State`.

mod client;
mod device;
mod form;
mod light;
mod mapping;
mod profile;
mod protocol;
mod queue;
mod sensors;
mod settings;
mod tls;

use client::{Client, Events, Status, Target};
use device::LightDevice;
use light::LightInfo;
use mapping::MappingOptions;
use openrgb_plugin::ui::{Event, Form, Update};
use openrgb_plugin::{Host, LogLevel, Plugin, PluginInfo, export_plugin};
use queue::CommandQueue;
use sensors::{Outcome, Registration, Sensors};
use settings::Settings;
use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

const SETTINGS_KEY: &str = "HassPlugin";

fn log(host: &Host, level: LogLevel, message: &str) {
    host.log(level, format!("[Home Assistant] {message}"));
}

struct State {
    host: Option<Host>,
    settings: Settings,
    lights: BTreeMap<String, LightInfo>,
    devices: HashMap<String, LightDevice>,
    status: Status,
    status_text: String,
    /// Last logged, so that a state is logged once
    sensor_status: String,
}

impl Default for State {
    fn default() -> Self {
        Self {
            host: None,
            settings: Settings::default(),
            lights: BTreeMap::new(),
            devices: HashMap::new(),
            status: Status::Stopped,
            status_text: "Not connected".into(),
            sensor_status: String::new(),
        }
    }
}

struct Shared {
    state: Mutex<State>,
    queue: Arc<CommandQueue>,
}

impl Shared {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl State {
    fn options(&self) -> MappingOptions {
        MappingOptions {
            black_turns_off: self.settings.black_turns_off,
        }
    }

    fn log(&self, level: LogLevel, message: &str) {
        if let Some(host) = &self.host {
            log(host, level, message);
        }
    }

    /// Records lights seen for the first time (hidden when auto-enable is off) and saves.
    fn adopt_new_lights(&mut self) {
        if !self.settings.adopt_new_lights(self.lights.values()) {
            return;
        }
        if let Some(host) = &self.host
            && let Err(e) = host.save_settings(&self.settings)
        {
            log(
                host,
                LogLevel::Error,
                &format!("Saving settings failed: {e}"),
            );
        }
    }

    /// Creates devices for shown lights that have none and drops those no longer shown.
    fn sync_devices(&mut self, queue: &Arc<CommandQueue>) {
        let Some(host) = self.host.clone() else {
            return;
        };
        if self.settings.sensors_only {
            self.lights.clear(); // also those that arrived while it was switched on
        }
        let (lights, settings) = (&self.lights, &self.settings);
        self.devices.retain(|id, _| {
            let keep = lights.get(id).is_some_and(|l| settings.is_shown(l));
            if !keep {
                queue.remove(id);
            }
            keep
        });
        let options = self.options();
        for light in self.lights.values() {
            if !self.settings.is_shown(light) || self.devices.contains_key(&light.entity_id) {
                continue;
            }
            match LightDevice::create(&host, queue.clone(), light, options) {
                Ok(device) => {
                    self.devices.insert(light.entity_id.clone(), device);
                }
                Err(e) => log(&host, LogLevel::Error, &e.to_string()),
            }
        }
        host.update_ui(&Update::rows(
            form::LIGHTS,
            form::light_rows(&self.settings, self.lights.values()),
        ));
    }
}

impl Events for Shared {
    fn status(&self, status: Status, text: &str) {
        let mut state = self.state();
        state.status = status;
        let text = if status == Status::Stopped && state.settings.sensors_only {
            form::SENSORS_ONLY_STATUS
        } else {
            text
        };
        text.clone_into(&mut state.status_text);
        let level = if status == Status::AuthFailed {
            LogLevel::Error
        } else {
            LogLevel::Info
        };
        state.log(level, text);
        if let Some(host) = &state.host {
            host.update_ui(&Update::text(form::STATUS, text));
        }
    }

    fn lights_loaded(&self, lights: Vec<LightInfo>) {
        let mut state = self.state();
        let mirror = state.settings.sync_from_hass;
        state.lights = lights
            .into_iter()
            .map(|l| (l.entity_id.clone(), l))
            .collect();
        for (id, light) in &state.lights {
            if let Some(device) = state.devices.get(id) {
                device.apply_state(light, mirror); // after a reconnect
            }
        }
        let count = state.lights.len();
        state.log(
            LogLevel::Info,
            &format!("{count} lights found in Home Assistant"),
        );
        state.adopt_new_lights();
        state.sync_devices(&self.queue);
    }

    fn light_changed(&self, light: LightInfo) {
        let mut state = self.state();
        if let Some(device) = state.devices.get(&light.entity_id) {
            device.apply_state(&light, state.settings.sync_from_hass);
        }
        let is_new = state
            .lights
            .insert(light.entity_id.clone(), light)
            .is_none();
        if is_new {
            state.adopt_new_lights();
            state.sync_devices(&self.queue);
        }
    }

    fn light_removed(&self, entity_id: &str) {
        let mut state = self.state();
        state.lights.remove(entity_id);
        state.sync_devices(&self.queue);
    }

    fn service_failed(&self, entity_id: &str, message: &str) {
        self.state()
            .log(LogLevel::Warning, &format!("{entity_id}: {message}"));
    }
}

/// Takes what the sensor thread has to say.
struct SensorOutcome(Arc<Shared>);

impl Outcome for SensorOutcome {
    fn registration(&self, registration: Option<Registration>) {
        let mut state = self.0.state();
        state.settings.registration = registration;
        if let Some(host) = &state.host
            && let Err(e) = host.save_settings(&state.settings)
        {
            log(
                host,
                LogLevel::Error,
                &format!("Saving settings failed: {e}"),
            );
        }
    }

    fn status(&self, senders: &[String], status: &str, text: &str, registered: bool) {
        let mut state = self.0.state();
        let Some(host) = state.host.clone() else {
            return;
        };
        if state.sensor_status != text {
            text.clone_into(&mut state.sensor_status);
            log(&host, LogLevel::Info, &format!("Sensors: {text}"));
        }
        drop(state);
        sensors::report(&host, senders, status, text, registered);
    }
}

struct HassPlugin {
    shared: Arc<Shared>,
    client: Mutex<Option<Client>>,
    sensors: Mutex<Option<Sensors>>,
}

impl Default for HassPlugin {
    fn default() -> Self {
        Self {
            shared: Arc::new(Shared {
                state: Mutex::new(State::default()),
                queue: Arc::new(CommandQueue::new(Settings::default().min_interval_ms)),
            }),
            client: Mutex::new(None),
            sensors: Mutex::new(None),
        }
    }
}

impl HassPlugin {
    fn client(&self) -> MutexGuard<'_, Option<Client>> {
        self.client.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn sensors(&self) -> MutexGuard<'_, Option<Sensors>> {
        self.sensors.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// (Re)connects with the current settings, or stops when they are incomplete.
    fn reconnect(&self, settings: &Settings) {
        if let Some(sensors) = self.sensors().as_ref() {
            sensors.set_server(settings.server());
        }
        let client = self.client();
        let Some(client) = client.as_ref() else {
            return;
        };
        match settings.web_socket_url() {
            _ if settings.sensors_only => client.stop(),
            Some(url) if settings.is_complete() => client.connect(Target {
                url,
                token: settings.access_token.clone(),
                verify_tls: settings.verify_tls,
            }),
            _ => {
                client.stop();
                self.shared.state().log(
                    LogLevel::Info,
                    "Not configured: set the server URL and access token in the Home Assistant tab",
                );
            }
        }
    }

    fn apply_settings(&self, settings: Settings) {
        let reconnect = {
            let mut state = self.shared.state();
            let connection_changed = settings.server_url != state.settings.server_url
                || settings.access_token != state.settings.access_token
                || settings.verify_tls != state.settings.verify_tls
                || settings.sensors_only != state.settings.sensors_only;
            // The sensor thread may have registered since `settings` was copied.
            let registration = state.settings.registration.take();
            state.settings = Settings {
                registration,
                ..settings
            };
            if let Some(host) = &state.host
                && let Err(e) = host.save_settings(&state.settings)
            {
                log(
                    host,
                    LogLevel::Error,
                    &format!("Saving settings failed: {e}"),
                );
            }
            self.shared
                .queue
                .set_min_interval(state.settings.min_interval_ms);
            let options = state.options();
            for device in state.devices.values() {
                device.set_options(options);
            }
            let reconnect = connection_changed || state.status != Status::Connected;
            if !reconnect || state.settings.sensors_only {
                state.sync_devices(&self.shared.queue);
            }
            reconnect.then(|| state.settings.clone())
        };
        if let Some(settings) = reconnect {
            self.reconnect(&settings);
        }
    }

    fn toggle_light(&self, event: &Event, mut settings: Settings) -> Settings {
        if let (Some(key), Some(checked)) = (event.key.as_deref(), event.checked)
            && let Some(light) = self.shared.state().lights.get(key)
        {
            settings.set_shown(light, checked);
        }
        settings
    }
}

/// Plugin-list icon, generated by `tools/icon/make-icon.ps1`.
const ICON_PNG: &[u8] = include_bytes!("../docs/icon.png");

impl Plugin for HassPlugin {
    fn info(&self) -> PluginInfo {
        PluginInfo {
            description: "Makes every Home Assistant light an OpenRGB device".into(),
            version: env!("CARGO_PKG_VERSION").into(),
            url: "https://github.com/Bluscream/openrgb-hass-plugin-rs".into(),
            tab_label: "Home Assistant".into(),
            icon_png: ICON_PNG.to_vec(),
            ..PluginInfo::new(SETTINGS_KEY, "Home Assistant Rust Plugin")
        }
    }

    fn load(&self, host: Host) {
        let settings = host
            .settings::<Settings>()
            .unwrap_or_else(|e| {
                log(&host, LogLevel::Warning, &format!("Settings reset: {e}"));
                Settings::default()
            })
            .normalized();
        self.shared.queue.set_min_interval(settings.min_interval_ms);
        {
            let mut state = self.shared.state();
            state.host = Some(host.clone());
            state.settings = settings.clone();
        }
        let events: Arc<dyn Events> = self.shared.clone();
        match Client::spawn(events, self.shared.queue.clone()) {
            Ok(client) => *self.client() = Some(client),
            Err(e) => log(&host, LogLevel::Error, &format!("Cannot start: {e}")),
        }
        let outcome = SensorOutcome(Arc::clone(&self.shared));
        match Sensors::spawn(settings.registration.clone(), outcome) {
            Ok(sensors) => *self.sensors() = Some(sensors),
            Err(e) => log(&host, LogLevel::Error, &format!("Cannot start: {e}")),
        }
        self.reconnect(&settings);
    }

    fn on_plugins_changed(&self) {
        let Some(host) = self.shared.state().host.clone() else {
            return;
        };
        if let Some(sensors) = self.sensors().as_ref() {
            sensors.retain(&host.plugins());
        }
    }

    fn on_message(&self, from: &str, topic: &str, data: serde_json::Value) {
        if topic != sensors::TOPIC {
            return;
        }
        if let Some(sensors) = self.sensors().as_ref()
            && let Err(why) = sensors.receive(from, &data)
        {
            self.shared
                .state()
                .log(LogLevel::Warning, &format!("Message from {from}: {why}"));
        }
    }

    fn unload(&self) {
        // Joined outside the state lock: the threads may be waiting for it.
        let client = self.client().take();
        drop(client);
        let sensors = self.sensors().take();
        drop(sensors);
        let mut state = self.shared.state();
        state.devices.clear(); // dropping a device removes it from OpenRGB
        state.lights.clear();
        self.shared.queue.clear();
    }

    fn ui(&self) -> Option<Form> {
        let state = self.shared.state();
        Some(form::build(
            &state.settings,
            &state.status_text,
            state.lights.values(),
        ))
    }

    fn on_ui_event(&self, event: Event) {
        let mut settings = self.shared.state().settings.clone();
        match event.id.as_str() {
            form::SAVE => {
                form::apply_inputs(&mut settings, &event);
                self.apply_settings(settings);
            }
            // Only the visibility changes; unsaved edits to the connection fields stay unsaved.
            form::LIGHTS => self.apply_settings(self.toggle_light(&event, settings)),
            // Only saved: nothing to reconnect or re-sync.
            form::COLUMNS if event.event == "resized" => {
                if let Some(sizes) = form::resized(&event) {
                    let mut state = self.shared.state();
                    state.settings.tab_columns = sizes;
                    if let Some(host) = &state.host
                        && let Err(e) = host.save_settings(&state.settings)
                    {
                        log(
                            host,
                            LogLevel::Error,
                            &format!("Saving settings failed: {e}"),
                        );
                    }
                }
            }
            _ => {}
        }
    }

    fn on_profile_load(&self, data: serde_json::Value) {
        let current = self.shared.state().settings.clone();
        match profile::apply(&data, &current) {
            Ok(settings) => {
                if let Some(host) = &self.shared.state().host {
                    host.update_ui(&Update::value(form::INTERVAL, settings.min_interval_ms));
                    host.update_ui(&Update::value(form::SYNC, settings.sync_from_hass));
                    host.update_ui(&Update::value(form::BLACK_OFF, settings.black_turns_off));
                    log(host, LogLevel::Info, "Profile loaded");
                }
                // Persists, reapplies options and adds/removes devices for the shown lights.
                self.apply_settings(settings);
            }
            Err(e) => self
                .shared
                .state()
                .log(LogLevel::Info, &format!("Profile ignored: {e}")),
        }
    }

    fn on_profile_save(&self) -> serde_json::Value {
        profile::save(&self.shared.state().settings)
    }
}

export_plugin!(HassPlugin::default());

#[cfg(test)]
mod icon_tests {
    /// The embedded plugin-list icon is a 525x525 RGBA PNG (the size the official OpenRGB
    /// Effects plugin uses).
    #[test]
    fn icon_is_525_rgba_png() {
        let png = super::ICON_PNG;
        assert_eq!(png.get(..8), Some(&b"\x89PNG\r\n\x1a\n"[..]));
        assert_eq!(png.get(12..16), Some(&b"IHDR"[..]));
        // Width, height (big-endian 525 = 0x020D), bit depth 8, colour type 6 (RGBA).
        assert_eq!(png.get(16..26), Some(&[0, 0, 2, 13, 0, 0, 2, 13, 8, 6][..]));
    }
}
