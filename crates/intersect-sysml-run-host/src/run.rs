//! `engine/run`: build the components a prepared run names and run them
//! under the Run coordinator. Nothing here reads a model.
use crate::{MAX_MILLIS, NANOS_PER_TICK, Outside, prepare::FORMAT};
use intersect_kerml_eval::{state_hooks::RcoreChartHooks, state_lowering::LoweredHooks};
use intersect_run::{
    binding_host::{self, Built, Resolved},
    bridge::{BridgeComponent, Transport},
    component::{Component, Unit, Values},
    compose::Binding,
    constants,
    signal_trace::SignalTrace,
    state_machine,
    study::Case,
};
use serde_json::{Value, json};
use std::{collections::BTreeMap, rc::Rc};

fn text(error: impl std::fmt::Display) -> String {
    error.to_string()
}

/// A started component's connection: every call goes to the embedder, and
/// the session ends with the component.
struct Remote {
    session: u64,
    outside: Rc<dyn Outside>,
}

impl Transport for Remote {
    fn call(&mut self, request: &Value) -> Result<Value, String> {
        self.outside.call(self.session, request)
    }
}

impl Drop for Remote {
    fn drop(&mut self) {
        self.outside.stop(self.session);
    }
}

/// Build what the language host lowered a `sysml` participant to.
fn lowered(
    lowered: &Value,
    element: Option<&str>,
    parameters: &Values,
) -> Result<Box<dyn Component>, String> {
    // By default an instance stands for its definition. A binding that names
    // another element, such as the usage it runs, says so.
    let mut input = lowered["input"].clone();
    if let Some(element) = element {
        input["element"] = json!(element);
    }
    match lowered["engine"].as_str().unwrap_or_default() {
        state_machine::ENGINE_ID => {
            let hooks: LoweredHooks = serde_json::from_value(lowered["hooks"].clone())
                .map_err(|error| format!("Invalid hooks: {error}"))?;
            state_machine::instantiate_with(
                &input,
                parameters,
                Box::new(RcoreChartHooks::compile(&hooks)?),
            )
            .map_err(text)
        }
        constants::ENGINE_ID => constants::instantiate(&input, parameters).map_err(text),
        other => Err(format!("This host has no engine {other}")),
    }
}

/// Have the embedder start a catalog component, and check it is what the
/// catalog says.
fn started(
    prepared: &Value,
    parameters: &Values,
    outside: Option<&Rc<dyn Outside>>,
) -> Result<BridgeComponent<Remote>, String> {
    let outside = outside.ok_or("this host cannot reach a component runner")?;
    let asked = &prepared["component"];
    let session = outside.start(asked)?;
    let remote = Remote {
        session,
        outside: Rc::clone(outside),
    };
    let component = BridgeComponent::connect(remote, parameters).map_err(text)?;
    if let Some(engine) = asked["engine"].as_str()
        && engine != component.describe().kind
    {
        return Err(format!(
            "the catalog says {engine}, and {} is a {} component",
            asked["file"].as_str().unwrap_or("its file"),
            component.describe().kind
        ));
    }
    Ok(component)
}

/// One participant of a prepared run, built. `variables` says which element
/// each variable of a catalog component stands for.
fn built(
    prepared: &Value,
    element: Option<&String>,
    parameters: &Values,
    variables: impl FnOnce(&BridgeComponent<Remote>) -> BTreeMap<String, String>,
    outside: Option<&Rc<dyn Outside>>,
) -> Result<Resolved<Remote>, String> {
    match prepared["kind"].as_str() {
        Some("sysml") => Ok(Resolved {
            component: Built::Other(lowered(prepared, element.map(String::as_str), parameters)?),
            units: BTreeMap::new(),
        }),
        Some("component") => {
            let mut component = started(prepared, parameters, outside)?;
            let variables = variables(&component);
            component
                .set_elements(element.cloned(), &variables)
                .map_err(text)?;
            Ok(Resolved {
                component: Built::Bridged(Box::new(component)),
                units: serde_json::from_value(prepared["units"].clone())
                    .map_err(|error| format!("Invalid catalog units: {error}"))?,
            })
        }
        _ => Err("this participant was not prepared".into()),
    }
}

