//! What an editor asks about a model, checked against the real engine.
use intersect_sysml_host::Host;
use serde_json::{Value, json};

const URI: &str = "file:///workspace/model.sysml";
const MODEL: &str = "package Garage {\n  private import ScalarValues::*;\n  part def Wheel {\n    attribute diameter : Real = 0.5 + 0.15;\n  }\n  part def Car {\n    part wheels : Wheel[4];\n  }\n}\n";

fn host() -> Result<Host, String> {
    let mut host = Host::default();
    host.load_pack_for_analysis(
        std::fs::read(std::env::var("INTERSECT_IDE_TEST_PACK").map_err(|e| e.to_string())?)
            .map_err(|e| e.to_string())?,
    )?;
    Ok(host)
}
fn request(host: &mut Host, method: &str, params: Value) -> Result<Value, String> {
    host.dispatch(json!({"method":method,"params":params}))
}
fn names(list: &Value) -> Vec<&str> {
    list.as_array()
        .into_iter()
        .flatten()
        .filter_map(|item| item["name"].as_str().or(item["label"].as_str()))
        .collect()
}

#[test]
#[cfg_attr(not(feature = "milestone-tests"), ignore = "milestone")]
fn the_outline_the_symbol_search_and_the_site_at_a_position() -> Result<(), String> {
    let mut host = host()?;
    let analysis = request(
        &mut host,
        "workspace/analyze",
        json!({"revision":1,"projectNodesOnly":true,"sources":[{"uri":URI,"text":MODEL}]}),
    )?;
    assert_eq!(analysis["clean"], true, "{analysis}");

    // The outline is nested as the model is, with a kind for each element.
    let outline = request(
        &mut host,
        "textDocument/documentSymbol",
        json!({"revision":1,"textDocument":{"uri":URI}}),
    )?;
    assert_eq!(names(&outline), ["Garage"], "{outline}");
    assert_eq!(outline[0]["kind"], 4);
    let members = &outline[0]["children"];
    assert_eq!(names(members), ["Wheel", "Car"], "{outline}");
    assert_eq!(members[0]["kind"], 5);
    assert_eq!(names(&members[0]["children"]), ["diameter"]);
    assert_eq!(members[0]["children"][0]["kind"], 7);
    assert_eq!(names(&members[1]["children"]), ["wheels"]);
    assert_eq!(
        members[0]["range"]["start"],
        json!({"line":2,"character":2})
    );

    // The search is over the project's names, whatever their case.
    let found = request(
        &mut host,
        "workspace/symbol",
        json!({"revision":1,"query":" WHE "}),
    )?;
    assert_eq!(names(&found), ["Wheel", "wheels"], "{found}");
    assert_eq!(found[0]["containerName"], "Garage");
    assert_eq!(found[1]["containerName"], "Car");
    assert_eq!(found[1]["location"]["uri"], URI);
    assert_eq!(found[1]["location"]["range"]["start"]["line"], 6);
    assert!(
        request(
            &mut host,
            "workspace/symbol",
            json!({"revision":2,"query":""})
        )
        .is_err()
    );

    // Every expression of the source, or the ones at a position.
    let sites = |host: &mut Host, position: Option<(u64, u64)>| -> Result<Value, String> {
        let mut params = json!({"revision":1,"uri":URI});
        if let Some((line, character)) = position {
            params["position"] = json!({"line":line,"character":character});
        }
        Ok(request(host, "evaluation/sites", params)?["sites"].take())
    };
    assert_eq!(sites(&mut host, None)?.as_array().map(Vec::len), Some(2));
    // In the expression itself.
    let value = sites(&mut host, Some((3, 34)))?;
    assert_eq!(value.as_array().map(Vec::len), Some(1), "{value}");
    assert_eq!(value[0]["kind"], "feature-value");
    assert_eq!(value[0]["text"], "0.5 + 0.15");
    // On the attribute's name: its one value.
    assert_eq!(sites(&mut host, Some((3, 16)))?, value);
    // On the part's name: its multiplicity bound.
    let bound = sites(&mut host, Some((6, 10)))?;
    assert_eq!(bound.as_array().map(Vec::len), Some(1), "{bound}");
    assert_eq!(bound[0]["kind"], "multiplicity-bound");
    // Where nothing can be evaluated.
    assert_eq!(sites(&mut host, Some((0, 3)))?, json!([]));
    Ok(())
}

