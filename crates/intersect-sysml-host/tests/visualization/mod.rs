use intersect_sysml_host::{Host, PrepareCommand, Source};
use serde_json::{Value, json};
use std::collections::BTreeMap;

fn request(host: &mut Host, method: &str, params: Value) -> Result<Value, String> {
    host.dispatch(json!({"method": method, "params": params}))
}

#[test]
#[cfg_attr(not(feature = "milestone-tests"), ignore = "milestone")]
fn redefined_features_render_the_replacing_declarations() -> Result<(), String> {
    let path = std::env::var("INTERSECT_IDE_TEST_PACK").map_err(|e| e.to_string())?;
    let mut host = Host::default();
    host.load_pack_for_analysis(std::fs::read(path).map_err(|e| e.to_string())?)?;
    let text = "package Redefined {\npart def Base { part engine; part sensor; }\npart def Derived :> Base { part engine redefines Base::engine; part measurement redefines Base::sensor; }\npart vehicle : Derived;\nprivate import StandardViewDefinitions::*;\nview structure : InterconnectionView { expose vehicle; }\n}";
    let analysis = request(
        &mut host,
        "workspace/analyze",
        json!({"revision":1,"projectNodesOnly":true,"sources":[{"uri":"file:///redefined.sysml","text":text}]}),
    )?;
    assert_eq!(analysis["clean"], true, "{analysis}");
    let view = host
        .view_catalog(1)?
        .views
        .into_iter()
        .find(|v| v.name == "structure")
        .ok_or("Missing redefinition view")?;
    let response = host.view_scene(1, &view.key, None)?;
    response.validate()?;
    let scene = response.scene.graph()?;
    assert_eq!(scene.nodes.len(), 1);
    let children = &scene.nodes[0].children;
    assert_eq!(
        children.len(),
        2,
        "only the replacing declarations are effective"
    );
    for (child, needle) in children
        .iter()
        .zip(["part engine redefines", "part measurement redefines"])
    {
        let start = offset(text, &child.binding.range.start)?;
        let end = offset(text, &child.binding.range.end)?;
        assert!(
            text[start..end].contains(needle),
            "{}",
            text[start..end].to_owned()
        );
    }
    assert_eq!(
        children.iter().map(|n| n.title.text()).collect::<Vec<_>>(),
        ["engine", "measurement"]
    );
    assert!(!children.iter().any(|n| n.title == "sensor"));
    Ok(())
}

fn offset(text: &str, position: &intersect_views::Position) -> Result<usize, String> {
    let mut start = 0;
    for _ in 0..position.line {
        start += text[start..].find('\n').ok_or("Missing source line")? + 1;
    }
    let mut units = 0;
    for (byte, c) in text[start..].char_indices() {
        if units == position.character {
            return Ok(start + byte);
        }
        units += c.len_utf16();
    }
    if units == position.character {
        Ok(text.len())
    } else {
        Err("Invalid source coordinate".into())
    }
}

