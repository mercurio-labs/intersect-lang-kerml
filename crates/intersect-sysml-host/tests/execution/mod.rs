use intersect_run::{
    component::{Causality, Delivery, Registry, Values},
    state_machine,
};
use intersect_sysml_host::Host;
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

#[test]
#[cfg_attr(not(feature = "milestone-tests"), ignore = "milestone")]
fn a_requirement_lowers_by_name_to_the_values_it_states() -> Result<(), String> {
    let uri = "file:///reserve.sysml";
    let source = BATTERY.replace(
        "    item def BatteryLow;",
        "    requirement def ChargeReserve {
        doc /* The station keeps a reserve. */
        attribute reservePercent : Integer := 10;
        attribute minimumSeconds : Integer := 300;
        attribute owner : String;
    }
    item def BatteryLow;",
    );
    let mut host = analyzed(uri, &source)?;
    // Only the state machine runs, so only it is listed.
    let catalog = request(
        &mut host,
        "execution/sites",
        json!({"revision":1,"uri":uri}),
    )?;
    assert_eq!(
        catalog["sites"].as_array().map(Vec::len),
        Some(1),
        "{catalog}"
    );

    let lowered = request(
        &mut host,
        "execution/lower",
        json!({"revision":1,"target":"BatteryDemo::ChargeReserve","instance":"criterion"}),
    )?;
    assert_eq!(lowered["engine"], "intersect.constants@1");
    assert_eq!(lowered["label"], "BatteryDemo::ChargeReserve");
    let criterion = intersect_run::constants::instantiate(&lowered["input"], &Values::new())
        .map_err(|e| e.to_string())?;
    let descriptor = criterion.describe();
    assert_eq!(descriptor.id, "criterion");
    assert!(descriptor.element.is_some());
    // The attribute with no value is not a value the requirement states.
    assert_eq!(descriptor.variables.len(), 2);
    let reserve = descriptor
        .variable("reservePercent")
        .ok_or("reservePercent is declared")?;
    assert_eq!(reserve.causality, Causality::Parameter);
    assert_eq!(reserve.start, Some(json!(10)));
    assert!(reserve.element.is_some());

    // An engine host can ask for an element's key and for the unit table.
    let found = request(
        &mut host,
        "execution/key",
        json!({"revision":1,"target":"BatteryDemo::ChargeReserve"}),
    )?;
    assert_eq!(found["key"], lowered["input"]["element"]);
    let units = request(&mut host, "execution/units", json!({}))?;
    assert_eq!(units["%"]["factor"], 0.01);
    // An instance may stand for another element than its definition.
    let placed = request(
        &mut host,
        "execution/lower",
        json!({"revision":1,"target":"BatteryDemo::PowerManager","for":"BatteryDemo::ChargeReserve"}),
    )?;
    assert_eq!(placed["input"]["element"], found["key"]);

    // The same request still lowers the state machine by name.
    let manager = request(
        &mut host,
        "execution/lower",
        json!({"revision":1,"target":"BatteryDemo::PowerManager"}),
    )?;
    assert_eq!(manager["engine"], "intersect.state-machine@1");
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
            .is_some_and(|message| message
                .contains("a state that holds states needs `entry; then <state>;`")),
        "{site}"
    );
    assert!(
        request(
            &mut host,
            "execution/lower",
            json!({"revision":1,"id":site["id"]})
        )
        .is_err_and(|message| message.contains("a state that holds states needs"))
    );
    Ok(())
}

/// The battery model with a state diagram of its power manager.
const BATTERY_WITH_VIEW: &str = "package BatteryDemo {
    private import ScalarValues::*;
    private import StandardViewDefinitions::*;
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
    state manager : PowerManager;
    view managerStates : StateTransitionView { expose manager; }
}";

/// Every durable element key under `binding` in a scene, by walking the whole
/// response. `binding.elementId` is local to one analysis; `binding.key` is the
/// durable key, and it is the one a trace carries.
fn bound_elements(value: &Value, found: &mut Vec<String>) {
    match value {
        Value::Object(members) => {
            if let Some(key) = members
                .get("binding")
                .and_then(|binding| binding["key"].as_str())
            {
                found.push(key.to_owned());
            }
            members
                .values()
                .for_each(|member| bound_elements(member, found));
        }
        Value::Array(items) => items.iter().for_each(|item| bound_elements(item, found)),
        _ => {}
    }
}

