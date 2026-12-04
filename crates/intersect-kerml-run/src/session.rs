//! Open runs of one state machine. A session keeps what the language host
//! lowered and the events delivered so far, and replays them for each request,
//! so the trace is always the whole run and a run is reproducible from what
//! the session holds.
use intersect_kerml_eval::{state_hooks::RcoreChartHooks, state_lowering::LoweredHooks};
use intersect_run::{
    Time,
    component::{Causality, Component, Delivery, Values},
    signal_trace::{EntryKind, PlanRef, SignalRecorder},
    state_machine,
};
use serde_json::{Value, json};
use std::collections::BTreeMap;

const MAX_SESSIONS: usize = 16;
const MAX_EVENTS: usize = 10_000;

fn text(error: impl std::fmt::Display) -> String {
    error.to_string()
}

struct Session {
    name: String,
    input: Value,
    hooks: LoweredHooks,
    events: Vec<(Time, String)>,
}

impl Session {
    fn component(&self) -> Result<Box<dyn Component>, String> {
        let hooks = RcoreChartHooks::compile(&self.hooks)?;
        state_machine::instantiate_with(&self.input, &Values::new(), Box::new(hooks)).map_err(text)
    }

    /// Run every delivered event from the start. Returns the trace and how the
    /// last event was taken.
    fn replay(&self) -> Result<(Value, Option<Delivery>), String> {
        let mut component = self.component()?;
        let descriptor = component.describe().clone();
        // Everything the component exposes except inputs, which a state machine has none of.
        let recorded = descriptor
            .variables
            .iter()
            .filter(|variable| variable.causality != Causality::Input)
            .map(|variable| variable.name.as_str())
            .collect::<Vec<_>>();
        let mut recorder = SignalRecorder::new(
            Some(PlanRef {
                name: self.name.clone(),
                digest: None,
                locked: None,
            }),
            descriptor.time.nanos_per_tick,
        );
        recorder
            .add_component(&descriptor, &recorded)
            .map_err(text)?;
        let id = Some(descriptor.id.as_str());
        component.initialize(0).map_err(text)?;
        let values = component.get(&recorded).map_err(text)?;
        recorder
            .record(0, EntryKind::RunStart, id, "", &values, None)
            .map_err(text)?;
        let mut last = None;
        for (at, event) in &self.events {
            component.step(*at).map_err(text)?;
            let delivery = component.deliver(event).map_err(text)?;
            let (kind, label) = match &delivery {
                Delivery::Applied => (EntryKind::EventDelivered, event.clone()),
                Delivery::Rejected(reason) => {
                    (EntryKind::InputRejected, format!("{event}: {reason}"))
                }
            };
            let values = component.get(&recorded).map_err(text)?;
            recorder
                .record(*at, kind, id, &label, &values, component.explain())
                .map_err(text)?;
            last = Some(delivery);
        }
        let trace = serde_json::to_value(recorder.finish()).map_err(text)?;
        Ok((trace, last))
    }
}

#[derive(Default)]
pub(crate) struct Sessions {
    open: BTreeMap<u64, Session>,
    next: u64,
}

impl Sessions {
    /// Open a run of what the language host lowered one element to.
    pub(crate) fn start(&mut self, lowered: &Value) -> Result<Value, String> {
        let engine = lowered["engine"].as_str().ok_or("Missing engine")?;
        if engine != state_machine::ENGINE_ID {
            return Err(format!(
                "Only a state definition is run event by event; this element lowers to {engine}"
            ));
        }
        if self.open.len() >= MAX_SESSIONS {
            return Err("Too many runs are open; stop one first".into());
        }
        let session = Session {
            name: lowered["label"].as_str().unwrap_or("Run").to_owned(),
            input: lowered["input"].clone(),
            hooks: serde_json::from_value(lowered["hooks"].clone())
                .map_err(|error| format!("Invalid hooks: {error}"))?,
            events: Vec::new(),
        };
        let descriptor = session.component()?.describe().clone();
        let (trace, _) = session.replay()?;
        let id = self.next;
        self.next += 1;
        self.open.insert(id, session);
        Ok(json!({
            "session": id,
            "descriptor": serde_json::to_value(descriptor).map_err(text)?,
            "trace": trace,
        }))
    }

    pub(crate) fn deliver(&mut self, params: &Value) -> Result<Value, String> {
        let id = params["session"].as_u64().ok_or("Missing run session")?;
        let session = self.open.get_mut(&id).ok_or("This run is no longer open")?;
        let event = params["event"].as_str().ok_or("Missing event")?;
        let at = params["at"].as_u64().ok_or("Missing event time")?;
        let last = session.events.last().map_or(0, |(time, _)| *time);
        if at < last {
            return Err("An event cannot be delivered before an earlier one".into());
        }
        if session.events.len() >= MAX_EVENTS {
            return Err("This run has reached its event limit".into());
        }
        session.events.push((at, event.to_owned()));
        match session.replay() {
            Ok((trace, delivery)) => {
                let (applied, reason) = match delivery {
                    Some(Delivery::Rejected(reason)) => (false, Some(reason)),
                    _ => (true, None),
                };
                Ok(json!({ "applied": applied, "reason": reason, "trace": trace }))
            }
            Err(error) => {
                // A failed effect or guard leaves the run as it was.
                session.events.pop();
                Err(error)
            }
        }
    }