#[test]
#[cfg_attr(not(feature = "milestone-tests"), ignore = "milestone")]
fn compiled_views_and_source_commands_share_one_model() -> Result<(), String> {
    let path = std::env::var("INTERSECT_IDE_TEST_PACK")
        .map_err(|_| "Set INTERSECT_IDE_TEST_PACK to a trusted pack built with the default language features")?;
    let bytes = std::fs::read(path).map_err(|e| e.to_string())?;
    let mut host = Host::default();
    let started = std::time::Instant::now();
    let pack = host.load_pack_for_analysis(bytes)?;
    eprintln!("M10 load_pack {:.3}s", started.elapsed().as_secs_f64());
    assert_eq!(pack["nodes"], json!([]));
    let mut sources = vec![
        Source {
            uri: "file:///project/system.sysml".into(),
            text: format!(
                "// 🌕 café {{ }}\r\n{}",
                include_str!("../fixtures/system.sysml")
            ),
        },
        Source {
            uri: "file:///project/views.sysml".into(),
            text: include_str!("../fixtures/views.sysml").into(),
        },
    ];
    let analyze = |host: &mut Host, sources: &[Source], revision| {
        request(
            host,
            "workspace/analyze",
            json!({"sources": sources,"revision": revision,"projectNodesOnly":true}),
        )
    };
    let analyzed = std::time::Instant::now();
    let analysis = analyze(&mut host, &sources, 1)?;
    eprintln!("M10 analyze {:.3}s", analyzed.elapsed().as_secs_f64());
    assert_eq!(analysis["clean"], true, "{analysis}");
    let cataloged = std::time::Instant::now();
    let catalog = host.view_catalog(1)?;
    eprintln!("M10 catalog {:.3}s", cataloged.elapsed().as_secs_f64());
    let overview = catalog
        .views
        .iter()
        .find(|v| v.name == "definitions")
        .ok_or("Missing overview")?;
    let structure = catalog
        .views
        .iter()
        .find(|v| v.name == "structure")
        .ok_or("Missing structure")?;
    let rendered = std::time::Instant::now();
    let general = host.view_scene(1, &overview.key, None)?;
    eprintln!("M10 general {:.3}s", rendered.elapsed().as_secs_f64());
    assert_eq!(general.scene.graph()?.nodes.len(), 5);
    assert_eq!(general.scene.graph()?.edges.len(), 2);
    assert_eq!(general.scene.graph()?.layout.direction, "DOWN");
    let response = host.view_scene(1, &structure.key, None)?;
    response.validate()?;
    assert_eq!(response.scene.graph()?.layout.direction, "RIGHT");
    assert_eq!(response.scene.graph()?.nodes.len(), 1);
    assert_eq!(response.scene.graph()?.nodes[0].children.len(), 2);
    assert_eq!(
        response.scene.graph()?.nodes[0]
            .children
            .iter()
            .map(|n| n.ports.len())
            .sum::<usize>(),
        2
    );
    assert_eq!(response.scene.graph()?.edges.len(), 1);
    assert!(
        response
            .scene
            .graph()?
            .view
            .details
            .iter()
            .any(|d| d.label.contains("StructurePerspective"))
    );
    let wire = request(
        &mut host,
        "views/scene",
        json!({"revision":1,"viewKey":structure.key}),
    )?;
    assert_eq!(
        wire,
        serde_json::to_value(&response).map_err(|e| e.to_string())?
    );
    let tool = response
        .scene
        .palette()
        .groups
        .iter()
        .flat_map(|g| &g.entries)
        .find(|t| t.command == "sysml.createPartUsage")
        .ok_or("Missing create tool")?;
    let owner_key = structure
        .owners
        .first()
        .ok_or("Missing writable owner")?
        .key
        .clone();
    // Project palettes may rename the language's explicitly registered tools;
    // matching a command alone must not grant an unregistered tool identity.
    let mut custom = response.scene.palette().clone();
    custom.id = "project.engineering".into();
    for entry in custom.groups.iter_mut().flat_map(|g| &mut g.entries) {
        match entry.id.as_str() {
            "part" => entry.id = "equipment".into(),
            "port" => entry.id = "interface".into(),
            _ => {}
        }
    }
    custom
        .groups
        .first_mut()
        .ok_or("Missing palette group")?
        .entries
        .push(
            serde_json::from_value(json!({"id":"future","label":"Planned action","icon":"box",
            "gesture":"place","command":"sysml.createActionUsage","parameters":{},"inputs":[]}))
            .map_err(|e| e.to_string())?,
        );
    let custom_scene = host.view_scene(1, &structure.key, Some(&custom))?;
    assert!(
        custom_scene
            .capabilities
            .iter()
            .any(|c| c.tool_id == "equipment" && c.enabled)
    );
    assert!(
        custom_scene
            .capabilities
            .iter()
            .any(|c| c.tool_id == "interface" && c.enabled)
    );
    assert!(
        custom_scene
            .capabilities
            .iter()
            .any(|c| c.tool_id == "future" && !c.enabled && !c.reason.is_empty())
    );
    let alias_edit = host.prepare_view_command(PrepareCommand {
        revision: 1,
        view_key: structure.key.clone(),
        owner_key: owner_key.clone(),
        tool_id: "equipment".into(),
        arguments: BTreeMap::from([("name".into(), "aliasProbe".into())]),
        palette: Some(custom),
        scope: None,
    })?;
    request(
        &mut host,
        "views/abortCommand",
        json!({"token":alias_edit.token}),
    )?;
    assert_eq!(
        host.view_scene(1, &structure.key, None)?.scene.revision(),
        1
    );
    let command = |name: &str| PrepareCommand {
        revision: 1,
        view_key: structure.key.clone(),
        owner_key: owner_key.clone(),
        tool_id: tool.id.clone(),
        arguments: BTreeMap::from([("name".into(), name.into())]),
        palette: None,
        scope: None,
    };
    assert!(
        host.prepare_view_command(command("x; part injected"))
            .is_err()
    );
    let before = sources[0].text.clone();
    let prepared = host.prepare_view_command(command("sensor"))?;
    assert_eq!(
        host.view_scene(1, &structure.key, None)?.scene.revision(),
        1
    );
    assert_eq!(
        request(&mut host, "intersect/source", json!({"uri":sources[0].uri}))?["text"],
        before
    );
    assert!(
        host.commit_view_command(1, &prepared.token, &sources)
            .is_err()
    );
    let patch = &prepared.patches[0];
    assert_eq!(patch.uri, sources[0].uri);
    let start = offset(&before, &patch.range.start)?;
    let end = offset(&before, &patch.range.end)?;
    assert_eq!(&before[start..end], patch.original);
    sources[0]
        .text
        .replace_range(start..end, &patch.replacement);
    let accepted = host.commit_view_command(1, &prepared.token, &sources)?;
    assert_eq!(accepted["revision"], 2);
    assert!(
        accepted["nodes"]
            .as_array()
            .ok_or("Missing project nodes")?
            .iter()
            .all(|node| node["uri"]
                .as_str()
                .is_some_and(|uri| uri.starts_with("file:///project/")))
    );
    assert!(host.view_catalog(1).is_err());
    let updated = host.view_scene(2, &structure.key, None)?;
    assert!(
        updated.scene.graph()?.nodes[0]
            .children
            .iter()
            .any(|n| n.title == "sensor")
    );
    assert_eq!(
        updated.scene.graph()?.nodes[0].id,
        response.scene.graph()?.nodes[0].id
    );
    assert!(
        host.commit_view_command(1, &prepared.token, &sources)
            .is_err()
    );
    sources[0].text = before;
    analyze(&mut host, &sources, 3)?;
    assert!(
        !host
            .view_scene(3, &structure.key, None)?
            .scene
            .graph()?
            .nodes[0]
            .children
            .iter()
            .any(|n| n.title == "sensor")
    );
    // Distinct relationships between the same occurrence endpoints must not collapse.
    sources[0].text = sources[0].text.replace(
        "connect battery.supply to motor.power;",
        "connect battery.supply to motor.power;\n        connect battery.supply to motor.power;",
    );
    analyze(&mut host, &sources, 4)?;
    let parallel = host.view_scene(4, &structure.key, None)?;
    assert_eq!(parallel.scene.graph()?.edges.len(), 2);
    assert_ne!(
        parallel.scene.graph()?.edges[0].id,
        parallel.scene.graph()?.edges[1].id
    );
    assert!(
        request(
            &mut host,
            "workspace/analyze",
            json!({"revision":"invalid"})
        )
        .is_err()
    );
    assert!(host.view_catalog(4).is_err());
    analyze(&mut host, &sources, 5)?;
    assert_eq!(
        host.view_scene(5, &structure.key, None)?
            .scene
            .graph()?
            .edges
            .len(),
        2
    );
    // A view with nothing to draw is refused by name, never drawn empty.
    let needle = "expose DriveSystem::drive;";
    let start = sources[1]
        .text
        .rfind(needle)
        .ok_or("Missing structure expose")?;
    sources[1].text.replace_range(
        start..start + needle.len(),
        "expose DriveSystem::PowerPort;",
    );
    analyze(&mut host, &sources, 6)?;
    let unsupported = host
        .view_catalog(6)?
        .views
        .into_iter()
        .find(|v| v.name == "structure")
        .ok_or("Missing unsupported view")?;
    assert_eq!(
        unsupported.problems,
        [
            "Nothing this view exposes can be drawn: PowerPort (port definition). This diagram draws parts."
        ]
    );
    assert!(host.view_scene(6, &unsupported.key, None).is_err());
    Ok(())
}

