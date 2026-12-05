//! The requests the command line's `export`, `analyze` and `info` ask.
use base64::Engine;
use intersect_sysml_host::Host;
use serde_json::{Value, json};

const CISTERN: &str =
    include_str!("../../../../docs/examples/sysml-execution-profile/cistern.sysml");

fn request(host: &mut Host, method: &str, params: Value) -> Result<Value, String> {
    host.dispatch(json!({"method":method,"params":params}))
}

fn pack() -> Result<Vec<u8>, String> {
    std::fs::read(std::env::var("INTERSECT_IDE_TEST_PACK").map_err(|e| e.to_string())?)
        .map_err(|e| e.to_string())
}

/// A host with the test pack and the cistern model at revision 1.
fn cistern() -> Result<Host, String> {
    let mut host = Host::default();
    host.load_pack_for_analysis(pack()?)?;
    let analysis = request(
        &mut host,
        "workspace/analyze",
        json!({"revision":1,"sources":[{"uri":"file:///workspace/model/cistern.sysml","text":CISTERN}]}),
    )?;
    assert_eq!(analysis["clean"], true, "{analysis}");
    Ok(host)
}

/// The model's own sources are exported as files a client writes: one JSON
/// document, or one project archive that reads back as the same project.
#[test]
#[cfg_attr(not(feature = "milestone-tests"), ignore = "milestone")]
fn the_current_model_is_exported_as_files() -> Result<(), String> {
    let mut host = cistern()?;
    let exported = request(
        &mut host,
        "model/export",
        json!({"revision":1,"format":"json"}),
    )?;
    let files = exported["files"].as_array().ok_or("Missing files")?;
    assert_eq!(files.len(), 1, "{exported}");
    assert_eq!(files[0]["name"], "model.json");
    let model: Value = serde_json::from_str(files[0]["text"].as_str().ok_or("Missing text")?)
        .map_err(|e| e.to_string())?;
    // The project's own source, and none of the library's.
    let resources: Vec<&String> = model["resources"]
        .as_object()
        .ok_or("Missing resources")?
        .keys()
        .collect();
    assert_eq!(resources, ["file:///workspace/model/cistern.sysml"]);

    let project =
        json!({"name":"Garden Cistern","version":"1.2.0","created":"2026-01-02T03:04:05Z"});
    let archived = request(
        &mut host,
        "model/export",
        json!({"revision":1,"format":"kpar","project":project}),
    )?;
    let file = &archived["files"][0];
    assert_eq!(file["name"], "Garden-Cistern.kpar", "{archived}");
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(file["base64"].as_str().ok_or("Missing archive bytes")?)
        .map_err(|e| e.to_string())?;
    let archive = intersect_kpar::read("file:///cistern.kpar", &bytes, &Default::default())
        .map_err(|e| e.to_string())?;
    assert_eq!(archive.project.name, "Garden Cistern");
    assert_eq!(archive.project.version, "1.2.0");
    // The path below the project folder is kept, and the text is the text.
    assert_eq!(archive.sources.len(), 1);
    assert_eq!(archive.sources[0].path, "model/cistern.sysml");
    assert_eq!(archive.sources[0].text, CISTERN);
    // What the files use is named, not included.
    let used: Vec<&str> = archive
        .project
        .usage
        .iter()
        .map(|usage| usage.resource.as_str())
        .collect();
    assert!(
        used.iter()
            .any(|iri| iri.ends_with("/Quantities-and-Units-Domain-Library.kpar")),
        "{used:?}"
    );
    assert!(
        used.iter()
            .any(|iri| iri.ends_with("/Systems-Library.kpar"))
    );
    // The same request gives the same bytes: the client supplies the time.
    let again = request(
        &mut host,
        "model/export",
        json!({"revision":1,"format":"kpar","project":project}),
    )?;
    assert_eq!(archived, again);

    let exported = request(
        &mut host,
        "model/export",
        json!({"revision":1,"format":"xmi"}),
    )?;
    let document = &exported["files"][0];
    assert_eq!(document["name"], "model/cistern.sysml.xmi");
    let xml = document["text"].as_str().ok_or("Missing XMI text")?;
    assert!(xml.contains("<xmi:XMI") && xml.contains("file:///workspace/model/cistern.sysml"));

    for refused in [
        json!({"revision":1,"format":"yaml"}),
        json!({"revision":1}),
        json!({"revision":1,"format":"kpar"}),
        json!({"revision":1,"format":"kpar","project":{"name":"","version":"1","created":"x"}}),
        json!({"revision":0,"format":"json"}),
    ] {
        assert!(
            request(&mut host, "model/export", refused.clone()).is_err(),
            "{refused}"
        );
    }
    // Text with a problem is not exported.
    request(
        &mut host,
        "workspace/analyze",
        json!({"revision":2,"sources":[{"uri":"file:///workspace/model/cistern.sysml","text":"package Broken { part x : Missing; }"}]}),
    )?;
    assert!(
        request(
            &mut host,
            "model/export",
            json!({"revision":2,"format":"json"})
        )
        .is_err()
    );
    Ok(())
}

