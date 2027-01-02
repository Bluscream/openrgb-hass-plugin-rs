//! Sensors other OpenRGB plugins want in Home Assistant, e.g. battery levels.
//!
//! They come as messages ([`TOPIC`]) and go to Home Assistant the way its phone app sends its
//! sensors: this PC is registered once as a device of the Mobile App integration, which hands out
//! a webhook id, and the sensors live under that device. Home Assistant keeps them across its
//! restarts. Registering again with the same app and device id updates the existing entry, so a
//! reinstalled plugin does not create a second device.
//!
//! The webhook id is a secret: whoever has it can write to these sensors. It is stored next to the
//! access token and never logged; errors are reported without addresses.

use openrgb_plugin::Host;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use ureq::tls::{RootCerts, TlsConfig};

/// Message from a plugin: `{"version": 1, "sensors": [Sensor, …]}`, always all of its sensors.
pub const TOPIC: &str = "sensors";
/// Answer: `{"version": 1, "state": "sent" | "waiting" | "removed" | "unregistered", "text": "…",
/// "registered": bool}`. After "removed" (deleted in Home Assistant) and "unregistered" (never
/// registered at this server) nothing is sent until the plugin sends `"register": true`, which it
/// must do only when the user asks for it, and stop doing once `registered` is true.
pub const STATUS_TOPIC: &str = "sensors_status";
const VERSION: u64 = 1;
const MAX_SENSORS: usize = 64;

const APP_ID: &str = "openrgb_hass_plugin_rs";
const RETRY: Duration = Duration::from_secs(60);
/// Short, because OpenRGB waits for it when it quits.
const TIMEOUT: Duration = Duration::from_secs(5);

/// A registration in Home Assistant. Stored with the settings.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Registration {
    /// The server it belongs to
    pub server_url: String,
    /// Secret
    pub webhook_id: String,
}

impl std::fmt::Debug for Registration {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Registration(<redacted>)")
    }
}

/// One sensor, as a plugin describes it.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Sensor {
    /// Unique within the plugin, stable across restarts
    pub id: String,
    /// Shown after the device's name
    pub name: String,
    /// Number or text; `null` for unknown
    pub state: Value,
    #[serde(default)]
    pub unit: Option<String>,
    #[serde(default)]
    pub device_class: Option<String>,
    #[serde(default)]
    pub state_class: Option<String>,
    #[serde(default)]
    pub icon: Option<String>,
    #[serde(default)]
    pub attributes: Map<String, Value>,
}

impl Sensor {
    fn is_valid(&self) -> bool {
        !self.id.is_empty()
            && !self.name.is_empty()
            && matches!(
                self.state,
                Value::Null | Value::Number(_) | Value::String(_)
            )
    }

    /// For `register_sensor`; describes the sensor and sets its state.
    fn registration(&self, unique_id: &str) -> Value {
        let mut data = json!({
            "type": "sensor", "unique_id": unique_id, "name": self.name, "state": self.state,
            "attributes": self.attributes,
        });
        for (key, value) in [
            ("unit_of_measurement", &self.unit),
            ("device_class", &self.device_class),
            ("state_class", &self.state_class),
            ("icon", &self.icon),
        ] {
            if let Some(value) = value {
                data[key] = json!(value);
            }
        }
        data
    }

    /// For `update_sensor_states`, which refuses everything else.
    fn update(&self, unique_id: &str) -> Value {
        let mut data = json!({
            "type": "sensor", "unique_id": unique_id, "state": self.state,
            "attributes": self.attributes,
        });
        if let Some(icon) = &self.icon {
            data["icon"] = json!(icon);
        }
        data
    }
}

/// A plugin's message, or why it was refused.
fn parse(data: &Value) -> Result<(Vec<Sensor>, bool), String> {
    if data["version"].as_u64() != Some(VERSION) {
        return Err("sensors in an unknown format".to_owned());
    }
    let sensors: Vec<Sensor> =
        serde_json::from_value(data["sensors"].clone()).map_err(|e| format!("sensors: {e}"))?;
    if sensors.len() > MAX_SENSORS || !sensors.iter().all(Sensor::is_valid) {
        return Err("too many or incomplete sensors".to_owned());
    }
    Ok((sensors, data["register"] == true))
}

/// How to reach Home Assistant.
#[derive(Clone, PartialEq, Eq)]
pub struct Server {
    /// `http(s)://host:port`, without a slash at the end
    pub url: String,
    pub token: String,
    pub verify_tls: bool,
}