/// A package that holds more than one kind of thing, with views over all of it.
const GARAGE: &str = "package Garage {
    private import ScalarValues::*;
    part def Wheel { attribute diameter : Real = 0.65; }
    part def Vehicle { part wheels : Wheel[4]; }
    part vehicle : Vehicle;
    item def StartPressed;
    item def StopPressed;
    state def Driving {
        entry; then Parked;
        state Parked;
        state Moving;
        transition drive first Parked accept StartPressed then Moving;
        transition park first Moving accept StopPressed then Parked;
    }
}
package GarageViews {
    private import StandardViewDefinitions::*;
    view overview : GeneralView { expose Garage::*; }
    view driving : StateTransitionView { expose Garage::*; }
    view named : GeneralView { expose Garage::Vehicle; expose Garage::StartPressed; }
    view nothing : GeneralView { expose Garage::StartPressed; expose Garage::Driving; }
}";

#[test]
#[cfg_attr(not(feature = "milestone-tests"), ignore = "milestone")]
fn a_view_draws_what_its_diagram_can_and_names_the_rest() -> Result<(), String> {
    let path = std::env::var("INTERSECT_IDE_TEST_PACK").map_err(|e| e.to_string())?;
    let mut host = Host::default();
    host.load_pack_for_analysis(std::fs::read(path).map_err(|e| e.to_string())?)?;
    let analyze = |host: &mut Host, text: &str, revision: u64| {
        request(
            host,
            "workspace/analyze",
            json!({"revision":revision,"projectNodesOnly":true,"sources":[{"uri":"file:///garage.sysml","text":text}]}),
        )
    };
    let analysis = analyze(&mut host, GARAGE, 1)?;
    assert_eq!(analysis["clean"], true, "{analysis}");
    let catalog = host.view_catalog(1)?;
    let view = |name: &str| {
        catalog
            .views
            .iter()
            .find(|v| v.name == name)
            .ok_or(format!("Missing view {name}"))
    };
    let drawn = |name: &str| -> Result<(Vec<String>, Vec<String>), String> {
        let view = view(name)?;
        assert_eq!(view.problems, [""; 0], "{name}");
        let response = host.view_scene(1, &view.key, None)?;
        response.validate()?;
        let scene = response.scene.graph()?;
        Ok((
            scene
                .nodes
                .iter()
                .map(|n| n.title.text().to_owned())
                .collect(),
            scene.problems.clone(),
        ))
    };
    // A whole package, whose private import adds nothing to what it shows:
    // the general view draws the parts and names what it leaves out.
    let (titles, notes) = drawn("overview")?;
    for name in ["Wheel", "Vehicle", "vehicle"] {
        assert!(titles.iter().any(|t| t.starts_with(name)), "{titles:?}");
    }
    assert_eq!(titles.len(), 3, "{titles:?}");
    assert_eq!(
        notes,
        [
            "Not drawn in this view: StartPressed, StopPressed (item definition); Driving (state definition). This diagram draws packages, and parts, ports and attributes with their definitions."
        ]
    );
    // The same expose in a state view draws the state definition.
    let (titles, notes) = drawn("driving")?;
    assert_eq!(titles, ["Driving"]);
    assert_eq!(
        notes,
        [
            "Not drawn in this view: Wheel, Vehicle (part definition); vehicle (part); StartPressed, StopPressed (item definition). This diagram draws states and state definitions."
        ]
    );
    // An element exposed by name is left out the same way.
    let (titles, notes) = drawn("named")?;
    assert_eq!(titles.len(), 1, "{titles:?}");
    assert_eq!(
        notes,
        [
            "Not drawn in this view: StartPressed (item definition). This diagram draws packages, and parts, ports and attributes with their definitions."
        ]
    );
    // Only a view with nothing to draw is refused, and it says what it found.
    let nothing = view("nothing")?;
    assert_eq!(
        nothing.problems,
        [
            "Nothing this view exposes can be drawn: StartPressed (item definition); Driving (state definition). This diagram draws packages, and parts, ports and attributes with their definitions."
        ]
    );
    assert!(host.view_scene(1, &nothing.key, None).is_err());
    // A public import offers its members as the package's own. They are not
    // followed, so the package is named and the view refused.
    let analysis = analyze(
        &mut host,
        &GARAGE.replace("private import ScalarValues", "public import ScalarValues"),
        2,
    )?;
    assert_eq!(analysis["clean"], true, "{analysis}");
    let catalog = host.view_catalog(2)?;
    let problems = |name: &str| {
        catalog
            .views
            .iter()
            .find(|v| v.name == name)
            .map(|v| v.problems.clone())
            .ok_or(format!("Missing view {name}"))
    };
    assert_eq!(
        problems("overview")?,
        [
            "This view exposes the whole package `Garage` with `::*`, and that package has a public import. This version cannot draw that. Expose the package's members by name instead, or make the import private."
        ]
    );
    assert_eq!(problems("named")?, [""; 0]);
    Ok(())
}

