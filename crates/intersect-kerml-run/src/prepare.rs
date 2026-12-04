//! `engine/prepare`: resolve what is to be run against the model, and return
//! a prepared run that names no model.
//!
//! Everything about the model is asked of the language host through the
//! requests every client has, so this half steps nothing and owns no clock.
//! This is also where an opaque participant kind gets its meaning: `sysml` is
//! an element the language host lowers, and `component` (or the older `fmu`)
//! is an entry of the project's catalog.
use crate::NANOS_PER_TICK;
use intersect_run::{
    binding_host::{self, Catalog},
    component::Unit,
    compose::Binding,
    signal_trace::SignalTrace,
};
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;

/// One request to the language host and its answer.
pub type Ask<'a> = &'a mut dyn FnMut(&str, Value) -> Result<Value, String>;

/// The format of a prepared run.
pub const FORMAT: &str = "intersect.run.prepared@1";

/// The engines a catalog component may name: what the bridge runs.
const BRIDGED: [&str; 2] = ["fmi.cs@2", "fmi.cs@3"];

/// The catalog a run uses, and the name the client knows its file by.
type Chosen = Result<Option<(String, Catalog)>, String>;

/// The catalog the client names as `catalog`, or of the project's `catalogs`
/// the nearest `catalog.json` in the folder of `path` or in one above it.
/// Names are the client's own, with `/` between folders.
fn chosen(params: &Value, path: Option<&str>) -> Chosen {
    let read = |name: &str, text: &Value| {
        let text = text
            .as_str()
            .ok_or_else(|| format!("{name}: a catalog is given as its text"))?;
        let catalog = serde_json::from_str(text).map_err(|error| format!("{name}: {error}"))?;
        Ok(Some((name.to_owned(), catalog)))
    };
    if let Some(name) = params["catalog"]["path"].as_str() {
        return read(name, &params["catalog"]["text"]);
    }
    let Some(catalogs) = params["catalogs"].as_object() else {
        return Ok(None);
    };
    // The folder, with the `/` that ends it; the project's own folder is empty.
    let mut folder = path.map_or("", |path| &path[..path.rfind('/').map_or(0, |at| at + 1)]);
    loop {
        let name = format!("{folder}catalog.json");
        if let Some(text) = catalogs.get(&name) {
            return read(&name, text);
        }
        let Some(inside) = folder.strip_suffix('/') else {
            return Ok(None);
        };
        folder = &folder[..inside.rfind('/').map_or(0, |at| at + 1)];
        if inside.is_empty() {
            return Ok(None);
        }
    }
}

/// A `sysml` participant: what the language host lowers the element to.
fn lowered(ask: Ask<'_>, revision: &Value, target: &str, instance: &str) -> Result<Value, String> {
    let lowered = ask(
        "execution/lower",
        json!({
            "revision": revision,
            "target": target,
            "instance": instance,
            "nanosPerTick": NANOS_PER_TICK,
        }),
    )?;
    Ok(json!({
        "kind": "sysml",
        "engine": lowered["engine"],
        "input": lowered["input"],
        "hooks": lowered["hooks"],
    }))
}

/// A catalog participant: what the embedder is asked to start.
fn component(catalog: &Chosen, id: &str, target: &str) -> Result<Value, String> {
    let (path, catalog) = catalog
        .as_ref()
        .map_err(String::clone)?
        .as_ref()
        .ok_or(
            "no catalog.json was found beside the binding or in a folder above it; it says where the binding's components are",
        )?;
    let entry = catalog.fmu(target)?;
    if let Some(engine) = &entry.engine
        && !BRIDGED.contains(&engine.as_str())
    {
        return Err(format!(
            "this host runs fmi.cs@2 and fmi.cs@3 components, not {engine}"
        ));
    }
    Ok(json!({
        "kind": "component",
        "component": {
            "id": id,
            "catalog": path,
            "file": entry.file,
            "engine": entry.engine,
            "arguments": entry.bridge_arguments(),
            "build": entry.build,
            "nanosPerTick": NANOS_PER_TICK,
        },
        "units": entry.units,
    }))
}

const UNKNOWN_KIND: &str = "this host runs sysml and component participants, not";

