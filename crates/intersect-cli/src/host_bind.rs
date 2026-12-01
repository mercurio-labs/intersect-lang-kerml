//! Handwritten CLI host for a binding: resolve its participants to components
//! and run them under the Run coordinator.
//!
//! This is where opaque participant kinds get a meaning. `sysml` lowers a
//! linked state definition, or holds the valued attributes of any other
//! definition; `component` (or the older `fmu`) starts the FMPy runner on a
//! catalog entry. The units a binding or a descriptor names are supplied here
//! as data.
//!
//! A binding is read from a `.bind` file, or generated from the model: from a
//! part definition, or with a study from an analysis case definition. A
//! binding with a study is run once for each of its cases and judged.
//!
//! A trace can be run again: it carries the plan it was run from and what
//! each component was built from, so `rerun` builds the same components from
//! the model and catalog as they are now, runs the plan and says whether the
//! result is the same. A component that has changed since is refused.
use intersect_kerml_eval::{
    EvalMode, Evaluator, Model, binding_units::binding_units, state_hooks::RcoreChartHooks,
    state_lowering::ENGINE_ID,
};
use intersect_run::{
    binding_host::{self, Built, Catalog, CatalogFmu, Resolved},
    bridge::{BridgeComponent, ProcessTransport, fmpy_command},
    component::{Component, Values},
    compose::{Binding, Participant},
    constants,
    signal_trace::{EntryKind, SignalTrace},
    state_machine,
    study::{Case, CaseReport, Comparison, Verdict},
};
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
};

/// Every component and the plan count milliseconds.
const NANOS_PER_TICK: u64 = 1_000_000;
const PYTHON_VARIABLE: &str = "INTERSECT_FMPY_PYTHON";

/// What the command is asked to do with the binding.
#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub(super) enum Action {
    /// Run a binding and report what it requires.
    #[default]
    Run,
    /// Print the binding generated from the model.
    Compose,
    /// Run a study and fail unless every requirement passes.
    Verify,
    /// Run a trace's plan again and fail unless the result is the same.
    Rerun,
}

#[derive(Default)]
pub(super) struct Arguments {
    action: Action,
    binding: Option<PathBuf>,
    root: Option<String>,
    catalog: Option<PathBuf>,
    until: Option<String>,
    python: Option<PathBuf>,
    report: Option<PathBuf>,
    trace: Option<PathBuf>,
    tolerance: Option<String>,
}

impl Arguments {
    pub(super) fn for_action(action: Action) -> Self {
        Self {
            action,
            ..Self::default()
        }
    }

    pub(super) fn set(&mut self, flag: &str, value: String) -> Result<(), String> {
        if value.trim().is_empty() || value.starts_with("--") {
            return Err(format!("{flag} needs a value"));
        }
        let previous = match flag {
            "--binding" => self.binding.replace(value.into()).is_some(),
            "--root" => self.root.replace(value).is_some(),
            "--catalog" => self.catalog.replace(value.into()).is_some(),
            "--until" => self.until.replace(value).is_some(),
            "--fmu-python" => self.python.replace(value.into()).is_some(),
            "--report" => self.report.replace(value.into()).is_some(),
            "--recorded" => self.trace.replace(value.into()).is_some(),
            "--tolerance" => self.tolerance.replace(value).is_some(),
            _ => return Err(format!("unknown binding option {flag}")),
        };
        if previous {
            return Err(format!("{flag} may appear only once"));
        }
        Ok(())
    }

    pub(super) fn validate(&self) -> Result<(), String> {
        if self.action == Action::Rerun {
            return match (&self.trace, &self.binding, &self.root, &self.until) {
                (Some(_), None, None, None) => Ok(()),
                _ => Err(
                    "rerun takes --recorded TRACE.json, and nothing else says what to run".into(),
                ),
            };
        }
        if self.trace.is_some() || self.tolerance.is_some() {
            return Err("--recorded and --tolerance belong to the rerun command".into());
        }
        match (&self.binding, &self.root) {
            (Some(_), None) | (None, Some(_)) => Ok(()),
            _ => Err(
                "give either --binding FILE.bind or --root QNAME, the definition to generate one from"
                    .into(),
            ),
        }
    }
}

