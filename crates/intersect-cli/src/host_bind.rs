//! Handwritten CLI host for a binding: resolve its participants to components
//! and run them under the Run coordinator.
//!
//! This is where opaque participant kinds get a meaning. `sysml` lowers a
//! linked state definition, or holds the valued attributes of any other
//! definition; `fmu` starts the FMPy runner on a catalog entry.
//! The units a binding or a descriptor names are supplied here as data.
use intersect_kerml_eval::{
    EvalMode, Evaluator, Model, state_hooks::RcoreChartHooks, state_lowering::ENGINE_ID,
};
use intersect_run::{
    bridge::{BridgeComponent, ProcessTransport, fmpy_command},
    component::{Component, Descriptor, Unit, Values},
    compose::{Binding, Participant},
    constants,
    coordinator::Coordinator,
    signal_trace::EntryKind,
    state_machine,
};
use serde::Deserialize;
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
};

/// Every component and the plan count milliseconds.
const NANOS_PER_TICK: u64 = 1_000_000;
const PYTHON_VARIABLE: &str = "INTERSECT_FMPY_PYTHON";

#[derive(Default)]
pub(super) struct Arguments {
    binding: Option<PathBuf>,
    catalog: Option<PathBuf>,
    until: Option<String>,
    python: Option<PathBuf>,
}

impl Arguments {
    pub(super) fn set(&mut self, flag: &str, value: String) -> Result<(), String> {
        if value.trim().is_empty() || value.starts_with("--") {
            return Err(format!("{flag} needs a value"));
        }
        let previous = match flag {
            "--binding" => self.binding.replace(value.into()).is_some(),
            "--catalog" => self.catalog.replace(value.into()).is_some(),
            "--until" => self.until.replace(value).is_some(),
            "--fmu-python" => self.python.replace(value.into()).is_some(),
            _ => return Err(format!("unknown binding option {flag}")),
        };
        if previous {
            return Err(format!("{flag} may appear only once"));
        }
        Ok(())
    }

    pub(super) fn validate(&self) -> Result<(), String> {
        if self.binding.is_none() || self.until.is_none() {
            return Err("bind requires --binding FILE.bind and --until SECONDS".into());
        }
        Ok(())
    }
}

/// Variable name to unit label.
type CatalogUnits = BTreeMap<String, String>;

/// One FMU a binding can name as `catalog:NAME`.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CatalogFmu {
    /// Relative to the catalog file.
    file: PathBuf,
    /// Units for variables whose unit the FMU itself omits.
    #[serde(default)]
    units: CatalogUnits,
    /// The crossings the FMU finds itself. An FMU does not say what its
    /// outputs mean, so the catalog does.
    #[serde(default)]
    crossings: Vec<CatalogCrossing>,
    /// The qualified name of the model element this FMU stands for, so its
    /// signals can be shown on that element's symbol.
    #[serde(default)]
    element: Option<String>,
    /// Variable name to the qualified name of the model element it realises.
    #[serde(default)]
    elements: BTreeMap<String, String>,
}

/// `indicator` is the Boolean output the FMU raises once `signal` is at or
/// below the level held by the parameter `below`.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CatalogCrossing {
    signal: String,
    below: String,
    indicator: String,
}

/// A component as the host built it. An FMU is kept by its own type until the
/// plan is known, since the plan may give it levels.
enum Built {
    Fmu(Box<BridgeComponent<ProcessTransport>>),
    Other(Box<dyn Component>),
}

impl Built {
    fn describe(&self) -> &Descriptor {
        match self {
            Self::Fmu(component) => component.describe(),
            Self::Other(component) => component.describe(),
        }
    }
}

#[derive(Default, Deserialize)]
struct Catalog {
    #[serde(default)]
    fmus: BTreeMap<String, CatalogFmu>,
    /// Earlier catalogs also listed SysML files. Model files are now given on
    /// the command line, so this is accepted and unused.
    #[serde(default, rename = "sysml")]
    _sysml: serde_json::Value,
}

