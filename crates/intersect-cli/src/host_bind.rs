//! Handwritten CLI client of the run host for a binding.
//!
//! The run host decides everything about a run: what a participant kind
//! means, which catalog a binding uses, how long it runs and what its
//! requirements showed. This file reads the files a person named, asks
//! `engine/prepare` and `engine/run`, prints the answers, and starts the FMPy
//! runner when the run host asks for a component it cannot run itself.
//!
//! A binding is read from a `.bind` file, or generated from the model: from a
//! part definition, or with a study from an analysis case definition. A
//! binding with a study is run once for each of its cases and judged.
//!
//! A trace can be run again: it carries the plan it was run from and what
//! each component was built from, so `rerun` has the same components built
//! from the model and catalog as they are now, runs the plan and says whether
//! the result is the same.
use super::client;
use intersect_run::{
    binding_host::Catalog,
    bridge::{ProcessTransport, Transport, fmpy_command},
    compose::Binding,
    signal_trace::SignalTrace,
};
use intersect_sysml_run_host::Outside;
use serde_json::{Value, json};
use std::{
    cell::{Cell, RefCell},
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    rc::Rc,
};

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

    /// The Python with FMPy that `--fmu-python` names.
    pub(super) fn python(&self) -> Option<&Path> {
        self.python.as_deref()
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

/// The FMPy runner as the run host reaches it: one process a component.
struct Fmpy {
    python: Option<PathBuf>,
    running: RefCell<BTreeMap<u64, ProcessTransport>>,
    started: Cell<u64>,
}

/// What runs FMUs for a host opened here: the Python `--fmu-python` names,
/// or else the one the environment does.
pub(super) fn runner(python: Option<&Path>) -> Rc<dyn Outside> {
    Rc::new(Fmpy {
        python: python
            .map(Path::to_path_buf)
            .or_else(|| std::env::var_os(PYTHON_VARIABLE).map(PathBuf::from)),
        running: RefCell::default(),
        started: Cell::new(0),
    })
}

impl Outside for Fmpy {
    fn start(&self, component: &Value) -> Result<u64, String> {
        let python = self.python.as_deref().ok_or_else(|| {
            format!("a component needs --fmu-python or {PYTHON_VARIABLE}: a Python with FMPy")
        })?;
        let text = |field: &str| {
            component[field]
                .as_str()
                .ok_or_else(|| format!("the component to start has no {field}"))
        };
        // The catalog's file is named as this command named it to the host.
        let file = Path::new(text("catalog")?)
            .parent()
            .unwrap_or(Path::new("."))
            .join(text("file")?);
        if !file.is_file() {
            // An FMU is built, and is rarely kept with a project.
            let hint = component["build"]
                .as_str()
                .map_or(String::new(), |build| format!(". To build it: {build}"));
            return Err(format!("{}: FMU file not found{hint}", file.display()));
        }
        let ticks = component["nanosPerTick"]
            .as_u64()
            .ok_or("the component to start has no nanosPerTick")?;
        let mut command = fmpy_command(python, &file, text("id")?, ticks);
        command.args(
            component["arguments"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str),
        );
        let session = self.started.get() + 1;
        self.started.set(session);
        self.running
            .borrow_mut()
            .insert(session, ProcessTransport::spawn(command)?);
        Ok(session)
    }

    fn call(&self, session: u64, request: &Value) -> Result<Value, String> {
        self.running
            .borrow_mut()
            .get_mut(&session)
            .ok_or("the component is no longer running")?
            .call(request)
    }

    fn stop(&self, session: u64) {
        self.running.borrow_mut().remove(&session);
    }
}

/// What is to be run.
enum Source {
    /// A binding's file: the path as given, and its text.
    File(PathBuf, String),
    /// The qualified name of a part or analysis case definition.
    Model(String),
    /// A trace whose plan is run again: the path as given, and the trace.
    Trace(PathBuf, Value),
}

/// Everything read before the model is.
struct Selected {
    source: Source,
    /// Where the binding is, or for one with no file a file of the model: the
    /// search for a catalog starts in its folder. Named as the host is told.
    place: String,
    /// The catalog `--catalog` names, or the nearest `catalog.json` in the
    /// folder of `place` or above it: its name and text.
    catalog: Option<(String, String)>,
    /// Whether `--catalog` chose it.
    named: bool,
    until_ms: Option<u64>,
    /// How far two numbers may differ, relative to their size, when a rerun
    /// is compared with its trace.
    tolerance: Option<f64>,
}

/// The name the host is told for a file: its whole path, with `/` between
/// folders.
fn name(path: &Path) -> Result<String, String> {
    let whole =
        std::path::absolute(path).map_err(|error| format!("{}: {error}", path.display()))?;
    Ok(whole.to_string_lossy().replace('\\', "/"))
}

fn text_of(path: &Path) -> Result<String, String> {
    fs::read_to_string(path).map_err(|error| format!("{}: {error}", path.display()))
}

/// Read and check everything that does not need the model, so a mistake in
/// the binding is reported before the pack is loaded.
fn load(arguments: &Arguments, files: &[PathBuf]) -> Result<Selected, String> {
    // A binding generated from the model, and a trace, are beside the model.
    let beside_model = || {
        let first = files.first().map_or(Path::new("."), PathBuf::as_path);
        if first.is_dir() {
            first.join("model")
        } else {
            first.to_path_buf()
        }
    };
    let (source, place) = match (&arguments.trace, &arguments.binding, &arguments.root) {
        (Some(path), _, _) => {
            let text = text_of(path)?;
            serde_json::from_str::<SignalTrace>(&text)
                .map_err(|error| format!("{}: not a trace: {error}", path.display()))?;
            let trace = serde_json::from_str(&text).map_err(|error| error.to_string())?;
            (Source::Trace(path.clone(), trace), beside_model())
        }
        (None, Some(path), _) => {
            let text = text_of(path)?;
            Binding::parse(&text).map_err(|error| format!("{}: {error}", path.display()))?;
            (Source::File(path.clone(), text), path.clone())
        }
        (None, None, Some(root)) => (Source::Model(root.clone()), beside_model()),
        (None, None, None) => return Err("missing binding file".into()),
    };
    let nearest = || {
        let place = std::path::absolute(&place).ok()?;
        place
            .ancestors()
            .skip(1)
            .map(|folder| folder.join("catalog.json"))
            .find(|catalog| catalog.is_file())
    };
    let catalog = match arguments.catalog.clone().or_else(nearest) {
        None => None,
        Some(path) => {
            let text = text_of(&path)?;
            serde_json::from_str::<Catalog>(&text)
                .map_err(|error| format!("{}: {error}", path.display()))?;
            Some((name(&path)?, text))
        }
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
        source,
        place: name(&place)?,
        catalog,
        named: arguments.catalog.is_some(),
        until_ms,
        tolerance: match arguments.tolerance.as_deref() {
            None => None,
            Some(text) => Some(
                text.parse()
                    .ok()
                    .filter(|tolerance: &f64| (0.0..1.0).contains(tolerance))
                    .ok_or_else(|| format!("--tolerance {text} is not a number from 0 up to 1"))?,
            ),
        },
    })
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

fn word<'a>(value: &'a Value, field: &str) -> &'a str {
    value[field].as_str().unwrap_or_default()
}

