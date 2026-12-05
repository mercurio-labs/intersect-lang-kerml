//! The general reads of the current model, and a second host over one pack.
use intersect_sysml_host::Host;
use serde_json::{Value, json};

const GARDEN: &str = "package Garden { part def Pump; part def Tank { part pump : Pump; attribute litres = 40; } part tank : Tank; }";
const ROVER: &str =
    "package Rover { part def Wheel; part def Chassis { part wheels : Wheel[4]; } }";

fn request(host: &mut Host, method: &str, params: Value) -> Result<Value, String> {
    host.dispatch(json!({"method":method,"params":params}))
}

fn loaded() -> Result<Host, String> {
    let bytes = std::fs::read(std::env::var("INTERSECT_IDE_TEST_PACK").map_err(|e| e.to_string())?)
        .map_err(|e| e.to_string())?;
    let mut host = Host::default();
    host.load_pack_for_analysis(bytes)?;
    Ok(host)
}

fn analyse(host: &mut Host, uri: &str, text: &str) -> Result<(), String> {
    let analysis = request(
        host,
        "workspace/analyze",
        json!({"revision":1,"sources":[{"uri":uri,"text":text}]}),
    )?;
    assert_eq!(analysis["clean"], true, "{analysis}");
    Ok(())
}

fn names(answer: &Value) -> Vec<&str> {
    answer["elements"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|element| element["name"].as_str())
        .collect()
}

/// A class names its own elements and those of its subclasses, the project's
/// own unless the request widens the scope, and a long list comes in pages.
#[test]
#[cfg_attr(not(feature = "milestone-tests"), ignore = "milestone")]
fn elements_are_listed_by_class_a_page_at_a_time() -> Result<(), String> {
    let mut host = loaded()?;
    analyse(&mut host, "file:///workspace/garden.sysml", GARDEN)?;
    let definitions = request(
        &mut host,
        "model/elements",
        json!({"revision":1,"class":"PartDefinition"}),
    )?;
    assert_eq!(names(&definitions), ["Pump", "Tank"], "{definitions}");
    assert_eq!(definitions["next"], Value::Null);
    assert_eq!(definitions["elements"][0]["class"], "PartDefinition");

    // A general class answers with every kind of element below it.
    let types = request(
        &mut host,
        "model/elements",
        json!({"revision":1,"class":"Type"}),
    )?;
    for name in ["Pump", "Tank", "pump", "litres", "tank"] {
        assert!(names(&types).contains(&name), "{name} in {types}");
    }

    // Pages: two elements, then the rest from where the first page ended.
    let everything = request(&mut host, "model/elements", json!({"revision":1}))?;
    let all = everything["elements"]
        .as_array()
        .ok_or("Missing elements")?;
    assert!(all.len() > 4, "{everything}");
    let first = request(&mut host, "model/elements", json!({"revision":1,"limit":2}))?;
    assert_eq!(first["elements"].as_array().map(Vec::len), Some(2));
    assert_eq!(first["next"], 2);
    let rest = request(
        &mut host,
        "model/elements",
        json!({"revision":1,"offset":2,"limit":4096}),
    )?;
    assert_eq!(rest["next"], Value::Null);
    let paged: Vec<&Value> = first["elements"]
        .as_array()
        .into_iter()
        .chain(rest["elements"].as_array())
        .flatten()
        .collect();
    assert_eq!(paged, all.iter().collect::<Vec<_>>());

    // The standard library's elements are listed only when asked for.
    let library = request(
        &mut host,
        "model/elements",
        json!({"revision":1,"class":"PartDefinition","scope":"all","limit":4096}),
    )?;
    assert!(names(&library).len() > 2, "{library}");

    for refused in [
        json!({"revision":1,"class":"NoSuchClass"}),
        json!({"revision":1,"scope":"mine"}),
        json!({"revision":1,"limit":0}),
        json!({"revision":2}),
    ] {
        assert!(
            request(&mut host, "model/elements", refused.clone()).is_err(),
            "{refused}"
        );
    }
    Ok(())
}

