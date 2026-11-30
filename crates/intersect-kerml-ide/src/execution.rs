//! Handwritten host methods that lower executable elements for a Run engine.
//!
//! The host describes what can run and produces an engine input. It never
//! instantiates or steps a component, so it owns no clock.
use super::{Host, views::key};
use intersect_kerml_eval::{
    EvalMode, Evaluator, Model,
    state_hooks::RcoreChartHooks,
    state_lowering::{ENGINE_ID, LoweredStateMachine, VALUES_ENGINE_ID},
};
use serde_json::{Value, json};

impl Host {
    fn lower(model: &Model, identity: &str) -> Result<LoweredStateMachine, String> {
        let object = model
            .lookup(identity)
            .ok_or("Element no longer exists in the current model")?;
        let lowered = Evaluator::new(model, EvalMode::ModelLevel)
            .map_err(|error| error.to_string())?
            .lower_state_definition(object.id())
            .map_err(|error| error.to_string())?;
        // A lowering whose guards or effects do not compile is not supported.
        RcoreChartHooks::compile(&lowered.hooks)?;
        Ok(lowered)
    }

    /// List the elements of one source that an engine can run. An element that
    /// is recognised but outside the supported subset is listed with the reason.
    pub(super) fn execution_sites(&self, params: &Value) -> Result<Value, String> {
        let model = self.evaluation_model(params)?;
        let uri = params["uri"]
            .as_str()
            .ok_or("Missing execution source URI")?;
        if !self.sources.contains_key(uri) {
            return Err("Execution requires a project or dependency source".into());
        }
        let mut sites = Vec::new();
        for object in model.objects().filter(|object| {
            object.resource() == uri && object.class_key().ends_with("StateDefinition")
        }) {
            let mut site = json!({
                "id": object.identity(),
                "key": key(object)?,
                "kind": "state-machine",
                "engine": ENGINE_ID,
                "uri": uri,
                "range": self.range(object),
            });
            match Self::lower(model, object.identity()) {
                Ok(lowered) => {
                    site["label"] = json!(lowered.definition.name);
                    site["supported"] = json!(true);
                }
                Err(message) => {
                    site["supported"] = json!(false);
                    site["message"] = json!(message);
                }
            }
            sites.push(site);
        }
        Ok(json!({"revision": self.revision, "sites": sites}))
    }

    /// Lower one element to its engine and engine input. Element keys in the
    /// input are the durable keys scene nodes carry as `binding.key`. The
    /// element is named by `id`, or by `target`, its qualified name. A state
    /// definition runs as a chart; any other definition only holds the values
    /// of its attributes.
    pub(super) fn execution_lower(&self, params: &Value) -> Result<Value, String> {
        let model = self.evaluation_model(params)?;
        let evaluator =
            Evaluator::new(model, EvalMode::ModelLevel).map_err(|error| error.to_string())?;
        let element = match (params["id"].as_str(), params["target"].as_str()) {
            (Some(identity), _) => model
                .lookup(identity)
                .ok_or("Element no longer exists in the current model")?
                .id(),
            (None, Some(target)) => evaluator
                .resolve_target(target)
                .map_err(|error| error.to_string())?,
            (None, None) => return Err("Missing execution element id".into()),
        };
        let identity = evaluator
            .identity(element)
            .map_err(|error| error.to_string())?;
        let identity = identity.as_str();
        let instance = params["instance"].as_str().unwrap_or("machine");
        let nanos_per_tick = match &params["nanosPerTick"] {
            Value::Null => 1_000_000,
            value => value
                .as_u64()
                .filter(|nanos| *nanos > 0)
                .ok_or("nanosPerTick must be a positive integer")?,
        };
        let keyed = |identity: &str| model.lookup(identity).and_then(|object| key(object).ok());
        if !evaluator
            .is_state_definition(element)
            .map_err(|error| error.to_string())?
        {
            let values = evaluator
                .lower_fixed_values(element)
                .map_err(|error| error.to_string())?;
            return Ok(json!({
                "revision": self.revision,
                "engine": VALUES_ENGINE_ID,
                "label": values.definition.name,
                "input": values.constants_input(instance, nanos_per_tick, keyed),
            }));
        }
        let lowered = Self::lower(model, identity)?;
        let input = lowered.chart_input(instance, nanos_per_tick, keyed);
        Ok(json!({
            "revision": self.revision,
            "engine": ENGINE_ID,
            "label": lowered.definition.name,
            "input": input,
            // The Rcore functions the input's guard and effect hooks name. An
            // engine host compiles them; the language host does not run them.
            "hooks": lowered.hooks,
        }))
    }
}
