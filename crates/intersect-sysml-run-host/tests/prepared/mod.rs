//! The two halves of running a binding, against a language host and a
//! component runner that are both stand-ins: what is asked of each, and that
//! a prepared run needs no model.
use intersect_sysml_run_host::{Outside, prepare::prepare, run::run};
use serde_json::{Value, json};
use std::{cell::RefCell, collections::BTreeMap, rc::Rc};

const BINDING: &str = "binding Power {
    battery is fmu \"catalog:Battery\" for \"Demo::battery\"
    manager is sysml \"Demo::Manager\"
    every 1 s {
        when battery.charge falls below manager.limit %
            send Low to manager
    }
    run until 10 s
    case baseline
    case early { manager.limit is 23 }
}";

const CATALOG: &str = r#"{"fmus": {"Battery": {
    "engine": "fmi.cs@2", "file": "build/Battery.fmu", "units": {"charge": "1"},
    "build": "run make",
    "crossings": [{"signal": "charge", "below": "threshold", "indicator": "low"}]
}}}"#;

/// The language host's answers about a model with a battery and its manager.
fn language(method: &str, params: Value) -> Result<Value, String> {
    assert_eq!(params["revision"], 4, "{method} names the revision");
    let target = params["target"].as_str().unwrap_or_default();
    match method {
        "execution/key" => match target {
            "Demo::battery" => Ok(json!({
                "key": "element:battery",
                "features": if params["features"] == "all" {
                    json!({"charge": "element:charge", "absent": "element:x"})
                } else {
                    json!({})
                },
            })),
            other => Err(format!("{other} is not in the current model")),
        },
        "execution/lower" if target == "Demo::Manager" => Ok(json!({
            "engine": "intersect.state-machine@1",
            "label": "Manager",
            "input": {
                "id": params["instance"], "nanosPerTick": params["nanosPerTick"],
                "chart": {"initial": "Normal", "states": [{"id": "Normal"}, {"id": "Saving"}],
                          "transitions": [{"id": "save", "from": "Normal", "event": "Low", "to": "Saving"}],
                          "immediate": true},
                "parameters": [{"name": "limit", "type": "int", "value": 20}]
            },
            "hooks": {"source": "", "arguments": [], "guards": {}, "effects": {},
                      "transition_guards": {}, "transition_effects": {}}
        })),
        "execution/lower" => Err(format!("{target} cannot be lowered")),
        "execution/compose" if target == "Demo::Station" => {
            Ok(json!({"name": "Power", "text": BINDING}))
        }
        other => Err(format!("unexpected request {other}")),
    }
}

fn ask(method: &str, params: Value) -> Result<Value, String> {
    if method == "execution/units" {
        return Ok(
            json!({"1": {"label": "1"}, "%": {"label": "%", "factor": 0.01},
                         "s": {"label": "s", "base": {"s": 1}}}),
        );
    }
    language(method, params)
}

/// A runner of batteries that lose a hundredth of their charge a second, and
/// a record of what it was asked.
#[derive(Default)]
struct Batteries {
    started: RefCell<Vec<Value>>,
    /// Each running battery's time in milliseconds.
    running: RefCell<BTreeMap<u64, u64>>,
    stopped: RefCell<Vec<u64>>,
    kind: &'static str,
}

impl Outside for Batteries {
    fn start(&self, component: &Value) -> Result<u64, String> {
        self.started.borrow_mut().push(component.clone());
        let session = 7 + self.started.borrow().len() as u64;
        self.running.borrow_mut().insert(session, 0);
        Ok(session)
    }

    fn call(&self, session: u64, request: &Value) -> Result<Value, String> {
        let mut running = self.running.borrow_mut();
        let now = running.get_mut(&session).ok_or("not started")?;
        Ok(match request["op"].as_str().unwrap_or_default() {
            "describe" => json!({"descriptor": {
                "id": "battery", "kind": self.kind,
                "time": {"nanosPerTick": 1_000_000},
                "variables": [{"name": "charge", "causality": "output",
                               "variability": "continuous", "type": "real"}]
            }}),
            "get" => json!({"values": {"charge": 0.25 - *now as f64 / 100_000.0}}),
            "step" => {
                *now = request["until"].as_u64().ok_or("until")?;
                json!({"reached": request["until"], "reason": "reached"})
            }
            _ => json!({}),
        })
    }

