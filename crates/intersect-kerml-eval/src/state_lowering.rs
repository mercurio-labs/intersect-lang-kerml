//! Handwritten lowering of a SysML state definition to the input of a Run
//! state-machine component.
//!
//! The lowering reads the linked model, never source text. It covers named
//! states, one initial entry succession, transitions triggered by accepting an
//! item or by a condition coming to hold, and attributes with a value. An
//! attribute no transition assigns is a fixed parameter; one that an effect
//! assigns is a variable. Guards and effects are compiled to Rcore functions
//! over those attributes.
//!
//! A state may hold states of its own. Entering it enters the one its
//! `entry; then` names, and a transition out of it is taken from whichever of
//! its states is active, after any transition that state has of its own. The
//! Run engine keeps the hierarchy; `state` names the innermost active state.
//! Other state actions, parallel states and anything else are refused by name.

use crate::{EvalError, Evaluator, ObjId, Outcome, Value, stateful_analysis::TransitionParts};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value as Json, json};
use std::collections::{BTreeMap, BTreeSet};

/// The Run engine a lowered state definition is instantiated with.
pub const ENGINE_ID: &str = "intersect.state-machine@1";
/// The engine that only holds the values a definition states.
pub const VALUES_ENGINE_ID: &str = intersect_run::constants::ENGINE_ID;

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

/// One assignment an effect makes: the variable and the function that
/// computes its new value from the values before the transition.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LoweredAssignment {
    pub variable: String,
    pub function: String,
}

/// The compiled guards and effects of one state machine.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LoweredHooks {
    /// Rcore source declaring every function named below. Empty when the
    /// machine has no guard or effect.
    pub source: String,
    /// The attribute each function takes, in order, with its contract type.
    pub arguments: Vec<(String, String)>,
    /// Guard hook name to the Boolean function that decides it.
    pub guards: BTreeMap<String, String>,
    /// Effect hook name to its assignments.
    pub effects: BTreeMap<String, Vec<LoweredAssignment>>,
    /// Transition name to its guard hook.
    pub transition_guards: BTreeMap<String, String>,
    /// Transition name to its effect hook.
    pub transition_effects: BTreeMap<String, String>,
}

/// A condition a transition waits for: an input at or below a level the
/// machine declares, or at or above it when `rising`. Whoever connects the
/// input delivers `event` when the condition comes to hold.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct LoweredCondition {
    /// The transition, which is also the name of its event.
    pub event: String,
    /// The linked identity of the transition.
    pub identity: String,
    /// The transition's qualified name.
    pub qualified: String,
    pub input: String,
    /// The attribute holding the level.
    pub level: String,
    /// Whether the model divides the level by one hundred.
    pub percent: bool,
    /// Whether the condition is `>=` rather than `<=`.
    pub rising: bool,
}

/// A state of the machine, with where it lies among the others.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct LoweredState {
    pub name: String,
    pub identity: String,
    /// The state that holds this one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent: Option<String>,
    /// For a state that holds others, the one entered with it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub initial: Option<String>,
}

/// A state as the lowering reads it.
struct StateNode {
    id: ObjId,
    element: LoweredElement,
    parent: Option<usize>,
    /// For a state that holds others, the one entered with it.
    initial: Option<ObjId>,
    composite: bool,
    /// What it assigns on entry: each target with the feature read.
    assigned: Vec<(ObjId, ObjId)>,
}

