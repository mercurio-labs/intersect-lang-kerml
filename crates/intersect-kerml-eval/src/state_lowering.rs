//! Handwritten lowering of a flat SysML state definition to the input of a Run
//! state-machine component.
//!
//! The lowering reads the linked model, never source text. It covers named
//! states, one initial entry succession, transitions triggered by accepting an
//! item, and attributes with a value, which become fixed parameters. Guards,
//! effects, nested states and state actions are refused by name.

use crate::{EvalError, Evaluator, ObjId, Outcome, Value};
use serde::Serialize;
use serde_json::{Map, Value as Json, json};
use std::collections::{BTreeMap, BTreeSet};

/// The Run engine a lowered state definition is instantiated with.
pub const ENGINE_ID: &str = "intersect.state-machine@1";

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct LoweredElement {
    /// The name the component uses for this element.
    pub name: String,
    /// The linked model identity, for the host to map to its element key.
    pub identity: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct LoweredTransition {
    pub name: String,
    pub identity: String,
    pub from: String,
    pub event: String,
    pub to: String,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct LoweredParameter {
    pub name: String,
    pub identity: String,
    /// `int`, `real`, `bool` or `string`, as the component contract spells them.
    #[serde(rename = "type")]
    pub value_type: &'static str,
    pub value: Json,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct LoweredStateMachine {
    /// The state definition, named by its qualified name.
    pub definition: LoweredElement,
    pub initial: String,
    pub states: Vec<LoweredElement>,
    pub events: Vec<LoweredElement>,
    pub transitions: Vec<LoweredTransition>,
    pub parameters: Vec<LoweredParameter>,
}

impl LoweredStateMachine {
    /// The engine input for one instance. `key` maps a linked model identity
    /// to the host's durable element key; an element it does not know is left
    /// without one.
    pub fn chart_input(
        &self,
        instance: &str,
        nanos_per_tick: u64,
        key: impl Fn(&str) -> Option<String>,
    ) -> Json {
        let keyed = |items: &mut dyn Iterator<Item = (&str, &str)>| {
            items
                .filter_map(|(name, identity)| {
                    Some((name.to_owned(), Json::String(key(identity)?)))
                })
                .collect::<Map<_, _>>()
        };
        let transitions = keyed(
            &mut self
                .transitions
                .iter()
                .map(|item| (item.name.as_str(), item.identity.as_str())),
        );
        let events = keyed(
            &mut self
                .events
                .iter()
                .map(|item| (item.name.as_str(), item.identity.as_str())),
        );
        json!({
            "id": instance,
            "element": key(&self.definition.identity),
            "nanosPerTick": nanos_per_tick,
            "chart": {
                "initial": self.initial,
                "states": self.states.iter().map(|state| json!({"id": state.name})).collect::<Vec<_>>(),
                "transitions": self.transitions.iter().map(|item| json!({
                    "id": item.name, "from": item.from, "event": item.event, "to": item.to,
                })).collect::<Vec<_>>(),
                "immediate": true,
            },
            "elements": {"transitions": transitions, "events": events},
            "parameters": self.parameters.iter().map(|item| json!({
                "name": item.name, "type": item.value_type, "value": item.value,
                "element": key(&item.identity),
            })).collect::<Vec<_>>(),
        })
    }
}

impl Evaluator<'_> {
    /// Lower one linked `StateDefinition`. Anything outside the supported
    /// subset is an error that names the offending element.
    pub fn lower_state_definition(
        &self,
        definition: ObjId,
    ) -> Result<LoweredStateMachine, EvalError> {
        if self.class_name(definition)? != "StateDefinition" {
            return Err(self
                .nav
                .error(definition, "only a state definition can be lowered"));
        }
        self.check_single_chart(definition, "state definition")?;
        if !self.nav.generals(definition)?.is_empty() {
            return Err(self
                .nav
                .error(definition, "state definition specialization is unsupported"));
        }
        let declared = |id: ObjId, what: &str| -> Result<String, EvalError> {
            self.nav
                .string(id, "Element", "declaredName")?
                .map(str::to_owned)
                .ok_or_else(|| self.nav.error(id, format!("{what} needs a declared name")))
        };

        let mut states: Vec<LoweredElement> = Vec::new();
        let mut names = BTreeSet::new();
        let mut transition_ids = Vec::new();
        let mut parameters = Vec::new();
        let mut entry = None;
        let mut succession = None;
        let mut previous = None;
        for rel in self.nav.relationships(definition)? {
            for member in self.nav.owned(rel)? {
                match (self.class_name(rel)?, self.class_name(member)?) {
                    ("StateSubactionMembership", "ActionUsage") if entry.is_none() => {
                        if !self.chart_kind(rel, "entry")?
                            || self
                                .nav
                                .string(member, "Element", "declaredName")?
                                .is_some()
                            || !self.nav.relationships(member)?.is_empty()
                        {
                            return Err(self.nav.error(
                                member,
                                "the only supported state action is an empty initial entry",
                            ));
                        }
                        entry = Some(member);
                    }
                    ("FeatureMembership", "StateUsage") => {
                        if states.len() == 128 {
                            return Err(self
                                .nav
                                .error(member, "state machine exceeds its state limit"));
                        }
                        self.check_flat_state(member)?;
                        let name = declared(member, "a state")?;
                        if !names.insert(name.clone()) {
                            return Err(self.nav.error(member, "ambiguous state name"));
                        }
                        states.push(LoweredElement {
                            name,
                            identity: self.nav.object(member)?.identity().into(),
                        });
                    }
                    ("FeatureMembership", "AttributeUsage") => {
                        let name = declared(member, "an attribute")?;
                        if name == "state" || !names.insert(name.clone()) {
                            return Err(self
                                .nav
                                .error(member, "attribute name clashes with a state or variable"));
                        }
                        parameters.push(self.lower_parameter(member, definition, name)?);
                    }
                    ("FeatureMembership", "TransitionUsage") => transition_ids.push(member),
                    ("FeatureMembership", "SuccessionAsUsage")
                        if succession.is_none() && entry.is_some() && previous == entry =>
                    {
                        succession = Some(member);
                    }
                    ("FeatureMembership", "ActionUsage") => {
                        return Err(self.nav.error(
                            member,
                            "actions performed by transitions are not lowered yet",
                        ));
                    }
                    (_, "Documentation" | "Comment") => continue,
                    _ => {
                        return Err(self.nav.error(
                            member,
                            "unsupported owned member in a flat state definition",
                        ));
                    }
                }
                previous = Some(member);
            }
        }
        let succession = succession.ok_or_else(|| {
            self.nav.error(
                definition,
                "state definition needs one initial entry succession",
            )
        })?;
        let state_name = |identity: &str, at: ObjId| {
            states
                .iter()
                .find(|state| state.identity == identity)
                .map(|state| state.name.clone())
                .ok_or_else(|| {
                    self.nav
                        .error(at, "transition refers to a state outside this definition")
                })
        };
        let initial = self.chart_succession_target(succession)?;
        let initial = state_name(self.nav.object(initial)?.identity(), succession)?;

        let mut signals = BTreeMap::new();
        let mut projected = Vec::with_capacity(transition_ids.len());
        for id in &transition_ids {
            projected.push(self.project_transition(*id, &mut signals)?);
        }
        // An event is named by its item's own name; two items that share one
        // across packages cannot both be delivered by name.
        let mut events: Vec<LoweredElement> = Vec::new();
        for (qualified, identity) in &signals {
            let name = qualified
                .rsplit("::")
                .next()
                .unwrap_or(qualified)
                .to_owned();
            if events.iter().any(|event| event.name == name) {
                return Err(self.nav.error(
                    definition,
                    format!("two accepted items are both named {name}"),
                ));
            }
            events.push(LoweredElement {
                name,
                identity: identity.clone(),
            });
        }
        let mut transitions = Vec::with_capacity(projected.len());
        let mut transition_names = BTreeSet::new();
        for (index, (id, transition)) in transition_ids.iter().zip(projected).enumerate() {
            let name = self
                .nav
                .string(*id, "Element", "declaredName")?
                .map_or_else(|| format!("transition-{index}"), str::to_owned);
            if !transition_names.insert(name.clone()) {
                return Err(self.nav.error(*id, "ambiguous transition name"));
            }
            let event = events
                .iter()
                .find(|event| event.identity == transition.event)
                .map(|event| event.name.clone())
                .ok_or_else(|| self.nav.error(*id, "transition trigger was not resolved"))?;
            transitions.push(LoweredTransition {
                name,
                identity: self.nav.object(*id)?.identity().into(),
                from: state_name(&transition.from, *id)?,
                event,
                to: state_name(&transition.to, *id)?,
            });
        }
        let name = self.qualified_name(definition)?.ok_or_else(|| {
            self.nav
                .error(definition, "state definition must have a qualified name")
        })?;
        Ok(LoweredStateMachine {
            definition: LoweredElement {
                name,
                identity: self.nav.object(definition)?.identity().into(),
            },
            initial,
            states,
            events,
            transitions,
            parameters,
        })
    }

    fn check_flat_state(&self, state: ObjId) -> Result<(), EvalError> {
        self.check_single_chart(state, "state")?;
        if !self.nav.generals(state)?.is_empty() {
            return Err(self.nav.error(state, "state specialization is unsupported"));
        }
        for rel in self.nav.relationships(state)? {
            for member in self.nav.owned(rel)? {
                if !matches!(
                    self.class_name(member)?,
                    "Documentation" | "Comment" | "Multiplicity" | "MultiplicityRange"
                ) {
                    return Err(self.nav.error(
                        member,
                        "nested states, state attributes and state actions are not lowered yet",
                    ));
                }
            }
        }
        Ok(())
    }

    fn lower_parameter(
        &self,
        attribute: ObjId,
        definition: ObjId,
        name: String,
    ) -> Result<LoweredParameter, EvalError> {
        self.check_scalar_multiplicity(&[attribute])?;
        self.check_state_attribute(attribute)?;
        if self.nav.feature_value(attribute)?.is_none() {
            return Err(self
                .nav
                .error(attribute, "a state-machine attribute needs a value"));
        }
        let Outcome::Values(values) = self.evaluate_feature(attribute, Some(definition))? else {
            return Err(self
                .nav
                .error(attribute, "the attribute value could not be evaluated"));
        };
        let (value_type, value) = match values.as_slice() {
            [Value::Int(value)] => ("int", json!(value)),
            [Value::Real(value)] if value.is_finite() => ("real", json!(value)),
            [Value::Bool(value)] => ("bool", json!(value)),
            [Value::Str(value)] => ("string", json!(value)),
            _ => {
                return Err(self.nav.error(
                    attribute,
                    "the attribute must evaluate to one number, Boolean or string",
                ));
            }
        };
        Ok(LoweredParameter {
            name,
            identity: self.nav.object(attribute)?.identity().into(),
            value_type,
            value,
        })
    }
}