#[test]
#[cfg_attr(not(feature = "milestone-tests"), ignore = "milestone")]
fn lowered_state_keys_are_the_keys_of_the_state_diagrams_nodes() -> Result<(), String> {
    let uri = "file:///battery.sysml";
    let mut host = analyzed(uri, BATTERY_WITH_VIEW)?;
    let catalog = request(
        &mut host,
        "execution/sites",
        json!({"revision":1,"uri":uri}),
    )?;
    let site = &catalog["sites"][0];
    let lowered = request(
        &mut host,
        "execution/lower",
        json!({"revision":1,"id":site["id"],"instance":"manager"}),
    )?;
    let states = lowered["input"]["elements"]["states"]
        .as_object()
        .ok_or("the input names its states' elements")?;
    assert_eq!(states.len(), 2, "{states:?}");

    let views = request(&mut host, "views/catalog", json!({"revision":1}))?;
    let view = views["views"]
        .as_array()
        .and_then(|views| views.iter().find(|view| view["name"] == "managerStates"))
        .ok_or_else(|| format!("managerStates is in the catalog: {views}"))?;
    let scene = request(
        &mut host,
        "views/scene",
        json!({"revision":1,"viewKey":view["key"]}),
    )?;
    // With an output folder, keep the scene and the engine input for a viewer to use.
    if let Some(folder) = std::env::var_os("INTERSECT_SLICE_FIXTURE_DIR") {
        let folder = std::path::PathBuf::from(folder);
        let write = |name: &str, value: &Value| {
            std::fs::write(folder.join(name), value.to_string()).map_err(|e| e.to_string())
        };
        write("battery-manager.scene.json", &scene)?;
        write("battery-manager.lowered.json", &lowered)?;
        // With FMPy and the battery FMU as well, record a run whose signals
        // carry these same keys.
        if let (Some(python), Some(fmu)) = (
            std::env::var_os("INTERSECT_FMPY_PYTHON"),
            std::env::var_os("INTERSECT_BATTERY_FMU"),
        ) {
            let trace = battery_run(&lowered["input"], python.as_ref(), fmu.as_ref())?;
            write("battery-manager.trace.json", &trace)?;
        }
    }
    let mut drawn = Vec::new();
    bound_elements(&scene, &mut drawn);
    for (state, key) in states {
        let key = key.as_str().ok_or("a state key is text")?;
        assert!(drawn.iter().any(|bound| bound == key), "{state} is drawn");
    }
    // The transition the trace names as a cause is on the diagram too.
    let conserve = lowered["input"]["elements"]["transitions"]["conserve"]
        .as_str()
        .ok_or("the transition has a key")?;
    assert!(drawn.iter().any(|bound| bound == conserve));

    // The descriptor carries the same keys, so a trace of this component does too.
    let component =
        state_machine::instantiate(&lowered["input"], &Values::new()).map_err(|e| e.to_string())?;
    let state = component
        .describe()
        .variable("state")
        .ok_or("state is declared")?
        .clone();
    assert_eq!(json!(state.value_elements), json!(states));

    Ok(())
}