pub(super) struct Selected {
    binding: Binding,
    source: PathBuf,
    catalog: Catalog,
    catalog_dir: PathBuf,
    until_ms: u64,
    python: Option<PathBuf>,
}

/// Read and parse everything that does not need the model, so a mistake in
/// the binding is reported before the library is loaded.
pub(super) fn load(arguments: &Arguments) -> Result<Selected, String> {
    let source = arguments.binding.clone().ok_or("missing binding file")?;
    let text =
        fs::read_to_string(&source).map_err(|error| format!("{}: {error}", source.display()))?;
    let binding =
        Binding::parse(&text).map_err(|error| format!("{}: {error}", source.display()))?;
    let beside = source
        .parent()
        .unwrap_or(Path::new("."))
        .join("catalog.json");
    let path = arguments
        .catalog
        .clone()
        .or_else(|| beside.is_file().then_some(beside));
    let (catalog, catalog_dir) = match path {
        Some(path) => {
            let text = fs::read_to_string(&path)
                .map_err(|error| format!("{}: {error}", path.display()))?;
            let catalog = serde_json::from_str(&text)
                .map_err(|error| format!("{}: {error}", path.display()))?;
            let dir = path.parent().unwrap_or(Path::new(".")).to_path_buf();
            (catalog, dir)
        }
        None => (Catalog::default(), PathBuf::from(".")),
    };
    let until = arguments.until.as_deref().unwrap_or_default();
    let seconds: f64 = until
        .parse()
        .map_err(|_| format!("--until {until} is not a number of seconds"))?;
    let millis = seconds * 1000.0;
    if !(1.0..=86_400_000.0).contains(&millis) || millis.fract() != 0.0 {
        return Err("--until must be a whole number of milliseconds, up to one day".into());
    }
    Ok(Selected {
        binding,
        source,
        catalog,
        catalog_dir,
        until_ms: millis as u64,
        python: arguments
            .python
            .clone()
            .or_else(|| std::env::var_os(PYTHON_VARIABLE).map(PathBuf::from)),
    })
}

/// The units this host understands, as data for the binding language.
fn units() -> BTreeMap<String, Unit> {
    let unit = |label: &str, base: &[(&str, i8)], factor: f64| {
        let unit = Unit {
            label: label.into(),
            base: base
                .iter()
                .map(|(symbol, power)| ((*symbol).into(), *power))
                .collect(),
            factor: (factor != 1.0).then_some(factor),
            offset: None,
        };
        (label.to_owned(), unit)
    };
    let watt = [("kg", 1), ("m", 2), ("s", -3)];
    let joule = [("kg", 1), ("m", 2), ("s", -2)];
    [
        unit("1", &[], 1.0),
        unit("%", &[], 0.01),
        unit("W", &watt, 1.0),
        unit("kW", &watt, 1000.0),
        unit("mW", &watt, 0.001),
        unit("J", &joule, 1.0),
        unit("s", &[("s", 1)], 1.0),
        unit("ms", &[("s", 1)], 0.001),
        unit("m", &[("m", 1)], 1.0),
        unit("cm", &[("m", 1)], 0.01),
    ]
    .into_iter()
    .collect()
}

impl Selected {
    fn sysml(
        &self,
        participant: &Participant,
        model: &Model,
        evaluator: &Evaluator<'_>,
    ) -> Result<Box<dyn Component>, String> {
        let definition = evaluator
            .resolve_target(&participant.target)
            .map_err(|error| error.to_string())?;
        // The durable keys a diagram's symbols carry as `binding.key`, so a
        // trace written here can be shown on a diagram of the same model.
        let key = |identity: &str| {
            intersect_view_host::element_key(
                model.lookup(identity)?,
                &["declaredName".into(), "declaredShortName".into()],
                &[],
            )
            .ok()
        };
        if !evaluator
            .is_state_definition(definition)
            .map_err(|error| error.to_string())?
        {
            let values = evaluator
                .lower_fixed_values(definition)
                .map_err(|error| error.to_string())?;
            let input = values.constants_input(&participant.alias, NANOS_PER_TICK, key);
            return constants::instantiate(&input, &Values::new())
                .map_err(|error| error.to_string());
        }
        let lowered = evaluator
            .lower_state_definition(definition)
            .map_err(|error| error.to_string())?;
        let input = lowered.chart_input(&participant.alias, NANOS_PER_TICK, key);
        debug_assert_eq!(ENGINE_ID, state_machine::ENGINE_ID);
        let hooks = RcoreChartHooks::compile(&lowered.hooks)?;
        state_machine::instantiate_with(&input, &Values::new(), Box::new(hooks))
            .map_err(|error| error.to_string())
    }

