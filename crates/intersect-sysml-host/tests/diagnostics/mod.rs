//! What an analysis says about each problem, checked against the real engine.
use intersect_sysml_host::Host;
use serde_json::{Value, json};

const URI: &str = "file:///workspace/model.sysml";

fn host() -> Result<Host, String> {
    let mut host = Host::default();
    host.load_pack_for_analysis(
        std::fs::read(std::env::var("INTERSECT_IDE_TEST_PACK").map_err(|e| e.to_string())?)
            .map_err(|e| e.to_string())?,
    )?;
    Ok(host)
}

fn analyze(host: &mut Host, revision: u64, text: &str) -> Result<Value, String> {
    host.dispatch(json!({"method":"workspace/analyze","params":{
        "revision":revision,"projectNodesOnly":true,"sources":[{"uri":URI,"text":text}]}}))
}

/// The one diagnostic whose explanation starts with `opening`.
fn explained<'a>(analysis: &'a Value, opening: &str) -> Result<&'a Value, String> {
    analysis["diagnostics"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|d| {
            d["explanation"]["message"]
                .as_str()
                .is_some_and(|message| message.starts_with(opening))
        })
        .ok_or_else(|| format!("nothing explained as {opening:?}: {analysis}"))
}

#[test]
#[cfg_attr(not(feature = "milestone-tests"), ignore = "milestone")]
fn every_diagnostic_is_explained_in_the_modeller_s_terms() -> Result<(), String> {
    let mut host = host()?;

    // A syntax error: the parser stops at the word after the real mistake.
    let analysis = analyze(
        &mut host,
        1,
        "package P {\n  part def A\n  part def B;\n}\n",
    )?;
    let syntax = explained(&analysis, "SysML does not expect `part` here.")?;
    assert_eq!(syntax["code"], "Syntax", "{syntax}");
    assert_eq!(
        syntax["explanation"]["hint"],
        "The line before looks unfinished. It may be missing its `;`."
    );
    // The engine's own sentence is still there.
    assert_eq!(syntax["message"], "No viable predicted alternative");

    // A misspelt type: the name the project declares is offered, as a change.
    let text = "package P {\n  part def Wheel;\n  part w : Whel;\n}\n";
    let analysis = analyze(&mut host, 2, text)?;
    let unknown = explained(&analysis, "`Whel` is not a known type here.")?;
    assert_eq!(unknown["code"], "Unresolved", "{unknown}");
    assert_eq!(unknown["name"], "Whel");
    assert_eq!(unknown["explanation"]["hint"], "Did you mean `Wheel`?");
    assert!(unknown.get("follows").is_none(), "{unknown}");
    let edit = &unknown["fixes"][0]["edits"][0];
    assert_eq!(unknown["fixes"][0]["title"], "Change to `Wheel`");
    assert_eq!(
        (&edit["uri"], &edit["newText"]),
        (&json!(URI), &json!("Wheel"))
    );
    assert_eq!(edit["range"], unknown["range"]);
    // Anything said twice about the same name is marked as following.
    for other in analysis["diagnostics"].as_array().into_iter().flatten() {
        assert!(other["explanation"]["message"].is_string(), "{other}");
        if other != unknown && other["name"] == "Whel" {
            assert_eq!(other["follows"], true, "{other}");
        }
    }

    // A standard library name: the import to add.
    let analysis = analyze(&mut host, 3, "package P {\n  attribute x : Real;\n}\n")?;
    let library = explained(&analysis, "`Real` is not a known type here.")?;
    assert_eq!(
        library["explanation"]["hint"],
        "`Real` is in the standard library package ScalarValues. Add `private import ScalarValues::*;` to the package that uses it."
    );

    // A misspelt import: the package that exists.
    let analysis = analyze(
        &mut host,
        4,
        "package P {\n  private import ScalarValue::*;\n}\n",
    )?;
    let import = explained(
        &analysis,
        "There is no package named `ScalarValue` to import.",
    )?;
    assert_eq!(
        import["explanation"]["hint"],
        "Did you mean `ScalarValues`?"
    );

    // A name every action already has.
    let analysis = analyze(
        &mut host,
        5,
        "package P {\n  action def Drive {\n    action start;\n  }\n}\n",
    )?;
    let reserved = explained(&analysis, "`start` is a name every action already has.")?;
    assert_eq!(reserved["severity"], "warning", "{reserved}");
    Ok(())
}

#[test]
#[cfg_attr(not(feature = "milestone-tests"), ignore = "milestone")]
fn names_from_the_last_clean_reading_are_suggested_while_the_project_has_an_error()
-> Result<(), String> {
    let mut host = host()?;
    let clean = "package P {\n  part def Rover {\n    part chassis;\n  }\n  part rover : Rover {\n    part :>> chassis;\n  }\n}\n";
    let analysis = analyze(&mut host, 1, clean)?;
    assert_eq!(analysis["clean"], true, "{analysis}");
    // `chassis` is a usage: no `def` or `package` in the source declares it.
    let analysis = analyze(&mut host, 2, &clean.replace(":>> chassis", ":>> chasis"))?;
    let unknown = explained(&analysis, "Nothing named `chasis` is known here.")?;
    assert_eq!(unknown["explanation"]["hint"], "Did you mean `chassis`?");
    Ok(())
}

/// Two unnamed connections may each hold an end of the same name. Their ends
/// share a path, which is valid, so the analysis is clean and lists both.
#[test]
#[cfg_attr(not(feature = "milestone-tests"), ignore = "milestone")]
fn two_declarations_on_one_path_are_a_valid_model() -> Result<(), String> {
    let mut host = host()?;
    let text = include_str!(
        "../../../../fixtures/native-pilot/v1/sources/sysml/src/examples/Simple Tests/ConnectionTest.sysml"
    );
    let analysis = analyze(&mut host, 1, text)?;
    assert_eq!(analysis["clean"], true, "{}", analysis["diagnostics"]);
    let ends = analysis["nodes"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|node| node["name"] == "end2")
        .count();
    assert_eq!(
        ends, 3,
        "one in the definition, one in each unnamed connection"
    );
    Ok(())
}