/// A value the machine puts out, chosen by its state: the attribute each
/// state assigns on entry.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct LoweredOutput {
    pub name: String,
    pub identity: String,
    /// State name to the attribute it assigns.
    pub by_state: BTreeMap<String, String>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct LoweredStateMachine {
    /// The state definition, named by its qualified name.
    pub definition: LoweredElement,
    pub initial: String,
    /// Every state, outermost first. `state` takes the names of those that
    /// hold no others.
    pub states: Vec<LoweredState>,
    pub events: Vec<LoweredElement>,
    pub transitions: Vec<LoweredTransition>,
    pub parameters: Vec<LoweredParameter>,
    /// Attributes a transition effect assigns.
    pub variables: Vec<LoweredParameter>,
    pub hooks: LoweredHooks,
    /// `in` attributes: what the machine watches. They take no value here.
    pub inputs: Vec<LoweredElement>,
    /// `out` attributes and what each state gives them.
    pub outputs: Vec<LoweredOutput>,
    /// The `accept when` conditions, one per such transition.
    pub conditions: Vec<LoweredCondition>,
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
        // With these, a reader of the `state` signal knows which element is active.
        let states = keyed(
            &mut self
                .states
                .iter()
                .map(|item| (item.name.as_str(), item.identity.as_str())),
        );
        let valued = |item: &LoweredParameter| {
            json!({
                "name": item.name, "type": item.value_type, "value": item.value,
                "element": key(&item.identity),
            })
        };
        json!({
            "id": instance,
            "element": key(&self.definition.identity),
            "nanosPerTick": nanos_per_tick,
            "chart": {
                "initial": self.initial,
                "states": self.states.iter().map(|state| {
                    let mut node = json!({"id": state.name});
                    if let Some(parent) = &state.parent {
                        node["parent"] = json!(parent);
                    }
                    if let Some(initial) = &state.initial {
                        node["initial"] = json!(initial);
                    }
                    node
                }).collect::<Vec<_>>(),
                "transitions": self.transitions.iter().map(|item| json!({
                    "id": item.name, "from": item.from, "event": item.event, "to": item.to,
                })).collect::<Vec<_>>(),
                "immediate": true,
            },
            "elements": {"transitions": transitions, "events": events, "states": states},
            "parameters": self.parameters.iter().map(valued).collect::<Vec<_>>(),
            "variables": self.variables.iter().map(valued).collect::<Vec<_>>(),
            "hooks": {
                "guards": self.hooks.transition_guards,
                "effects": self.hooks.transition_effects,
            },
        })
    }
}

/// The valued attributes of a definition that has no behaviour of its own,
/// such as the limits a requirement states.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct LoweredValues {
    pub definition: LoweredElement,
    pub parameters: Vec<LoweredParameter>,
}

impl LoweredValues {
    /// The engine input for a component that only holds these values.
    pub fn constants_input(
        &self,
        instance: &str,
        nanos_per_tick: u64,
        key: impl Fn(&str) -> Option<String>,
    ) -> Json {
        json!({
            "id": instance,
            "element": key(&self.definition.identity),
            "nanosPerTick": nanos_per_tick,
            "parameters": self.parameters.iter().map(|item| json!({
                "name": item.name, "type": item.value_type, "value": item.value,
                "element": key(&item.identity),
            })).collect::<Vec<_>>(),
        })
    }
}