fn list<'a>(value: &'a Value, field: &str) -> &'a [Value] {
    value[field].as_array().map_or(&[], Vec::as_slice)
}

/// What the requirements showed, as a JUnit report: a test suite for each
/// case and a test for each requirement. A requirement the run did not settle
/// is a failure here, since a report that passes must mean every one held.
fn junit(name: &str, reports: &[Value]) -> String {
    let mut text = String::from("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<testsuites>\n");
    for report in reports {
        let requirements = list(report, "requirements");
        let failures = requirements
            .iter()
            .filter(|result| result["verdict"] != "pass")
            .count();
        text.push_str(&format!(
            "  <testsuite name=\"{}.{}\" tests=\"{}\" failures=\"{failures}\">\n",
            escape(name),
            escape(word(report, "case")),
            requirements.len().max(1),
        ));
        if requirements.is_empty() {
            text.push_str("    <testcase name=\"ran\"/>\n");
        }
        for result in requirements {
            let said = statement(result);
            text.push_str(&format!(
                "    <testcase classname=\"{}\" name=\"{}\"",
                escape(word(result, "id")),
                escape(&said)
            ));
            match word(result, "verdict") {
                "pass" => text.push_str("/>\n"),
                verdict => text.push_str(&format!(
                    ">\n      <failure message=\"{}\"/>\n    </testcase>\n",
                    escape(&format!(
                        "{}: {said}, found {}",
                        if verdict == "fail" {
                            "failed"
                        } else {
                            "not settled by this run"
                        },
                        found(&result["value"], &result["unit"])
                    ))
                )),
            }
        }
        text.push_str("  </testsuite>\n");
    }
    text.push_str("</testsuites>\n");
    text
}

