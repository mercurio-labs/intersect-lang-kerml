//! The requests the run host answers: the language host's, and the run
//! requests it adds.
pub use intersect_sysml_host::catalog::{Effect, Needs, Operation, Stability, to_json};

const START: &str = r#"{
  "type": "object",
  "properties": {
    "revision": {"type": "integer", "minimum": 0},
    "id": {"type": "string"},
    "target": {"type": "string"},
    "instance": {"type": "string", "default": "machine"}
  },
  "required": ["revision"]
}"#;
const DELIVER: &str = r#"{
  "type": "object",
  "properties": {
    "session": {"type": "integer", "minimum": 0},
    "event": {"type": "string"},
    "at": {"type": "integer", "minimum": 0}
  },
  "required": ["session", "event", "at"]
}"#;
const STOP: &str = r#"{
  "type": "object",
  "properties": {"session": {"type": "integer", "minimum": 0}},
  "required": ["session"]
}"#;
const PREPARE: &str = r#"{
  "type": "object",
  "properties": {
    "revision": {"type": "integer", "minimum": 0},
    "binding": {"type": "string"},
    "root": {"type": "string"},
    "recorded": {"type": "object"},
    "path": {"type": "string"},
    "catalog": {
      "type": "object",
      "properties": {"path": {"type": "string"}, "text": {"type": "string"}},
      "required": ["path", "text"]
    },
    "catalogs": {"type": "object", "additionalProperties": {"type": "string"}}
  },
  "required": ["revision"]
}"#;
const RUN: &str = r#"{
  "type": "object",
  "properties": {
    "prepared": {"type": "object"},
    "case": {"type": "string"},
    "untilMs": {"type": "integer", "minimum": 1, "maximum": 86400000},
    "tolerance": {"type": "number", "minimum": 0, "exclusiveMaximum": 1}
  },
  "required": ["prepared"]
}"#;

const fn request(
    name: &'static str,
    effect: Effect,
    needs: Needs,
    summary: &'static str,
    schema: &'static str,
) -> Operation {
    Operation {
        name,
        effect,
        stability: Stability::Preview,
        summary,
        needs,
        params_schema: Some(schema),
        feature: None,
    }
}

static OWN: [Operation; 5] = [
    request(
        "engine/deliver",
        Effect::Change,
        Needs::Nothing,
        "Delivers one event to an open run at a time and returns whether it was taken and the whole trace.",
        DELIVER,
    ),
    request(
        "engine/prepare",
        Effect::Read,
        Needs::Analysis,
        "Resolves a binding, a definition a binding is generated from, or a recorded trace against the current model and returns a prepared run, which names no model.",
        PREPARE,
    ),
    request(
        "engine/run",
        Effect::Read,
        Needs::Nothing,
        "Runs a prepared run, or one case of it, and returns the trace and what its requirements showed; for a recorded trace, whether the run was reproduced.",
        RUN,
    ),
    request(
        "engine/start",
        Effect::Change,
        Needs::Analysis,
        "Opens a run of one state definition of the current model and returns its session, what it declares and the trace so far.",
        START,
    ),
    request(
        "engine/stop",
        Effect::Change,
        Needs::Nothing,
        "Closes an open run.",
        STOP,
    ),
];

/// The run requests, which the run host answers itself.
pub fn own() -> &'static [Operation] {
    &OWN
}

/// Every request a run host of this build answers, in name order.
pub fn operations() -> Vec<&'static Operation> {
    let mut all = intersect_sysml_host::catalog::operations();
    all.extend(own());
    all.sort_by_key(|entry| entry.name);
    all
}
