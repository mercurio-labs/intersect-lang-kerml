use intersect_kerml_ide::Host;
use intersect_run::{
    component::{Causality, Delivery, Registry, Values},
    state_machine,
};
use serde_json::{Value, json};

const BATTERY: &str = "package BatteryDemo {
    private import ScalarValues::*;
    item def BatteryLow;
    state def PowerManager {
        entry; then Normal;
        state Normal;
        state LowPower;
        attribute thresholdPercent : Integer := 20;
        attribute normalWatts : Integer := 40;
        attribute lowPowerWatts : Integer := 10;
        transition conserve first Normal accept BatteryLow then LowPower;
    }
}";

const CONTROL_BOX: &str = "package ControlBox {
    private import ScalarValues::*;
    item def AdvancePressed;
    item def ResetPressed;
    item def PausePressed;
    state def PanelController {
        entry; then Idle;
        state Idle;
        state Ready;
        state Running;

        attribute startCount : Integer := 0;
        action recordStart {
            assign startCount := startCount + 1;
        }

        transition arm first Idle accept AdvancePressed then Ready;
        transition startPanel first Ready accept AdvancePressed do recordStart then Running;
        transition disarm first Ready accept ResetPressed then Idle;
        transition stopPanel first Running accept ResetPressed then Idle;
        transition pause first Running accept PausePressed then Ready;
    }
}";

const GUARDED: &str = "package Guarded {
    private import ScalarValues::*;
    item def Go;
    item def Back;
    state def Counter {
        entry; then A;
        state A;
        state B;
        attribute n : Integer := 0;
        attribute limit : Integer := 2;
        attribute armed : Boolean := true;
        action bump { assign n := n + 1; }
        transition forward first A accept Go if n < limit and armed do bump then B;
        transition back first B accept Back then A;
    }
}";

const NESTED: &str = "package Nested {
    item def Go;
    state def Outer {
        entry; then A;
        state A { state Inner; }
        state B;
        transition t first A accept Go then B;
    }
}";

fn request(host: &mut Host, method: &str, params: Value) -> Result<Value, String> {
    host.dispatch(json!({"method":method,"params":params}))
}

fn analyzed(uri: &str, text: &str) -> Result<Host, String> {
    let bytes = std::fs::read(std::env::var("INTERSECT_IDE_TEST_PACK").map_err(|e| e.to_string())?)
        .map_err(|e| e.to_string())?;
    let mut host = Host::default();
    host.load_pack_for_analysis(bytes)?;
    let analysis = request(
        &mut host,
        "workspace/analyze",
        json!({"revision":1,"sources":[{"uri":uri,"text":text}]}),
    )?;
    if analysis["clean"] != true {
        return Err(format!("model has diagnostics: {analysis}"));
    }
    Ok(host)
}

#[test]
fn execution_requires_an_explicit_current_project_revision() {
    let mut host = Host::default();
    for method in ["execution/sites", "execution/lower"] {
        assert!(request(&mut host, method, json!({})).is_err_and(|e| e.contains("stale")));
        assert!(
            request(&mut host, method, json!({"revision":0}))
                .is_err_and(|e| e.contains("No current project"))
        );
    }
}