/// Answer `engine/run`: run the binding of a prepared run for `untilMs`, or
/// for as long as it states, with the values of `case` when one is named.
/// A prepared trace is run again and compared, numbers within `tolerance`.
pub fn run(params: &Value, outside: Option<&Rc<dyn Outside>>) -> Result<Value, String> {
    let prepared = &params["prepared"];
    if prepared["format"] != FORMAT {
        return Err(format!(
            "A run is given what engine/prepare returned, in the format {FORMAT}"
        ));
    }
    if !prepared["recorded"].is_null() {
        return rerun(prepared, &params["tolerance"], outside);
    }
    let label = prepared["label"].as_str().unwrap_or("the binding");
    let located = |error: String| format!("{label}: {error}");
    let source = prepared["binding"].as_str().ok_or("Missing binding text")?;
    let mut binding = Binding::parse(source).map_err(|error| located(text(error)))?;
    let units: BTreeMap<String, Unit> = serde_json::from_value(prepared["units"].clone())
        .map_err(|error| format!("Invalid units: {error}"))?;
    let stated = binding
        .until(&units, NANOS_PER_TICK)
        .map_err(|error| located(text(error)))?;
    let until = match &params["untilMs"] {
        Value::Null => stated.ok_or_else(|| {
            located("give a time to run for, or state `run until` in the binding".into())
        })?,
        given => given
            .as_u64()
            .filter(|until| (1..=MAX_MILLIS).contains(until))
            .ok_or("untilMs must be a whole number of milliseconds, up to one day")?,
    };
    binding
        .resolve_elements(|name| {
            prepared["keys"][name]
                .as_str()
                .map(str::to_owned)
                .ok_or_else(|| format!("{name} was not resolved to a model element"))
        })
        .map_err(|error| located(text(error)))?;
    // A binding with no cases is one run under its own name. The trace
    // records what each component was given, so it can be run again.
    let case = match params["case"].as_str() {
        None => Case {
            name: binding.name.clone(),
            overrides: Vec::new(),
            line: 0,
        },
        Some(name) => binding
            .study
            .cases
            .iter()
            .find(|case| case.name == name)
            .ok_or_else(|| located(format!("the binding has no case named {name}")))?
            .clone(),
    };
    let mut participants = Vec::new();
    for participant in &binding.participants {
        let resolved = &prepared["participants"][&participant.alias];
        participants.push(
            built(
                resolved,
                participant.element.as_ref(),
                // The values this case gives the participant in place of its own.
                &case.parameters(&participant.alias),
                // Each variable is matched by name to a feature of the element
                // the component stands for; one with no such feature has none.
                |component| {
                    serde_json::from_value::<BTreeMap<String, String>>(resolved["features"].clone())
                        .unwrap_or_default()
                        .into_iter()
                        .filter(|(name, _)| component.describe().variable(name).is_some())
                        .collect()
                },
                outside,
            )
            .map_err(|error| {
                format!(
                    "{label}:{}: {} {}: {error}",
                    participant.line, participant.kind, participant.alias
                )
            })?,
        );
    }
    let descriptors =
        binding_host::descriptors(&participants, &units).map_err(|error| located(text(error)))?;
    let study = binding
        .study
        .resolve(
            &binding.name,
            &descriptors.iter().collect::<Vec<_>>(),
            &units,
            NANOS_PER_TICK,
        )
        .map_err(|error| located(text(error)))?;
    let trace = binding_host::run(&binding, participants, &units, NANOS_PER_TICK, until, &case)
        .map_err(|error| located(text(error)))?;
    let report = study.judge(&case.name, &trace);
    Ok(json!({
        "trace": serde_json::to_value(trace).map_err(text)?,
        "report": serde_json::to_value(report).map_err(text)?,
    }))
}

/// Run a recorded trace's plan again with the components prepared for it,
/// and say whether the result is the trace.
fn rerun(
    prepared: &Value,
    tolerance: &Value,
    outside: Option<&Rc<dyn Outside>>,
) -> Result<Value, String> {
    let tolerance = match tolerance {
        Value::Null => 0.0,
        given => given
            .as_f64()
            .filter(|tolerance| (0.0..1.0).contains(tolerance))
            .ok_or("tolerance is a number from 0 up to 1")?,
    };
    let trace: SignalTrace = serde_json::from_value(prepared["recorded"].clone())
        .map_err(|error| format!("not a trace: {error}"))?;
    let plan = binding_host::locked_plan(&trace).map_err(text)?;
    let mut participants = Vec::new();
    for recorded in &trace.components {
        let source = plan
            .sources
            .get(&recorded.id)
            .ok_or_else(|| format!("the trace does not say what {} was built from", recorded.id))?;
        participants.push(
            built(
                &prepared["participants"][&recorded.id],
                recorded.element.as_ref(),
                &source.parameters,
                // The trace says which element each recorded variable stood
                // for; that is all of them a trace can show.
                |_| {
                    trace
                        .signals
                        .iter()
                        .filter(|signal| signal.component == recorded.id)
                        .filter_map(|signal| {
                            Some((signal.variable.clone(), signal.element.clone()?))
                        })
                        .collect()
                },
                outside,
            )
            .map_err(|error| format!("{} {}: {error}", source.kind, recorded.id))?,
        );
    }
    let again = binding_host::run_plan(plan, participants).map_err(text)?;
    let difference = trace.difference(&again, tolerance);
    Ok(json!({
        "trace": serde_json::to_value(again).map_err(text)?,
        "reproduced": difference.is_none(),
        "difference": difference,
    }))
}