fn found(value: &Value, unit: &Value) -> String {
    match (value.as_f64(), unit.as_str()) {
        (Some(value), Some(unit)) if unit != "1" => format!("{value} {unit}"),
        (Some(value), _) => value.to_string(),
        (None, _) => "no value".into(),
    }
}

fn statement(result: &Value) -> String {
    format!(
        "{} {} {}",
        word(result, "measure"),
        if result["comparison"] == "atLeast" {
            "at least"
        } else {
            "at most"
        },
        found(&result["limit"], &result["unit"])
    )
}

/// A trace as the Run library writes it.
fn written_trace(trace: &Value) -> Result<String, String> {
    let trace: SignalTrace =
        serde_json::from_value(trace.clone()).map_err(|error| error.to_string())?;
    serde_json::to_string(&trace).map_err(|error| error.to_string())
}

fn write(path: &Path, text: &str) -> Result<(), String> {
    if let Some(parent) = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
    {
        fs::create_dir_all(parent).map_err(|error| format!("{}: {error}", parent.display()))?;
    }
    fs::write(path, text).map_err(|error| format!("{}: {error}", path.display()))
}

/// Run one of the binding commands. `Ok(false)` when the model has
/// diagnostics, a requirement failed, or a rerun was not reproduced.
pub(super) fn run(arguments: &Arguments, options: &super::Options) -> Result<bool, String> {
    let selected = load(arguments, &options.files)?;
    let (out, json_output) = (options.out.as_deref(), options.json);
    let print = |text: &str| -> Result<(), String> {
        match out {
            Some(path) => {
                write(path, text)?;
                println!("wrote {}", path.display());
            }
            None => print!("{text}"),
        }
        Ok(())
    };
    // A binding's own file is printed as it reads, which needs no model.
    if let (Action::Compose, Source::File(_, text)) = (arguments.action, &selected.source) {
        let binding = Binding::parse(text).map_err(|error| error.to_string())?;
        print(&binding.to_string())?;
        return Ok(true);
    }
    let mut analysed = client::analysed(options)?;
    if !analysed.printed(json_output) {
        return Ok(false);
    }
    if let (Action::Compose, Source::Model(root)) = (arguments.action, &selected.source) {
        let composed = analysed
            .ask("execution/compose", json!({"target": root}))
            .map_err(|error| format!("{root}: {error}"))?;
        print(word(&composed, "text"))?;
        return Ok(true);
    }
    let mut params = json!({"path": selected.place});
    match (&selected.catalog, selected.named) {
        (Some((name, text)), true) => params["catalog"] = json!({"path": name, "text": text}),
        (Some((name, text)), false) => params["catalogs"] = json!({name: text}),
        (None, _) => {}
    }
    match &selected.source {
        Source::File(_, text) => params["binding"] = json!(text),
        Source::Model(root) => params["root"] = json!(root),
        Source::Trace(_, trace) => params["recorded"] = trace.clone(),
    }
    // The host was told whole paths; a person is told the path they gave.
    let shown = |error: String| match &selected.source {
        Source::File(path, _) => error.replace(&selected.place, &path.to_string_lossy()),
        Source::Model(_) => error,
        Source::Trace(path, _) => format!("{}: {error}", path.display()),
    };
    let prepared = analysed.ask("engine/prepare", params).map_err(shown)?;
    if let Source::Trace(path, _) = &selected.source {
        let mut params = json!({"prepared": prepared});
        if let Some(tolerance) = selected.tolerance {
            params["tolerance"] = json!(tolerance);
        }
        let again = analysed.ask("engine/run", params).map_err(shown)?;
        return rerun(path, &again, &selected, out, json_output);
    }
    let name = word(&prepared, "name");
    let label = match &selected.source {
        Source::File(path, _) => path.display().to_string(),
        _ => word(&prepared, "label").to_owned(),
    };
    let until = selected
        .until_ms
        .or(prepared["untilMs"].as_u64())
        .ok_or_else(|| {
            format!("{label}: give --until SECONDS, or state `run until` in the binding")
        })?;
    // A binding with no cases is one run under its own name.
    let cases: Vec<Option<&str>> = match list(&prepared, "cases") {
        [] => vec![None],
        cases => cases.iter().map(Value::as_str).collect(),
    };
    let several = cases.len() > 1;
    let mut reports = Vec::new();
    for case in cases {
        let mut params = json!({"prepared": prepared, "untilMs": until});
        if let Some(case) = case {
            params["case"] = json!(case);
        }
        let mut ran = analysed.ask("engine/run", params).map_err(shown)?;
        let (trace, report) = (ran["trace"].take(), ran["report"].take());
        let text = written_trace(&trace)?;
        // With several cases each trace is written beside the name given.
        let written = out.map(|path| {
            if several {
                let stem = path
                    .file_stem()
                    .and_then(|stem| stem.to_str())
                    .unwrap_or("trace");
                let stem = stem.strip_suffix(".trace").unwrap_or(stem);
                path.with_file_name(format!("{stem}-{}.trace.json", word(&report, "case")))
            } else {
                path.to_path_buf()
            }
        });
        if let Some(path) = &written {
            write(path, &text)?;
        }
        if !json_output {
            println!(
                "{name}{}: ran {} s with {} components, {} signals, {} entries",
                if several {
                    format!(" [{}]", word(&report, "case"))
                } else {
                    String::new()
                },
                until as f64 / 1000.0,
                list(&trace, "components").len(),
                list(&trace, "signals").len(),
                list(&trace, "entries").len()
            );
            for entry in list(&trace, "entries") {
                let (kind, link) = match word(entry, "kind") {
                    "event_delivered" => ("delivered", "to"),
                    "input_rejected" => ("rejected", "to"),
                    "event_emitted" => ("recorded ", "at"),
                    _ => continue,
                };
                let cause = &entry["cause"];
                println!(
                    "  {:>9.3} s  {kind} {} {link} {}  rule {}  cause {}",
                    entry["time"].as_f64().unwrap_or(0.0) / 1000.0,
                    word(entry, "label"),
                    entry["component"].as_str().unwrap_or("?"),
                    cause["rule"].as_str().unwrap_or("-"),
                    // The element key is not meant to be read; the engine's
                    // own name for the cause is.
                    cause["label"].as_str().unwrap_or("-"),
                );
            }
            for measure in list(&report, "measures") {
                println!(
                    "  measure {} is {}",
                    word(measure, "name"),
                    found(&measure["value"], &measure["unit"])
                );
            }
            for result in list(&report, "requirements") {
                println!(
                    "  {} {}, found {}",
                    match word(result, "verdict") {
                        "pass" => "pass   ",
                        "fail" => "FAIL   ",
                        _ => "unknown",
                    },
                    statement(result),
                    found(&result["value"], &result["unit"])
                );
            }
            if let Some(path) = &written {
                println!("wrote {}", path.display());
            }
        } else if out.is_none() && prepared["requirements"] == 0 && !several {
            println!("{text}");
        }
        reports.push(report);
    }
    let judged = prepared["requirements"] != 0;
    if json_output && (judged || several) {
        println!(
            "{}",
            serde_json::to_string(&reports).map_err(|error| error.to_string())?
        );
    }
    if let Some(path) = &arguments.report {
        let text = if path.extension().is_some_and(|extension| extension == "xml") {
            junit(name, &reports)
        } else {
            serde_json::to_string_pretty(&reports).map_err(|error| error.to_string())?
        };
        fs::write(path, text).map_err(|error| format!("{}: {error}", path.display()))?;
        if !json_output {
            println!("wrote {}", path.display());
        }
    }
    if arguments.action == Action::Verify && !judged {
        return Err(format!(
            "{label}: there is nothing to verify: no requirement is stated"
        ));
    }
    // A failed requirement fails the command. `verify` also fails on one
    // the run did not settle, since passing must mean every one held.
    let strict = arguments.action == Action::Verify;
    Ok(reports.iter().all(|report| match word(report, "verdict") {
        "pass" => true,
        "fail" => false,
        _ => !strict,
    }))
}

