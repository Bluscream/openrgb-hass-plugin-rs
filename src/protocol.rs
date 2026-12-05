//! Home Assistant WebSocket API session logic, without any I/O
//! (<https://developers.home-assistant.io/docs/api/websocket>).
//!
//! Flow: `auth_required` -> auth -> `auth_ok` -> `config/entity_registry/list` -> `get_states`
//! (initial light list) + `subscribe_events(state_changed)`. The registry comes first because it
//! is needed to recognise lights that HA's OpenRGB integration made from OpenRGB devices.

use crate::light::LightInfo;
use crate::mapping::LightCommand;
use serde_json::{Map, Value, json};
use std::collections::HashMap;

/// What the connection should do or report after a message.
#[derive(Debug, Clone, PartialEq)]
pub enum Action {
    /// Send this text frame.
    Send(String),
    Authenticated {
        ha_version: String,
    },
    AuthRejected(String),
    /// Full light list after (re)connecting.
    Lights(Vec<LightInfo>),
    /// A light was added or changed.
    Changed(LightInfo),
    Removed(String),
    ServiceFailed {
        entity_id: String,
        message: String,
    },
}

pub struct Session {
    token: String,
    next_id: u64,
    registry_id: Option<u64>,
    states_id: Option<u64>,
    /// `entity_id` -> integration, from the entity registry
    platforms: HashMap<String, String>,
    /// `call_service` id -> `entity_id`
    pending_calls: HashMap<u64, String>,
}

impl Session {
    pub fn new(token: &str) -> Self {
        Self {
            token: token.to_owned(),
            next_id: 1,
            registry_id: None,
            states_id: None,
            platforms: HashMap::new(),
            pending_calls: HashMap::new(),
        }
    }

    /// Adds an `id` to `msg` and serializes it.
    fn request(&mut self, msg: Value) -> (u64, String) {
        let id = self.next_id;
        self.next_id += 1;
        let mut msg = msg;
        if let Value::Object(map) = &mut msg {
            map.insert("id".into(), json!(id));
        }
        (id, msg.to_string())
    }

    /// `light.<service>` for one entity.
    pub fn call_service(&mut self, entity_id: &str, command: &LightCommand) -> String {
        let (id, text) = self.request(json!({
            "type": "call_service",
            "domain": "light",
            "service": command.service.as_str(),
            "service_data": Value::Object(command.data.clone()),
            "target": {"entity_id": entity_id},
        }));
        self.pending_calls.insert(id, entity_id.to_owned());
        text
    }

    /// Reacts to one text frame from Home Assistant.
    pub fn handle(&mut self, text: &str) -> Vec<Action> {
        let Ok(msg) = serde_json::from_str::<Value>(text) else {
            return Vec::new();
        };
        let field = |key: &str| msg.get(key).and_then(Value::as_str).unwrap_or("");
        match field("type") {
            // The auth message must not carry an id.
            "auth_required" => vec![Action::Send(
                json!({"type": "auth", "access_token": self.token}).to_string(),
            )],
            "auth_ok" => {
                self.states_id = None;
                let (id, text) = self.request(json!({"type": "config/entity_registry/list"}));
                self.registry_id = Some(id);
                vec![
                    Action::Send(text),
                    Action::Authenticated {
                        ha_version: field("ha_version").to_owned(),
                    },
                ]
            }
            "auth_invalid" => vec![Action::AuthRejected(field("message").to_owned())],
            "result" => self.handle_result(&msg),
            "event" => Self::event_data(&msg)
                .and_then(|data| self.handle_event(data))
                .into_iter()
                .collect(),
            _ => Vec::new(),
        }
    }

    fn handle_result(&mut self, msg: &Value) -> Vec<Action> {
        let id = msg.get("id").and_then(Value::as_u64);
        let success = msg.get("success").and_then(Value::as_bool) == Some(true);
        let result = msg.get("result").and_then(Value::as_array);

        if id.is_some() && id == self.registry_id {
            self.platforms.clear();
            // A non-admin token cannot read the registry; carry on without platform info.
            if success {
                for entry in result.into_iter().flatten() {
                    let get = |k: &str| entry.get(k).and_then(Value::as_str).unwrap_or("");
                    self.platforms
                        .insert(get("entity_id").to_owned(), get("platform").to_owned());
                }
            }
            let (states_id, states) = self.request(json!({"type": "get_states"}));
            self.states_id = Some(states_id);
            let (_, subscribe) =
                self.request(json!({"type": "subscribe_events", "event_type": "state_changed"}));
            return vec![Action::Send(states), Action::Send(subscribe)];
        }
        if id.is_some() && id == self.states_id {
            let lights = result
                .into_iter()
                .flatten()
                .filter_map(|s| self.parse_light(s))
                .collect();
            return vec![Action::Lights(lights)];
        }
        let Some(entity_id) = id.and_then(|id| self.pending_calls.remove(&id)) else {
            return Vec::new();
        };
        if success {
            return Vec::new();
        }
        let message = msg
            .pointer("/error/message")
            .and_then(Value::as_str)
            .unwrap_or("unknown error")
            .to_owned();
        vec![Action::ServiceFailed { entity_id, message }]
    }

    fn event_data(msg: &Value) -> Option<&Map<String, Value>> {
        msg.pointer("/event/data")?.as_object()
    }