#[test]
#[cfg_attr(not(feature = "milestone-tests"), ignore = "milestone")]
fn completion_is_narrowed_to_what_can_be_written_at_the_cursor() -> Result<(), String> {
    let mut host = host()?;
    let analysis = request(
        &mut host,
        "workspace/analyze",
        json!({"revision":1,"projectNodesOnly":true,"sources":[{"uri":URI,"text":MODEL}]}),
    )?;
    assert_eq!(analysis["clean"], true, "{analysis}");
    request(
        &mut host,
        "textDocument/didOpen",
        json!({"textDocument":{"uri":URI,"languageId":"sysml","version":1,"text":MODEL}}),
    )?;
    let mut version = 1;
    let mut complete = |host: &mut Host, marked: &str| -> Result<Value, String> {
        version += 1;
        let offset = marked.find('|').ok_or("Missing cursor")?;
        let text = marked.replace('|', "");
        let before = &text[..offset];
        let line = before.matches('\n').count();
        let character = before
            .rsplit('\n')
            .next()
            .unwrap_or("")
            .encode_utf16()
            .count();
        request(
            host,
            "textDocument/didChange",
            json!({"textDocument":{"uri":URI,"version":version},"contentChanges":[{"text":text}]}),
        )?;
        request(
            host,
            "textDocument/completion",
            json!({"textDocument":{"uri":URI,"version":version},"position":{"line":line,"character":character}}),
        )
    };

    // After a declaring keyword only `def` or a new name can follow.
    let declaring = complete(&mut host, "package Garage {\n  part |\n}\n")?;
    assert_eq!(names(&declaring["items"]), ["def"], "{declaring}");
    assert_eq!(
        names(&complete(&mut host, "package Garage {\n  part def |\n}\n")?["items"]),
        [""; 0]
    );

    // A new member: the keywords a member usually starts with come first.
    let member = complete(&mut host, "package Garage {\n  |\n}\n")?;
    let rank = |label: &str| -> Option<String> {
        member["items"]
            .as_array()?
            .iter()
            .find(|item| item["label"] == label && item["kind"] == 14)?["sortText"]
            .as_str()
            .map(str::to_owned)
    };
    assert_eq!(rank("part").as_deref(), Some("1part"), "{member}");
    assert_eq!(rank("abstract").as_deref(), Some("2abstract"), "{member}");

    // A reference that resolves: the names in scope, and no keyword.
    let resolved = complete(
        &mut host,
        "package Garage {\n  part def Wheel;\n  part w : Wh|;\n}\n",
    )?;
    assert_eq!(names(&resolved["items"]), ["Wheel"], "{resolved}");
    assert_eq!(resolved["items"][0].get("resolves"), None);

    // The buffer cannot be read: the names the project last declared, and
    // the library's with the import each needs.
    let broken = "package Garage {\n  part def {{ ;\n  part w : Wh|\n";
    let offered = complete(&mut host, broken)?;
    // The project's own name first, then the library's that start the same.
    assert_eq!(
        names(&offered["items"]),
        ["Wheel", "WhileLoopAction"],
        "{offered}"
    );
    assert_eq!(
        offered["items"][0]["detail"],
        "Part definition in this project"
    );
    assert_eq!(offered["items"][0]["resolves"], false);
    assert_eq!(
        offered["items"][1]["detail"],
        "Action definition in Actions · needs import Actions::*"
    );
    assert_eq!(offered["isIncomplete"], true);
    let library = complete(&mut host, &broken.replace("Wh|", "Rea|"))?;
    let real = library["items"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|item| item["label"] == "Real")
        .ok_or_else(|| format!("Real is not offered: {library}"))?;
    assert_eq!(
        real["detail"],
        "Data type in ScalarValues · needs import ScalarValues::*"
    );
    Ok(())
}