/// Run the battery FMU with a lowered manager under the battery example's binding.
fn battery_run(
    manager: &Value,
    python: &std::path::Path,
    fmu: &std::path::Path,
) -> Result<Value, String> {
    use intersect_run::{
        bridge::{BridgeComponent, ProcessTransport, fmpy_command},
        component::{Component, Unit},
        compose::Binding,
        coordinator::Coordinator,
    };
    let text = |error: intersect_run::component::ComponentError| error.to_string();
    let binding = Binding::parse(include_str!(
        "../../../../docs/examples/binding-battery/BatteryPower.bind"
    ))
    .map_err(|error| error.to_string())?;
    let battery = BridgeComponent::connect(
        ProcessTransport::spawn(fmpy_command(python, fmu, "battery", 1_000_000))?,
        &Values::new(),
    )
    .map_err(text)?;
    let manager = state_machine::instantiate(manager, &Values::new()).map_err(text)?;
    let unit = |label: &str, base: &[(&str, i8)], factor: Option<f64>| {
        let base = base
            .iter()
            .map(|(symbol, power)| ((*symbol).into(), *power));
        let unit = Unit {
            label: label.into(),
            base: base.collect(),
            factor,
            offset: None,
        };
        (label.to_owned(), unit)
    };
    let watt = [("kg", 1), ("m", 2), ("s", -3)];
    let units = [
        unit("%", &[], Some(0.01)),
        unit("W", &watt, None),
        unit("s", &[("s", 1)], None),
    ]
    .into_iter()
    .collect();
    let descriptors = [battery.describe().clone(), manager.describe().clone()];
    let plan = binding
        .plan(
            &descriptors.iter().collect::<Vec<_>>(),
            &units,
            1_000_000,
            70_000,
        )
        .map_err(|error| error.to_string())?;
    let trace = Coordinator::new(plan, vec![Box::new(battery), manager])
        .and_then(Coordinator::run)
        .map_err(text)?;
    serde_json::to_value(trace).map_err(|error| error.to_string())
}

/// The study example: a station, the requirement on it and the analysis case
/// that compares two designs.
const STATION: &str = include_str!("../../../../docs/examples/study-reserve/station.sysml");

fn composed(host: &mut Host, target: &str) -> Result<String, String> {
    let result = request(
        host,
        "execution/compose",
        json!({"revision":1,"target":target}),
    )?;
    Ok(result["text"].as_str().ok_or("Missing text")?.to_owned())
}

#[test]
#[cfg_attr(not(feature = "milestone-tests"), ignore = "milestone")]
fn a_part_definition_composes_to_a_binding_with_no_hand_written_rule() -> Result<(), String> {
    let mut host = analyzed("file:///station.sysml", STATION)?;
    let text = composed(&mut host, "ReserveStation::Station")?;
    assert_eq!(
        text,
        "binding Station {
    battery is component \"catalog:ReserveBattery\" for \"ReserveStation::Station::battery\"
    load is component \"catalog:Load\" for \"ReserveStation::Station::load\"
    manager is sysml \"ReserveStation::PowerManager\" for \"ReserveStation::Station::manager\"

    when battery.charge crosses below manager.thresholdPercent %
        send conserve to manager for \"ReserveStation::PowerManager::conserve\"

    set load.requestedPower from manager.state {
        Normal gives manager.normalWatts
        LowPower gives manager.lowPowerWatts
    } for \"ReserveStation::Station::command\"
    connect load.actualPower to battery.loadPower for \"ReserveStation::Station::supply\"

    record battery.charge, load.actualPower, manager.state every 1 s
    record each transition
}
"
    );
    // The text is a binding: it reads back, and prints as itself.
    let binding = intersect_run::compose::Binding::parse(&text).map_err(|e| e.to_string())?;
    assert_eq!(binding.to_string(), text);

    // A machine with a change trigger lowers with an event named after the
    // transition, and says what it waits for and what its states give.
    let lowered = request(
        &mut host,
        "execution/lower",
        json!({"revision":1,"target":"ReserveStation::PowerManager","instance":"manager"}),
    )?;
    assert_eq!(
        lowered["input"]["chart"]["transitions"],
        json!([{"id":"conserve","from":"Normal","event":"conserve","to":"LowPower"}])
    );
    let names = |list: &Value| {
        list.as_array().map(|items| {
            items
                .iter()
                .map(|item| item["name"].clone())
                .collect::<Vec<_>>()
        })
    };
    assert_eq!(
        names(&lowered["input"]["parameters"]),
        Some(vec![
            json!("thresholdPercent"),
            json!("normalWatts"),
            json!("lowPowerWatts")
        ])
    );
    Ok(())
}