    fn handle_event(&self, data: &Map<String, Value>) -> Option<Action> {
        let entity_id = data.get("entity_id")?.as_str()?;
        if !entity_id.starts_with("light.") {
            return None;
        }
        match data.get("new_state") {
            Some(state @ Value::Object(_)) => self.parse_light(state).map(Action::Changed),
            _ => Some(Action::Removed(entity_id.to_owned())),
        }
    }

    fn parse_light(&self, state: &Value) -> Option<LightInfo> {
        let mut light = LightInfo::from_state(state)?;
        light.platform = self
            .platforms
            .get(&light.entity_id)
            .cloned()
            .unwrap_or_default();
        Some(light)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mapping::Service;

    fn sent(actions: &[Action]) -> Vec<Value> {
        actions
            .iter()
            .filter_map(|a| match a {
                Action::Send(t) => Some(serde_json::from_str(t).unwrap()),
                _ => None,
            })
            .collect()
    }

    /// A session that went through auth and the registry, with `light.loop` from OpenRGB.
    fn connected() -> Session {
        let mut s = Session::new("tok");
        s.handle(r#"{"type":"auth_required"}"#);
        s.handle(r#"{"type":"auth_ok","ha_version":"2026.12.0"}"#);
        s.handle(
            r#"{"id":1,"type":"result","success":true,"result":[
                {"entity_id":"light.loop","platform":"openrgb"},
                {"entity_id":"light.desk","platform":"esphome"}]}"#,
        );
        s
    }

    #[test]
    fn handshake_sends_auth_then_registry_then_states_and_subscribe() {
        let mut s = Session::new("tok");
        let auth = sent(&s.handle(r#"{"type":"auth_required","ha_version":"x"}"#));
        assert_eq!(auth, vec![json!({"type": "auth", "access_token": "tok"})]);

        let ok = s.handle(r#"{"type":"auth_ok","ha_version":"2026.12.0"}"#);
        assert_eq!(
            sent(&ok),
            vec![json!({"type": "config/entity_registry/list", "id": 1})]
        );
        assert!(ok.contains(&Action::Authenticated {
            ha_version: "2026.12.0".into()
        }));

        let reg = s.handle(r#"{"id":1,"type":"result","success":false}"#);
        assert_eq!(
            sent(&reg),
            vec![
                json!({"type": "get_states", "id": 2}),
                json!({"type": "subscribe_events", "event_type": "state_changed", "id": 3}),
            ],
            "a failed registry read still continues"
        );
    }

    #[test]
    fn auth_invalid_is_reported() {
        let mut s = Session::new("bad");
        assert_eq!(
            s.handle(r#"{"type":"auth_invalid","message":"Invalid access token"}"#),
            vec![Action::AuthRejected("Invalid access token".into())]
        );
    }

    #[test]
    fn states_become_lights_with_platform() {
        let mut s = connected();
        let actions = s.handle(
            r#"{"id":2,"type":"result","success":true,"result":[
                {"entity_id":"light.loop","state":"on"},
                {"entity_id":"switch.x","state":"on"},
                {"entity_id":"light.desk","state":"off"}]}"#,
        );
        let [Action::Lights(lights)] = actions.as_slice() else {
            panic!("{actions:?}");
        };
        assert_eq!(lights.len(), 2);
        assert!(lights[0].is_openrgb_loop());
        assert_eq!(lights[1].platform, "esphome");
    }

    #[test]
    fn events_change_and_remove_lights() {
        let mut s = connected();
        let changed = s.handle(
            r#"{"id":3,"type":"event","event":{"data":{"entity_id":"light.desk",
                "new_state":{"entity_id":"light.desk","state":"on"}}}}"#,
        );
        assert!(matches!(&changed[..], [Action::Changed(l)] if l.is_on && l.platform == "esphome"));

        let removed = s.handle(
            r#"{"id":3,"type":"event","event":{"data":{"entity_id":"light.desk","new_state":null}}}"#,
        );
        assert_eq!(removed, vec![Action::Removed("light.desk".into())]);

        let other = s.handle(
            r#"{"id":3,"type":"event","event":{"data":{"entity_id":"sensor.t","new_state":null}}}"#,
        );
        assert_eq!(other, vec![]);
    }

    #[test]
    fn service_calls_and_failures() {
        let mut s = connected();
        let mut data = Map::new();
        data.insert("transition".into(), json!(0));
        let text = s.call_service(
            "light.desk",
            &LightCommand {
                service: Service::TurnOff,
                data,
            },
        );
        assert_eq!(
            serde_json::from_str::<Value>(&text).unwrap(),
            json!({"id": 4, "type": "call_service", "domain": "light", "service": "turn_off",
                   "service_data": {"transition": 0}, "target": {"entity_id": "light.desk"}})
        );
        assert_eq!(
            s.handle(
                r#"{"id":4,"type":"result","success":false,"error":{"code":"x","message":"nope"}}"#
            ),
            vec![Action::ServiceFailed {
                entity_id: "light.desk".into(),
                message: "nope".into()
            }]
        );
        assert_eq!(
            s.handle(r#"{"id":4,"type":"result","success":false}"#),
            vec![],
            "each result is reported once"
        );
    }

    #[test]
    fn garbage_is_ignored() {
        let mut s = Session::new("t");
        assert_eq!(s.handle("not json"), vec![]);
        assert_eq!(s.handle(r#"{"type":"pong"}"#), vec![]);
    }
}
