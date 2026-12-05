use intersect_sysml_host::Host;
use serde_json::{Value, json};

fn request(host: &mut Host, method: &str, params: Value) -> Result<Value, String> {
    host.dispatch(json!({"method":method,"params":params}))
}

#[test]
fn evaluation_requires_an_explicit_current_project_revision() {
    let mut host = Host::default();
    for method in [
        "evaluation/sites",
        "evaluation/evaluate",
        "evaluation/expression",
        "model/export",
        "analysis/run",
    ] {
        assert!(request(&mut host, method, json!({})).is_err_and(|e| e.contains("stale")));
        assert!(
            request(&mut host, method, json!({"revision":0}))
                .is_err_and(|e| e.contains("No current project"))
        );
    }
}

#[test]
#[cfg_attr(not(feature = "milestone-tests"), ignore = "milestone")]
fn source_evaluation_uses_context_and_preserves_outcomes() -> Result<(), String> {
    let bytes = std::fs::read(std::env::var("INTERSECT_IDE_TEST_PACK").map_err(|e| e.to_string())?)
        .map_err(|e| e.to_string())?;
    let mut host = Host::default();
    host.load_pack_for_analysis(bytes)?;
    let uri = "file:///evaluation.sysml";
    let text = "// 🌕\r\npackage Evaluation { private import ScalarValues::*; part def Rover { attribute count : Integer = 6; attribute answer : Integer = count * 7; attribute big : Integer = 2147483647 * 4194304 + 4194305; attribute empty : Integer[0..*] = (); attribute unset : Integer; attribute missing : Integer = unset + 1; } }";
    let analysis = request(
        &mut host,
        "workspace/analyze",
        json!({"revision":1,"sources":[{"uri":uri,"text":text}]}),
    )?;
    assert_eq!(analysis["clean"], true, "{analysis}");
    let catalog = request(
        &mut host,
        "evaluation/sites",
        json!({"revision":1,"uri":uri}),
    )?;
    let sites = catalog["sites"].as_array().ok_or("Missing sites")?;
    let evaluate = |host: &mut Host, label: &str| -> Result<Value, String> {
        let site = sites
            .iter()
            .find(|s| {
                s["kind"] == "feature-value"
                    && s["label"].as_str().is_some_and(|s| s.ends_with(label))
            })
            .ok_or_else(|| format!("Missing {label}: {catalog}"))?;
        request(
            host,
            "evaluation/evaluate",
            json!({"revision":1,"expressionId":site["id"]}),
        )
    };
    let answer = evaluate(&mut host, "::answer")?;
    assert_eq!(answer["status"], "values", "{answer}");
    assert_eq!(
        answer["outcome"]["values"][0],
        json!({"kind":"int","value":"42"})
    );
    assert_eq!(answer["site"]["context"]["name"], "Evaluation::Rover");
    assert_eq!(answer["site"]["range"]["start"]["line"], 1);
    assert_eq!(
        evaluate(&mut host, "::big")?["outcome"]["values"][0]["value"],
        "9007199254740993"
    );
    let empty = evaluate(&mut host, "::empty")?;
    assert_eq!(empty["status"], "values", "{empty}");
    assert_eq!(empty["outcome"]["values"], json!([]));
    let missing = evaluate(&mut host, "::missing")?;
    assert_ne!(missing["status"], "values", "{missing}");
    assert!(
        !missing["messages"]
            .as_array()
            .ok_or("Missing messages")?
            .is_empty()
    );
    assert!(
        request(
            &mut host,
            "evaluation/evaluate",
            json!({"revision":0,"expressionId":answer["site"]["id"]})
        )
        .is_err_and(|e| e.contains("stale"))
    );
    let owner = &answer["site"]["ownerId"];
    assert!(
        request(
            &mut host,
            "evaluation/evaluate",
            json!({"revision":1,"expressionId":owner})
        )
        .is_err()
    );
    request(
        &mut host,
        "workspace/analyze",
        json!({"revision":2,"sources":[{"uri":uri,"text":"package Empty {}"}]}),
    )?;
    assert!(
        request(
            &mut host,
            "evaluation/evaluate",
            json!({"revision":2,"expressionId":answer["site"]["id"]})
        )
        .is_err()
    );
    Ok(())
}