#[test]
#[cfg_attr(not(feature = "milestone-tests"), ignore = "milestone")]
fn general_view_creates_connections_from_visible_occurrences() -> Result<(), String> {
    let path = std::env::var("INTERSECT_IDE_TEST_PACK").map_err(|e| e.to_string())?;
    let mut host = Host::default();
    host.load_pack_for_analysis(std::fs::read(path).map_err(|e| e.to_string())?)?;
    let mut sources = vec![Source {
        uri: "file:///project/general.sysml".into(),
        text: "package Equipment { part left { port p; } part right { port p; } }\npackage Diagrams { private import StandardViewDefinitions::*; view general : GeneralView { expose Equipment::left; expose Equipment::right; } }".into(),
    }];
    let analysis = request(
        &mut host,
        "workspace/analyze",
        json!({"sources":sources,"revision":1,"projectNodesOnly":true}),
    )?;
    assert_eq!(analysis["clean"], true, "{analysis}");
    let view = host
        .view_catalog(1)?
        .views
        .into_iter()
        .find(|v| v.name == "general")
        .ok_or("Missing general view")?;
    let response = host.view_scene(1, &view.key, None)?;
    let scene = response.scene.graph()?;
    assert_eq!(scene.nodes.len(), 2);
    let left = scene
        .nodes
        .iter()
        .find(|n| n.title == "left")
        .ok_or("Missing left")?;
    let right = scene
        .nodes
        .iter()
        .find(|n| n.title == "right")
        .ok_or("Missing right")?;
    let owner_key = view
        .owners
        .iter()
        .find(|o| o.label == "Equipment")
        .ok_or("Missing namespace owner")?
        .key
        .clone();
    let mut command = PrepareCommand {
        revision: 1,
        view_key: view.key.clone(),
        owner_key,
        tool_id: "connection".into(),
        arguments: BTreeMap::from([
            ("name".into(), "wire".into()),
            ("source".into(), left.ports[0].id.clone()),
            ("target".into(), right.ports[0].id.clone()),
        ]),
        palette: None,
        scope: None,
    };
    let valid = command.clone();
    command
        .arguments
        .insert("target".into(), "right.p; part injected;".into());
    assert!(host.prepare_view_command(command.clone()).is_err());
    command = valid.clone();
    command
        .arguments
        .insert("target".into(), left.ports[0].id.clone());
    assert!(host.prepare_view_command(command.clone()).is_err());
    command = valid.clone();
    command.owner_key = left.binding.key.clone();
    assert!(host.prepare_view_command(command).is_err());
    let prepared = host.prepare_view_command(valid.clone())?;
    assert!(
        prepared.patches[0]
            .replacement
            .contains("connection wire connect 'left'.'p' to 'right'.'p';")
    );
    assert_eq!(
        host.view_scene(1, &view.key, None)?
            .scene
            .graph()?
            .edges
            .len(),
        0
    );
    let patch = &prepared.patches[0];
    let start = offset(&sources[0].text, &patch.range.start)?;
    let end = offset(&sources[0].text, &patch.range.end)?;
    sources[0]
        .text
        .replace_range(start..end, &patch.replacement);
    let accepted = host.commit_view_command(1, &prepared.token, &sources)?;
    assert_eq!(accepted["clean"], true);
    let next_response = host.view_scene(2, &view.key, None)?;
    let next = next_response.scene.graph()?;
    assert!(
        next.view
            .owners
            .iter()
            .all(|owner| owner.label != "Equipment::wire")
    );
    assert_eq!(next.view.owners[0].label, "Equipment");
    assert_eq!(next.edges.len(), 1);
    assert_eq!(next.edges[0].source, left.ports[0].id);
    assert_eq!(next.edges[0].target, right.ports[0].id);
    assert!(
        host.prepare_view_command(valid).is_err(),
        "stale commands must fail"
    );
    Ok(())
}