/// An analysis case runs with the profile the request names, and says what
/// it ran on.
#[test]
#[cfg_attr(not(feature = "milestone-tests"), ignore = "milestone")]
fn an_analysis_case_runs_with_a_named_profile() -> Result<(), String> {
    let mut host = cistern()?;
    let execution = json!({"default":"sizing","profiles":{
        "sizing":{"engine":"sysml.scalar-analysis@1"},
        "stateful":{"engine":"sysml.stateful-analysis@1","state_machine":{
            "machine":"StatefulCistern::Tank::fillMode","state_output":"durationSeconds",
            "analysis_input":"fillTime","unit":"s"}}}});
    let inputs = json!([{"name":"fillTime","quantity":{"value":4,"unit":"s"}}]);
    let run = |host: &mut Host, extra: Value| {
        let mut params =
            json!({"revision":1,"execution":execution,"case":"CisternAnalysis::sizeInlet"});
        for (key, value) in extra.as_object().into_iter().flatten() {
            params[key] = value.clone();
        }
        request(host, "analysis/run", params)
    };
    let solved = run(&mut host, json!({"inputs":inputs}))?;
    assert_eq!(solved["profile"], "sizing", "{solved}");
    assert_eq!(solved["engine"], "sysml.scalar-analysis@1");
    assert_eq!(solved["takesEvents"], false);
    assert_eq!(
        solved["solution"]["result"]["quantity"],
        json!({"unit":"L/s","value":1.25})
    );
    assert_eq!(
        solved["text"],
        "CisternAnalysis::sizeInlet [sizing] flow = 1.25 L/s\n"
    );
    assert!(solved["problem"].is_null());
    let provenance = &solved["provenance"];
    assert!(
        provenance["libraryKey"]
            .as_str()
            .is_some_and(|key| key.len() == 64),
        "{provenance}"
    );
    assert_eq!(
        provenance["sources"][0]["uri"],
        "file:///workspace/model/cistern.sysml"
    );
    assert!(
        provenance["sources"][0]["sha256"]
            .as_str()
            .is_some_and(|hash| hash.len() == 64)
    );
    // A case that cannot run says why and where, and is still an answer.
    let unbound = run(&mut host, json!({}))?;
    assert!(unbound["solution"].is_null(), "{unbound}");
    let problem = &unbound["problem"];
    assert!(
        problem["message"]
            .as_str()
            .is_some_and(|m| m.contains("fillTime")),
        "{unbound}"
    );
    assert!(problem["code"].is_string());
    assert!(problem["range"]["start"]["line"].is_u64(), "{unbound}");
    let missing = run(&mut host, json!({"case":"CisternAnalysis::nobody"}))?;
    assert!(
        missing["problem"]["message"]
            .as_str()
            .is_some_and(|m| m.contains("not found"))
    );
    // What the request gets wrong is refused.
    for refused in [
        json!({"profile":"nobody"}),
        json!({"events":[]}),
        json!({"inputs":"four"}),
        json!({"execution":{"default":"sizing","profiles":{"sizing":{"engine":"other@1"}}}}),
        json!({"execution":null}),
        json!({"case":null}),
    ] {
        assert!(run(&mut host, refused.clone()).is_err(), "{refused}");
    }
    Ok(())
}

/// What a pack holds can be read without loading it.
#[test]
fn bytes_that_are_not_a_pack_are_not_described() {
    for bytes in [Vec::new(), b"IXLPACK".to_vec(), vec![0u8; 64]] {
        assert!(Host::describe_pack(bytes).is_err());
    }
}

#[test]
#[cfg_attr(not(feature = "milestone-tests"), ignore = "milestone")]
fn a_pack_is_described_without_loading_it() -> Result<(), String> {
    let described = Host::describe_pack(pack()?)?;
    let compiler = described["compiler"].as_array().ok_or("Missing compiler")?;
    assert!(!compiler.is_empty());
    // The test pack is built by this build.
    assert!(
        compiler.iter().all(|part| part["state"] == "matches"),
        "{described}"
    );
    let parts = described["parts"].as_array().ok_or("Missing parts")?;
    assert!(
        parts
            .iter()
            .all(|part| part["name"].is_string() && part["key"].is_string())
    );
    assert_eq!(described["library"]["state"], "snapshot", "{described}");
    assert!(
        described["library"]["bytes"]
            .as_u64()
            .is_some_and(|bytes| bytes > 0)
    );
    assert!(described["library"]["key"].is_string());
    Ok(())
}