    fn stop(&self, session: u64) {
        self.running.borrow_mut().remove(&session);
        self.stopped.borrow_mut().push(session);
    }
}

fn batteries() -> Rc<Batteries> {
    Rc::new(Batteries {
        kind: "fmi.cs@2",
        ..Batteries::default()
    })
}

fn prepared() -> Result<Value, String> {
    prepare(
        &mut ask,
        &json!({
            "revision": 4,
            "binding": BINDING,
            "path": "power/Power.bind",
            "catalogs": {"power/catalog.json": CATALOG, "catalog.json": "not read"},
        }),
    )
}

/// When the manager was sent `Low`, in milliseconds.
fn low_at(trace: &Value) -> Option<u64> {
    trace["entries"]
        .as_array()?
        .iter()
        .find(|entry| entry["kind"] == "event_delivered" && entry["label"] == "Low")?["time"]
        .as_u64()
}

#[test]
fn a_binding_is_prepared_where_the_model_is_and_run_where_it_is_not() -> Result<(), String> {
    let prepared = prepared()?;
    assert_eq!(prepared["format"], "intersect.run.prepared@1");
    assert_eq!(
        (&prepared["name"], &prepared["label"]),
        (&json!("Power"), &json!("power/Power.bind"))
    );
    assert_eq!(prepared["cases"], json!(["baseline", "early"]));
    assert_eq!(prepared["untilMs"], 10_000);
    assert_eq!(
        prepared["keys"],
        json!({"Demo::battery": "element:battery"})
    );
    let battery = &prepared["participants"]["battery"];
    assert_eq!(
        battery["component"],
        json!({
            "id": "battery", "catalog": "power/catalog.json", "file": "build/Battery.fmu",
            "engine": "fmi.cs@2", "build": "run make", "nanosPerTick": 1_000_000,
            "arguments": ["--crossing", "charge:threshold:low"],
        })
    );
    assert_eq!(battery["units"], json!({"charge": "1"}));
    assert_eq!(battery["features"]["charge"], "element:charge");
    assert_eq!(prepared["participants"]["manager"]["kind"], "sysml");
    assert_eq!(
        prepared["participants"]["manager"]["input"]["id"],
        "manager"
    );

    // Without an embedder that can reach it, a component cannot take part.
    let unreachable = run(&json!({"prepared": prepared}), None);
    assert_eq!(
        unreachable.err().as_deref(),
        Some("power/Power.bind:2: fmu battery: this host cannot reach a component runner")
    );

    let runner = batteries();
    let outside: Rc<dyn Outside> = runner.clone();
    let ran = run(&json!({"prepared": prepared}), Some(&outside))?;
    let trace = &ran["trace"];
    assert_eq!(trace["plan"]["name"], "Power");
    // The embedder was asked for the catalog's component, once, and told
    // when the run was over.
    assert_eq!(*runner.started.borrow(), [battery["component"].clone()]);
    assert_eq!(*runner.stopped.borrow(), [8]);
    // Charge is 0.25 - t/100: below 20% from the sample at 6 s.
    assert_eq!(low_at(trace), Some(6_000));
    assert_eq!(trace["components"][0]["element"], "element:battery");
    // A variable matched by name carries its own element; a feature the
    // component has no variable for is left out.
    assert_eq!(trace["signals"][0]["element"], "element:charge");
    assert_eq!(ran["report"]["case"], "Power");

    // A case runs with the values it gives: 23% is crossed by 3 s.
    let early = run(
        &json!({"prepared": prepared, "case": "early", "untilMs": 5_000}),
        Some(&outside),
    )?;
    assert_eq!(low_at(&early["trace"]), Some(3_000));
    assert_eq!(early["report"]["case"], "early");
    let last = early["trace"]["entries"]
        .as_array()
        .and_then(|entries| entries.last())
        .ok_or("the run has entries")?;
    assert_eq!(last["time"], 5_000);
    let refused = |params: Value| run(&params, Some(&outside)).err().unwrap_or_default();
    assert!(refused(json!({"prepared": prepared, "case": "late"})).contains("no case named late"));
    assert!(refused(json!({"prepared": prepared, "untilMs": 0})).contains("up to one day"));
    assert!(refused(json!({"prepared": {"binding": BINDING}})).contains("engine/prepare"));
    Ok(())
}

