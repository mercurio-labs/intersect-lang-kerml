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
    state def PanelController {
        entry; then Idle;
        state Idle;
        state Running;
        attribute startCount : Integer := 0;
        action recordStart { assign startCount := startCount + 1; }
        transition startPanel first Idle accept AdvancePressed do recordStart then Running;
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

#[test]
#[cfg_attr(not(feature = "milestone-tests"), ignore = "milestone")]
fn a_transition_effect_is_refused_by_name_rather_than_dropped() -> Result<(), String> {
    let uri = "file:///control-box.sysml";
    let mut host = analyzed(uri, CONTROL_BOX)?;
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