#[test]
#[cfg_attr(not(feature = "milestone-tests"), ignore = "milestone")]
fn a_linked_state_definition_lowers_to_a_component_that_runs() -> Result<(), String> {
    let uri = "file:///battery.sysml";
    let mut host = analyzed(uri, BATTERY)?;
    let catalog = request(
        &mut host,
        "execution/sites",
        json!({"revision":1,"uri":uri}),
    )?;
    let sites = catalog["sites"].as_array().ok_or("Missing sites")?;
    assert_eq!(sites.len(), 1, "{catalog}");
    let site = &sites[0];
    assert_eq!(site["supported"], true, "{site}");
    assert_eq!(site["label"], "BatteryDemo::PowerManager");
    assert_eq!(site["engine"], "intersect.state-machine@1");
    assert_eq!(site["range"]["start"]["line"], 3);

    let lowered = request(
        &mut host,
        "execution/lower",
        json!({"revision":1,"id":site["id"],"instance":"manager"}),
    )?;
    assert_eq!(lowered["engine"], "intersect.state-machine@1");
    let input = &lowered["input"];
    assert_eq!(input["element"], site["key"], "{input}");
    assert_eq!(input["chart"]["initial"], "Normal");
    assert_eq!(
        input["chart"]["transitions"],
        json!([{"id":"conserve","from":"Normal","event":"BatteryLow","to":"LowPower"}])
    );
    assert!(
        input["elements"]["transitions"]["conserve"].is_string(),
        "{input}"
    );
    assert!(
        input["elements"]["events"]["BatteryLow"].is_string(),
        "{input}"
    );

    let mut registry = Registry::new();
    registry
        .register(state_machine::ENGINE_ID, state_machine::instantiate)
        .map_err(|e| e.to_string())?;
    let engine = lowered["engine"].as_str().ok_or("Missing engine")?;
    let mut manager = registry
        .instantiate(engine, input, &Values::new())
        .map_err(|e| e.to_string())?;
    let descriptor = manager.describe().clone();
    assert_eq!(descriptor.id, "manager");
    assert_eq!(descriptor.element.as_deref(), site["key"].as_str());
    let threshold = descriptor
        .variable("thresholdPercent")
        .ok_or("thresholdPercent is declared")?;
    assert_eq!(threshold.causality, Causality::Parameter);
    assert!(threshold.element.is_some());

    manager.initialize(0).map_err(|e| e.to_string())?;
    let read = |manager: &dyn intersect_run::component::Component| {
        manager
            .get(&["state", "thresholdPercent", "normalWatts", "lowPowerWatts"])
            .map_err(|e| e.to_string())
    };
    assert_eq!(
        json!(read(manager.as_ref())?),
        json!({"state":"Normal","thresholdPercent":20,"normalWatts":40,"lowPowerWatts":10})
    );
    manager.step(43_000).map_err(|e| e.to_string())?;
    assert_eq!(
        manager.deliver("BatteryLow").map_err(|e| e.to_string())?,
        Delivery::Applied
    );
    assert_eq!(read(manager.as_ref())?["state"], json!("LowPower"));
    let cause = manager.explain().ok_or("the transition has a cause")?;
    assert_eq!(cause.label.as_deref(), Some("conserve"));
    assert_eq!(
        cause.element.as_deref(),
        input["elements"]["transitions"]["conserve"].as_str()
    );
    assert!(matches!(
        manager.deliver("BatteryLow").map_err(|e| e.to_string())?,
        Delivery::Rejected(_)
    ));
    Ok(())
}

fn lowered_component(
    host: &mut Host,
    uri: &str,
) -> Result<(Value, Box<dyn intersect_run::component::Component>), String> {
    let catalog = request(host, "execution/sites", json!({"revision":1,"uri":uri}))?;
    let site = &catalog["sites"][0];
    if site["supported"] != true {
        return Err(format!("not supported: {site}"));
    }
    let lowered = request(
        host,
        "execution/lower",
        json!({"revision":1,"id":site["id"]}),
    )?;
    // An engine host compiles the returned Rcore and supplies it as hooks.
    let hooks: intersect_kerml_eval::state_lowering::LoweredHooks =
        serde_json::from_value(lowered["hooks"].clone()).map_err(|e| e.to_string())?;
    let hooks = intersect_kerml_eval::state_hooks::RcoreChartHooks::compile(&hooks)?;
    let component =
        state_machine::instantiate_with(&lowered["input"], &Values::new(), Box::new(hooks))
            .map_err(|e| e.to_string())?;
    Ok((lowered, component))
}