#[test]
fn a_trace_is_run_again_from_what_it_recorded() -> Result<(), String> {
    let runner = batteries();
    let outside: Rc<dyn Outside> = runner.clone();
    let first = run(
        &json!({"prepared": prepared()?, "case": "early"}),
        Some(&outside),
    )?;
    let recorded = &first["trace"];
    // The trace says what each component was built from and given.
    let sources = &recorded["plan"]["locked"]["sources"];
    assert_eq!(sources["manager"]["kind"], "sysml");
    assert_eq!(sources["manager"]["parameters"]["limit"], 23);
    assert_eq!(sources["battery"]["target"], "catalog:Battery");

    let again = prepare(
        &mut ask,
        &json!({
            "revision": 4,
            "recorded": recorded,
            "catalog": {"path": "/elsewhere/parts.json", "text": CATALOG},
        }),
    )?;
    assert_eq!(again["name"], "Power");
    assert_eq!(
        again["participants"]["battery"]["component"]["catalog"],
        "/elsewhere/parts.json"
    );
    let rerun = run(&json!({"prepared": again}), Some(&outside))?;
    assert_eq!(
        (&rerun["reproduced"], &rerun["difference"]),
        (&json!(true), &Value::Null)
    );
    assert_eq!(low_at(&rerun["trace"]), Some(3_000));
    assert_eq!(runner.stopped.borrow().len(), 2);

    // A trace that differs from what the components do now is not reproduced.
    let mut changed = recorded.clone();
    let entries = changed["entries"].as_array_mut().ok_or("entries")?;
    entries.truncate(entries.len() - 1);
    let again = prepare(
        &mut ask,
        &json!({"revision": 4, "recorded": changed,
                "catalog": {"path": "catalog.json", "text": CATALOG}}),
    )?;
    let rerun = run(
        &json!({"prepared": again, "tolerance": 0.001}),
        Some(&outside),
    )?;
    assert_eq!(rerun["reproduced"], false);
    assert!(rerun["difference"].is_string());
    assert!(
        run(&json!({"prepared": again, "tolerance": 1}), Some(&outside))
            .is_err_and(|error| error.contains("from 0 up to 1"))
    );
    Ok(())
}

#[test]
fn a_binding_is_generated_from_a_definition_the_language_host_composes() -> Result<(), String> {
    let prepared = prepare(
        &mut ask,
        &json!({"revision": 4, "root": "Demo::Station",
                "catalogs": {"catalog.json": CATALOG}}),
    )?;
    assert_eq!(prepared["label"], "Power.bind");
    assert_eq!(prepared["binding"], BINDING);
    assert_eq!(
        prepared["participants"]["battery"]["component"]["catalog"],
        "catalog.json"
    );
    let refused = |params: Value| prepare(&mut ask, &params).err().unwrap_or_default();
    assert!(
        refused(json!({"revision": 4, "root": "Demo::Other"}))
            .starts_with("Demo::Other: unexpected request")
    );
    assert!(refused(json!({"revision": 4})).starts_with("Give one of binding"));
    assert!(
        refused(json!({"revision": 4, "binding": BINDING, "root": "Demo::Station"}))
            .starts_with("Give one of binding")
    );
    Ok(())
}

