//! What the host answers while the text has an error: the last clean reading,
//! for an analysis that says it edits that reading.
use intersect_sysml_host::Host;
use serde_json::{Value, json};

const CAR: &str = "file:///workspace/car.sysml";
const PARTS: &str = "file:///workspace/parts.sysml";
const PARTS_TEXT: &str = "package Parts {\n  part def Wheel;\n  part def Engine;\n}\n";
const CAR_TEXT: &str = "package Vehicle {\n  private import Parts::*;\n  part def Car {\n    part wheel : Wheel[4];\n    part engine : Engine;\n  }\n  view tree : StandardViewDefinitions::BrowserView { expose Vehicle::**; }\n}\n";

fn host() -> Result<Host, String> {
    let mut host = Host::default();
    host.load_pack_for_analysis(
        std::fs::read(std::env::var("INTERSECT_IDE_TEST_PACK").map_err(|e| e.to_string())?)
            .map_err(|e| e.to_string())?,
    )?;
    Ok(host)
}

fn ask(host: &mut Host, method: &str, params: Value) -> Result<Value, String> {
    host.dispatch(json!({"method": method, "params": params}))
}

fn analyze(host: &mut Host, revision: u64, continues: bool, car: &str) -> Result<Value, String> {
    let params = json!({"revision":revision,"continues":continues,"projectNodesOnly":true,
        "sources":[{"uri":CAR,"text":car},{"uri":PARTS,"text":PARTS_TEXT}]});
    ask(host, "workspace/analyze", params)
}

/// The position of `word` in `text`, for a request.
fn at(text: &str, word: &str) -> Value {
    let offset = text.find(word).unwrap_or(0);
    let line = text[..offset].matches('\n').count();
    let start = text[..offset].rfind('\n').map_or(0, |i| i + 1);
    json!({"line": line, "character": text[start..offset].encode_utf16().count()})
}

fn names(analysis: &Value) -> Vec<&str> {
    analysis["nodes"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|node| node["name"].as_str())
        .collect()
}