#[test]
#[cfg_attr(not(feature = "milestone-tests"), ignore = "milestone")]
fn an_analysis_case_composes_to_a_study_with_its_requirement_and_cases() -> Result<(), String> {
    let mut host = analyzed("file:///station.sysml", STATION)?;
    let text = composed(&mut host, "ReserveStation::ReserveStudy")?;
    for line in [
        "binding ReserveStudy {",
        "    reserve is sysml \"ReserveStation::ChargeReserve\"",
        "    when battery.charge crosses below reserve.reservePercent %\n        record ReserveReached for \"ReserveStation::ChargeReserve\"",
        "    run until 340 s",
        "    measure reserveSeconds is time of ReserveReached in s",
        "    require reserveSeconds at least reserve.minimumSeconds s for \"ReserveStation::ChargeReserve\"",
        "    case baseline\n    case early { manager.thresholdPercent is 25 }",
    ] {
        assert!(text.contains(line), "missing {line:?} in\n{text}");
    }
    // A variable is matched by name to a feature of the part it stands for.
    let found = request(
        &mut host,
        "execution/key",
        json!({"revision":1,"target":"ReserveStation::Station::battery","features":["charge","loadPower","threshold"]}),
    )?;
    let features = found["features"].as_object().ok_or("Missing features")?;
    assert_eq!(features.keys().collect::<Vec<_>>(), ["charge", "loadPower"]);
    assert_ne!(features["charge"], found["key"]);
    Ok(())
}

#[test]
#[cfg_attr(not(feature = "milestone-tests"), ignore = "milestone")]
fn what_the_generator_does_not_read_is_refused_by_name() -> Result<(), String> {
    let refused = |source: String, target: &str| -> Result<String, String> {
        let mut host = analyzed("file:///station.sysml", &source)?;
        composed(&mut host, target)
            .err()
            .ok_or_else(|| "the model should be refused".to_owned())
    };
    // An input nothing is connected to.
    let unconnected = refused(
        STATION.replace(
            "        connection sense connect battery.charge to manager.charge;\n",
            "",
        ),
        "ReserveStation::Station",
    )?;
    assert!(
        unconnected.contains("manager.charge is not connected to anything"),
        "{unconnected}"
    );
    // A state that does not say what an output is.
    let silent = refused(
        STATION.replace(
            "state LowPower { entry assign requestedPower := lowPowerWatts; }",
            "state LowPower;",
        ),
        "ReserveStation::Station",
    )?;
    assert!(
        silent.contains("state LowPower does not say what requestedPower is"),
        "{silent}"
    );
    // A condition that is not a level.
    let shaped = refused(
        STATION.replace(
            "accept when charge <= thresholdPercent / 100",
            "accept when charge * 2 > 1",
        ),
        "ReserveStation::Station",
    )?;
    assert!(
        shaped.contains("expected `<value> <= <attribute>`"),
        "{shaped}"
    );
    // A requirement that measures nothing of a run.
    let timeless = refused(
        STATION.replace(
            "timeWhen(station.battery.charge <= reservePercent / 100) >= minimumSeconds",
            "reservePercent <= minimumSeconds",
        ),
        "ReserveStation::ReserveStudy",
    )?;
    assert!(
        timeless.contains("or a value of the subject, compared by `>=` or `<=`"),
        "{timeless}"
    );
    // Something that is neither a part definition nor an analysis case.
    let other = refused(STATION.to_owned(), "ReserveStation::PowerManager")?;
    assert!(
        other.contains("generated from a part definition or an analysis case definition"),
        "{other}"
    );
    Ok(())
}

const GARAGE: &str = "package Garage {
    item def StartPressed;
    item def StopPressed;
    state def Driving {
        entry; then Parked;
        state Parked;
        state Moving;
        transition drive first Parked accept StartPressed then Moving;
        transition park first Moving accept StopPressed then Parked;
    }
    part def Wheel;
    part def Vehicle { part wheels : Wheel[4]; }
    part def Car { state driving : Driving; }
}";