#[test]
fn the_catalog_is_the_nearest_one_beside_the_binding_or_above_it() {
    let found = |path: Option<&str>, catalogs: Value| {
        let mut params = json!({"revision": 4, "binding": BINDING, "catalogs": catalogs});
        if let Some(path) = path {
            params["path"] = json!(path);
        }
        prepare(&mut ask, &params).map(|prepared| {
            prepared["participants"]["battery"]["component"]["catalog"]
                .as_str()
                .unwrap_or_default()
                .to_owned()
        })
    };
    let all = json!({"a/b/catalog.json": CATALOG, "a/catalog.json": CATALOG,
                     "catalog.json": CATALOG, "/catalog.json": CATALOG});
    let at = |path: &str| found(Some(path), all.clone());
    assert_eq!(at("a/b/Power.bind").as_deref(), Ok("a/b/catalog.json"));
    assert_eq!(at("a/b/c/d/Power.bind").as_deref(), Ok("a/b/catalog.json"));
    assert_eq!(at("a/c/Power.bind").as_deref(), Ok("a/catalog.json"));
    assert_eq!(at("z/Power.bind").as_deref(), Ok("catalog.json"));
    assert_eq!(at("Power.bind").as_deref(), Ok("catalog.json"));
    assert_eq!(found(None, all.clone()).as_deref(), Ok("catalog.json"));
    // A client that names files from the top of a disk is searched the same way.
    assert_eq!(at("/p/q/Power.bind").as_deref(), Ok("/catalog.json"));
    // A catalog in a folder beside the binding's is not this binding's.
    let missing = found(
        Some("runs/Power.bind"),
        json!({"components/catalog.json": CATALOG}),
    );
    assert_eq!(
        missing.err().as_deref(),
        Some(
            "runs/Power.bind:2: fmu battery: no catalog.json was found beside the binding or in a folder above it; it says where the binding's components are"
        )
    );
}

#[test]
fn what_cannot_run_is_refused_before_anything_starts() -> Result<(), String> {
    let refused = |binding: &str, catalog: &str| {
        prepare(
            &mut ask,
            &json!({"revision": 4, "binding": binding, "path": "P.bind",
                    "catalog": {"path": "catalog.json", "text": catalog}}),
        )
        .err()
        .unwrap_or_default()
    };
    assert!(refused("binding", CATALOG).starts_with("P.bind: "));
    assert_eq!(
        refused(&BINDING.replace("catalog:Battery", "catalog:Cell"), CATALOG),
        "P.bind:2: fmu battery: the catalog has no component named Cell"
    );
    assert_eq!(
        refused(BINDING, &CATALOG.replace("fmi.cs@2", "modelica@1")),
        "P.bind:2: fmu battery: this host runs fmi.cs@2 and fmi.cs@3 components, not modelica@1"
    );
    assert_eq!(
        refused(&BINDING.replace("is sysml", "is matlab"), CATALOG),
        "P.bind:3: matlab manager: this host runs sysml and component participants, not matlab"
    );
    assert_eq!(
        refused(&BINDING.replace("Demo::Manager", "Demo::Gone"), CATALOG),
        "P.bind:3: sysml manager: Demo::Gone cannot be lowered"
    );
    assert_eq!(
        refused(&BINDING.replace("Demo::battery", "Demo::cell"), CATALOG),
        "P.bind: Demo::cell: Demo::cell is not in the current model"
    );
    assert!(refused(BINDING, "{").starts_with("P.bind:2: fmu battery: catalog.json: "));

    // A catalog that cannot be read does not stop a binding that names none.
    let alone =
        "binding Alone {\n    manager is sysml \"Demo::Manager\"\n    every 1 s {\n    }\n}";
    let prepared = prepare(
        &mut ask,
        &json!({"revision": 4, "binding": alone, "catalogs": {"catalog.json": "{"}}),
    )?;
    assert_eq!(prepared["untilMs"], Value::Null);
    assert!(
        run(&json!({"prepared": prepared}), None)
            .is_err_and(|error| error.contains("state `run until` in the binding"))
    );

    // The component is checked against what the catalog says it is.
    let other = Rc::new(Batteries {
        kind: "fmi.cs@3",
        ..Batteries::default()
    });
    let outside: Rc<dyn Outside> = other.clone();
    let mismatch = run(&json!({"prepared": self::prepared()?}), Some(&outside));
    assert_eq!(
        mismatch.err().as_deref(),
        Some(
            "power/Power.bind:2: fmu battery: the catalog says fmi.cs@2, and build/Battery.fmu is a fmi.cs@3 component"
        )
    );
    // What was started is stopped even when the run does not begin.
    assert_eq!(*other.stopped.borrow(), [8]);
    Ok(())
}