#[test]
#[cfg_attr(not(feature = "milestone-tests"), ignore = "milestone")]
fn an_edit_with_an_error_keeps_the_model_and_says_what_changed() -> Result<(), String> {
    let mut host = host()?;
    let clean = analyze(&mut host, 1, false, CAR_TEXT)?;
    assert_eq!(clean["clean"], true, "{}", clean["diagnostics"]);
    assert_eq!(clean["lastClean"], Value::Null);
    let scene = |host: &mut Host, revision: u64| -> Result<Value, String> {
        let catalog = ask(host, "views/catalog", json!({"revision": revision}))?;
        let key = catalog["views"][0]["key"].clone();
        ask(
            host,
            "views/scene",
            json!({"revision": revision, "viewKey": key}),
        )
    };
    let drawn = scene(&mut host, 1)?["scene"]["nodes"].clone();
    assert!(drawn.as_array().is_some_and(|nodes| !nodes.is_empty()));

    // A name that does not resolve, and then a line that does not parse.
    let unresolved = CAR_TEXT.replace(": Engine", ": Engin");
    let unparsed = CAR_TEXT.replace("part engine : Engine;", "part engine : ;;");
    for (revision, text, phase) in [(2, &unresolved, "link"), (3, &unparsed, "parse")] {
        let analysis = analyze(&mut host, revision, true, text)?;
        assert_eq!(analysis["clean"], false);
        assert!(
            analysis["diagnostics"]
                .as_array()
                .is_some_and(|all| all.iter().any(|d| d["phase"] == phase)),
            "{}",
            analysis["diagnostics"]
        );
        // The model is the clean one, and the answer says which source moved on.
        assert_eq!(analysis["lastClean"], json!({"revision":1,"changed":[CAR]}));
        assert_eq!(names(&analysis), names(&clean));

        // The diagram is still drawn and the names are still found.
        assert_eq!(scene(&mut host, revision)?["scene"]["nodes"], drawn);
        let outline = ask(
            &mut host,
            "textDocument/documentSymbol",
            json!({"revision":revision,"textDocument":{"uri":CAR}}),
        )?;
        assert_eq!(outline[0]["name"], "Vehicle");
        let found = ask(
            &mut host,
            "workspace/symbol",
            json!({"revision":revision,"query":"engine"}),
        )?;
        assert_eq!(found.as_array().map(Vec::len), Some(2), "{found}");

        // A source that was not edited answers at a position as before.
        let hover = ask(
            &mut host,
            "textDocument/hover",
            json!({"revision":revision,"textDocument":{"uri":PARTS},"position":at(PARTS_TEXT,"Wheel")}),
        )?;
        assert!(
            hover["contents"]["value"]
                .as_str()
                .is_some_and(|text| text.contains("Wheel"))
        );
        // The edited one has no answer at a position, and nothing placed in it.
        let hover = ask(
            &mut host,
            "textDocument/hover",
            json!({"revision":revision,"textDocument":{"uri":CAR},"position":at(text,"Car")}),
        )?;
        assert_eq!(hover, Value::Null);
        // Nothing is computed from an earlier reading, in any source.
        for (method, uri) in [("evaluation/sites", PARTS), ("execution/sites", CAR)] {
            let refused = ask(&mut host, method, json!({"revision":revision,"uri":uri}));
            assert!(
                refused
                    .as_ref()
                    .is_err_and(|e| e.starts_with("The text has a problem.")),
                "{method}: {refused:?}"
            );
        }
        // The text itself is the text as it is now.
        assert_eq!(
            ask(&mut host, "intersect/source", json!({"uri":CAR}))?["text"],
            **text
        );
    }

    // A problem is explained from the text as it is now, not the kept one.
    let unclosed = CAR_TEXT.replace("part engine : Engine;\n  }", "part engine : Engine;");
    let analysis = analyze(&mut host, 4, true, &unclosed)?;
    assert_eq!(analysis["lastClean"], json!({"revision":1,"changed":[CAR]}));
    assert!(
        analysis["diagnostics"].as_array().is_some_and(|all| {
            all.iter().any(|d| {
                d["explanation"]["hint"]
                    .as_str()
                    .is_some_and(|hint| hint.starts_with("A closing `}` is missing"))
            })
        }),
        "{}",
        analysis["diagnostics"]
    );

    // Clean again: the answer is this reading's own.
    let renamed = CAR_TEXT.replace("part engine", "part motor");
    let analysis = analyze(&mut host, 5, true, &renamed)?;
    assert_eq!(analysis["clean"], true, "{}", analysis["diagnostics"]);
    assert_eq!(analysis["lastClean"], Value::Null);
    assert!(names(&analysis).contains(&"motor"));
    let hover = ask(
        &mut host,
        "textDocument/hover",
        json!({"revision":5,"textDocument":{"uri":CAR},"position":at(&renamed,"motor")}),
    )?;
    assert!(
        hover["contents"]["value"]
            .as_str()
            .is_some_and(|text| text.contains("motor"))
    );
    Ok(())
}

#[test]
#[cfg_attr(not(feature = "milestone-tests"), ignore = "milestone")]
fn an_analysis_that_edits_nothing_keeps_nothing() -> Result<(), String> {
    let mut host = host()?;
    let clean = analyze(&mut host, 1, false, CAR_TEXT)?;
    assert_eq!(clean["clean"], true, "{}", clean["diagnostics"]);
    // Another text on the same host, as a lesson's next exercise is.
    let analysis = analyze(
        &mut host,
        2,
        false,
        &CAR_TEXT.replace(": Engine", ": Engin"),
    )?;
    assert_eq!(analysis["clean"], false);
    assert_eq!(analysis["lastClean"], Value::Null);
    assert_eq!(analysis["nodes"], json!([]));
    assert!(ask(&mut host, "views/catalog", json!({"revision":2})).is_err());
    Ok(())
}
