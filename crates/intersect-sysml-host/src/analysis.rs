//! Handwritten: `analysis/run`, one analysis case run as an execution
//! profile says.
//!
//! A profile names the engine that runs a case and, for the engines that
//! need it, how the case is wired to a state machine or a derivative. The
//! profiles are the `execution` table of a language's manifest, given here
//! as JSON. The client reads the file; which profile is meant, whether it is
//! well formed and what its engine is are decided here.
use super::{Host, byte_position};
use intersect_kerml_eval::{
    EvalMode, Evaluator,
    analysis_execution::{self, AnalysisError, AnalysisInput},
    continuous_analysis::{ContinuousBinding, ContinuousOutcome},
    stateful_analysis::{StatefulBinding, StatefulEvent, StatefulOutcome},
};
use intersect_run_catalog::is_versioned_id;
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, fmt::Write};

// Profile identifiers this host accepts. The first two select SysML analysis
// evaluation and are owned here; only the last names a shared Run engine.
const SCALAR_ID: &str = analysis_execution::ENGINE_ID;
const STATEFUL_ID: &str = "sysml.stateful-analysis@1";
const COUPLED_ODE_ID: &str = "intersect.coupled-ode@1";
// Earlier manifests named the two analysis profiles as shared engines. They
// are still accepted, with a warning, and reported under the current name.
const RENAMED: &[(&str, &str)] = &[
    ("intersect.scalar-affine@1", SCALAR_ID),
    ("intersect.state-affine@1", STATEFUL_ID),
];