    pub(crate) fn stop(&mut self, params: &Value) -> Value {
        let stopped = params["session"]
            .as_u64()
            .is_some_and(|id| self.open.remove(&id).is_some());
        json!({ "stopped": stopped })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What the language host returns for the control box, shortened: one
    /// counted transition whose effect is a compiled Rcore function.
    fn control_box() -> Value {
        json!({
            "engine": "intersect.state-machine@1",
            "label": "ControlBox::PanelController",
            "input": {
                "id": "controller",
                "element": "element:controller",
                "nanosPerTick": 1_000_000,
                "chart": {
                    "initial": "Idle",
                    "states": [{"id": "Idle"}, {"id": "Running"}],
                    "transitions": [
                        {"id": "startPanel", "from": "Idle", "event": "AdvancePressed", "to": "Running"},
                        {"id": "stopPanel", "from": "Running", "event": "ResetPressed", "to": "Idle"}
                    ],
                    "immediate": true
                },
                "elements": {
                    "states": {"Idle": "element:idle", "Running": "element:running"},
                    "transitions": {"startPanel": "element:start"}
                },
                "variables": [{"name": "startCount", "type": "int", "value": 0}],
                "hooks": {"guards": {}, "effects": {"startPanel": "effect_0"}}
            },
            "hooks": {
                "source": "rcore 1;\npackage sysml.lowered version \"1\";\n\npub fn effect_0_startCount(startCount:Int64)->Int64 = (startCount + 1);\n",
                "arguments": [["startCount", "int"]],
                "guards": {},
                "effects": {"effect_0": [{"variable": "startCount", "function": "effect_0_startCount"}]},
                "transition_guards": {},
                "transition_effects": {"startPanel": "effect_0"}
            }
        })
    }

    #[test]
    fn a_lowered_machine_runs_event_by_event_and_returns_the_whole_trace() -> Result<(), String> {
        let mut sessions = Sessions::default();
        let started = sessions.start(&control_box())?;
        let session = started["session"].clone();
        assert_eq!(started["descriptor"]["id"], "controller");
        assert_eq!(started["trace"]["format"], "intersect.run.trace.v2");
        assert_eq!(
            started["trace"]["entries"].as_array().map(Vec::len),
            Some(1)
        );
        let events = started["descriptor"]["events"]
            .as_array()
            .ok_or("events are declared")?
            .iter()
            .map(|event| event["name"].as_str().unwrap_or_default().to_owned())
            .collect::<Vec<_>>();
        assert_eq!(events, ["AdvancePressed", "ResetPressed"]);

        let mut deliver = |event: &str, at: u64| {
            sessions.deliver(&json!({"session": session, "event": event, "at": at}))
        };
        assert_eq!(deliver("AdvancePressed", 1_000)?["applied"], true);
        assert_eq!(deliver("ResetPressed", 2_500)?["applied"], true);
        let refused = deliver("ResetPressed", 3_000)?;
        assert_eq!(refused["applied"], false);
        assert!(refused["reason"].is_string());
        let last = deliver("AdvancePressed", 4_000)?;

        let trace = &last["trace"];
        let signals = trace["signals"].as_array().ok_or("signals are declared")?;
        let id = |name: &str| {
            signals
                .iter()
                .find(|signal| signal["variable"] == name)
                .and_then(|signal| signal["id"].as_u64())
                .map(|id| id.to_string())
                .ok_or_else(|| format!("{name} is recorded"))
        };
        let (state, count) = (id("state")?, id("startCount")?);
        let entries = trace["entries"].as_array().ok_or("entries are recorded")?;
        let seen = entries
            .iter()
            .map(|entry| {
                (
                    entry["time"].as_u64().unwrap_or(0),
                    entry["kind"].as_str().unwrap_or_default().to_owned(),
                    entry["values"][&state].clone(),
                    entry["values"][&count].clone(),
                )
            })
            .collect::<Vec<_>>();
        let (delivered, rejected) = ("event_delivered".to_owned(), "input_rejected".to_owned());
        assert_eq!(
            seen,
            [
                (0, "run_start".to_owned(), json!("Idle"), json!(0)),
                (1_000, delivered.clone(), json!("Running"), json!(1)),
                (2_500, delivered.clone(), json!("Idle"), Value::Null),
                (3_000, rejected, Value::Null, Value::Null),
                (4_000, delivered, json!("Running"), json!(2)),
            ]
        );
        assert_eq!(entries[1]["cause"]["element"], "element:start");
        assert_eq!(signals[0]["elements"]["Running"], "element:running");
        Ok(())
    }

    #[test]
    fn a_run_is_checked_as_it_is_opened_and_as_events_arrive() -> Result<(), String> {
        let mut sessions = Sessions::default();
        let mut other = control_box();
        other["engine"] = json!("intersect.values@1");
        assert!(
            sessions
                .start(&other)
                .is_err_and(|error| error.contains("event by event"))
        );
        let mut broken = control_box();
        broken["hooks"]["source"] = json!("rcore 1;\npackage sysml.lowered version \"1\";\n");
        assert!(sessions.start(&broken).is_err());

        let session = sessions.start(&control_box())?["session"].clone();
        let deliver = |sessions: &mut Sessions, at: u64| {
            sessions.deliver(&json!({"session": session, "event": "AdvancePressed", "at": at}))
        };
        deliver(&mut sessions, 500)?;
        assert!(deliver(&mut sessions, 400).is_err_and(|e| e.contains("before an earlier one")));
        assert_eq!(sessions.stop(&json!({"session": session}))["stopped"], true);
        assert!(deliver(&mut sessions, 600).is_err_and(|e| e.contains("no longer open")));
        assert_eq!(
            sessions.stop(&json!({"session": session}))["stopped"],
            false
        );
        Ok(())
    }
}