#[test]
#[cfg_attr(not(feature = "milestone-tests"), ignore = "milestone")]
fn shipped_layout_identities_are_distinct_from_the_current_package() -> Result<(), String> {
    let path = std::env::var("INTERSECT_IDE_TEST_PACK").map_err(|e| e.to_string())?;
    let mut host = Host::default();
    host.load_pack_for_analysis(std::fs::read(path).map_err(|e| e.to_string())?)?;
    let compatibility = request(&mut host, "views/presentationCompatibility", json!({}))?;
    let shipped = compatibility["upgradable"]
        .as_array()
        .ok_or("Missing shipped identities")?;
    // Wave 1, Wave 2, Wave 3. Older editors read only `previous`.
    assert_eq!(shipped.len(), 3, "{compatibility}");
    assert_eq!(shipped[0], compatibility["previous"]);
    assert_ne!(shipped[0], shipped[1]);
    assert_ne!(shipped[1], shipped[2]);
    assert_ne!(shipped[0], shipped[2]);
    assert!(!shipped.contains(&compatibility["current"]));
    // The Mercurio pack yields these exact values; another pack differs only
    // through its language fingerprint.
    for (variable, identity) in [
        ("INTERSECT_WAVE1_FINGERPRINT", &shipped[0]),
        ("INTERSECT_WAVE2_FINGERPRINT", &shipped[1]),
        ("INTERSECT_WAVE3_FINGERPRINT", &shipped[2]),
    ] {
        if let Ok(expected) = std::env::var(variable) {
            assert_eq!(identity.as_str(), Some(expected.as_str()));
        }
    }
    Ok(())
}

