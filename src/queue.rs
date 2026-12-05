//! Latest-wins command buffer with a per-light rate limit.
//!
//! OpenRGB effects push colours at 30-60 fps from their own threads; Zigbee and cloud lights
//! cope with roughly one or two commands per second. `submit` only remembers the newest
//! command per light; `take_due` hands out at most one command per light per interval and
//! drops commands identical to the last one sent. Thread-safe.

use crate::mapping::LightCommand;
use crate::settings::clamp_interval;
use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard, PoisonError};

#[derive(Debug, Clone, PartialEq)]
pub struct QueuedCommand {
    pub entity_id: String,
    pub command: LightCommand,
}

#[derive(Default)]
struct Slot {
    pending: Option<LightCommand>,
    last_sent: Option<LightCommand>,
    last_sent_ms: Option<u64>,
}

struct Inner {
    slots: HashMap<String, Slot>,
    min_interval_ms: u64,
}

pub struct CommandQueue {
    inner: Mutex<Inner>,
}

impl CommandQueue {
    pub fn new(min_interval_ms: i64) -> Self {
        Self {
            inner: Mutex::new(Inner {
                slots: HashMap::new(),
                min_interval_ms: clamp_interval(min_interval_ms),
            }),
        }
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        // The data stays consistent even if a holder panicked: every update is a single assignment.
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn set_min_interval(&self, min_interval_ms: i64) {
        self.lock().min_interval_ms = clamp_interval(min_interval_ms);
    }

    pub fn submit(&self, entity_id: &str, command: LightCommand) {
        let mut inner = self.lock();
        let slot = inner.slots.entry(entity_id.to_owned()).or_default();
        if slot.last_sent.as_ref() == Some(&command) {
            slot.pending = None; // back to what the light already shows
        } else {
            slot.pending = Some(command);
        }
    }

    /// Commands whose light has not been sent anything for the interval, as of `now_ms`.
    pub fn take_due(&self, now_ms: u64) -> Vec<QueuedCommand> {
        let mut inner = self.lock();
        let interval = inner.min_interval_ms;
        let mut due = Vec::new();
        for (entity_id, slot) in &mut inner.slots {
            if slot
                .last_sent_ms
                .is_some_and(|t| now_ms.saturating_sub(t) < interval)
            {
                continue;
            }
            if let Some(command) = slot.pending.take() {
                due.push(QueuedCommand {
                    entity_id: entity_id.clone(),
                    command: command.clone(),
                });
                slot.last_sent = Some(command);
                slot.last_sent_ms = Some(now_ms);
            }
        }
        due
    }

    /// Forgets what was sent to a light (e.g. after HA changed it), so the next command goes out.
    pub fn invalidate(&self, entity_id: &str) {
        if let Some(slot) = self.lock().slots.get_mut(entity_id) {
            slot.last_sent = None;
        }
    }

    pub fn remove(&self, entity_id: &str) {
        self.lock().slots.remove(entity_id);
    }

    pub fn clear(&self) {
        self.lock().slots.clear();
    }

    #[cfg(test)]
    fn has_pending(&self) -> bool {
        self.lock().slots.values().any(|s| s.pending.is_some())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mapping::Service;
    use serde_json::{Map, json};
    use std::sync::Arc;

    fn on(brightness: i64) -> LightCommand {
        let mut data = Map::new();
        data.insert("brightness".into(), json!(brightness));
        LightCommand {
            service: Service::TurnOn,
            data,
        }
    }

    const A: &str = "light.a";
    const B: &str = "light.b";

    #[test]
    fn first_command_goes_out_immediately() {
        let q = CommandQueue::new(500);
        q.submit(A, on(10));
        let due = q.take_due(0);
        assert_eq!(due.len(), 1);
        assert_eq!(due[0].command, on(10));
    }

    #[test]
    fn latest_wins_within_interval() {
        let q = CommandQueue::new(500);
        q.submit(A, on(10));
        assert_eq!(q.take_due(1000).len(), 1);
        q.submit(A, on(20));
        q.submit(A, on(30));
        assert!(q.take_due(1200).is_empty(), "still inside the interval");
        let due = q.take_due(1500);
        assert_eq!(due.len(), 1);
        assert_eq!(due[0].command, on(30), "only the newest");
    }

    #[test]
    fn lights_are_independent() {
        let q = CommandQueue::new(500);
        q.submit(A, on(1));
        assert_eq!(q.take_due(0).len(), 1);
        q.submit(A, on(2));
        q.submit(B, on(3));
        let due = q.take_due(100);
        assert_eq!(due.len(), 1);
        assert_eq!(due[0].entity_id, B);
    }

    #[test]
    fn drops_repeats_of_last_sent() {
        let q = CommandQueue::new(500);
        q.submit(A, on(10));
        assert_eq!(q.take_due(0).len(), 1);
        q.submit(A, on(10));
        assert!(!q.has_pending());
        assert_eq!(q.take_due(10_000), vec![]);
    }

    #[test]
    fn returning_to_shown_colour_cancels_pending() {
        let q = CommandQueue::new(500);
        q.submit(A, on(10));
        assert_eq!(q.take_due(0).len(), 1);
        q.submit(A, on(99)); // flicker away ...
        q.submit(A, on(10)); // ... and back before it was sent
        assert_eq!(q.take_due(10_000), vec![]);
    }

    #[test]
    fn invalidate_resends_same_command() {
        let q = CommandQueue::new(500);
        q.submit(A, on(10));
        assert_eq!(q.take_due(0).len(), 1);
        q.invalidate(A); // HA changed the light behind our back
        q.submit(A, on(10));
        assert_eq!(q.take_due(600).len(), 1);
    }

    #[test]
    fn interval_is_clamped() {
        let q = CommandQueue::new(0);
        q.submit(A, on(1));
        assert_eq!(q.take_due(0).len(), 1);
        q.submit(A, on(2));
        assert!(q.take_due(10).is_empty(), "floor is 50 ms");
        assert_eq!(q.take_due(50).len(), 1);
    }

    #[test]
    fn remove_and_clear_forget_lights() {
        let q = CommandQueue::new(500);
        q.submit(A, on(1));
        q.submit(B, on(1));
        q.remove(A);
        assert_eq!(q.take_due(0).len(), 1);
        q.submit(A, on(5));
        q.clear();
        assert_eq!(q.take_due(10_000), vec![]);
    }

    #[test]
    fn concurrent_submits_are_safe() {
        let q = Arc::new(CommandQueue::new(50));
        let threads: Vec<_> = (0..4)
            .map(|t| {
                let q = q.clone();
                std::thread::spawn(move || {
                    for i in 0..2000 {
                        q.submit(&format!("light.{t}"), on(i));
                    }
                })
            })
            .collect();
        for t in threads {
            t.join().unwrap();
        }
        assert_eq!(q.take_due(0).len(), 4);
    }
}
