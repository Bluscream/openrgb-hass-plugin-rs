//! The worker against a made-up Home Assistant that behaves like the Mobile App integration.

use super::*;
use std::cell::RefCell;

#[derive(Default)]
struct FakeHass {
    registrations: RefCell<Vec<Value>>,
    /// Webhook ids that are valid, and those of deleted devices
    valid: RefCell<BTreeSet<String>>,
    deleted: RefCell<BTreeSet<String>>,
    starting: RefCell<bool>,
    sensors: RefCell<BTreeMap<String, Value>>,
    requests: RefCell<usize>,
}

impl Api for &FakeHass {
    fn register(&self, server: &Server, body: &Value) -> Result<String, Failure> {
        assert_eq!(server.token, "token");
        self.registrations.borrow_mut().push(body.clone());
        let id = format!("hook{}", self.registrations.borrow().len());
        *self.valid.borrow_mut() = [id.clone()].into();
        Ok(id)
    }

    fn webhook(&self, _: &Server, id: &str, body: &Value) -> Result<Value, Failure> {
        *self.requests.borrow_mut() += 1;
        if *self.starting.borrow() {
            return answer(200, "");
        }
        if self.deleted.borrow().contains(id) {
            return answer(410, "");
        }
        if !self.valid.borrow().contains(id) {
            return answer(200, "");
        }
        let mut sensors = self.sensors.borrow_mut();
        let data = &body["data"];
        if body["type"] == "register_sensor" {
            let unique_id = data["unique_id"].as_str().unwrap().to_owned();
            sensors.insert(unique_id, data["state"].clone());
            return answer(201, r#"{"success": true}"#);
        }
        assert_eq!(body["type"], "update_sensor_states");
        let mut result = Map::new();
        for update in data.as_array().unwrap() {
            assert!(update.get("name").is_none(), "not accepted in updates");
            let unique_id = update["unique_id"].as_str().unwrap();
            let known = sensors.contains_key(unique_id);
            if known {
                sensors.insert(unique_id.to_owned(), update["state"].clone());
            }
            result.insert(unique_id.to_owned(), json!({"success": known}));
        }
        answer(200, &Value::Object(result).to_string())
    }
}

fn server() -> Server {
    Server {
        url: "http://ha.invalid:8123".into(),
        token: "token".into(),
        verify_tls: true,
    }
}

fn message(state: &Value, register: bool) -> Value {
    json!({"version": 1, "register": register, "sensors": [{
        "id": "mouse", "name": "Mouse battery", "state": state, "unit": "%",
        "device_class": "battery", "attributes": {"source": "test"}
    }]})
}

fn sensors(state: &Value) -> BTreeMap<String, Vec<Sensor>> {
    [(
        "BatteryPlugin".to_owned(),
        parse(&message(state, false)).unwrap().0,
    )]
    .into()
}

#[test]
fn registers_once_and_reuses_it_after_a_restart() {
    let hass = FakeHass::default();
    let mut worker = Worker::new(None, &hass);
    worker.may_register = true;
    worker
        .send(&server(), &sensors(&json!(80)), &|| false)
        .unwrap();
    worker
        .send(&server(), &sensors(&json!(79)), &|| false)
        .unwrap();
    assert_eq!(
        hass.sensors.borrow()["BatteryPlugin_mouse"],
        json!(79),
        "one sensor, kept up to date"
    );
    let requests = *hass.requests.borrow();
    worker
        .send(&server(), &sensors(&json!(79)), &|| false)
        .unwrap();
    assert_eq!(
        *hass.requests.borrow(),
        requests,
        "nothing new, nothing sent"
    );

    let mut restarted = Worker::new(worker.registration.clone(), &hass);
    restarted
        .send(&server(), &sensors(&json!(50)), &|| false)
        .unwrap();
    assert_eq!(hass.registrations.borrow().len(), 1);
    assert_eq!(hass.sensors.borrow().len(), 1);
}

#[test]
fn a_reinstalled_plugin_is_the_same_device() {
    let first = registration_body("My-PC");
    assert_eq!(first["device_name"], "OpenRGB on My-PC");
    for key in ["app_id", "device_id"] {
        assert_eq!(first[key], registration_body("MY-PC")[key]);
    }
    assert_ne!(
        first["device_id"],
        registration_body("other")["device_id"],
        "another PC is another device"
    );
    assert!(first["os_version"].is_string());
}

#[test]
fn never_registers_unasked() {
    let hass = FakeHass::default();
    let mut worker = Worker::new(None, &hass);
    assert_eq!(
        worker.send(&server(), &sensors(&json!(80)), &|| false),
        Err(Failure::Unregistered)
    );
    assert!(hass.registrations.borrow().is_empty());
}

#[test]
fn a_deleted_device_stays_deleted_until_the_user_asks() {
    let hass = FakeHass::default();
    let mut worker = Worker::new(None, &hass);
    worker.may_register = true;
    worker
        .send(&server(), &sensors(&json!(80)), &|| false)
        .unwrap();
    let old = worker.registration.clone().unwrap().webhook_id;
    hass.deleted.borrow_mut().insert(old);
    let mut send = || worker.send(&server(), &sensors(&json!(70)), &|| false);
    assert_eq!(send(), Err(Failure::Removed));
    assert_eq!(send(), Err(Failure::Unregistered));
    assert_eq!(worker.registration, None);
    assert_eq!(hass.registrations.borrow().len(), 1);
    worker.may_register = true;
    worker
        .send(&server(), &sensors(&json!(70)), &|| false)
        .unwrap();
    assert_eq!(hass.registrations.borrow().len(), 2);
}

#[test]
fn a_starting_home_assistant_is_not_a_deleted_device() {
    let hass = FakeHass::default();
    let mut worker = Worker::new(None, &hass);
    worker.may_register = true;
    worker
        .send(&server(), &sensors(&json!(80)), &|| false)
        .unwrap();
    *hass.starting.borrow_mut() = true;
    assert!(matches!(
        worker.send(&server(), &sensors(&json!(70)), &|| false),
        Err(Failure::Later(_))
    ));
    assert!(worker.registration.is_some());
    *hass.starting.borrow_mut() = false;
    worker
        .send(&server(), &sensors(&json!(70)), &|| false)
        .unwrap();
    assert_eq!(hass.sensors.borrow()["BatteryPlugin_mouse"], json!(70));
    assert_eq!(hass.registrations.borrow().len(), 1);
}

#[test]
fn a_forgotten_sensor_is_described_again() {
    let hass = FakeHass::default();
    let mut worker = Worker::new(None, &hass);
    worker.may_register = true;
    worker
        .send(&server(), &sensors(&json!(80)), &|| false)
        .unwrap();
    hass.sensors.borrow_mut().clear();
    assert!(matches!(
        worker.send(&server(), &sensors(&json!(70)), &|| false),
        Err(Failure::Later(_))
    ));
    worker
        .send(&server(), &sensors(&json!(70)), &|| false)
        .unwrap();
    assert_eq!(hass.sensors.borrow()["BatteryPlugin_mouse"], json!(70));
}

/// Ticked while Home Assistant was away, then unticked: nothing may register the PC later.
#[test]
fn taking_it_back_takes_the_permission_back() {
    struct Ignore;
    impl Outcome for Ignore {
        fn registration(&self, _: Option<Registration>) {
            panic!("registered without permission");
        }
        fn status(&self, _: &[String], state: &str, _: &str, registered: bool) {
            assert!(state != "sent" && !registered);
        }
    }
    let s = Sensors::spawn(None, Ignore).unwrap();
    s.receive("BatteryPlugin", &message(&json!(5), true))
        .unwrap();
    s.receive("BatteryPlugin", &json!({"version": 1, "sensors": []}))
        .unwrap();
    let mailbox = lock(&s.shared);
    assert_ne!(mailbox.may_register, Some(true));
    assert!(mailbox.sensors.is_empty());
}

#[test]
fn stops_between_requests() {
    let hass = FakeHass::default();
    let mut worker = Worker::new(None, &hass);
    worker.may_register = true;
    let result = worker.send(&server(), &sensors(&json!(80)), &|| true);
    assert!(matches!(result, Err(Failure::Later(_))));
    assert_eq!(*hass.requests.borrow(), 0);
}

#[test]
fn bad_messages_are_refused() {
    assert!(parse(&message(&json!(5), true)).unwrap().1);
    let with = |key: &str, value: Value| {
        let mut m = message(&json!(5), false);
        m["sensors"][0][key] = value;
        m
    };
    let mut version = message(&json!(5), false);
    version["version"] = json!(2);
    let mut many = message(&json!(5), false);
    many["sensors"] = Value::Array(vec![many["sensors"][0].clone(); MAX_SENSORS + 1]);
    for bad in [
        json!(null),
        json!({"version": 1}),
        version,
        many,
        with("id", json!("")),
        with("name", json!(7)),
        with("state", json!({"a": 1})),
    ] {
        assert!(parse(&bad).is_err(), "{bad}");
    }
}

#[test]
fn secrets_stay_out_of_debug_output() {
    let r = Registration {
        server_url: "http://x".into(),
        webhook_id: "very-secret".into(),
    };
    assert!(!format!("{:?}", Some(r)).contains("very-secret"));
}

/// Errors of the real client must not name the address, which contains the webhook id.
#[test]
fn errors_do_not_contain_the_webhook_id() {
    #[allow(deprecated, reason = "same provider as the plugin, see client.rs")]
    let _ = rustls::crypto::ring::default_provider().install_default();
    let nowhere = Server {
        url: "http://127.0.0.1:9".into(),
        ..server()
    };
    let Err(Failure::Later(text)) = Http.webhook(&nowhere, "verysecret", &json!({})) else {
        panic!("port 9 answered");
    };
    assert!(!text.contains("verysecret"), "{text}");
}