/// A host with the test pack and one analysed source at revision 1.
fn analysed(uri: &str, text: &str) -> Result<Host, String> {
    let bytes = std::fs::read(std::env::var("INTERSECT_IDE_TEST_PACK").map_err(|e| e.to_string())?)
        .map_err(|e| e.to_string())?;
    let mut host = Host::default();
    host.load_pack_for_analysis(bytes)?;
    let analysis = request(
        &mut host,
        "workspace/analyze",
        json!({"revision":1,"sources":[{"uri":uri,"text":text}]}),
    )?;
    assert_eq!(analysis["clean"], true, "{analysis}");
    Ok(host)
}

const ROVER: &str = "package Evaluation { private import ScalarValues::*; part def Rover { attribute count : Integer = 6; attribute answer : Integer = count * 7; attribute again : Integer = again + 1; } part def Lander { attribute count : Integer = 2; } }";

/// How an expression is evaluated is stated in the request. What is not
/// stated is model-level evaluation within the limits an editor needs.
#[test]
#[cfg_attr(not(feature = "milestone-tests"), ignore = "milestone")]
fn evaluation_settings_are_stated_in_the_request() -> Result<(), String> {
    let uri = "file:///workspace/rover.sysml";
    let mut host = analysed(uri, ROVER)?;
    let listed = request(
        &mut host,
        "evaluation/sites",
        json!({"revision":1,"uri":uri}),
    )?;
    let sites = listed["sites"].as_array().ok_or("Missing sites")?;
    // Every expression of a source in one request, each answered as one is.
    let all = request(
        &mut host,
        "evaluation/evaluate",
        json!({"revision":1,"uri":uri}),
    )?;
    let results = all["results"].as_array().ok_or("Missing results")?;
    assert_eq!(results.len(), sites.len(), "{all}");
    for (site, result) in sites.iter().zip(results) {
        assert_eq!(site["id"], result["site"]["id"]);
        assert_eq!(result["mode"], "model-level", "{result}");
        let single = request(
            &mut host,
            "evaluation/evaluate",
            json!({"revision":1,"expressionId":site["id"]}),
        )?;
        assert_eq!(single["outcome"], result["outcome"], "{single}");
        assert_eq!(single["text"], result["text"]);
    }
    let of = |label: &str| {
        results
            .iter()
            .find(|r| {
                r["site"]["label"]
                    .as_str()
                    .is_some_and(|l| l.ends_with(label))
            })
            .ok_or_else(|| format!("Missing {label}: {all}"))
    };
    assert_eq!(of("Rover::answer")?["text"], "LiteralInteger 42");
    // The limits: an editor's by default, the evaluator's own when asked.
    let limit = |host: &mut Host, budget: Value| -> Result<String, String> {
        let answer = request(
            host,
            "evaluation/evaluate",
            json!({"revision":1,"expressionId":of("Rover::again")?["site"]["id"],"budget":budget}),
        )?;
        assert_ne!(answer["status"], "values", "{answer}");
        assert!(answer["outcome"].is_null(), "{answer}");
        Ok(answer["messages"].to_string())
    };
    assert!(limit(&mut host, Value::Null)?.contains("128"));
    assert!(limit(&mut host, json!("interactive"))?.contains("128"));
    assert!(limit(&mut host, json!("full"))?.contains("256"));
    // The element an expression is evaluated for can be stated. Names the
    // expression already binds stay bound: `count` is still the rover's.
    let answer = of("Rover::answer")?["site"]["id"].clone();
    let other = request(
        &mut host,
        "evaluation/evaluate",
        json!({"revision":1,"expressionId":answer,"target":"Evaluation::Lander","mode":"extended","trace":true}),
    )?;
    assert_eq!(other["mode"], "extended", "{other}");
    assert_eq!(other["site"]["context"]["name"], "Evaluation::Lander");
    assert_eq!(other["text"], "LiteralInteger 42", "{other}");
    assert!(
        other["trace"]["events"]
            .as_array()
            .is_some_and(|events| !events.is_empty()),
        "{other}"
    );
    assert!(
        other["trace"]["text"]
            .as_str()
            .is_some_and(|text| !text.is_empty())
    );
    assert!(of("Rover::answer")?["trace"].is_null());
    for refused in [
        json!({"mode":"fast"}),
        json!({"budget":7}),
        json!({"gated":"yes"}),
        json!({"target":"Evaluation::Nobody"}),
        json!({"uri":uri}),
    ] {
        let mut params = json!({"revision":1,"expressionId":answer});
        for (key, value) in refused.as_object().into_iter().flatten() {
            params[key] = value.clone();
        }
        assert!(
            request(&mut host, "evaluation/evaluate", params.clone()).is_err(),
            "{params}"
        );
    }
    Ok(())
}