    fn fmu(
        &self,
        participant: &Participant,
    ) -> Result<(BridgeComponent<ProcessTransport>, &CatalogFmu), String> {
        let name = participant
            .target
            .strip_prefix("catalog:")
            .ok_or_else(|| format!("fmu target {:?} must be catalog:NAME", participant.target))?;
        let entry = self
            .catalog
            .fmus
            .get(name)
            .ok_or_else(|| format!("the catalog has no FMU named {name}"))?;
        let python = self.python.as_deref().ok_or_else(|| {
            format!(
                "an fmu participant needs --fmu-python or {PYTHON_VARIABLE}: a Python with FMPy"
            )
        })?;
        let file = self.catalog_dir.join(&entry.file);
        if !file.is_file() {
            return Err(format!("{}: FMU file not found", file.display()));
        }
        let mut command = fmpy_command(python, &file, &participant.alias, NANOS_PER_TICK);
        for crossing in &entry.crossings {
            command.arg("--crossing").arg(format!(
                "{}:{}:{}",
                crossing.signal, crossing.below, crossing.indicator
            ));
        }
        let component = BridgeComponent::connect(ProcessTransport::spawn(command)?, &Values::new())
            .map_err(|error| error.to_string())?;
        Ok((component, entry))
    }

    pub(super) fn run(
        &self,
        model: &Model,
        out: Option<&Path>,
        json_output: bool,
    ) -> Result<bool, String> {
        let evaluator =
            Evaluator::new(model, EvalMode::ModelLevel).map_err(|error| error.to_string())?;
        let units = units();
        let mut components = Vec::new();
        let mut descriptors: Vec<Descriptor> = Vec::new();
        for participant in &self.binding.participants {
            let located = |error: String| {
                format!(
                    "{}:{}: {} {}: {error}",
                    self.source.display(),
                    participant.line,
                    participant.kind,
                    participant.alias
                )
            };
            let (component, declared) = match participant.kind.as_str() {
                "sysml" => (
                    Built::Other(
                        self.sysml(participant, model, &evaluator)
                            .map_err(located)?,
                    ),
                    None,
                ),
                "fmu" => {
                    let (mut component, entry) = self.fmu(participant).map_err(located)?;
                    // An FMU does not know the model it stands for; the
                    // catalog names the elements and the host finds their keys.
                    let keyed = |name: &String| -> Result<String, String> {
                        let element = evaluator
                            .resolve_target(name)
                            .and_then(|element| evaluator.identity(element))
                            .map_err(|error| error.to_string())?;
                        model
                            .lookup(&element)
                            .and_then(|object| {
                                intersect_view_host::element_key(
                                    object,
                                    &["declaredName".into(), "declaredShortName".into()],
                                    &[],
                                )
                                .ok()
                            })
                            .ok_or_else(|| format!("{name} has no element key"))
                    };
                    let variables = entry
                        .elements
                        .iter()
                        .map(|(variable, name)| Ok((variable.clone(), keyed(name)?)))
                        .collect::<Result<BTreeMap<_, _>, String>>()
                        .map_err(located)?;
                    let element = entry
                        .element
                        .as_ref()
                        .map(keyed)
                        .transpose()
                        .map_err(located)?;
                    component
                        .set_elements(element, &variables)
                        .map_err(|error| located(error.to_string()))?;
                    (Built::Fmu(Box::new(component)), Some(&entry.units))
                }
                other => {
                    return Err(located(format!(
                        "this host runs sysml and fmu participants, not {other}"
                    )));
                }
            };
            // The catalog may state a unit the component left out. It only
            // informs how the binding is resolved; a declared unit wins.
            let mut descriptor = component.describe().clone();
            for (variable, label) in declared.into_iter().flatten() {
                let unit = units
                    .get(label)
                    .ok_or_else(|| located(format!("catalog unit {label} is not known")))?;
                let target = descriptor
                    .variables
                    .iter_mut()
                    .find(|known| known.name == *variable)
                    .ok_or_else(|| located(format!("catalog names unknown variable {variable}")))?;
                match &target.unit {
                    None => target.unit = Some(unit.clone()),
                    Some(own) if own.label == *label => {}
                    Some(own) => {
                        return Err(located(format!(
                            "catalog unit {label} for {variable} conflicts with its own unit {}",
                            own.label
                        )));
                    }
                }
            }
            descriptors.push(descriptor);
            components.push(component);
        }
        let plan = self
            .binding
            .plan(
                &descriptors.iter().collect::<Vec<_>>(),
                &units,
                NANOS_PER_TICK,
                self.until_ms,
            )
            .map_err(|error| format!("{}: {error}", self.source.display()))?;
        // A crossing's level is fixed before the run, so it is given to the
        // FMU that watches for it now, before the coordinator initializes it.
        let mut ready: Vec<Box<dyn Component>> = Vec::new();
        for component in components {
            ready.push(match component {
                Built::Fmu(mut fmu) => {
                    let levels: Values = plan
                        .levels
                        .iter()
                        .filter(|level| level.parameter.component == fmu.describe().id)
                        .map(|level| (level.parameter.variable.clone(), level.value.into()))
                        .collect();
                    if !levels.is_empty() {
                        fmu.parameters(&levels)
                            .map_err(|error| format!("{}: {error}", self.source.display()))?;
                    }
                    fmu
                }
                Built::Other(component) => component,
            });
        }
        let trace = Coordinator::new(plan, ready)
            .and_then(Coordinator::run)
            .map_err(|error| format!("{}: {error}", self.source.display()))?;

        let text = serde_json::to_string(&trace).map_err(|error| error.to_string())?;
        if let Some(path) = out {
            fs::write(path, &text).map_err(|error| format!("{}: {error}", path.display()))?;
        }
        if json_output && out.is_none() {
            println!("{text}");
            return Ok(true);
        }
        println!(
            "{}: ran {} s with {} components, {} signals, {} entries",
            self.binding.name,
            self.until_ms as f64 / 1000.0,
            trace.components.len(),
            trace.signals.len(),
            trace.entries.len()
        );
        for entry in &trace.entries {
            let kind = match entry.kind {
                EntryKind::EventDelivered => "delivered",
                EntryKind::InputRejected => "rejected",
                EntryKind::EventEmitted => "recorded ",
                _ => continue,
            };
            let cause = entry.cause.as_ref();
            let link = if entry.kind == EntryKind::EventEmitted {
                "at"
            } else {
                "to"
            };
            println!(
                "  {:>9.3} s  {kind} {} {link} {}  rule {}  cause {}",
                entry.time as f64 / 1000.0,
                entry.label,
                entry.component.as_deref().unwrap_or("?"),
                cause.and_then(|cause| cause.rule.as_deref()).unwrap_or("-"),
                // The element key is not meant to be read; the engine's own
                // name for the cause is.
                cause
                    .and_then(|cause| cause.label.as_deref())
                    .unwrap_or("-"),
            );
        }
        if let Some(path) = out {
            println!("wrote {}", path.display());
        }
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn arguments(pairs: &[(&str, &str)]) -> Result<Arguments, String> {
        let mut arguments = Arguments::default();
        for (flag, value) in pairs {
            arguments.set(flag, (*value).into())?;
        }
        Ok(arguments)
    }

    fn written(name: &str, text: &str) -> Result<PathBuf, String> {
        let dir =
            std::env::temp_dir().join(format!("intersect-bind-{}-{name}", std::process::id()));
        fs::create_dir_all(&dir).map_err(|error| error.to_string())?;
        let path = dir.join("Test.bind");
        fs::write(&path, text).map_err(|error| error.to_string())?;
        Ok(path)
    }

    const BINDING: &str = "binding Test {\n    a is fmu \"catalog:A\"\n    every 1 s {\n        record a.x\n    }\n}\n";

    #[test]
    fn bind_needs_a_binding_and_a_horizon_once_each() -> Result<(), String> {
        assert!(arguments(&[("--binding", "x.bind")])?.validate().is_err());
        assert!(arguments(&[("--until", "70")])?.validate().is_err());
        arguments(&[("--binding", "x.bind"), ("--until", "70")])?.validate()?;
        assert!(arguments(&[("--until", "70"), ("--until", "80")]).is_err());
        assert!(arguments(&[("--catalog", "--until")]).is_err());
        Ok(())
    }

    #[test]
    fn a_binding_is_read_before_the_model_and_its_errors_name_the_file() -> Result<(), String> {
        let good = written("good", BINDING)?;
        let path = good.to_string_lossy().into_owned();
        let selected = load(&arguments(&[("--binding", &path), ("--until", "2.5")])?)?;
        assert_eq!(selected.until_ms, 2500);
        assert_eq!(selected.binding.participants.len(), 1);
        assert!(selected.catalog.fmus.is_empty());

        for until in ["soon", "0", "0.0001", "100000"] {
            let refused = load(&arguments(&[("--binding", &path), ("--until", until)])?);
            assert!(refused.is_err(), "{until}");
        }
        let bad = written("bad", &BINDING.replace("every 1 s", "sometimes"))?;
        let refused = load(&arguments(&[
            ("--binding", &bad.to_string_lossy()),
            ("--until", "1"),
        ])?)
        .err()
        .ok_or("the binding should be refused")?;
        assert!(refused.contains("Test.bind: line 3"), "{refused}");
        Ok(())
    }

    #[test]
    fn a_catalog_beside_the_binding_is_found_and_names_its_fmus() -> Result<(), String> {
        let binding = written("catalog", BINDING)?;
        let catalog = binding.with_file_name("catalog.json");
        fs::write(
            &catalog,
            r#"{"fmus": {"A": {"file": "A.fmu", "units": {"x": "1"},
                "crossings": [{"signal": "x", "below": "limit", "indicator": "low"}]}},
                "sysml": {"P::M": "m.sysml"}}"#,
        )
        .map_err(|error| error.to_string())?;
        let selected = load(&arguments(&[
            ("--binding", &binding.to_string_lossy()),
            ("--until", "1"),
        ])?)?;
        let entry = selected
            .catalog
            .fmus
            .get("A")
            .ok_or("A is in the catalog")?;
        assert_eq!(entry.file, PathBuf::from("A.fmu"));
        assert_eq!(entry.units.get("x").map(String::as_str), Some("1"));
        // The catalog says which output reports which crossing; the FMU cannot.
        let crossing = entry.crossings.first().ok_or("a crossing is declared")?;
        assert_eq!(
            (
                crossing.signal.as_str(),
                crossing.below.as_str(),
                crossing.indicator.as_str()
            ),
            ("x", "limit", "low")
        );
        assert_eq!(
            selected.catalog_dir,
            catalog.parent().unwrap_or(Path::new("."))
        );
        // Running it needs a Python with FMPy, and says so.
        let missing = Selected {
            python: None,
            ..selected
        };
        let participant = &missing.binding.participants[0];
        let error = missing
            .fmu(participant)
            .err()
            .ok_or("no Python was given")?;
        assert!(error.contains("--fmu-python"), "{error}");
        Ok(())
    }

    #[test]
    fn the_unit_table_gives_scales_and_dimensions_as_data() {
        let units = units();
        assert_eq!(units["%"].factor, Some(0.01));
        assert!(units["kW"].same_dimension(&units["W"]));
        assert!(!units["W"].same_dimension(&units["J"]));
        assert!(units["ms"].same_dimension(&units["s"]));
    }
}