/// What a request came to.
#[derive(Debug, PartialEq, Eq)]
enum Failure {
    /// The user deleted the device in Home Assistant.
    Removed,
    /// This PC is not registered at this server, and nobody asked for it.
    Unregistered,
    /// Worth trying again later.
    Later(String),
}

/// The two requests this needs; replaced in tests.
trait Api {
    fn register(&self, server: &Server, body: &Value) -> Result<String, Failure>;
    fn webhook(&self, server: &Server, id: &str, body: &Value) -> Result<Value, Failure>;
}

struct Http;

impl Http {
    fn post(
        server: &Server,
        path: &str,
        token: Option<&str>,
        body: &Value,
    ) -> Result<(u16, String), Failure> {
        let tls = TlsConfig::builder()
            .root_certs(RootCerts::WebPki)
            .disable_verification(!server.verify_tls)
            .build();
        let agent = ureq::Agent::config_builder()
            .timeout_global(Some(TIMEOUT))
            .http_status_as_error(false)
            // A redirect would carry the secret somewhere else.
            .max_redirects(0)
            .tls_config(tls)
            .build()
            .new_agent();
        let mut request = agent
            .post(format!("{}{path}", server.url))
            .header("Content-Type", "application/json");
        if let Some(token) = token {
            request = request.header("Authorization", format!("Bearer {token}"));
        }
        // ureq's messages may contain the address, and with it the webhook id.
        let unreachable = |_| Failure::Later("Home Assistant cannot be reached".to_owned());
        let mut response = request.send(body.to_string()).map_err(unreachable)?;
        let text = response.body_mut().read_to_string().map_err(unreachable)?;
        Ok((response.status().as_u16(), text))
    }
}

impl Api for Http {
    fn register(&self, server: &Server, body: &Value) -> Result<String, Failure> {
        let path = "/api/mobile_app/registrations";
        let (status, text) = Self::post(server, path, Some(&server.token), body)?;
        let webhook_id = serde_json::from_str::<Value>(&text)
            .ok()
            .and_then(|v| Some(v["webhook_id"].as_str()?.to_owned()))
            .filter(|id| !id.is_empty() && id.chars().all(|c| c.is_ascii_alphanumeric()));
        match (status, webhook_id) {
            (200 | 201, Some(id)) => Ok(id),
            (401 | 403, _) => Err(Failure::Later(
                "Home Assistant refused the access token".to_owned(),
            )),
            (404, _) => Err(Failure::Later(
                "Home Assistant's Mobile App integration is not loaded".to_owned(),
            )),
            _ => Err(Failure::Later(format!(
                "Home Assistant did not register this PC (HTTP {status})"
            ))),
        }
    }

    fn webhook(&self, server: &Server, id: &str, body: &Value) -> Result<Value, Failure> {
        let (status, text) = Self::post(server, &format!("/api/webhook/{id}"), None, body)?;
        answer(status, &text)
    }
}

/// Reads a webhook's answer. Home Assistant answers unknown webhooks with 200 and nothing, also
/// while it is still starting, so only 410 means that the device was deleted.
fn answer(status: u16, text: &str) -> Result<Value, Failure> {
    match (status, serde_json::from_str::<Value>(text)) {
        (410, _) => Err(Failure::Removed),
        (200 | 201, Ok(value)) => Ok(value),
        (200 | 201, Err(_)) => Err(Failure::Later(
            "Home Assistant does not accept sensors yet".to_owned(),
        )),
        _ => Err(Failure::Later(format!(
            "Home Assistant refused the sensors (HTTP {status})"
        ))),
    }
}

fn host_name() -> String {
    std::env::var("COMPUTERNAME")
        .ok()
        .or_else(|| std::fs::read_to_string("/etc/hostname").ok())
        .map(|n| n.trim().to_owned())
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| "PC".to_owned())
}

fn registration_body(host_name: &str) -> Value {
    json!({
        "app_id": APP_ID,
        "app_name": "OpenRGB Home Assistant plugin",
        "app_version": env!("CARGO_PKG_VERSION"),
        "device_name": format!("OpenRGB on {host_name}"),
        // The same PC always gets the same id: registering again updates the entry.
        "device_id": format!("openrgb-{}", host_name.to_lowercase()),
        "manufacturer": "OpenRGB",
        "model": "openrgb-hass-plugin-rs",
        "os_name": std::env::consts::OS,
        // Home Assistant's setup fails without it.
        "os_version": "unknown",
        "supports_encryption": false,
    })
}