#[test]
#[cfg_attr(not(feature = "milestone-tests"), ignore = "milestone")]
fn a_part_definition_with_nothing_that_runs_is_not_offered() -> Result<(), String> {
    let mut host = analyzed("file:///garage.sysml", GARAGE)?;
    // Parts alone do nothing together: only the definition with a state usage
    // is offered as a whole.
    let roots = request(&mut host, "execution/roots", json!({"revision":1}))?;
    let listed = roots["roots"]
        .as_array()
        .ok_or("Missing roots")?
        .iter()
        .map(|root| {
            (
                root["target"].as_str().unwrap_or_default(),
                root["supported"] == true,
            )
        })
        .collect::<Vec<_>>();
    assert_eq!(listed, [("Garage::Car", true)], "{roots}");
    let text = composed(&mut host, "Garage::Car")?;
    assert!(
        text.contains("    record driving.state every 1 s"),
        "{text}"
    );
    // Asked for by name, the other is refused in terms of the model, not of
    // the text that would have been generated from it.
    let refused = composed(&mut host, "Garage::Vehicle")
        .err()
        .ok_or("a definition with nothing that runs should be refused")?;
    assert!(
        refused.contains(
            "has parts but nothing that runs: give it a state usage, or connect its parts"
        ),
        "{refused}"
    );
    assert!(!refused.contains("read back"), "{refused}");
    Ok(())
}

const LAYERS: &str = "package Layers {
    item def Go;
    item def Stop;
    item def Next;
    state def Machine {
        entry; then Off;
        state Off;
        state On {
            entry; then Warm;
            state Warm;
            state Hot;
            transition heat first Warm accept Next then Hot;
            transition cool first Hot accept Stop then Warm;
        }
        transition on first Off accept Go then On;
        transition off first On accept Stop then Off;
    }
}";

#[test]
#[cfg_attr(not(feature = "milestone-tests"), ignore = "milestone")]
fn a_state_that_holds_states_runs_as_its_innermost_states() -> Result<(), String> {
    let uri = "file:///layers.sysml";
    let mut host = analyzed(uri, LAYERS)?;
    let (lowered, mut machine) = lowered_component(&mut host, uri)?;
    let chart = &lowered["input"]["chart"];
    assert_eq!(chart["initial"], "Off");
    // The hierarchy is handed to the engine as the model states it.
    assert_eq!(
        chart["states"],
        json!([
            {"id":"Off"},
            {"id":"On","initial":"Warm"},
            {"id":"Warm","parent":"On"},
            {"id":"Hot","parent":"On"},
        ])
    );
    assert_eq!(
        chart["transitions"],
        json!([
            {"id":"heat","from":"Warm","event":"Next","to":"Hot"},
            {"id":"cool","from":"Hot","event":"Stop","to":"Warm"},
            {"id":"on","from":"Off","event":"Go","to":"On"},
            {"id":"off","from":"On","event":"Stop","to":"Off"},
        ])
    );
    // `state` is the innermost active state, so `On` is not one of its values.
    let state = machine
        .describe()
        .variable("state")
        .ok_or("state is declared")?;
    assert_eq!(
        json!(state.value_type),
        json!({"enum":["Off","Warm","Hot"]})
    );
    assert_eq!(state.value_elements.len(), 3);

    machine.initialize(0).map_err(|e| e.to_string())?;
    let mut observed = Vec::new();
    for event in ["Go", "Next", "Stop", "Stop", "Next"] {
        let delivery = machine.deliver(event).map_err(|e| e.to_string())?;
        let values = machine.get(&["state"]).map_err(|e| e.to_string())?;
        observed.push((delivery == Delivery::Applied, values["state"].clone()));
    }
    // Entering `On` enters `Warm`. In `Hot`, `Stop` is taken by `cool`
    // before `off` is considered; in `Warm` it is `off` that takes it.
    assert_eq!(
        observed,
        [
            (true, json!("Warm")),
            (true, json!("Hot")),
            (true, json!("Warm")),
            (true, json!("Off")),
            (false, json!("Off")),
        ]
    );
    Ok(())
}

/// The wider study example: states within a state, a condition met from
/// below, requirements with several comparisons, and a value that never
/// changes.
const SOLAR: &str = include_str!("../../../../docs/examples/study-solar/station.sysml");
const SOLAR_BINDING: &str = include_str!("../../../../docs/examples/study-solar/SolarStudy.bind");