/// The current identifier for a profile's engine and, when the manifest used
/// an earlier name, a warning to show the user.
fn current_id(engine: &str) -> (&str, Option<String>) {
    match RENAMED.iter().find(|(old, _)| *old == engine) {
        Some((old, new)) => (
            new,
            Some(format!("engine {old} is now {new}; update the manifest")),
        ),
        None => (engine, None),
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ExecutionManifest {
    default: Option<String>,
    profiles: BTreeMap<String, Profile>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Profile {
    engine: String,
    state_machine: Option<StatefulBinding>,
    continuous: Option<ContinuousBinding>,
}

enum Execution {
    Scalar,
    Stateful(StatefulBinding),
    CoupledOde(ContinuousBinding),
}

impl Execution {
    fn id(&self) -> &'static str {
        match self {
            Self::Scalar => SCALAR_ID,
            Self::Stateful(_) => STATEFUL_ID,
            Self::CoupledOde(_) => COUPLED_ODE_ID,
        }
    }

    /// Only a stateful profile takes a scenario event list from the request.
    fn accepts_events(&self) -> bool {
        matches!(self, Self::Stateful(_))
    }
}

/// The profile asked for, or the default one: its name, how it runs and a
/// warning when the manifest names its engine as earlier versions did.
fn select_profile(
    execution: &Value,
    requested: Option<&str>,
) -> Result<(String, Execution, Option<String>), String> {
    let mut execution: ExecutionManifest =
        serde_json::from_value(execution.clone()).map_err(|error| error.to_string())?;
    if execution.profiles.is_empty() {
        return Err("the execution table must declare a profile".into());
    }
    for (name, profile) in &execution.profiles {
        if !identifier(name) {
            return Err(format!("invalid execution profile name {name:?}"));
        }
        if !is_versioned_id(&profile.engine) {
            return Err(format!("profile {name:?} needs a versioned engine ID"));
        }
    }
    if let Some(default) = &execution.default
        && !execution.profiles.contains_key(default)
    {
        return Err(format!("unknown default execution profile {default:?}"));
    }
    let name = requested
        .or(execution.default.as_deref())
        .ok_or("choose an execution profile or declare a default")?
        .to_owned();
    let profile = execution
        .profiles
        .remove(&name)
        .ok_or_else(|| format!("unknown execution profile {name:?}"))?;
    let (engine, renamed) = current_id(&profile.engine);
    let execution = match (engine, profile.state_machine, profile.continuous) {
        (SCALAR_ID, None, None) => Execution::Scalar,
        (STATEFUL_ID, Some(binding), None) => Execution::Stateful(binding),
        (COUPLED_ODE_ID, None, Some(binding)) => Execution::CoupledOde(binding),
        (SCALAR_ID, _, _) => {
            return Err(
                "the scalar engine does not take a state_machine or continuous binding".into(),
            );
        }
        (STATEFUL_ID, _, _) => {
            return Err("the stateful engine requires exactly a state_machine binding".into());
        }
        (COUPLED_ODE_ID, _, _) => {
            return Err("the coupled ODE engine requires exactly a continuous binding".into());
        }
        _ => {
            return Err(format!(
                "execution engine {} is unavailable",
                profile.engine
            ));
        }
    };
    Ok((name, execution, renamed))
}

fn identifier(value: &str) -> bool {
    value
        .as_bytes()
        .first()
        .is_some_and(u8::is_ascii_alphanumeric)
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"._-".contains(&byte))
}

/// A list the request may leave out.
fn listed<T: serde::de::DeserializeOwned>(params: &Value, field: &str) -> Result<Vec<T>, String> {
    match &params[field] {
        Value::Null => Ok(Vec::new()),
        given => serde_json::from_value(given.clone()).map_err(|error| format!("{field}: {error}")),
    }
}

impl Host {
    pub(super) fn run_analysis(&self, params: &Value) -> Result<Value, String> {
        let model = self.evaluation_model(params)?;
        let (profile, execution, renamed) =
            select_profile(&params["execution"], params["profile"].as_str())?;
        if !execution.accepts_events() && !params["events"].is_null() {
            return Err("events require a stateful execution profile".into());
        }
        let case = params["case"].as_str().ok_or("Missing analysis case")?;
        let inputs: Vec<AnalysisInput> = listed(params, "inputs")?;
        let events: Vec<StatefulEvent> = listed(params, "events")?;
        let evaluator =
            Evaluator::new(model, EvalMode::Extended).map_err(|error| error.to_string())?;
        let mut text = String::new();
        // What the engine found, under the name its kind of result has.
        let found: Result<(&str, Value), AnalysisError> = match &execution {
            Execution::Scalar => evaluator
                .execute_scalar_analysis(case, &inputs)
                .map(|solution| {
                    let _ = writeln!(
                        text,
                        "{} [{profile}] {} = {}",
                        solution.case, solution.result_name, solution.result.quantity
                    );
                    ("solution", json!(solution))
                }),
            Execution::Stateful(binding) => evaluator
                .execute_stateful_analysis(case, &inputs, binding, &events)
                .map(|trace| {
                    for step in &trace.steps {
                        let outcome = match &step.outcome {
                            StatefulOutcome::Start => "start",
                            StatefulOutcome::Transition { .. } => "transition",
                            StatefulOutcome::Rejected { .. } => "rejected",
                        };
                        let _ = writeln!(
                            text,
                            "{} {} {outcome} {} {} = {}",
                            step.at,
                            step.event.as_deref().unwrap_or("-"),
                            step.state_name,
                            step.solution.result_name,
                            step.solution.result.quantity
                        );
                    }
                    ("trace", json!(trace))
                }),
            Execution::CoupledOde(binding) => evaluator
                .execute_continuous_analysis(case, &inputs, binding)
                .map(|trace| {
                    for step in &trace.steps {
                        let _ = match &step.outcome {
                            ContinuousOutcome::Sample => writeln!(
                                text,
                                "{} sample {} {}",
                                step.at, step.state_name, step.value
                            ),
                            ContinuousOutcome::Crossing { event, .. } => writeln!(
                                text,
                                "{} crossing {event} {} {}",
                                step.at, step.state_name, step.value
                            ),
                        };
                    }
                    ("trace", json!(trace))
                }),
        };
        let mut answer = json!({
            "revision": self.revision,
            "profile": profile,
            "engine": execution.id(),
            "takesEvents": execution.accepts_events(),
            "warnings": renamed.into_iter().collect::<Vec<_>>(),
            "provenance": {
                "libraryKey": self.loaded.as_ref().map(|loaded| loaded.library_key.as_str()),
                "sources": self.sources.iter().map(|(uri, text)| json!({
                    "uri": uri, "sha256": format!("{:x}", Sha256::digest(text.as_bytes()))
                })).collect::<Vec<_>>(),
            },
        });
        match found {
            Ok((field, result)) => {
                answer[field] = result;
                answer["text"] = json!(text);
            }
            Err(error) => {
                let range = error.source.as_ref().and_then(|source| {
                    let text = self.source(&source.uri)?;
                    Some(json!({"start": byte_position(text, source.start),
                        "end": byte_position(text, source.end)}))
                });
                answer["problem"] = json!({"code": error.code, "message": error.message,
                    "source": error.source, "range": range});
            }
        }
        Ok(answer)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn manifest() -> Value {
        json!({"default": "scalar", "profiles": {
            "scalar": {"engine": "sysml.scalar-analysis@1"},
            "future": {"engine": "sysml.scalar-analysis@2"},
        }})
    }
    fn with(change: impl FnOnce(&mut Value)) -> Value {
        let mut manifest = manifest();
        change(&mut manifest);
        manifest
    }
    fn refusal(execution: &Value, requested: Option<&str>) -> String {
        select_profile(execution, requested)
            .err()
            .unwrap_or_default()
    }

    #[test]
    fn uses_default_and_checks_the_selected_engine_version() -> Result<(), String> {
        assert!(matches!(
            select_profile(&manifest(), None)?,
            (name, Execution::Scalar, None) if name == "scalar"
        ));
        assert_eq!(select_profile(&manifest(), Some("scalar"))?.0, "scalar");
        assert!(refusal(&manifest(), Some("other")).contains("unknown execution profile"));
        assert!(
            refusal(&manifest(), Some("future")).contains("sysml.scalar-analysis@2 is unavailable")
        );
        Ok(())
    }

    #[test]
    fn accepts_earlier_profile_names_and_reports_the_current_ones() -> Result<(), String> {
        let earlier =
            with(|m| m["profiles"]["scalar"]["engine"] = json!("intersect.scalar-affine@1"));
        let (_, execution, warning) = select_profile(&earlier, None)?;
        assert!(matches!(execution, Execution::Scalar));
        assert_eq!(execution.id(), "sysml.scalar-analysis@1");
        assert!(warning.is_some_and(|text| text.contains("is now sysml.scalar-analysis@1")));
        assert_eq!(current_id(SCALAR_ID), (SCALAR_ID, None));
        assert_eq!(
            current_id("intersect.state-affine@1").0,
            "sysml.stateful-analysis@1"
        );
        // Only version 1 of an earlier name maps forward.
        assert_eq!(current_id("intersect.scalar-affine@2").1, None);
        Ok(())
    }

    #[test]
    fn refuses_a_catalog_engine_without_a_sysml_adapter() {
        let ode = with(|m| m["profiles"]["scalar"]["engine"] = json!("intersect.ode@1"));
        assert_eq!(
            refusal(&ode, None),
            "execution engine intersect.ode@1 is unavailable"
        );
    }

    #[test]
    fn stateful_and_coupled_profiles_require_their_own_wiring() -> Result<(), String> {
        let wiring = json!({"machine": "C::Tank::fillMode", "state_output": "durationSeconds",
            "analysis_input": "fillTime", "unit": "s"});
        let composed = with(|m| m["profiles"]["scalar"]["engine"] = json!(STATEFUL_ID));
        assert!(select_profile(&composed, None).is_err());
        let mut wired = composed.clone();
        wired["profiles"]["scalar"]["state_machine"] = wiring.clone();
        assert!(matches!(
            select_profile(&wired, None)?,
            (_, Execution::Stateful(binding), _) if binding.analysis_input == "fillTime"
        ));
        // The same wiring is refused for the other two engines.
        for engine in [SCALAR_ID, COUPLED_ODE_ID] {
            let mut other = wired.clone();
            other["profiles"]["scalar"]["engine"] = json!(engine);
            assert!(select_profile(&other, None).is_err(), "{engine}");
        }
        Ok(())
    }

    #[test]
    fn refuses_malformed_and_unselected_profiles() {
        let no_default = with(|m| m["default"] = Value::Null);
        assert!(select_profile(&no_default, None).is_err());
        assert!(select_profile(&no_default, Some("scalar")).is_ok());
        for malformed in [
            with(|m| m["default"] = json!("other")),
            with(|m| m["profiles"]["scalar"]["engine"] = json!("sysml.scalar-analysis")),
            with(|m| m["profiles"]["scalar"]["engine"] = json!("sysml.scalar-analysis@01")),
            with(|m| m["profiles"]["a b"] = json!({"engine": "sysml.scalar-analysis@1"})),
            with(|m| m["profiles"]["scalar"]["speed"] = json!(1)),
            json!({"profiles": {}}),
            Value::Null,
        ] {
            assert!(select_profile(&malformed, None).is_err(), "{malformed}");
        }
    }
}