/// One element says what it is, what contains it and what it contains, so a
/// client walks the model without knowing the metamodel.
#[test]
#[cfg_attr(not(feature = "milestone-tests"), ignore = "milestone")]
fn an_element_names_its_classes_its_container_and_its_children() -> Result<(), String> {
    let mut host = loaded()?;
    analyse(&mut host, "file:///workspace/garden.sysml", GARDEN)?;
    let definitions = request(
        &mut host,
        "model/elements",
        json!({"revision":1,"class":"PartDefinition"}),
    )?;
    let tank = definitions["elements"][1]["id"]
        .as_str()
        .ok_or("Missing id")?;
    let inspected = request(&mut host, "intersect/inspect", json!({"id":tank}))?;
    assert_eq!(inspected["class"], "PartDefinition");
    let classes: Vec<&str> = inspected["classes"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    for class in ["PartDefinition", "Definition", "Type", "Element"] {
        assert!(classes.contains(&class), "{class} in {classes:?}");
    }
    assert!(!classes.contains(&"PartUsage"));

    // Up: the membership that owns the definition, and from it the package.
    let membership = inspected["container"]["id"]
        .as_str()
        .ok_or("Missing container")?;
    let owner = request(&mut host, "intersect/inspect", json!({"id":membership}))?;
    let package = owner["container"]["id"].as_str().ok_or("Missing package")?;
    let package = request(&mut host, "intersect/inspect", json!({"id":package}))?;
    assert_eq!(package["class"], "Package");
    assert_eq!(package["values"]["declaredName"], "Garden");
    // Above the package is the file's root, which nothing contains.
    let mut top = package;
    let mut steps = 0;
    while let Some(above) = top["container"]["id"].as_str() {
        top = request(&mut host, "intersect/inspect", json!({"id":above}))?;
        steps += 1;
        assert!(steps < 4, "{top}");
    }
    assert_eq!(top["class"], "Namespace");
    assert_eq!(top["container"], Value::Null);

    // Down: each child names this element as its container.
    let children = inspected["children"].as_array().ok_or("Missing children")?;
    assert_eq!(children.len(), 2, "{inspected}");
    for child in children {
        let child = request(&mut host, "intersect/inspect", json!({"id":child}))?;
        assert_eq!(child["container"]["id"], tank);
        assert!(child["container"]["feature"].is_string());
    }
    Ok(())
}

/// A second host over the same pack holds a model of its own: neither sees
/// the other's elements, and the pack is not read again.
#[test]
#[cfg_attr(not(feature = "milestone-tests"), ignore = "milestone")]
fn a_second_host_keeps_its_own_model() -> Result<(), String> {
    let mut garden = loaded()?;
    assert!(Host::default().another().is_err());
    let started = std::time::Instant::now();
    let mut rover = garden.another()?;
    let opened = started.elapsed();
    println!("a second host opened in {opened:?}");
    analyse(&mut garden, "file:///workspace/garden.sysml", GARDEN)?;
    analyse(&mut rover, "file:///workspace/rover.sysml", ROVER)?;
    let definitions = json!({"revision":1,"class":"PartDefinition"});
    let in_garden = request(&mut garden, "model/elements", definitions.clone())?;
    let in_rover = request(&mut rover, "model/elements", definitions.clone())?;
    assert_eq!(names(&in_garden), ["Pump", "Tank"]);
    assert_eq!(names(&in_rover), ["Wheel", "Chassis"]);

    // The first host's model outlives the second host, and a third starts
    // empty.
    drop(rover);
    let again = request(&mut garden, "model/elements", definitions.clone())?;
    assert_eq!(again, in_garden);
    let mut third = garden.another()?;
    assert!(request(&mut third, "model/elements", definitions).is_err());
    Ok(())
}