/// What the worker tells the plugin.
pub trait Outcome: Send + 'static {
    /// Keep or forget the registration.
    fn registration(&self, registration: Option<Registration>);
    /// For the log and the plugins whose sensors are concerned.
    fn status(&self, senders: &[String], state: &str, text: &str, registered: bool);
}

#[derive(Default)]
struct Mailbox {
    stop: bool,
    server: Option<Server>,
    /// Plugin -> its sensors
    sensors: BTreeMap<String, Vec<Sensor>>,
    changed: bool,
    /// Whether the PC may be registered: `true` after the user asked for it, `false` after that
    /// was taken back; `None` for no news.
    may_register: Option<bool>,
}

type Shared = Arc<(Mutex<Mailbox>, Condvar)>;

fn lock(shared: &Shared) -> MutexGuard<'_, Mailbox> {
    shared.0.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Sends sensors on a thread of its own. Dropping it stops the thread and waits for it.
pub struct Sensors {
    shared: Shared,
    thread: Option<JoinHandle<()>>,
}

impl Sensors {
    /// # Errors
    /// When the thread cannot be started.
    pub fn spawn(
        registration: Option<Registration>,
        outcome: impl Outcome,
    ) -> std::io::Result<Self> {
        let shared = Shared::default();
        let for_thread = Arc::clone(&shared);
        let thread = std::thread::Builder::new()
            .name("hass-sensors".to_owned())
            .spawn(move || {
                let mut worker = Worker::new(registration, Http);
                run(&for_thread, &mut worker, &outcome);
            })?;
        Ok(Self {
            shared,
            thread: Some(thread),
        })
    }

    fn change(&self, f: impl FnOnce(&mut Mailbox)) {
        let mut mailbox = lock(&self.shared);
        f(&mut mailbox);
        mailbox.changed = true;
        self.shared.1.notify_all();
    }

    /// Where to send to; `None` while the connection is not set up.
    pub fn set_server(&self, server: Option<Server>) {
        self.change(|m| m.server = server);
    }

    /// Takes a plugin's message. An empty list ends its sensors: they stay in Home Assistant with
    /// their last value.
    ///
    /// # Errors
    /// Why it was refused.
    pub fn receive(&self, from: &str, data: &Value) -> Result<(), String> {
        let (sensors, register) = parse(data)?;
        self.change(|m| {
            if sensors.is_empty() {
                // Taken back before it happened. Another plugin whose user wants it asks again.
                m.may_register = Some(false);
                m.sensors.remove(from);
            } else {
                if register {
                    m.may_register = Some(true);
                }
                m.sensors.insert(from.to_owned(), sensors);
            }
        });
        Ok(())
    }

    /// Forgets the sensors of plugins that are not loaded any more.
    pub fn retain(&self, loaded: &[String]) {
        lock(&self.shared)
            .sensors
            .retain(|plugin, _| loaded.contains(plugin));
    }
}

