//! A run host over a real pack and model: one host answers the language's
//! requests and the run requests.
use intersect_sysml_run_host::RunHost;
use serde_json::{Value, json};

const CONTROL_BOX: &str = "package ControlBox {
    private import ScalarValues::*;
    item def AdvancePressed;
    item def ResetPressed;
    state def PanelController {
        entry; then Idle;
        state Idle;
        state Running;
        attribute startCount : Integer := 0;
        action recordStart {
            assign startCount := startCount + 1;
        }
        transition startPanel first Idle accept AdvancePressed do recordStart then Running;
        transition stopPanel first Running accept ResetPressed then Idle;
    }
}";

/// The study example: a station, the requirement on it and the analysis case
/// that compares two designs.
const STATION: &str = include_str!("../../../../docs/examples/study-reserve/station.sysml");
const CATALOG: &str = include_str!("../../../../docs/examples/study-reserve/catalog.json");

fn request(host: &mut RunHost, method: &str, params: Value) -> Result<Value, String> {
    host.dispatch(json!({"method": method, "params": params}))
}

fn analyzed(uri: &str, text: &str) -> Result<RunHost, String> {
    let bytes = std::fs::read(std::env::var("INTERSECT_IDE_TEST_PACK").map_err(|e| e.to_string())?)
        .map_err(|e| e.to_string())?;
    let mut host = RunHost::default();
    host.language().load_pack_for_analysis(bytes)?;
    let analysis = request(
        &mut host,
        "workspace/analyze",
        json!({"revision": 1, "sources": [{"uri": uri, "text": text}]}),
    )?;
    if analysis["clean"] != true {
        return Err(format!("model has diagnostics: {analysis}"));
    }
    Ok(host)
}

#[test]
#[cfg_attr(not(feature = "milestone-tests"), ignore = "milestone")]
fn a_state_definition_is_run_by_name_through_the_one_host() -> Result<(), String> {
    let mut host = analyzed("file:///workspace/box.sysml", CONTROL_BOX)?;
    let started = request(
        &mut host,
        "engine/start",
        json!({"revision": 1, "target": "ControlBox::PanelController"}),
    )?;
    let session = &started["session"];
    assert_eq!(
        started["trace"]["plan"]["name"],
        "ControlBox::PanelController"
    );
    let mut deliver = |event: &str, at: u64| {
        request(
            &mut host,
            "engine/deliver",
            json!({"session": session, "event": event, "at": at}),
        )
    };
    assert_eq!(deliver("AdvancePressed", 1_000)?["applied"], true);
    assert_eq!(deliver("AdvancePressed", 2_000)?["applied"], false);
    let last = deliver("ResetPressed", 3_000)?;
    let kinds: Vec<_> = last["trace"]["entries"]
        .as_array()
        .ok_or("entries")?
        .iter()
        .map(|entry| entry["kind"].as_str().unwrap_or_default())
        .collect();
    assert_eq!(
        kinds,
        [
            "run_start",
            "event_delivered",
            "input_rejected",
            "event_delivered"
        ]
    );
    // The same element by its identity, as a diagram names it.
    let sites = request(
        &mut host,
        "execution/sites",
        json!({"revision": 1, "uri": "file:///workspace/box.sysml"}),
    )?;
    let again = request(
        &mut host,
        "engine/start",
        json!({"revision": 1, "id": sites["sites"][0]["id"]}),
    )?;
    assert_eq!(again["descriptor"], started["descriptor"]);
    assert_eq!(again["descriptor"]["id"], "machine");
    assert_ne!(again["session"], started["session"]);
    // The machine has the name the caller gives it.
    let named = request(
        &mut host,
        "engine/start",
        json!({"revision": 1, "target": "ControlBox::PanelController", "instance": "panel"}),
    )?;
    assert_eq!(named["descriptor"]["id"], "panel");
    // A revision that is not the current one is refused as any request is.
    assert!(
        request(
            &mut host,
            "engine/start",
            json!({"revision": 9, "target": "ControlBox::PanelController"})
        )
        .is_err()
    );
    assert_eq!(
        request(&mut host, "engine/stop", json!({"session": session}))?["stopped"],
        true
    );
    Ok(())
}

