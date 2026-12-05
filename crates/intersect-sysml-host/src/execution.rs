//! Handwritten host methods that lower executable elements for a Run engine.
//!
//! The host describes what can run and produces an engine input. It never
//! instantiates or steps a component, so it owns no clock.
use super::{Host, views::key};
use intersect_kerml_eval::{
    EvalMode, Evaluator, Model,
    binding_units::binding_units,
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

    fn key_of(model: &Model, evaluator: &Evaluator<'_>, name: &str) -> Result<String, String> {
        let identity = evaluator
            .resolve_target(name)
            .and_then(|element| evaluator.identity(element))
            .map_err(|error| error.to_string())?;
        model
            .lookup(&identity)
            .ok_or_else(|| format!("{name} is not in the current model"))
            .and_then(key)
    }

    /// The durable key of the element with a qualified name: the key scene
    /// nodes carry as `binding.key`. An engine host uses it to say which
    /// element something it runs stands for.
    pub(super) fn execution_key(&self, params: &Value) -> Result<Value, String> {
        let model = self.evaluation_model(params)?;
        let evaluator =
            Evaluator::new(model, EvalMode::ModelLevel).map_err(|error| error.to_string())?;
        let target = params["target"].as_str().ok_or("Missing target name")?;
        // A component built from a file has variables and no model. Each is
        // matched by name to a feature of the element it stands for. A caller
        // that does not yet know the variables asks for every feature.
        let mut features = serde_json::Map::new();
        let wanted = &params["features"];
        if wanted.is_array() || wanted == "all" {
            let element = evaluator
                .resolve_target(target)
                .map_err(|error| error.to_string())?;
            let named = evaluator
                .features_named(element)
                .map_err(|error| error.to_string())?;
            for (name, feature) in named {
                let asked = wanted
                    .as_array()
                    .is_none_or(|names| names.iter().any(|wanted| wanted == name));
                // Of two features with one name the first is the element's.
                if !asked || features.contains_key(name) {
                    continue;
                }
                let identity = evaluator
                    .identity(feature)
                    .map_err(|error| error.to_string())?;
                if let Some(found) = model.lookup(&identity) {
                    features.insert(name.to_owned(), json!(key(found)?));
                }
            }
        } else if !wanted.is_null() {
            return Err("features is a list of names, or \"all\"".into());
        }
        Ok(json!({
            "revision": self.revision,
            "key": Self::key_of(model, &evaluator, target)?,
            "features": features,
        }))
    }

    /// Generate a binding from a part definition, or a binding with a study
    /// from an analysis case definition, as `.bind` text. Nothing is run.
    pub(super) fn execution_compose(&self, params: &Value) -> Result<Value, String> {
        let model = self.evaluation_model(params)?;
        let evaluator =
            Evaluator::new(model, EvalMode::ModelLevel).map_err(|error| error.to_string())?;
        let target = params["target"].as_str().ok_or("Missing target name")?;
        let binding = evaluator
            .resolve_target(target)
            .and_then(|root| evaluator.compose(root))
            .map_err(|error| error.to_string())?;
        Ok(json!({
            "revision": self.revision,
            "name": binding.name,
            "text": binding.to_string(),
        }))
    }

    /// List the definitions of the project a binding can be generated from:
    /// each analysis case definition as a study, and each part definition
    /// with a state usage or a connection as a composition. One the generator does not read in
    /// full is listed with the reason.
    pub(super) fn execution_roots(&self, params: &Value) -> Result<Value, String> {
        let model = self.evaluation_model(params)?;
        let evaluator =
            Evaluator::new(model, EvalMode::ModelLevel).map_err(|error| error.to_string())?;
        let mut roots = Vec::new();
        for object in model
            .objects()
            .filter(|object| self.sources.contains_key(object.resource()))
        {
            let kind = match object.class_key().rsplit("::").next() {
                Some("AnalysisCaseDefinition") => "study",
                Some("PartDefinition") => "composition",
                _ => continue,
            };
            let element = object.id();
            // A part definition with nothing to run together is not offered.
            if kind == "composition" && !evaluator.runs_together(element).unwrap_or(false) {
                continue;
            }
            let Ok(Some(target)) = evaluator.qualified_name(element) else {
                continue;
            };
            let mut root = json!({
                "target": target,
                "kind": kind,
                "key": key(object)?,
                "uri": object.resource(),
                "range": self.range(object),
            });
            match evaluator.compose(element) {
                Ok(binding) => {
                    root["supported"] = json!(true);
                    root["name"] = json!(binding.name);
                    root["cases"] = json!(
                        binding
                            .study
                            .cases
                            .iter()
                            .map(|case| case.name.as_str())
                            .collect::<Vec<_>>()
                    );
                    root["requirements"] = json!(binding.study.requirements.len());
                }
                Err(error) => {
                    root["supported"] = json!(false);
                    root["message"] = json!(error.to_string());
                }
            }
            roots.push(root);
        }
        Ok(json!({"revision": self.revision, "roots": roots}))
    }

    /// The units a binding beside this language's models may name, as data.
    pub(super) fn execution_units(&self) -> Result<Value, String> {
        serde_json::to_value(binding_units()).map_err(|error| error.to_string())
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
        // By default an instance stands for its definition. A caller that runs
        // one usage of it names that usage, and the instance's key follows.
        let stands_for = match params["for"].as_str() {
            Some(name) => Some(Self::key_of(model, &evaluator, name)?),
            None => None,
        };
        let placed = |mut input: Value| {
            if let Some(element) = &stands_for {
                input["element"] = json!(element);
            }
            input
        };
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
                "input": placed(values.constants_input(instance, nanos_per_tick, keyed)),
            }));
        }
        let lowered = Self::lower(model, identity)?;
        let input = placed(lowered.chart_input(instance, nanos_per_tick, keyed));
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