impl Evaluator<'_> {
    /// Whether a linked element is a state definition, which runs as a chart.
    pub fn is_state_definition(&self, element: ObjId) -> Result<bool, EvalError> {
        Ok(self.class_name(element)? == "StateDefinition")
    }

    /// The linked model identity of an element.
    pub fn identity(&self, element: ObjId) -> Result<String, EvalError> {
        Ok(self.nav.object(element)?.identity().into())
    }

    /// The attributes a definition gives a value, evaluated. Members that are
    /// not valued attributes are left alone: nothing here runs them.
    pub fn lower_fixed_values(&self, definition: ObjId) -> Result<LoweredValues, EvalError> {
        let mut parameters = Vec::new();
        for rel in self.nav.relationships(definition)? {
            for member in self.nav.owned(rel)? {
                if self.class_name(rel)? != "FeatureMembership"
                    || self.class_name(member)? != "AttributeUsage"
                    || self.nav.feature_value(member)?.is_none()
                {
                    continue;
                }
                let Some(name) = self.nav.string(member, "Element", "declaredName")? else {
                    continue;
                };
                parameters.push(self.lower_parameter(member, definition, name.to_owned())?);
            }
        }
        if parameters.is_empty() {
            return Err(self
                .nav
                .error(definition, "the definition gives no attribute a value"));
        }
        let name = self.qualified_name(definition)?.ok_or_else(|| {
            self.nav
                .error(definition, "the definition must have a qualified name")
        })?;
        Ok(LoweredValues {
            definition: LoweredElement {
                name,
                identity: self.nav.object(definition)?.identity().into(),
            },
            parameters,
        })
    }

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

        let mut nodes: Vec<StateNode> = Vec::new();
        let mut names = BTreeSet::new();
        let mut transition_ids = Vec::new();
        let mut attributes: Vec<(ObjId, LoweredParameter)> = Vec::new();
        let mut inputs: Vec<(ObjId, LoweredElement)> = Vec::new();
        let mut outputs: Vec<(ObjId, LoweredOutput)> = Vec::new();
        let mut actions: Vec<(ObjId, String)> = Vec::new();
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
                        self.collect_state(
                            member,
                            None,
                            &mut nodes,
                            &mut names,
                            &mut transition_ids,
                        )?;
                    }
                    ("FeatureMembership", "AttributeUsage") => {
                        let name = declared(member, "an attribute")?;
                        if name == "state" || !names.insert(name.clone()) {
                            return Err(self
                                .nav
                                .error(member, "attribute name clashes with a state or variable"));
                        }
                        // A directed attribute is a port of the machine, not a value it holds.
                        let port = LoweredElement {
                            name: name.clone(),
                            identity: self.nav.object(member)?.identity().into(),
                        };
                        match self.nav.direction(member)? {
                            Some("in") => inputs.push((member, port)),
                            Some("out") => outputs.push((
                                member,
                                LoweredOutput {
                                    name: port.name,
                                    identity: port.identity,
                                    by_state: BTreeMap::new(),
                                },
                            )),
                            Some(_) => {
                                return Err(self
                                    .nav
                                    .error(member, "an inout attribute is not lowered"));
                            }
                            None => attributes
                                .push((member, self.lower_parameter(member, definition, name)?)),
                        }
                    }
                    ("FeatureMembership", "TransitionUsage") => transition_ids.push(member),
                    ("FeatureMembership", "SuccessionAsUsage")
                        if succession.is_none() && entry.is_some() && previous == entry =>
                    {
                        succession = Some(member);
                    }
                    ("FeatureMembership", "ActionUsage") => {
                        actions.push((member, declared(member, "an action")?));
                    }
                    (_, "Documentation" | "Comment") => continue,
                    _ => {
                        return Err(self
                            .nav
                            .error(member, "unsupported owned member in a state definition"));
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
        let node_of = |identity: &str, at: ObjId| {
            nodes
                .iter()
                .position(|node| node.element.identity == identity)
                .ok_or_else(|| {
                    self.nav
                        .error(at, "transition refers to a state outside this definition")
                })
        };
        let named = |id: ObjId, at: ObjId| {
            nodes
                .iter()
                .find(|node| node.id == id)
                .map(|node| node.element.name.clone())
                .ok_or_else(|| {
                    self.nav
                        .error(at, "a state is entered at one of the states it holds")
                })
        };
        let mut states = Vec::with_capacity(nodes.len());
        for node in &nodes {
            states.push(LoweredState {
                name: node.element.name.clone(),
                identity: node.element.identity.clone(),
                parent: node.parent.map(|parent| nodes[parent].element.name.clone()),
                initial: node
                    .initial
                    .map(|initial| named(initial, node.id))
                    .transpose()?,
            });
        }
        // `state` names the innermost active state.
        let leaves = (0..nodes.len())
            .filter(|index| !nodes[*index].composite)
            .collect::<Vec<_>>();
        let initial = self.chart_succession_target(succession)?;
        let initial = node_of(self.nav.object(initial)?.identity(), succession)?;
        if nodes[initial].parent.is_some() {
            return Err(self.nav.error(
                succession,
                "the machine starts in one of its outermost states",
            ));
        }
        let initial = nodes[initial].element.name.clone();

        let mut signals = BTreeMap::new();
        let mut projected = Vec::with_capacity(transition_ids.len());
        for id in &transition_ids {
            let mut parts = TransitionParts::default();
            projected.push((
                self.project_transition_with(*id, &mut signals, Some(&mut parts))?,
                parts,
            ));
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
        // What each state gives each output: an attribute with a value. A
        // state that says nothing takes what the state holding it says.
        for node in &nodes {
            let mut seen = BTreeSet::new();
            for (target, value) in &node.assigned {
                if !outputs.iter().any(|(id, _)| id == target) {
                    return Err(self.nav.error(
                        *target,
                        "a state may only assign an `out` attribute of its machine",
                    ));
                }
                if !attributes.iter().any(|(id, _)| id == value) {
                    return Err(self.nav.error(
                        *value,
                        "an output is assigned from an attribute with a value",
                    ));
                }
                if !seen.insert(*target) {
                    return Err(self.nav.error(
                        *target,
                        format!("state {} assigns an output twice", node.element.name),
                    ));
                }
            }
        }
        for leaf in &leaves {
            let state = &nodes[*leaf].element.name;
            for (id, output) in &mut outputs {
                let mut at = Some(*leaf);
                while let Some(index) = at {
                    if let Some((_, value)) = nodes[index]
                        .assigned
                        .iter()
                        .find(|(target, _)| target == id)
                        && let Some((_, parameter)) =
                            attributes.iter().find(|(known, _)| known == value)
                    {
                        output
                            .by_state
                            .insert(state.clone(), parameter.name.clone());
                        break;
                    }
                    at = nodes[index].parent;
                }
            }
        }
        for (id, output) in &outputs {
            if let Some(missing) = leaves
                .iter()
                .map(|leaf| &nodes[*leaf].element)
                .find(|state| !output.by_state.contains_key(&state.name))
            {
                return Err(self.nav.error(
                    *id,
                    format!(
                        "state {} does not say what {} is",
                        missing.name, output.name
                    ),
                ));
            }
        }
        let mut conditions = Vec::new();
        let mut transitions = Vec::with_capacity(projected.len());
        let mut transition_names = BTreeSet::new();
        let mut compiler = HookCompiler::new(self, &attributes);
        let mut effect_hooks: BTreeMap<ObjId, String> = BTreeMap::new();
        for (index, (id, (transition, parts))) in transition_ids.iter().zip(projected).enumerate() {
            let name = self
                .nav
                .string(*id, "Element", "declaredName")?
                .map_or_else(|| format!("transition-{index}"), str::to_owned);
            if !transition_names.insert(name.clone()) {
                return Err(self.nav.error(*id, "ambiguous transition name"));
            }
            if let Some(condition) = parts.condition {
                let (input, level, percent, rising) = self.threshold(condition)?;
                let Some((_, input)) = inputs.iter().find(|(id, _)| *id == input) else {
                    return Err(self.nav.error(
                        condition,
                        "`accept when` must watch an `in` attribute of its machine",
                    ));
                };
                let Some((_, level)) = attributes.iter().find(|(id, _)| *id == level) else {
                    return Err(self.nav.error(
                        condition,
                        "`accept when` compares with an attribute that has a value",
                    ));
                };
                if events.iter().any(|event| event.name == name) {
                    return Err(self
                        .nav
                        .error(*id, format!("an accepted item is also named {name}")));
                }
                // The event is the transition's own: its name and its element.
                events.push(LoweredElement {
                    name: name.clone(),
                    identity: transition.event.clone(),
                });
                conditions.push(LoweredCondition {
                    event: name.clone(),
                    identity: transition.event.clone(),
                    qualified: self.qualified_name(*id)?.unwrap_or_else(|| name.clone()),
                    input: input.name.clone(),
                    level: level.name.clone(),
                    percent,
                    rising,
                });
            }
            let event = events
                .iter()
                .find(|event| event.identity == transition.event)
                .map(|event| event.name.clone())
                .ok_or_else(|| self.nav.error(*id, "transition trigger was not resolved"))?;
            let guard = match parts.guards.as_slice() {
                [] => None,
                [guard] => Some(compiler.guard(index, *guard)?),
                _ => return Err(self.nav.error(*id, "a transition may have one guard")),
            };
            let effect = match parts.effects.as_slice() {
                [] => None,
                [effect] => {
                    let action = self.performed_action(*effect, &actions)?;
                    Some(match effect_hooks.get(&action) {
                        Some(hook) => hook.clone(),
                        None => {
                            let hook = compiler.effect(effect_hooks.len(), action)?;
                            effect_hooks.insert(action, hook.clone());
                            hook
                        }
                    })
                }
                _ => return Err(self.nav.error(*id, "a transition may have one effect")),
            };
            if let Some(hook) = guard {
                compiler.hooks.transition_guards.insert(name.clone(), hook);
            }
            if let Some(hook) = effect {
                compiler.hooks.transition_effects.insert(name.clone(), hook);
            }
            transitions.push(LoweredTransition {
                name,
                identity: self.nav.object(*id)?.identity().into(),
                from: nodes[node_of(&transition.from, *id)?].element.name.clone(),
                event,
                to: nodes[node_of(&transition.to, *id)?].element.name.clone(),
            });
        }
        let name = self.qualified_name(definition)?.ok_or_else(|| {
            self.nav
                .error(definition, "state definition must have a qualified name")
        })?;
        // An action no transition performs is still checked, so an unsupported
        // one is reported rather than silently ignored.
        for (action, _) in &actions {
            if !effect_hooks.contains_key(action) {
                compiler.assignments(*action)?;
            }
        }
        let (hooks, assigned) = compiler.finish();
        let (variables, parameters) = attributes
            .into_iter()
            .partition::<Vec<_>, _>(|(id, _)| assigned.contains(id));
        let strip = |items: Vec<(ObjId, LoweredParameter)>| {
            items.into_iter().map(|(_, item)| item).collect::<Vec<_>>()
        };
        Ok(LoweredStateMachine {
            definition: LoweredElement {
                name,
                identity: self.nav.object(definition)?.identity().into(),
            },
            initial,
            states,
            events,
            transitions,
            parameters: strip(parameters),
            variables: strip(variables),
            hooks,
            inputs: inputs.into_iter().map(|(_, input)| input).collect(),
            outputs: outputs.into_iter().map(|(_, output)| output).collect(),
            conditions,
        })
    }

    /// The named action of this definition that a transition's `do` performs.
    fn performed_action(
        &self,
        effect: ObjId,
        actions: &[(ObjId, String)],
    ) -> Result<ObjId, EvalError> {
        let unsupported = || {
            self.nav.error(
                effect,
                "a transition effect must perform a named action of the state definition",
            )
        };
        if self.class_name(effect)? != "PerformActionUsage" {
            return Err(unsupported());
        }
        // A `do name` is a reference subsetting of the named action.
        let referenced = self.nav.generals(effect)?;
        match referenced.as_slice() {
            [action] if actions.iter().any(|(known, _)| known == action) => Ok(*action),
            _ => Err(unsupported()),
        }
    }

    /// Read one state and, within it, the states it holds, its transitions
    /// and what it assigns on entry.
    fn collect_state(
        &self,
        state: ObjId,
        parent: Option<usize>,
        nodes: &mut Vec<StateNode>,
        names: &mut BTreeSet<String>,
        transitions: &mut Vec<ObjId>,
    ) -> Result<(), EvalError> {
        if nodes.len() == 128 {
            return Err(self
                .nav
                .error(state, "state machine exceeds its state limit"));
        }
        self.check_single_chart(state, "state")?;
        if !self.nav.generals(state)?.is_empty() {
            return Err(self.nav.error(state, "state specialization is unsupported"));
        }
        let name = self
            .nav
            .string(state, "Element", "declaredName")?
            .map(str::to_owned)
            .ok_or_else(|| self.nav.error(state, "a state needs a declared name"))?;
        // States are named by their own name wherever they lie, since that is
        // what the `state` variable takes as its value.
        if !names.insert(name.clone()) {
            return Err(self.nav.error(state, "ambiguous state name"));
        }
        let index = nodes.len();
        nodes.push(StateNode {
            id: state,
            element: LoweredElement {
                name,
                identity: self.nav.object(state)?.identity().into(),
            },
            parent,
            initial: None,
            composite: false,
            assigned: Vec::new(),
        });
        let mut entry = None;
        let mut previous = None;
        for rel in self.nav.relationships(state)? {
            for member in self.nav.owned(rel)? {
                match (self.class_name(rel)?, self.class_name(member)?) {
                    (_, "Documentation" | "Comment" | "Multiplicity" | "MultiplicityRange") => {
                        continue;
                    }
                    ("StateSubactionMembership", "AssignmentActionUsage")
                        if self.chart_kind(rel, "entry")? =>
                    {
                        let assignment = self.entry_assignment(member)?;
                        nodes[index].assigned.push(assignment);
                        entry = Some(member);
                    }
                    ("StateSubactionMembership", "ActionUsage")
                        if entry.is_none()
                            && self.chart_kind(rel, "entry")?
                            && self
                                .nav
                                .string(member, "Element", "declaredName")?
                                .is_none()
                            && self.nav.relationships(member)?.is_empty() =>
                    {
                        entry = Some(member);
                    }
                    ("FeatureMembership", "SuccessionAsUsage")
                        if nodes[index].initial.is_none()
                            && entry.is_some()
                            && previous == entry =>
                    {
                        nodes[index].initial = Some(self.chart_succession_target(member)?);
                    }
                    ("FeatureMembership", "StateUsage") => {
                        nodes[index].composite = true;
                        self.collect_state(member, Some(index), nodes, names, transitions)?;
                    }
                    ("FeatureMembership", "TransitionUsage") => transitions.push(member),
                    _ => {
                        return Err(self.nav.error(
                            member,
                            "of a state's members only `entry assign`, an initial `entry; then`, states and transitions are lowered; attributes and other actions are not",
                        ));
                    }
                }
                previous = Some(member);
            }
        }
        match (nodes[index].composite, nodes[index].initial) {
            (true, None) => Err(self.nav.error(
                state,
                "a state that holds states needs `entry; then <state>;` to say which is entered",
            )),
            (false, Some(_)) => Err(self
                .nav
                .error(state, "a state with no states of its own enters nothing")),
            _ => Ok(()),
        }
    }

    /// `assign target := source`: the feature assigned and the feature read.
    fn entry_assignment(&self, action: ObjId) -> Result<(ObjId, ObjId), EvalError> {
        let mut target = None;
        let mut source = None;
        for rel in self.nav.relationships(action)? {
            match self.class_name(rel)? {
                "Membership" => {
                    target = self
                        .nav
                        .refs(rel, "Membership", "memberElement")?
                        .first()
                        .copied();
                }
                "ParameterMembership" => {
                    for parameter in self.nav.owned(rel)? {
                        if let Some(value) = self.nav.feature_value(parameter)? {
                            if self.class_name(value)? != "FeatureReferenceExpression" {
                                return Err(self
                                    .nav
                                    .error(value, "an entry assignment reads one attribute"));
                            }
                            source = self.nav.referent(value)?;
                        }
                    }
                }
                _ => {}
            }
        }
        match (target, source) {
            (Some(target), Some(source)) => Ok((target, source)),
            _ => Err(self
                .nav
                .error(action, "expected `assign <out attribute> := <attribute>`")),
        }
    }

    /// The first expression of a class at or under an expression, looking
    /// through the references and bodies the parser wraps a condition in.
    pub(crate) fn inner_expression(
        &self,
        expression: ObjId,
        class: &str,
        depth: usize,
    ) -> Result<Option<ObjId>, EvalError> {
        if self.class_name(expression)? == class {
            return Ok(Some(expression));
        }
        if depth == 0 {
            return Ok(None);
        }
        for rel in self.nav.relationships(expression)? {
            if self.class_name(rel)? == "ReturnParameterMembership" {
                continue;
            }
            for child in self.nav.owned(rel)? {
                let inner = match self.nav.feature_value(child) {
                    Ok(Some(value)) => value,
                    _ => child,
                };
                if let Some(found) = self.inner_expression(inner, class, depth - 1)? {
                    return Ok(Some(found));
                }
            }
        }
        Ok(None)
    }

    /// Read `watched <= level` or `watched >= level` under an expression,
    /// where the level may be divided by one hundred: the feature expression
    /// watched, the feature holding the level, whether the level is a
    /// percentage, and whether the comparison is `>=`.
    pub(crate) fn threshold_parts(
        &self,
        expression: ObjId,
    ) -> Result<(ObjId, ObjId, bool, bool), EvalError> {
        let unsupported = |at: ObjId| {
            self.nav.error(
                at,
                "expected `<value> <= <attribute>` or `<value> >= <attribute>`, where the attribute may be divided by 100",
            )
        };
        let comparison = self
            .inner_expression(expression, "OperatorExpression", 4)?
            .ok_or_else(|| unsupported(expression))?;
        let operator = self
            .nav
            .string(comparison, "OperatorExpression", "operator")?;
        let [watched, level] = self.nav.operands(comparison)?[..] else {
            return Err(unsupported(comparison));
        };
        let rising = match operator {
            Some("<=" | "<") => false,
            Some(">=" | ">") => true,
            _ => return Err(unsupported(comparison)),
        };
        let (level, percent) = if self.class_name(level)? == "OperatorExpression" {
            let [attribute, divisor] = self.nav.operands(level)?[..] else {
                return Err(unsupported(level));
            };
            let hundred = matches!(
                self.evaluate(divisor, None)?,
                Outcome::Values(values) if matches!(values.as_slice(), [Value::Int(100)])
            );
            if self.nav.string(level, "OperatorExpression", "operator")? != Some("/") || !hundred {
                return Err(unsupported(level));
            }
            (attribute, true)
        } else {
            (level, false)
        };
        if self.class_name(level)? != "FeatureReferenceExpression" {
            return Err(unsupported(level));
        }
        let level = self
            .nav
            .referent(level)?
            .ok_or_else(|| unsupported(level))?;
        Ok((watched, level, percent, rising))
    }

    /// A machine's own condition: the `in` attribute watched, the attribute
    /// holding the level, whether it is a percentage, and whether it is `>=`.
    fn threshold(&self, condition: ObjId) -> Result<(ObjId, ObjId, bool, bool), EvalError> {
        let (watched, level, percent, rising) = self.threshold_parts(condition)?;
        if self.class_name(watched)? != "FeatureReferenceExpression" {
            return Err(self
                .nav
                .error(watched, "`accept when` watches one `in` attribute"));
        }
        let watched = self.nav.referent(watched)?.ok_or_else(|| {
            self.nav
                .error(watched, "`accept when` watches one `in` attribute")
        })?;
        Ok((watched, level, percent, rising))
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

#[derive(Clone, Copy, PartialEq, Eq)]
enum Ty {
    Int,
    Real,
    Bool,
}

impl Ty {
    fn rcore(self) -> &'static str {
        match self {
            Self::Int => "Int64",
            Self::Real => "Float64",
            Self::Bool => "Bool",
        }
    }
}

/// Compiles guard expressions and effect assignments to Rcore functions. Every
/// function takes all of the machine's attributes, in declaration order.
struct HookCompiler<'a, 'm> {
    eval: &'a Evaluator<'m>,
    attributes: Vec<(ObjId, String, Ty)>,
    signature: String,
    functions: Vec<String>,
    hooks: LoweredHooks,
    assigned: BTreeSet<ObjId>,
}

impl<'a, 'm> HookCompiler<'a, 'm> {
    fn new(eval: &'a Evaluator<'m>, attributes: &[(ObjId, LoweredParameter)]) -> Self {
        // An attribute whose name or type an expression cannot use is left out;
        // an expression that refers to it is then refused where it does so.
        let usable = attributes
            .iter()
            .filter_map(|(id, item)| {
                let ty = match item.value_type {
                    "int" => Ty::Int,
                    "real" => Ty::Real,
                    "bool" => Ty::Bool,
                    _ => return None,
                };
                let mut characters = item.name.chars();
                let plain = characters
                    .next()
                    .is_some_and(|first| first.is_ascii_alphabetic() || first == '_')
                    && characters.all(|c| c.is_ascii_alphanumeric() || c == '_');
                plain.then(|| (*id, item.name.clone(), ty))
            })
            .collect::<Vec<_>>();
        let signature = usable
            .iter()
            .map(|(_, name, ty)| format!("{name}:{}", ty.rcore()))
            .collect::<Vec<_>>()
            .join(", ");
        Self {
            eval,
            hooks: LoweredHooks {
                arguments: attributes
                    .iter()
                    .filter(|(id, _)| usable.iter().any(|(known, _, _)| known == id))
                    .map(|(_, item)| (item.name.clone(), item.value_type.to_owned()))
                    .collect(),
                ..LoweredHooks::default()
            },
            attributes: usable,
            signature,
            functions: Vec::new(),
            assigned: BTreeSet::new(),
        }
    }

    fn declare(&mut self, function: &str, result: Ty, body: &str) {
        self.functions.push(format!(
            "pub fn {function}({})->{} = {body};",
            self.signature,
            result.rcore()
        ));
    }

    fn guard(&mut self, index: usize, expression: ObjId) -> Result<String, EvalError> {
        let (body, ty) = self.expression(expression, 0)?;
        if ty != Ty::Bool {
            return Err(self
                .eval
                .nav
                .error(expression, "a transition guard must be Boolean"));
        }
        let function = format!("guard_{index}");
        self.declare(&function, Ty::Bool, &body);
        self.hooks.guards.insert(function.clone(), function.clone());
        Ok(function)
    }

    /// The assignments of one action, each as (attribute, value expression).
    fn assignments(&self, action: ObjId) -> Result<Vec<(ObjId, ObjId)>, EvalError> {
        let nav = &self.eval.nav;
        let unsupported = |at| {
            nav.error(
                at,
                "an effect action may only assign attributes of its state machine",
            )
        };
        let mut result = Vec::new();
        for rel in nav.relationships(action)? {
            for member in nav.owned(rel)? {
                match self.eval.class_name(member)? {
                    "Documentation" | "Comment" => continue,
                    "AssignmentActionUsage" => {}
                    _ => return Err(unsupported(member)),
                }
                let target = nav.referent(member)?.ok_or_else(|| unsupported(member))?;
                let mut values = Vec::new();
                for parameter in nav.owned_features(member)? {
                    if let Some(value) = nav.feature_value(parameter)? {
                        values.push(value);
                    }
                }
                let [value] = values.as_slice() else {
                    return Err(unsupported(member));
                };
                if result.iter().any(|(known, _)| *known == target) {
                    return Err(nav.error(member, "an effect assigns the same attribute twice"));
                }
                result.push((target, *value));
            }
        }
        Ok(result)
    }

    fn effect(&mut self, index: usize, action: ObjId) -> Result<String, EvalError> {
        let assignments = self.assignments(action)?;
        let hook = format!("effect_{index}");
        let mut lowered = Vec::new();
        for (target, value) in &assignments {
            let (name, declared) = self
                .attributes
                .iter()
                .find(|(id, _, _)| id == target)
                .map(|(_, name, ty)| (name.clone(), *ty))
                .ok_or_else(|| {
                    self.eval.nav.error(
                        *value,
                        "an effect may only assign a numeric or Boolean attribute of its state machine",
                    )
                })?;
            let (body, ty) = self.expression(*value, 0)?;
            if ty != declared {
                return Err(self.eval.nav.error(
                    *value,
                    format!("the value assigned to {name} has a different type"),
                ));
            }
            let function = format!("{hook}_{name}");
            self.declare(&function, declared, &body);
            self.assigned.insert(*target);
            lowered.push(LoweredAssignment {
                variable: name,
                function,
            });
        }
        self.hooks.effects.insert(hook.clone(), lowered);
        Ok(hook)
    }

    /// Rcore text for one expression and its type. Every operation is
    /// parenthesised, so SysML precedence is carried by structure.
    fn expression(&self, expr: ObjId, depth: usize) -> Result<(String, Ty), EvalError> {
        let nav = &self.eval.nav;
        if depth > 32 {
            return Err(nav.error(expr, "expression is nested too deeply"));
        }
        if nav.is(expr, "FeatureReferenceExpression")? {
            let referent = nav.referent(expr)?;
            // The second operand of `and` and `or` is a nested expression that
            // is evaluated only when needed; lower what it computes.
            if let Some(body) = referent
                && nav.is(body, "Expression")?
            {
                return self.expression(body, depth + 1);
            }
            return self
                .attributes
                .iter()
                .find(|(id, _, _)| Some(*id) == referent)
                .map(|(_, name, ty)| (name.clone(), *ty))
                .ok_or_else(|| {
                    nav.error(
                        expr,
                        "an expression may only read numeric or Boolean attributes of its state machine",
                    )
                });
        }
        if nav.is(expr, "OperatorExpression")? {
            let (operator, operands) = self.eval.operator(expr)?;
            let lowered = operands
                .iter()
                .map(|operand| self.expression(*operand, depth + 1))
                .collect::<Result<Vec<_>, _>>()?;
            let mismatch = || {
                nav.error(
                    expr,
                    format!("operands of {operator} have unsupported types"),
                )
            };
            return match (operator, lowered.as_slice()) {
                ("-", [(value, ty)]) if *ty != Ty::Bool => Ok((format!("(-{value})"), *ty)),
                ("not", [(value, Ty::Bool)]) => Ok((format!("(!{value})"), Ty::Bool)),
                ("+" | "-" | "*" | "/", [(left, a), (right, b)]) if a == b && *a != Ty::Bool => {
                    Ok((format!("({left} {operator} {right})"), *a))
                }
                ("<" | "<=" | ">" | ">=", [(left, a), (right, b)]) if a == b && *a != Ty::Bool => {
                    Ok((format!("({left} {operator} {right})"), Ty::Bool))
                }
                ("==" | "!=", [(left, a), (right, b)]) if a == b => {
                    Ok((format!("({left} {operator} {right})"), Ty::Bool))
                }
                ("and" | "&", [(left, Ty::Bool), (right, Ty::Bool)]) => {
                    Ok((format!("({left} && {right})"), Ty::Bool))
                }
                ("or" | "|", [(left, Ty::Bool), (right, Ty::Bool)]) => {
                    Ok((format!("({left} || {right})"), Ty::Bool))
                }
                (
                    "+" | "-" | "*" | "/" | "<" | "<=" | ">" | ">=" | "==" | "!=" | "and" | "or"
                    | "&" | "|" | "not",
                    _,
                ) => Err(mismatch()),
                _ => Err(nav.error(expr, format!("operator {operator} is not lowered yet"))),
            };
        }
        if nav.is(expr, "LiteralExpression")?
            && let Outcome::Values(values) = self.eval.evaluate(expr, None)?
        {
            match values.as_slice() {
                [Value::Int(value)] => return Ok((format!("{value}"), Ty::Int)),
                [Value::Real(value)] if value.is_finite() => {
                    return Ok((format!("{value:?}"), Ty::Real));
                }
                [Value::Bool(value)] => return Ok((format!("{value}"), Ty::Bool)),
                _ => {}
            }
        }
        Err(nav.error(expr, "this expression is not lowered yet"))
    }

    fn finish(mut self) -> (LoweredHooks, BTreeSet<ObjId>) {
        if !self.functions.is_empty() {
            self.hooks.source = format!(
                "rcore 1;\npackage sysml.lowered version \"1\";\n\n{}\n",
                self.functions.join("\n")
            );
        }
        (self.hooks, self.assigned)
    }
}