/// Typed text is read beside the model the host holds, which stays as it is.
#[test]
#[cfg_attr(not(feature = "milestone-tests"), ignore = "milestone")]
fn typed_text_is_evaluated_beside_the_current_model() -> Result<(), String> {
    let uri = "file:///workspace/rover.sysml";
    let mut host = analysed(uri, ROVER)?;
    let before = request(
        &mut host,
        "evaluation/sites",
        json!({"revision":1,"uri":uri}),
    )?;
    let typed = |host: &mut Host, text: &str, target: Value| {
        request(
            host,
            "evaluation/expression",
            json!({"revision":1,"text":text,"target":target,"mode":"extended"}),
        )
    };
    let sum = typed(&mut host, "1 + 2 * 3", Value::Null)?;
    assert_eq!(sum["status"], "values", "{sum}");
    assert_eq!(
        sum["outcome"]["values"][0],
        json!({"kind":"int","value":"7"})
    );
    assert_eq!(sum["text"], "LiteralInteger 7");
    assert_eq!(sum["problems"], json!([]));
    assert_eq!(sum["site"]["kind"], "expression");
    assert_eq!(
        sum["site"]["range"],
        json!({"start":{"line":0,"character":0},"end":{"line":0,"character":9}})
    );
    // Names are read where the target is, and qualified names anywhere.
    let scoped = typed(&mut host, "count * 2", json!("Evaluation::Rover"))?;
    assert_eq!(scoped["text"], "LiteralInteger 12", "{scoped}");
    assert_eq!(scoped["site"]["context"]["name"], "Evaluation::Rover");
    let qualified = typed(&mut host, "Evaluation::Lander::count + 1", Value::Null)?;
    assert_eq!(qualified["status"], "values", "{qualified}");
    // Text that does not read has problems placed in the text as typed.
    let unknown = typed(&mut host, "1 +\n nope", Value::Null)?;
    assert_eq!(unknown["status"], "invalid", "{unknown}");
    assert!(unknown["outcome"].is_null() && unknown["site"].is_null());
    let problem = &unknown["problems"][0];
    assert_eq!(problem["severity"], "error", "{unknown}");
    assert_eq!(problem["phase"], "link");
    assert_eq!(problem["range"]["start"], json!({"line":1,"character":1}));
    assert!(
        problem["message"]
            .as_str()
            .is_some_and(|m| m.contains("'nope'"))
    );
    assert!(
        problem["hint"]
            .as_str()
            .is_some_and(|h| h.contains("Qualify"))
    );
    let broken = typed(&mut host, "1 +", Value::Null)?;
    assert_eq!(broken["status"], "invalid", "{broken}");
    assert_eq!(broken["problems"][0]["phase"], "parse", "{broken}");
    assert!(typed(&mut host, &"1".repeat(64 * 1024 + 1), Value::Null).is_err());
    assert!(
        request(
            &mut host,
            "evaluation/expression",
            json!({"revision":0,"text":"1"})
        )
        .is_err_and(|e| e.contains("stale"))
    );
    // The model the host holds is the one it held.
    let after = request(
        &mut host,
        "evaluation/sites",
        json!({"revision":1,"uri":uri}),
    )?;
    assert_eq!(before, after);
    Ok(())
}