#[test]
#[cfg_attr(not(feature = "milestone-tests"), ignore = "milestone")]
fn a_study_is_prepared_from_the_model_with_all_that_running_it_needs() -> Result<(), String> {
    let mut host = analyzed("file:///workspace/station.sysml", STATION)?;
    let prepared = request(
        &mut host,
        "engine/prepare",
        json!({"revision": 1, "root": "ReserveStation::ReserveStudy",
               "path": "study/station.sysml",
               "catalogs": {"study/catalog.json": CATALOG}}),
    )?;
    assert_eq!(prepared["label"], "ReserveStudy.bind");
    assert_eq!(prepared["cases"], json!(["baseline", "early"]));
    assert_eq!(prepared["untilMs"], 340_000);
    assert_eq!(prepared["requirements"], 1);
    let participants = &prepared["participants"];
    let battery = &participants["battery"];
    assert_eq!(battery["component"]["catalog"], "study/catalog.json");
    assert_eq!(battery["component"]["file"], "ReserveBattery.fmu");
    assert_eq!(
        battery["component"]["arguments"],
        json!([
            "--crossing",
            "charge:threshold:low",
            "--crossing",
            "charge:reserveThreshold:atReserve"
        ])
    );
    // Every feature of the part the battery stands for, by name, as asking
    // for them by name gives them.
    let named = request(
        &mut host,
        "execution/key",
        json!({"revision": 1, "target": "ReserveStation::Station::battery",
               "features": ["charge", "loadPower"]}),
    )?;
    for name in ["charge", "loadPower"] {
        assert_eq!(battery["features"][name], named["features"][name]);
    }
    assert_eq!(
        prepared["keys"]["ReserveStation::Station::battery"],
        named["key"]
    );
    assert_eq!(
        participants["manager"]["engine"],
        "intersect.state-machine@1"
    );
    assert_eq!(participants["manager"]["input"]["id"], "manager");
    assert_eq!(participants["reserve"]["kind"], "sysml");
    assert_ne!(
        participants["reserve"]["engine"],
        participants["manager"]["engine"]
    );
    // This host was given no way to reach an FMU, and says so by name.
    let refused = request(
        &mut host,
        "engine/run",
        json!({"prepared": prepared, "case": "early"}),
    );
    assert_eq!(
        refused.err().as_deref(),
        Some("ReserveStudy.bind:2: component battery: this host cannot reach a component runner")
    );
    Ok(())
}

#[test]
#[cfg_attr(not(feature = "milestone-tests"), ignore = "milestone")]
fn a_binding_of_model_elements_runs_and_is_reproduced_by_the_one_host() -> Result<(), String> {
    const BINDING: &str = "binding Managed {
    manager is sysml \"ReserveStation::PowerManager\" for \"ReserveStation::Station::manager\"
    reserve is sysml \"ReserveStation::ChargeReserve\"
    record manager.state every 1 s
    run until 3 s
    case baseline
    case early { manager.thresholdPercent is 25 }
}";
    let mut host = analyzed("file:///workspace/station.sysml", STATION)?;
    let prepared = request(
        &mut host,
        "engine/prepare",
        json!({"revision": 1, "binding": BINDING, "path": "Managed.bind"}),
    )?;
    let ran = request(
        &mut host,
        "engine/run",
        json!({"prepared": prepared, "case": "early"}),
    )?;
    let trace = &ran["trace"];
    assert_eq!(ran["report"]["case"], "early");
    // The machine stands for the usage the binding names, by its key.
    let manager = request(
        &mut host,
        "execution/key",
        json!({"revision": 1, "target": "ReserveStation::Station::manager"}),
    )?;
    assert_eq!(trace["components"][0]["element"], manager["key"]);
    assert_eq!(
        trace["plan"]["locked"]["sources"]["manager"]["parameters"]["thresholdPercent"],
        25
    );

    // The trace is enough to run it again, from the model as it is now.
    let again = request(
        &mut host,
        "engine/prepare",
        json!({"revision": 1, "recorded": trace}),
    )?;
    let rerun = request(&mut host, "engine/run", json!({"prepared": again}))?;
    assert_eq!(rerun["difference"], Value::Null);
    assert_eq!(rerun["reproduced"], true);
    assert_eq!(&rerun["trace"]["entries"], &trace["entries"]);
    Ok(())
}