/// Answer `engine/prepare`. What is run is one of `binding`, the text of a
/// binding; `root`, the definition the language host generates one from; or
/// `recorded`, a trace to run again. `path` says where it is, which is where
/// the search for its catalog starts.
pub fn prepare(ask: Ask<'_>, params: &Value) -> Result<Value, String> {
    let revision = &params["revision"];
    let path = params["path"].as_str();
    let catalog = chosen(params, path);
    let (text, label) = match (
        params["binding"].as_str(),
        params["root"].as_str(),
        &params["recorded"],
    ) {
        (Some(text), None, Value::Null) => {
            (text.to_owned(), path.unwrap_or("the binding").to_owned())
        }
        (None, Some(root), Value::Null) => {
            let composed = ask(
                "execution/compose",
                json!({"revision": revision, "target": root}),
            )
            .map_err(|error| format!("{root}: {error}"))?;
            let text = composed["text"]
                .as_str()
                .ok_or("The language host generated no binding")?;
            let name = composed["name"].as_str().unwrap_or(root);
            (text.to_owned(), format!("{name}.bind"))
        }
        (None, None, Value::Object(_)) => {
            return recorded(ask, revision, &params["recorded"], &catalog);
        }
        _ => {
            return Err(
                "Give one of binding, the text of a binding; root, the definition to generate one from; or recorded, a trace to run again"
                    .into(),
            );
        }
    };
    let located = |error: String| format!("{label}: {error}");
    let mut binding = Binding::parse(&text).map_err(|error| located(error.to_string()))?;
    let units = ask("execution/units", json!({}))?;
    let table: BTreeMap<String, Unit> = serde_json::from_value(units.clone())
        .map_err(|error| format!("The language host's units cannot be read: {error}"))?;
    let stated = binding
        .until(&table, NANOS_PER_TICK)
        .map_err(|error| located(error.to_string()))?;
    // Every name written after `for`, on a participant, a rule or a
    // requirement, with the key of the element it names, so the trace can say
    // what each answers to.
    let mut names = Vec::new();
    binding
        .resolve_elements(|name| {
            if !names.iter().any(|known| known == name) {
                names.push(name.to_owned());
            }
            Ok(name.to_owned())
        })
        .map_err(|error| located(error.to_string()))?;
    let mut keys = Map::new();
    for name in names {
        let found = ask(
            "execution/key",
            json!({"revision": revision, "target": name}),
        )
        .map_err(|error| located(format!("{name}: {error}")))?;
        keys.insert(name, found["key"].clone());
    }
    let mut participants = Map::new();
    for participant in &binding.participants {
        let located = |error: String| {
            format!(
                "{label}:{}: {} {}: {error}",
                participant.line, participant.kind, participant.alias
            )
        };
        let resolved = match participant.kind.as_str() {
            "sysml" => lowered(&mut *ask, revision, &participant.target, &participant.alias)
                .map_err(located)?,
            kind if Catalog::resolves(kind) => {
                let mut found = component(&catalog, &participant.alias, &participant.target)
                    .map_err(located)?;
                // A component built from a file does not know the model it
                // stands for. The binding says which element, and each of its
                // variables is matched by name to a feature of that element
                // once the component has said what its variables are.
                if let Some(element) = &participant.element {
                    found["features"] = ask(
                        "execution/key",
                        json!({"revision": revision, "target": element, "features": "all"}),
                    )
                    .map_err(located)?["features"]
                        .take();
                }
                found
            }
            other => return Err(located(format!("{UNKNOWN_KIND} {other}"))),
        };
        participants.insert(participant.alias.clone(), resolved);
    }
    Ok(json!({
        "format": FORMAT,
        "name": binding.name,
        "label": label,
        "binding": text,
        "cases": binding.study.cases.iter().map(|case| &case.name).collect::<Vec<_>>(),
        "untilMs": stated,
        "requirements": binding.study.requirements.len(),
        "units": units,
        "keys": keys,
        "participants": participants,
    }))
}

/// Prepare a trace to be run again: the components it names are built from
/// the model and catalog as they are now, and its own plan is run.
fn recorded(
    ask: Ask<'_>,
    revision: &Value,
    recorded: &Value,
    catalog: &Chosen,
) -> Result<Value, String> {
    let trace: SignalTrace = serde_json::from_value(recorded.clone())
        .map_err(|error| format!("not a trace: {error}"))?;
    let plan = binding_host::locked_plan(&trace).map_err(|error| error.to_string())?;
    if plan.sources.is_empty() {
        return Err(
            "the trace does not say what its components were built from; run its binding again to get a trace that can be rerun"
                .into(),
        );
    }
    let mut participants = Map::new();
    for built in &trace.components {
        let source = plan
            .sources
            .get(&built.id)
            .ok_or_else(|| format!("the trace does not say what {} was built from", built.id))?;
        let named = |error: String| format!("{} {}: {error}", source.kind, built.id);
        let resolved = match source.kind.as_str() {
            "sysml" => lowered(&mut *ask, revision, &source.target, &built.id).map_err(named)?,
            kind if Catalog::resolves(kind) => {
                component(catalog, &built.id, &source.target).map_err(named)?
            }
            other => return Err(named(format!("{UNKNOWN_KIND} {other}"))),
        };
        participants.insert(built.id.clone(), resolved);
    }
    Ok(json!({
        "format": FORMAT,
        "name": trace.plan.as_ref().map(|plan| plan.name.as_str()),
        "recorded": recorded,
        "participants": participants,
    }))
}