#[test]
#[cfg_attr(not(feature = "milestone-tests"), ignore = "milestone")]
fn a_wider_study_composes_to_the_binding_its_example_keeps() -> Result<(), String> {
    let mut host = analyzed("file:///station.sysml", SOLAR)?;
    let text = composed(&mut host, "SolarStation::SolarStudy")?;
    assert_eq!(text, SOLAR_BINDING);
    for line in [
        // A condition met from below, on a transition out of a state that holds states.
        "    when battery.charge crosses above manager.resumePercent %\n        send resume to manager for \"SolarStation::PowerManager::resume\"",
        // A transition within such a state is named where it lies.
        "send shed to manager for \"SolarStation::PowerManager::Conserving::shed\"",
        // `Saving` says nothing itself and takes what `Conserving` says.
        "        Saving gives manager.savingWatts\n        Standby gives manager.standbyWatts",
        // Two comparisons joined by `and`, each held throughout the run.
        "    measure bandMinimum is minimum of battery.charge\n    measure bandMaximum is maximum of battery.charge",
        "    require bandMinimum at least band.floorPercent % for \"SolarStation::ChargeBand\"\n    require bandMaximum at most band.ceilingPercent % for \"SolarStation::ChargeBand\"",
        // A value of the subject itself, compared with a number.
        "    station is sysml \"SolarStation::Station\"",
        "    require massMaximum at most 12 for \"SolarStation::MassBudget\"",
        // The case states one value; the language evaluates the one computed from it.
        "    case heavy { station.batteryMass is 11 station.totalMass is 13.5 }",
    ] {
        assert!(text.contains(line), "missing {line:?} in\n{text}");
    }
    // The host says what a binding can be generated from: the study, and the
    // one part definition whose parts are connected.
    let roots = request(&mut host, "execution/roots", json!({"revision":1}))?;
    let listed = roots["roots"]
        .as_array()
        .ok_or("Missing roots")?
        .iter()
        .map(|root| {
            (
                root["target"].as_str().unwrap_or_default(),
                root["kind"].as_str().unwrap_or_default(),
                root["supported"] == true,
            )
        })
        .collect::<Vec<_>>();
    assert_eq!(
        listed,
        [
            ("SolarStation::Station", "composition", true),
            ("SolarStation::SolarStudy", "study", true),
        ]
    );
    assert_eq!(
        roots["roots"][1]["cases"],
        json!(["clear", "overcast", "heavy"])
    );
    assert_eq!(roots["roots"][1]["requirements"], 4);
    // A requirement that reads none of its own values does not take part.
    assert!(!text.contains("mass is sysml"), "{text}");

    let refused = |source: String| -> Result<String, String> {
        let mut host = analyzed("file:///station.sysml", &source)?;
        composed(&mut host, "SolarStation::SolarStudy")
            .err()
            .ok_or_else(|| "the model should be refused".to_owned())
    };
    // A comparison the generator cannot judge is named, not dropped.
    let strict = refused(SOLAR.replace("station.totalMass <= 12.0", "station.totalMass < 12.0"))?;
    assert!(strict.contains("compared by `>=` or `<=`"), "{strict}");
    let joined = refused(SOLAR.replace(
        "station.battery.charge >= floorPercent / 100 and",
        "station.battery.charge >= floorPercent / 100 or",
    ))?;
    assert!(joined.contains("compared by `>=` or `<=`"), "{joined}");
    // A definition that cannot be read in full is still listed, with the reason.
    let mut partly = analyzed(
        "file:///station.sysml",
        &SOLAR.replace("station.totalMass <= 12.0", "station.totalMass < 12.0"),
    )?;
    let roots = request(&mut partly, "execution/roots", json!({"revision":1}))?;
    assert_eq!(roots["roots"][0]["supported"], true, "{roots}");
    assert_eq!(roots["roots"][1]["supported"], false, "{roots}");
    assert!(
        roots["roots"][1]["message"]
            .as_str()
            .is_some_and(|message| message.contains("compared by `>=` or `<=`")),
        "{roots}"
    );
    let assumed = refused(SOLAR.replace(
        "require constraint { station.totalMass <= 12.0 }",
        "assume constraint { station.totalMass <= 12.0 }",
    ))?;
    assert!(
        assumed.contains("an assumed constraint is not studied"),
        "{assumed}"
    );
    Ok(())
}