#[test]
#[cfg_attr(not(feature = "milestone-tests"), ignore = "milestone")]
fn lunar_rover_scenes_fit_the_registered_budget() -> Result<(), String> {
    let path = std::env::var("INTERSECT_IDE_TEST_PACK").map_err(|e| e.to_string())?;
    let mut host = Host::default();
    host.load_pack_for_analysis(std::fs::read(path).map_err(|e| e.to_string())?)?;
    let sources = [
        (
            "rover.sysml",
            include_str!("../fixtures/lunar-rover/rover.sysml"),
        ),
        (
            "views.sysml",
            include_str!("../fixtures/lunar-rover/views.sysml"),
        ),
        (
            "types.kerml",
            include_str!("../fixtures/lunar-rover/types.kerml"),
        ),
    ]
    .into_iter()
    .map(|(name, text)| Source {
        uri: format!("file:///project/{name}"),
        text: text.into(),
    })
    .collect::<Vec<_>>();
    let analysis = request(
        &mut host,
        "workspace/analyze",
        json!({"sources":sources,"revision":1,"projectNodesOnly":true}),
    )?;
    assert_eq!(analysis["clean"], true, "{analysis}");
    fn count(nodes: &[intersect_views::Node]) -> usize {
        nodes.iter().map(|n| 1 + count(&n.children)).sum()
    }
    for (name, roots, total) in [("overview", 6, 9), ("structure", 1, 4)] {
        let view = host
            .view_catalog(1)?
            .views
            .into_iter()
            .find(|v| v.name == name)
            .ok_or("Missing rover view")?;
        let started = std::time::Instant::now();
        let response = host.view_scene(1, &view.key, None)?;
        eprintln!("M10 rover {name} {:.3}s", started.elapsed().as_secs_f64());
        response.validate()?;
        let scene = response.scene.graph()?;
        assert_eq!(scene.nodes.len(), roots);
        assert_eq!(count(&scene.nodes), total);
        assert_eq!(
            serde_json::to_value(response).map_err(|e| e.to_string())?,
            serde_json::to_value(host.view_scene(1, &view.key, None)?).map_err(|e| e.to_string())?
        );
    }
    Ok(())
}