/// Where the binding comes from.
enum Source {
    File(PathBuf, Box<Binding>),
    /// The qualified name of a part or analysis case definition.
    Model(String),
    /// A trace whose plan is run again.
    Trace(PathBuf, Box<SignalTrace>),
}

pub(super) struct Selected {
    action: Action,
    source: Source,
    catalog: Catalog,
    catalog_dir: PathBuf,
    until_ms: Option<u64>,
    python: Option<PathBuf>,
    report: Option<PathBuf>,
    /// How far two numbers may differ, relative to their size, when a rerun
    /// is compared with its trace.
    tolerance: f64,
}

/// Read and parse everything that does not need the model, so a mistake in
/// the binding is reported before the library is loaded. A catalog is taken
/// from `--catalog`, or from `catalog.json` beside the binding or the first
/// model file.
pub(super) fn load(arguments: &Arguments, files: &[PathBuf]) -> Result<Selected, String> {
    let (source, beside) = match (&arguments.binding, &arguments.root) {
        _ if arguments.trace.is_some() => {
            let path = arguments.trace.clone().unwrap_or_default();
            let text = fs::read_to_string(&path)
                .map_err(|error| format!("{}: {error}", path.display()))?;
            let trace: SignalTrace = serde_json::from_str(&text)
                .map_err(|error| format!("{}: not a trace: {error}", path.display()))?;
            (
                Source::Trace(path, Box::new(trace)),
                files.first().and_then(|file| file.parent()),
            )
        }
        (Some(path), _) => {
            let text =
                fs::read_to_string(path).map_err(|error| format!("{}: {error}", path.display()))?;
            let binding =
                Binding::parse(&text).map_err(|error| format!("{}: {error}", path.display()))?;
            (Source::File(path.clone(), Box::new(binding)), path.parent())
        }
        (None, Some(root)) => (
            Source::Model(root.clone()),
            files.first().and_then(|file| file.parent()),
        ),
        (None, None) => return Err("missing binding file".into()),
    };
    let beside = beside.unwrap_or(Path::new(".")).join("catalog.json");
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
    let until_ms = match arguments.until.as_deref() {
        None => None,
        Some(until) => {
            let seconds: f64 = until
                .parse()
                .map_err(|_| format!("--until {until} is not a number of seconds"))?;
            let millis = seconds * 1000.0;
            if !(1.0..=86_400_000.0).contains(&millis) || millis.fract() != 0.0 {
                return Err("--until must be a whole number of milliseconds, up to one day".into());
            }
            Some(millis as u64)
        }
    };
    Ok(Selected {
        action: arguments.action,
        source,
        catalog,
        catalog_dir,
        until_ms,
        python: arguments
            .python
            .clone()
            .or_else(|| std::env::var_os(PYTHON_VARIABLE).map(PathBuf::from)),
        report: arguments.report.clone(),
        tolerance: match arguments.tolerance.as_deref() {
            None => 0.0,
            Some(text) => text
                .parse()
                .ok()
                .filter(|tolerance: &f64| (0.0..1.0).contains(tolerance))
                .ok_or_else(|| format!("--tolerance {text} is not a number from 0 up to 1"))?,
        },
    })
}

/// The key a diagram's symbol carries for a linked element, so a trace written
/// here can be shown on a diagram of the same model.
fn key(model: &Model, identity: &str) -> Option<String> {
    intersect_view_host::element_key(
        model.lookup(identity)?,
        &["declaredName".into(), "declaredShortName".into()],
        &[],
    )
    .ok()
}