/// Print whether a trace was reproduced, and write the new one.
fn rerun(
    path: &Path,
    again: &Value,
    selected: &Selected,
    out: Option<&Path>,
    json_output: bool,
) -> Result<bool, String> {
    let label = path.display().to_string();
    let (new, difference) = (&again["trace"], &again["difference"]);
    if let Some(path) = out {
        write(path, &written_trace(new)?)?;
    }
    if json_output {
        println!(
            "{}",
            json!({
                "trace": label,
                "reproduced": again["reproduced"],
                "entries": list(new, "entries").len(),
                "difference": difference,
            })
        );
    } else {
        match difference.as_str() {
            None => println!(
                "{label}: reproduced: {} components, {} signals, {} entries{}",
                list(new, "components").len(),
                list(new, "signals").len(),
                list(new, "entries").len(),
                match selected.tolerance {
                    Some(tolerance) if tolerance > 0.0 => format!(", within {tolerance}"),
                    _ => ", exactly".into(),
                }
            ),
            Some(difference) => println!("{label}: NOT reproduced: {difference}"),
        }
        if let Some(path) = out {
            println!("wrote {}", path.display());
        }
    }
    Ok(again["reproduced"] == true)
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
        assert!(selected.catalog.is_none());
        // The host is told the whole path, with `/` between folders.
        assert!(
            selected.place.ends_with("-good/Test.bind"),
            "{}",
            selected.place
        );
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
    fn the_nearest_catalog_beside_the_binding_or_the_model_or_above_is_read() -> Result<(), String>
    {
        let binding = written("catalog", BINDING)?;
        let catalog = binding.with_file_name("catalog.json");
        fs::write(&catalog, r#"{"components": {"A": {"file": "A.fmu"}}}"#)
            .map_err(|error| error.to_string())?;
        let selected = load(
            &arguments(&[("--binding", &binding.to_string_lossy())])?,
            &[],
        )?;
        let (found, text) = selected.catalog.ok_or("the catalog beside the binding")?;
        assert_eq!(found, name(&catalog)?);
        assert!(text.contains("A.fmu") && !selected.named);
        // Generated from the model, the catalog is looked for beside the
        // model, and in the folders above it.
        let model = binding.with_file_name("model.sysml");
        let generated = load(&arguments(&[("--root", "P::Station")])?, &[model])?;
        assert_eq!(generated.catalog.map(|(name, _)| name), Some(found.clone()));
        let below = binding.with_file_name("parts").join("deep").join("m.sysml");
        let generated = load(&arguments(&[("--root", "P::Station")])?, &[below])?;
        assert_eq!(generated.catalog.map(|(name, _)| name), Some(found));
        // A catalog that is named is the one used, and is read at once.
        let other = binding.with_file_name("other.json");
        fs::write(&other, "{").map_err(|error| error.to_string())?;
        let named = load(
            &arguments(&[
                ("--binding", &binding.to_string_lossy()),
                ("--catalog", &other.to_string_lossy()),
            ])?,
            &[],
        );
        assert!(named.is_err_and(|error| error.contains("other.json: ")));
        Ok(())
    }

    #[test]
    fn a_component_needs_a_python_with_fmpy_and_its_file() -> Result<(), String> {
        let dir = written("runner", BINDING)?;
        let component = json!({"id": "a", "file": "A.fmu", "nanosPerTick": 1_000_000,
            "catalog": name(&dir.with_file_name("catalog.json"))?,
            "arguments": [], "build": "run make"});
        let none = Fmpy {
            python: None,
            running: RefCell::default(),
            started: Cell::new(0),
        };
        let error = none.start(&component).err().ok_or("no Python was given")?;
        assert!(error.contains("--fmu-python"), "{error}");
        let some = Fmpy {
            python: Some("python-that-is-not-run".into()),
            ..none
        };
        let error = some.start(&component).err().ok_or("there is no file")?;
        assert!(
            error.ends_with("A.fmu: FMU file not found. To build it: run make"),
            "{error}"
        );
        assert!(some.call(1, &json!({})).is_err());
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
        assert_eq!(selected.tolerance, Some(1e-9));
        assert!(matches!(selected.source, Source::Trace(..)));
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
        let case = |name: &str, verdict: &str, value: Value| {
            json!({
                "case": name,
                "measures": [],
                "requirements": [{
                    "id": "Study.bind:24", "measure": "reserveSeconds",
                    "comparison": "atLeast", "limit": 300.0, "value": value,
                    "unit": "s", "verdict": verdict, "element": null,
                }],
                "verdict": verdict,
            })
        };
        let report = junit(
            "Study",
            &[
                case("baseline", "fail", json!(242.5)),
                case("early", "pass", json!(317.5)),
                case("short <run>", "unknown", Value::Null),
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
}