mod rendering;

#[test]
#[cfg_attr(not(feature = "milestone-tests"), ignore = "milestone")]
fn requirements_table_shows_each_requirement_short_name() -> Result<(), String> {
    let path = std::env::var("INTERSECT_IDE_TEST_PACK").map_err(|e| e.to_string())?;
    let mut host = Host::default();
    host.load_pack_for_analysis(std::fs::read(path).map_err(|e| e.to_string())?)?;
    let text = "package RequirementsShowcase {\n    private import StandardViewDefinitions::GridView;\n    requirement <R1> brakingDistance;\n    requirement <R2> steeringResponse;\n    requirement <R3> spareWheel;\n    view requirements : GridView {\n        expose steeringResponse;\n        expose brakingDistance;\n    }\n}\n";
    let analysis = request(
        &mut host,
        "workspace/analyze",
        json!({"revision":1,"sources":[{"uri":"file:///requirements.sysml","text":text}]}),
    )?;
    assert_eq!(analysis["clean"], true, "{analysis}");
    let view = host
        .view_catalog(1)?
        .views
        .into_iter()
        .find(|v| v.name == "requirements")
        .ok_or("Missing requirements view")?;
    let response = request(
        &mut host,
        "views/scene",
        json!({"revision":1,"viewKey":view.key}),
    )?;
    let grid = &response["scene"]["grid"];
    let labels: Vec<_> = grid["rows"]
        .as_array()
        .ok_or("Missing grid rows")?
        .iter()
        .map(|row| row["label"].as_str().unwrap_or_default().to_owned())
        .collect();
    assert_eq!(labels, ["brakingDistance", "steeringResponse"]);
    let identifiers: Vec<_> = grid["cells"]
        .as_array()
        .ok_or("Missing grid cells")?
        .iter()
        .map(|cell| {
            cell["value"]["value"]
                .as_str()
                .unwrap_or_default()
                .to_owned()
        })
        .collect();
    assert_eq!(identifiers, ["R1", "R2"], "{grid}");
    Ok(())
}