impl Drop for Sensors {
    fn drop(&mut self) {
        self.change(|m| m.stop = true);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn run(shared: &Shared, worker: &mut Worker<impl Api>, outcome: &impl Outcome) {
    let mut retry_at: Option<Instant> = None;
    loop {
        let (server, sensors, may_register) = {
            let mut mailbox = lock(shared);
            loop {
                if mailbox.stop {
                    return;
                }
                let due = retry_at.map(|t| t.saturating_duration_since(Instant::now()));
                if mailbox.changed || due == Some(Duration::ZERO) {
                    break;
                }
                let wait = due.unwrap_or(Duration::from_secs(3600));
                mailbox = shared
                    .1
                    .wait_timeout(mailbox, wait)
                    .unwrap_or_else(PoisonError::into_inner)
                    .0;
            }
            mailbox.changed = false;
            (
                mailbox.server.clone(),
                mailbox.sensors.clone(),
                mailbox.may_register.take(),
            )
        };
        retry_at = None;
        worker.may_register = may_register.unwrap_or(worker.may_register);
        if sensors.is_empty() {
            continue;
        }
        let senders: Vec<String> = sensors.keys().cloned().collect();
        let Some(server) = server else {
            let text = "Set the server and access token in the Home Assistant tab first.";
            outcome.status(&senders, "waiting", text, worker.registration.is_some());
            continue;
        };
        let before = worker.registration.clone();
        let result = worker.send(&server, &sensors, &|| lock(shared).stop);
        if worker.registration != before {
            outcome.registration(worker.registration.clone());
        }
        let registered = worker.registration.is_some();
        match result {
            Ok(()) => outcome.status(&senders, "sent", "Sent to Home Assistant.", registered),
            Err(Failure::Unregistered) => outcome.status(
                &senders,
                "unregistered",
                "This PC is not registered at this Home Assistant server.",
                registered,
            ),
            Err(Failure::Removed) => outcome.status(
                &senders,
                "removed",
                "The device was deleted in Home Assistant, so nothing is sent any more.",
                registered,
            ),
            Err(Failure::Later(why)) => {
                retry_at = Some(Instant::now() + RETRY);
                let text = format!("{why}; trying again soon.");
                outcome.status(&senders, "waiting", &text, registered);
            }
        }
    }
}

struct Worker<A> {
    api: A,
    registration: Option<Registration>,
    may_register: bool,
    /// Described to Home Assistant since this started, with the last state sent.
    known: BTreeMap<String, Sensor>,
}

impl<A: Api> Worker<A> {
    fn new(registration: Option<Registration>, api: A) -> Self {
        Self {
            api,
            registration,
            may_register: false,
            known: BTreeMap::new(),
        }
    }

    fn send(
        &mut self,
        server: &Server,
        sensors: &BTreeMap<String, Vec<Sensor>>,
        stop: &dyn Fn() -> bool,
    ) -> Result<(), Failure> {
        let webhook_id = self.webhook_id(server)?;
        let result = self.push(server, &webhook_id, sensors, stop);
        if result == Err(Failure::Removed) {
            self.registration = None;
            self.known.clear();
        }
        result
    }

    /// The existing registration for this server, or a new one if the user asked for it.
    fn webhook_id(&mut self, server: &Server) -> Result<String, Failure> {
        if let Some(r) = self
            .registration
            .as_ref()
            .filter(|r| r.server_url == server.url)
        {
            self.may_register = false;
            return Ok(r.webhook_id.clone());
        }
        if !self.may_register {
            return Err(Failure::Unregistered);
        }
        let webhook_id = self
            .api
            .register(server, &registration_body(&host_name()))?;
        self.may_register = false;
        self.known.clear();
        self.registration = Some(Registration {
            server_url: server.url.clone(),
            webhook_id: webhook_id.clone(),
        });
        Ok(webhook_id)
    }

    fn push(
        &mut self,
        server: &Server,
        webhook_id: &str,
        sensors: &BTreeMap<String, Vec<Sensor>>,
        stop: &dyn Fn() -> bool,
    ) -> Result<(), Failure> {
        let mut updates = Vec::new();
        let mut waiting = Vec::new();
        for (plugin, list) in sensors {
            for sensor in list {
                let unique_id = format!("{plugin}_{}", sensor.id);
                match self.known.get(&unique_id) {
                    Some(old) if old == sensor => {}
                    Some(old) if old.name == sensor.name && old.unit == sensor.unit => {
                        updates.push(sensor.update(&unique_id));
                        waiting.push((unique_id, sensor));
                    }
                    _ => {
                        if stop() {
                            return Err(Failure::Later("OpenRGB is quitting".to_owned()));
                        }
                        // Allowed for existing ones: brings name and state up to date.
                        let body = json!({
                            "type": "register_sensor", "data": sensor.registration(&unique_id)
                        });
                        let answer = self.api.webhook(server, webhook_id, &body)?;
                        if answer["success"] != true {
                            return Err(Failure::Later(
                                "Home Assistant refused a sensor".to_owned(),
                            ));
                        }
                        self.known.insert(unique_id, sensor.clone());
                    }
                }
            }
        }
        if updates.is_empty() {
            return Ok(());
        }
        let body = json!({"type": "update_sensor_states", "data": updates});
        let answer = self.api.webhook(server, webhook_id, &body)?;
        let mut refused = BTreeSet::new();
        for (unique_id, sensor) in waiting {
            if answer[&unique_id]["success"] == true {
                self.known.insert(unique_id, sensor.clone());
            } else {
                // Registered again at the next try.
                self.known.remove(&unique_id);
                refused.insert(unique_id);
            }
        }
        if refused.is_empty() {
            Ok(())
        } else {
            Err(Failure::Later(
                "Home Assistant does not know a sensor".to_owned(),
            ))
        }
    }
}

/// Tells the plugins how their sensors are doing.
pub fn report(host: &Host, senders: &[String], state: &str, text: &str, registered: bool) {
    let data = json!({"version": VERSION, "state": state, "text": text, "registered": registered});
    for plugin in senders {
        let _ = host.send_message(plugin, STATUS_TOPIC, &data);
    }
}

#[cfg(test)]
#[path = "sensors_tests.rs"]
mod tests;