/// The key of the element with a qualified name.
fn key_of(model: &Model, evaluator: &Evaluator<'_>, name: &str) -> Result<String, String> {
    let identity = evaluator
        .resolve_target(name)
        .and_then(|element| evaluator.identity(element))
        .map_err(|error| error.to_string())?;
    key(model, &identity).ok_or_else(|| format!("{name} has no element key"))
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

/// What the requirements showed, as a JUnit report: a test suite for each
/// case and a test for each requirement. A requirement the run did not settle
/// is a failure here, since a report that passes must mean every one held.
fn junit(name: &str, reports: &[CaseReport]) -> String {
    let mut text = String::from("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<testsuites>\n");
    for report in reports {
        let failures = report
            .requirements
            .iter()
            .filter(|result| result.verdict != Verdict::Pass)
            .count();
        text.push_str(&format!(
            "  <testsuite name=\"{}.{}\" tests=\"{}\" failures=\"{failures}\">\n",
            escape(name),
            escape(&report.case),
            report.requirements.len().max(1),
        ));
        if report.requirements.is_empty() {
            text.push_str("    <testcase name=\"ran\"/>\n");
        }
        for result in &report.requirements {
            let said = statement(result);
            text.push_str(&format!(
                "    <testcase classname=\"{}\" name=\"{}\"",
                escape(&result.id),
                escape(&said)
            ));
            match result.verdict {
                Verdict::Pass => text.push_str("/>\n"),
                verdict => text.push_str(&format!(
                    ">\n      <failure message=\"{}\"/>\n    </testcase>\n",
                    escape(&format!(
                        "{}: {said}, found {}",
                        if verdict == Verdict::Fail {
                            "failed"
                        } else {
                            "not settled by this run"
                        },
                        found(result.value, result.unit.as_deref())
                    ))
                )),
            }
        }
        text.push_str("  </testsuite>\n");
    }
    text.push_str("</testsuites>\n");
    text
}

fn found(value: Option<f64>, unit: Option<&str>) -> String {
    match (value, unit) {
        (Some(value), Some(unit)) if unit != "1" => format!("{value} {unit}"),
        (Some(value), _) => value.to_string(),
        (None, _) => "no value".into(),
    }
}

fn statement(result: &intersect_run::study::RequirementResult) -> String {
    format!(
        "{} {} {}",
        result.measure,
        match result.comparison {
            Comparison::AtLeast => "at least",
            Comparison::AtMost => "at most",
        },
        found(Some(result.limit), result.unit.as_deref())
    )
}

impl Selected {
    fn sysml(
        &self,
        participant: &Participant,
        stands_for: Option<&String>,
        parameters: &Values,
        model: &Model,
        evaluator: &Evaluator<'_>,
    ) -> Result<Box<dyn Component>, String> {
        let definition = evaluator
            .resolve_target(&participant.target)
            .map_err(|error| error.to_string())?;
        let keyed = |identity: &str| key(model, identity);
        if !evaluator
            .is_state_definition(definition)
            .map_err(|error| error.to_string())?
        {
            let values = evaluator
                .lower_fixed_values(definition)
                .map_err(|error| error.to_string())?;
            let mut input = values.constants_input(&participant.alias, NANOS_PER_TICK, keyed);
            if let Some(element) = stands_for {
                input["element"] = element.as_str().into();
            }
            return constants::instantiate(&input, parameters).map_err(|error| error.to_string());
        }
        let lowered = evaluator
            .lower_state_definition(definition)
            .map_err(|error| error.to_string())?;
        // By default a machine stands for its definition. A binding that runs
        // one usage of it says which, and the `state` signal follows.
        let mut input = lowered.chart_input(&participant.alias, NANOS_PER_TICK, keyed);
        if let Some(element) = stands_for {
            input["element"] = element.as_str().into();
        }
        debug_assert_eq!(ENGINE_ID, state_machine::ENGINE_ID);
        let hooks = RcoreChartHooks::compile(&lowered.hooks)?;
        state_machine::instantiate_with(&input, parameters, Box::new(hooks))
            .map_err(|error| error.to_string())
    }

    fn component(
        &self,
        participant: &Participant,
        parameters: &Values,
    ) -> Result<(BridgeComponent<ProcessTransport>, &CatalogFmu), String> {
        let entry = self.catalog.fmu(&participant.target)?;
        if let Some(engine) = &entry.engine
            && !matches!(engine.as_str(), "fmi.cs@2" | "fmi.cs@3")
        {
            return Err(format!(
                "this host runs fmi.cs@2 and fmi.cs@3 components, not {engine}"
            ));
        }
        let python = self.python.as_deref().ok_or_else(|| {
            format!("a component needs --fmu-python or {PYTHON_VARIABLE}: a Python with FMPy")
        })?;
        let file = self.catalog_dir.join(&entry.file);
        if !file.is_file() {
            // An FMU is built, and is rarely kept with a project.
            let hint = entry
                .build
                .as_deref()
                .map_or(String::new(), |build| format!(". To build it: {build}"));
            return Err(format!("{}: FMU file not found{hint}", file.display()));
        }
        let mut command = fmpy_command(python, &file, &participant.alias, NANOS_PER_TICK);
        command.args(entry.bridge_arguments());
        let component = BridgeComponent::connect(ProcessTransport::spawn(command)?, parameters)
            .map_err(|error| error.to_string())?;
        if let Some(engine) = &entry.engine
            && *engine != component.describe().kind
        {
            return Err(format!(
                "the catalog says {engine}, and {} is a {} component",
                entry.file,
                component.describe().kind
            ));
        }
        Ok((component, entry))
    }

    /// Build every participant for one case. `names` holds the model element
    /// each participant stands for as written, and `binding` the same as keys.
    fn participants(
        &self,
        binding: &Binding,
        names: &[Option<String>],
        case: &Case,
        label: &str,
        model: &Model,
        evaluator: &Evaluator<'_>,
    ) -> Result<Vec<Resolved<ProcessTransport>>, String> {
        let mut participants = Vec::new();
        for (participant, name) in binding.participants.iter().zip(names) {
            let located = |error: String| {
                format!(
                    "{label}:{}: {} {}: {error}",
                    participant.line, participant.kind, participant.alias
                )
            };
            let parameters = case.parameters(&participant.alias);
            participants.push(match participant.kind.as_str() {
                "sysml" => Resolved {
                    component: Built::Other(
                        self.sysml(
                            participant,
                            participant.element.as_ref(),
                            &parameters,
                            model,
                            evaluator,
                        )
                        .map_err(located)?,
                    ),
                    units: BTreeMap::new(),
                },
                kind if Catalog::resolves(kind) => {
                    let (mut component, entry) =
                        self.component(participant, &parameters).map_err(located)?;
                    // A component built from a file does not know the model it
                    // stands for. The binding says which element, and each of
                    // its variables is matched by name to a feature of it.
                    let mut variables = BTreeMap::new();
                    if let Some(name) = name {
                        let element = evaluator
                            .resolve_target(name)
                            .map_err(|error| located(error.to_string()))?;
                        for variable in &component.describe().variables {
                            let feature = evaluator
                                .feature_named(element, &variable.name)
                                .and_then(|feature| {
                                    feature.map(|id| evaluator.identity(id)).transpose()
                                })
                                .map_err(|error| located(error.to_string()))?;
                            if let Some(found) = feature.and_then(|identity| key(model, &identity))
                            {
                                variables.insert(variable.name.clone(), found);
                            }
                        }
                    }
                    component
                        .set_elements(participant.element.clone(), &variables)
                        .map_err(|error| located(error.to_string()))?;
                    Resolved {
                        component: Built::Bridged(Box::new(component)),
                        units: entry.units.clone(),
                    }
                }
                other => {
                    return Err(located(format!(
                        "this host runs sysml and component participants, not {other}"
                    )));
                }
            });
        }
        Ok(participants)
    }

    /// Build the components a trace names, run its plan again and say
    /// whether the result is the trace.
    fn rerun(
        &self,
        path: &Path,
        trace: &SignalTrace,
        model: &Model,
        evaluator: &Evaluator<'_>,
        out: Option<&Path>,
        json_output: bool,
    ) -> Result<bool, String> {
        let label = path.display().to_string();
        let located = |error: String| format!("{label}: {error}");
        let plan = binding_host::locked_plan(trace).map_err(|error| located(error.to_string()))?;
        if plan.sources.is_empty() {
            return Err(located(
                "the trace does not say what its components were built from; run its binding again to get a trace that can be rerun".into(),
            ));
        }
        let mut participants = Vec::new();
        for recorded in &trace.components {
            let source = plan.sources.get(&recorded.id).ok_or_else(|| {
                located(format!(
                    "the trace does not say what {} was built from",
                    recorded.id
                ))
            })?;
            let participant = Participant {
                alias: recorded.id.clone(),
                kind: source.kind.clone(),
                target: source.target.clone(),
                element: recorded.element.clone(),
                line: 0,
            };
            let named =
                |error: String| located(format!("{} {}: {error}", source.kind, recorded.id));
            participants.push(match source.kind.as_str() {
                "sysml" => Resolved {
                    component: Built::Other(
                        self.sysml(
                            &participant,
                            recorded.element.as_ref(),
                            &source.parameters,
                            model,
                            evaluator,
                        )
                        .map_err(named)?,
                    ),
                    units: BTreeMap::new(),
                },
                kind if Catalog::resolves(kind) => {
                    let (mut component, entry) = self
                        .component(&participant, &source.parameters)
                        .map_err(named)?;
                    // The trace says which element each recorded variable
                    // stood for; that is all of them a trace can show.
                    let variables = trace
                        .signals
                        .iter()
                        .filter(|signal| signal.component == recorded.id)
                        .filter_map(|signal| {
                            Some((signal.variable.clone(), signal.element.clone()?))
                        })
                        .collect();
                    component
                        .set_elements(recorded.element.clone(), &variables)
                        .map_err(|error| named(error.to_string()))?;
                    Resolved {
                        component: Built::Bridged(Box::new(component)),
                        units: entry.units.clone(),
                    }
                }
                other => {
                    return Err(named(format!(
                        "this host runs sysml and component participants, not {other}"
                    )));
                }
            });
        }
        let again = binding_host::run_plan(plan, participants)
            .map_err(|error| located(error.to_string()))?;
        if let Some(path) = out {
            let text = serde_json::to_string(&again).map_err(|error| error.to_string())?;
            fs::write(path, text).map_err(|error| format!("{}: {error}", path.display()))?;
        }
        let difference = trace.difference(&again, self.tolerance);
        if json_output {
            println!(
                "{}",
                serde_json::json!({
                    "trace": label,
                    "reproduced": difference.is_none(),
                    "entries": again.entries.len(),
                    "difference": difference,
                })
            );
        } else {
            match &difference {
                None => println!(
                    "{label}: reproduced: {} components, {} signals, {} entries{}",
                    again.components.len(),
                    again.signals.len(),
                    again.entries.len(),
                    if self.tolerance > 0.0 {
                        format!(", within {}", self.tolerance)
                    } else {
                        ", exactly".into()
                    }
                ),
                Some(difference) => println!("{label}: NOT reproduced: {difference}"),
            }
            if let Some(path) = out {
                println!("wrote {}", path.display());
            }
        }
        Ok(difference.is_none())
    }

    pub(super) fn run(
        &self,
        model: &Model,
        out: Option<&Path>,
        json_output: bool,
    ) -> Result<bool, String> {
        let evaluator =
            Evaluator::new(model, EvalMode::ModelLevel).map_err(|error| error.to_string())?;
        let (label, mut binding) = match &self.source {
            Source::Trace(path, trace) => {
                return self.rerun(path, trace, model, &evaluator, out, json_output);
            }
            Source::File(path, binding) => (path.display().to_string(), (**binding).clone()),
            Source::Model(root) => {
                let binding = evaluator
                    .resolve_target(root)
                    .and_then(|root| evaluator.compose(root))
                    .map_err(|error| format!("{root}: {error}"))?;
                (format!("{}.bind", binding.name), binding)
            }
        };
        if self.action == Action::Compose {
            let text = binding.to_string();
            match out {
                Some(path) => {
                    fs::write(path, &text)
                        .map_err(|error| format!("{}: {error}", path.display()))?;
                    println!("wrote {}", path.display());
                }
                None => print!("{text}"),
            }
            return Ok(true);
        }
        let units = binding_units();
        // Names are kept for matching variables; the binding carries keys on.
        let names = binding
            .participants
            .iter()
            .map(|participant| participant.element.clone())
            .collect::<Vec<_>>();
        binding
            .resolve_elements(|name| key_of(model, &evaluator, name))
            .map_err(|error| format!("{label}: {error}"))?;
        let stated = binding
            .until(&units, NANOS_PER_TICK)
            .map_err(|error| format!("{label}: {error}"))?;
        let until = self.until_ms.or(stated).ok_or_else(|| {
            format!("{label}: give --until SECONDS, or state `run until` in the binding")
        })?;
        // A binding with no cases is one run under its own name.
        let whole = [Case {
            name: binding.name.clone(),
            overrides: Vec::new(),
            line: 0,
        }];
        let cases = if binding.study.cases.is_empty() {
            &whole[..]
        } else {
            &binding.study.cases[..]
        };
        let several = cases.len() > 1;
        let mut reports = Vec::new();
        for case in cases {
            let participants =
                self.participants(&binding, &names, case, &label, model, &evaluator)?;
            let located = |error: String| format!("{label}: {error}");
            let descriptors = binding_host::descriptors(&participants, &units)
                .map_err(|error| located(error.to_string()))?;
            let study = binding
                .study
                .resolve(
                    &binding.name,
                    &descriptors.iter().collect::<Vec<_>>(),
                    &units,
                    NANOS_PER_TICK,
                )
                .map_err(|error| located(error.to_string()))?;
            let trace =
                binding_host::run(&binding, participants, &units, NANOS_PER_TICK, until, case)
                    .map_err(|error| located(error.to_string()))?;
            let report = study.judge(&case.name, &trace);

            let text = serde_json::to_string(&trace).map_err(|error| error.to_string())?;
            // With several cases each trace is written beside the name given.
            let written = out.map(|path| {
                if several {
                    let stem = path
                        .file_stem()
                        .and_then(|stem| stem.to_str())
                        .unwrap_or("trace");
                    let stem = stem.strip_suffix(".trace").unwrap_or(stem);
                    path.with_file_name(format!("{stem}-{}.trace.json", case.name))
                } else {
                    path.to_path_buf()
                }
            });
            if let Some(path) = &written {
                if let Some(parent) = path
                    .parent()
                    .filter(|parent| !parent.as_os_str().is_empty())
                {
                    fs::create_dir_all(parent)
                        .map_err(|error| format!("{}: {error}", parent.display()))?;
                }
                fs::write(path, &text).map_err(|error| format!("{}: {error}", path.display()))?;
            }
            if !json_output {
                println!(
                    "{}{}: ran {} s with {} components, {} signals, {} entries",
                    binding.name,
                    if several {
                        format!(" [{}]", case.name)
                    } else {
                        String::new()
                    },
                    until as f64 / 1000.0,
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
                        // The element key is not meant to be read; the engine's
                        // own name for the cause is.
                        cause
                            .and_then(|cause| cause.label.as_deref())
                            .unwrap_or("-"),
                    );
                }
                for measure in &report.measures {
                    println!(
                        "  measure {} is {}",
                        measure.name,
                        found(measure.value, measure.unit.as_deref())
                    );
                }
                for result in &report.requirements {
                    println!(
                        "  {} {}, found {}",
                        match result.verdict {
                            Verdict::Pass => "pass   ",
                            Verdict::Fail => "FAIL   ",
                            Verdict::Unknown => "unknown",
                        },
                        statement(result),
                        found(result.value, result.unit.as_deref())
                    );
                }
                if let Some(path) = &written {
                    println!("wrote {}", path.display());
                }
            } else if out.is_none() && binding.study.requirements.is_empty() && !several {
                println!("{text}");
            }
            reports.push(report);
        }
        let judged = !binding.study.requirements.is_empty();
        if json_output && (judged || several) {
            println!(
                "{}",
                serde_json::to_string(&reports).map_err(|error| error.to_string())?
            );
        }
        if let Some(path) = &self.report {
            let text = if path.extension().is_some_and(|extension| extension == "xml") {
                junit(&binding.name, &reports)
            } else {
                serde_json::to_string_pretty(&reports).map_err(|error| error.to_string())?
            };
            fs::write(path, text).map_err(|error| format!("{}: {error}", path.display()))?;
            if !json_output {
                println!("wrote {}", path.display());
            }
        }
        if self.action == Action::Verify && !judged {
            return Err(format!(
                "{label}: there is nothing to verify: no requirement is stated"
            ));
        }
        // A failed requirement fails the command. `verify` also fails on one
        // the run did not settle, since passing must mean every one held.
        let strict = self.action == Action::Verify;
        Ok(reports.iter().all(|report| match report.verdict {
            Verdict::Pass => true,
            Verdict::Unknown => !strict,
            Verdict::Fail => false,
        }))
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

    const BINDING: &str = "binding Test {\n    a is component \"catalog:A\"\n    every 1 s {\n    }\n    record a.x\n}\n";

    #[test]
    fn a_binding_comes_from_a_file_or_from_the_model_and_not_both() -> Result<(), String> {
        arguments(&[("--binding", "x.bind")])?.validate()?;
        arguments(&[("--root", "P::Station")])?.validate()?;
        assert!(arguments(&[])?.validate().is_err());
        assert!(
            arguments(&[("--binding", "x.bind"), ("--root", "P::S")])?
                .validate()
                .is_err()
        );
        // A rerun is told which trace, and nothing else about what to run.
        let rerun = |pairs: &[(&str, &str)]| -> Result<(), String> {
            let mut arguments = Arguments::for_action(Action::Rerun);
            for (flag, value) in pairs {
                arguments.set(flag, (*value).into())?;
            }
            arguments.validate()
        };
        rerun(&[("--recorded", "run.trace.json"), ("--tolerance", "1e-9")])?;
        assert!(rerun(&[]).is_err());
        assert!(rerun(&[("--recorded", "t.json"), ("--root", "P::S")]).is_err());
        assert!(rerun(&[("--recorded", "t.json"), ("--until", "70")]).is_err());
        assert!(
            arguments(&[("--binding", "x.bind"), ("--recorded", "t.json")])?
                .validate()
                .is_err()
        );
        assert!(arguments(&[("--until", "70"), ("--until", "80")]).is_err());
        assert!(arguments(&[("--catalog", "--until")]).is_err());
        Ok(())
    }

    #[test]
    fn a_binding_is_read_before_the_model_and_its_errors_name_the_file() -> Result<(), String> {
        let good = written("good", BINDING)?;
        let path = good.to_string_lossy().into_owned();
        let selected = load(
            &arguments(&[("--binding", &path), ("--until", "2.5")])?,
            &[],
        )?;
        assert_eq!(selected.until_ms, Some(2500));
        assert!(selected.catalog.fmus.is_empty());
        // The duration may also come from the binding.
        assert_eq!(
            load(&arguments(&[("--binding", &path)])?, &[])?.until_ms,
            None
        );

        for until in ["soon", "0", "0.0001", "100000"] {
            let refused = load(
                &arguments(&[("--binding", &path), ("--until", until)])?,
                &[],
            );
            assert!(refused.is_err(), "{until}");
        }
        let bad = written("bad", &BINDING.replace("every 1 s", "sometimes"))?;
        let refused = load(&arguments(&[("--binding", &bad.to_string_lossy())])?, &[])
            .err()
            .ok_or("the binding should be refused")?;
        assert!(refused.contains("Test.bind: line 3"), "{refused}");
        Ok(())
    }

    #[test]
    fn a_catalog_beside_the_binding_or_the_model_names_its_components() -> Result<(), String> {
        let binding = written("catalog", BINDING)?;
        let catalog = binding.with_file_name("catalog.json");
        fs::write(
            &catalog,
            r#"{"components": {"A": {"engine": "fmi.cs@3", "file": "A.fmu", "units": {"x": "1"},
                "crossings": [{"signal": "x", "below": "limit", "indicator": "low"}]}},
                "fmus": {"B": {"file": "B.fmu"}}}"#,
        )
        .map_err(|error| error.to_string())?;
        let selected = load(
            &arguments(&[("--binding", &binding.to_string_lossy())])?,
            &[],
        )?;
        let entry = selected.catalog.fmu("catalog:A")?;
        assert_eq!(
            (entry.file.as_str(), entry.engine.as_deref()),
            ("A.fmu", Some("fmi.cs@3"))
        );
        assert_eq!(entry.bridge_arguments(), ["--crossing", "x:limit:low"]);
        assert_eq!(selected.catalog.fmu("catalog:B")?.file, "B.fmu");
        assert_eq!(
            selected.catalog_dir,
            catalog.parent().unwrap_or(Path::new("."))
        );
        // Generated from the model, the catalog is looked for beside the model.
        let model = binding.with_file_name("model.sysml");
        let generated = load(&arguments(&[("--root", "P::Station")])?, &[model])?;
        assert!(generated.catalog.fmu("catalog:A").is_ok());
        // Running it needs a Python with FMPy, and says so.
        let missing = Selected {
            python: None,
            ..selected
        };
        let Source::File(_, read) = &missing.source else {
            return Err("read from a file".into());
        };
        let error = missing
            .component(&read.participants[0], &Values::new())
            .err()
            .ok_or("no Python was given")?;
        assert!(error.contains("--fmu-python"), "{error}");
        Ok(())
    }

    #[test]
    fn a_trace_to_rerun_is_read_before_the_model() -> Result<(), String> {
        let dir = written("rerun", BINDING)?;
        let trace = dir.with_file_name("old.trace.json");
        fs::write(
            &trace,
            r#"{"format":"intersect.run.trace.v2","clock":{"nanosPerTick":1000000},
                "components":[],"signals":[],"entries":[]}"#,
        )
        .map_err(|error| error.to_string())?;
        let mut arguments = Arguments::for_action(Action::Rerun);
        arguments.set("--recorded", trace.to_string_lossy().into_owned())?;
        arguments.set("--tolerance", "1e-9".into())?;
        let selected = load(&arguments, &[])?;
        assert_eq!(selected.tolerance, 1e-9);
        // A trace that carries no plan cannot be run again, and says so.
        let Source::Trace(_, read) = &selected.source else {
            return Err("read from a trace".into());
        };
        let refused = binding_host::locked_plan(read)
            .err()
            .ok_or("no plan to run")?;
        assert!(refused.to_string().contains("does not carry the plan"));
        arguments.tolerance = Some("2".into());
        assert!(load(&arguments, &[]).is_err());
        fs::write(&trace, "{}").map_err(|error| error.to_string())?;
        arguments.tolerance = None;
        let unread = load(&arguments, &[]).err().ok_or("not a trace")?;
        assert!(unread.contains("not a trace"), "{unread}");
        Ok(())
    }

    #[test]
    fn a_report_for_ci_fails_what_did_not_pass() {
        use intersect_run::study::RequirementResult;
        let result = |verdict, value| RequirementResult {
            id: "Study.bind:24".into(),
            measure: "reserveSeconds".into(),
            comparison: Comparison::AtLeast,
            limit: 300.0,
            value,
            unit: Some("s".into()),
            verdict,
            element: None,
        };
        let case = |name: &str, verdict, value| CaseReport {
            case: name.into(),
            measures: Vec::new(),
            requirements: vec![result(verdict, value)],
            verdict,
        };
        let report = junit(
            "Study",
            &[
                case("baseline", Verdict::Fail, Some(242.5)),
                case("early", Verdict::Pass, Some(317.5)),
                case("short <run>", Verdict::Unknown, None),
            ],
        );
        assert!(report.contains("<testsuite name=\"Study.baseline\" tests=\"1\" failures=\"1\">"));
        assert!(report.contains("failed: reserveSeconds at least 300 s, found 242.5 s"));
        assert!(report.contains("<testsuite name=\"Study.early\" tests=\"1\" failures=\"0\">"));
        // A requirement the run did not settle is a failure, and names are escaped.
        assert!(
            report.contains(
                "<testsuite name=\"Study.short &lt;run&gt;\" tests=\"1\" failures=\"1\">"
            )
        );
        assert!(
            report
                .contains("not settled by this run: reserveSeconds at least 300 s, found no value")
        );
    }

    #[test]
    fn the_unit_table_gives_scales_and_dimensions_as_data() {
        let units = binding_units();
        assert_eq!(units["%"].factor, Some(0.01));
        assert!(units["kW"].same_dimension(&units["W"]));
        assert!(!units["W"].same_dimension(&units["J"]));
        assert!(units["ms"].same_dimension(&units["s"]));
    }
}