#[test]
#[cfg_attr(not(feature = "milestone-tests"), ignore = "milestone")]
fn view_functions_stored_in_the_pack_are_restored_and_draw_the_same() -> Result<(), String> {
    use intersect_kerml::language_pack;
    use intersect_model::definitions::pack::LanguagePack;
    use intersect_sysml_host::{ViewFunctionsReport, with_view_functions};
    let path = std::env::var("INTERSECT_IDE_TEST_PACK").map_err(|e| e.to_string())?;
    let pack = std::fs::read(path).map_err(|e| e.to_string())?;
    let text = "package Showcase {\n    part def Engine;\n    part def Vehicle { part engine : Engine; }\n}\npackage ShowcaseRequirements {\n    private import StandardViewDefinitions::GridView;\n    requirement <R1> brakingDistance;\n    view requirements : GridView { expose brakingDistance; }\n}\npackage ShowcaseViews {\n    private import StandardViewDefinitions::*;\n    view parts : GeneralView { expose Showcase::*; }\n}\n";
    // Everything a host shows for one project: its analysis and every view's scene.
    let draw = |host: &mut Host| -> Result<Vec<Value>, String> {
        let analysis = request(
            host,
            "workspace/analyze",
            json!({"revision":1,"sources":[{"uri":"file:///showcase.sysml","text":text}]}),
        )?;
        assert_eq!(analysis["clean"], true, "{analysis}");
        let views = host.view_catalog(1)?.views;
        assert_eq!(views.len(), 2);
        let mut drawn = vec![analysis];
        for view in views {
            drawn.push(request(
                host,
                "views/scene",
                json!({"revision":1,"viewKey":view.key}),
            )?);
        }
        Ok(drawn)
    };
    let load = |bytes: &[u8]| -> Result<(Host, Value), String> {
        let mut host = Host::default();
        let info = host.load_pack_for_analysis(bytes.to_vec())?;
        assert_eq!(info["viewFunctions"], host.view_functions());
        Ok((host, info["viewFunctions"].clone()))
    };
    assert_eq!(Host::default().view_functions(), Value::Null);
    // The test pack carries no view functions, so its host compiles them.
    let (mut compiled, origin) = load(&pack)?;
    assert_eq!(origin, json!({"origin":"compiled"}));
    let expected = draw(&mut compiled)?;
    drop(compiled);

    let (stored, report) = with_view_functions(pack.clone())?;
    assert!(
        matches!(report, ViewFunctionsReport::Stored(size) if size > 0),
        "{report:?}"
    );
    let (mut restored, origin) = load(&stored)?;
    assert_eq!(origin, json!({"origin":"pack"}));
    assert_eq!(draw(&mut restored)?, expected);
    drop(restored);
    // An embedder that hashes the sections itself is given the new one too.
    let sections = Host::pack_sections(&stored)?;
    assert!(
        sections
            .as_array()
            .ok_or("No sections")?
            .iter()
            .any(|section| section["name"] == language_pack::VIEW_FUNCTIONS_SECTION),
        "{sections}"
    );
    // Storing them again changes nothing.
    let (again, report) = with_view_functions(stored.clone())?;
    assert_eq!(report, ViewFunctionsReport::Kept);
    assert!(again == stored);

    // The part is a cache: one this host cannot read is set aside with its
    // reason, and the pack loads and draws as before.
    let read = LanguagePack::read(stored).map_err(|e| e.to_string())?;
    let unreadable = language_pack::with_view_functions_part(&read, b"{}".to_vec())?;
    let (mut recompiled, origin) = load(&unreadable)?;
    assert_eq!(origin["origin"], "compiled", "{origin}");
    assert!(origin["reason"].is_string(), "{origin}");
    assert_eq!(draw(&mut recompiled)?, expected);
    // Removing the part gives back the pack it was added to.
    assert!(language_pack::without_view_functions_part(&read)? == pack);
    Ok(())
}