#[test]
#[cfg_attr(not(feature = "milestone-tests"), ignore = "milestone")]
fn the_control_box_runs_from_its_linked_model_and_counts_starts() -> Result<(), String> {
    let uri = "file:///control-box.sysml";
    let mut host = analyzed(uri, CONTROL_BOX)?;
    let (lowered, mut controller) = lowered_component(&mut host, uri)?;
    let input = &lowered["input"];
    assert_eq!(input["variables"][0]["name"], "startCount", "{input}");
    assert_eq!(input["parameters"], json!([]));
    assert_eq!(input["hooks"]["effects"], json!({"startPanel": "effect_0"}));
    let source = lowered["hooks"]["source"].as_str().ok_or("Missing Rcore")?;
    assert!(
        source.contains("pub fn effect_0_startCount(startCount:Int64)->Int64 = (startCount + 1);"),
        "{source}"
    );
    let count = controller
        .describe()
        .variable("startCount")
        .ok_or("startCount is declared")?
        .clone();
    assert_eq!(count.causality, Causality::Local);
    assert!(count.element.is_some());

    controller.initialize(0).map_err(|e| e.to_string())?;
    let mut observed = Vec::new();
    for event in [
        "AdvancePressed",
        "AdvancePressed",
        "PausePressed",
        "AdvancePressed",
        "ResetPressed",
        "PausePressed",
    ] {
        let delivery = controller.deliver(event).map_err(|e| e.to_string())?;
        let values = controller
            .get(&["state", "startCount"])
            .map_err(|e| e.to_string())?;
        observed.push((
            delivery == Delivery::Applied,
            values["state"].clone(),
            values["startCount"].clone(),
        ));
    }
    assert_eq!(
        observed,
        [
            (true, json!("Ready"), json!(0)),
            (true, json!("Running"), json!(1)),
            (true, json!("Ready"), json!(1)),
            (true, json!("Running"), json!(2)),
            (true, json!("Idle"), json!(2)),
            (false, json!("Idle"), json!(2)),
        ]
    );
    Ok(())
}

#[test]
#[cfg_attr(not(feature = "milestone-tests"), ignore = "milestone")]
fn a_guard_compiled_from_sysml_decides_the_transition() -> Result<(), String> {
    let uri = "file:///guarded.sysml";
    let mut host = analyzed(uri, GUARDED)?;
    let (lowered, mut counter) = lowered_component(&mut host, uri)?;
    let source = lowered["hooks"]["source"].as_str().ok_or("Missing Rcore")?;
    assert!(
        source.contains("->Bool = ((n < limit) && armed);"),
        "{source}"
    );
    let parameters = lowered["input"]["parameters"]
        .as_array()
        .ok_or("Missing parameters")?
        .iter()
        .map(|item| item["name"].clone())
        .collect::<Vec<_>>();
    assert_eq!(parameters, [json!("limit"), json!("armed")]);
    counter.initialize(0).map_err(|e| e.to_string())?;
    let mut applied = Vec::new();
    for event in ["Go", "Back", "Go", "Back", "Go"] {
        applied.push(counter.deliver(event).map_err(|e| e.to_string())? == Delivery::Applied);
    }
    // The third Go finds n equal to limit, so its guard fails.
    assert_eq!(applied, [true, true, true, true, false]);
    let values = counter.get(&["state", "n"]).map_err(|e| e.to_string())?;
    assert_eq!(json!(values), json!({"state":"A","n":2}));
    Ok(())
}

#[test]
#[cfg_attr(not(feature = "milestone-tests"), ignore = "milestone")]
fn an_unsupported_construct_is_refused_by_name_rather_than_dropped() -> Result<(), String> {
    let uri = "file:///nested.sysml";
    let mut host = analyzed(uri, NESTED)?;
    let catalog = request(
        &mut host,
        "execution/sites",
        json!({"revision":1,"uri":uri}),
    )?;
    let site = &catalog["sites"][0];
    assert_eq!(site["supported"], false, "{catalog}");
    assert!(
        site["message"]
            .as_str()
            .is_some_and(|message| message.contains("not lowered yet")),
        "{site}"
    );
    assert!(
        request(
            &mut host,
            "execution/lower",
            json!({"revision":1,"id":site["id"]})
        )
        .is_err_and(|message| message.contains("not lowered yet"))
    );
    Ok(())
}
