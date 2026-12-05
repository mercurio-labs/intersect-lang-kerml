use intersect_sysml_host::Host;
use intersect_sysml_host::catalog::{Stability, described, operations, own, to_json};
use serde_json::{Value, json};
use std::fmt::Write;

fn request(host: &mut Host, method: &str) -> Result<Value, String> {
    host.dispatch(json!({"method":method,"params":{}}))
}

fn unsupported(method: &str) -> Option<String> {
    Some(format!("Unsupported language method: {method}"))
}

#[test]
fn a_host_without_a_pack_lists_what_it_answers() -> Result<(), String> {
    let mut host = Host::default();
    let listed = operations();
    assert!(listed.windows(2).all(|pair| pair[0].name < pair[1].name));
    assert_eq!(request(&mut host, "host/operations")?, to_json(&listed)?);
    for entry in listed {
        assert_ne!(
            request(&mut host, entry.name).err(),
            unsupported(entry.name),
            "{} is listed but not answered",
            entry.name
        );
    }
    Ok(())
}

#[test]
fn a_request_that_is_not_listed_is_refused() {
    let mut host = Host::default();
    for name in ["model/invented", "views/invented", "host/unknown"] {
        assert_eq!(request(&mut host, name).err(), unsupported(name));
    }
}

#[test]
fn component_requests_are_listed_only_where_they_are_compiled_in() {
    let listed = operations()
        .iter()
        .any(|entry| entry.feature == Some("components"));
    assert_eq!(listed, cfg!(feature = "components"));
    let mut host = Host::default();
    let refused = request(&mut host, "components/abortProject").err()
        == unsupported("components/abortProject");
    assert_eq!(refused, !cfg!(feature = "components"));
}

#[test]
fn every_shared_request_is_answered_or_forwarded() {
    // A shared request with no SysML entry and no `views/` name would be
    // dropped from the list without anyone deciding so.
    let described: Vec<_> = described().iter().map(|entry| entry.name).collect();
    for shared in intersect_view_host::operations() {
        assert!(described.contains(&shared.name), "{}", shared.name);
    }
}

#[test]
fn stable_requests_carry_a_parameter_schema() -> Result<(), String> {
    for entry in described() {
        if entry.stability == Stability::Stable {
            assert!(entry.params_schema.is_some(), "{}", entry.name);
        }
        if let Some(schema) = entry.params_schema {
            let schema: Value =
                serde_json::from_str(schema).map_err(|e| format!("{}: {e}", entry.name))?;
            assert_eq!(schema["type"], "object", "{}", entry.name);
        }
    }
    assert!(own().iter().any(|entry| entry.params_schema.is_some()));
    Ok(())
}

#[test]
fn the_operations_page_matches_the_list() -> Result<(), String> {
    let mut rows = String::new();
    for entry in described() {
        writeln!(
            rows,
            "| `{}` | {:?} | {:?} | {:?} | {} | {} |",
            entry.name,
            entry.effect,
            entry.stability,
            entry.needs,
            entry.feature.unwrap_or(""),
            entry.summary
        )
        .map_err(|e| e.to_string())?;
    }
    let page = include_str!("../../../../docs/operations.md");
    let table = page
        .split_once("| --- | --- | --- | --- | --- | --- |\n")
        .ok_or("Missing table header")?
        .1;
    assert_eq!(table, rows);
    Ok(())
}

#[test]
fn a_sysml_project_folder_is_decided_by_the_host() -> Result<(), String> {
    let mut host = Host::default();
    let answer = host.dispatch(json!({"method":"workspace/files","params":{"entries":[
        {"path":"model/Power Manager.SysML","bytes":10},
        {"path":"lib/base.kerml"},
        {"path":"deps/units.kpar","bytes":100},
        {"path":".project.json"},
        {"path":"model/.project.json"},
        {"path":".views.json"},
        {"path":"runs/reserve.trace.json"},
        {"path":"runs/reserve.bind"},
        {"path":"components/catalog.json"},
        {"path":"dark.palette.json"},
        {"path":"README.md"},
        {"path":"target/debug/x.sysml"},
    ]}}))?;
    let kinds: Vec<_> = answer["files"]
        .as_array()
        .ok_or("Missing files")?
        .iter()
        .map(|file| {
            (
                file["path"].as_str().unwrap_or(""),
                file["kind"].as_str().unwrap_or(""),
            )
        })
        .collect();
    assert_eq!(
        kinds,
        [
            (".project.json", "descriptor"),
            (".views.json", "viewState"),
            ("components/catalog.json", "catalog"),
            ("dark.palette.json", "palette"),
            ("deps/units.kpar", "archive"),
            ("lib/base.kerml", "source"),
            ("model/Power Manager.SysML", "source"),
            ("runs/reserve.bind", "binding"),
            ("runs/reserve.trace.json", "trace"),
        ]
    );
    assert_eq!(
        answer["files"][6]["uri"],
        "file:///workspace/model/Power%20Manager.SysML"
    );
    Ok(())
}

#[test]
fn a_sysml_project_over_a_limit_is_refused_with_one_message() {
    let mut host = Host::default();
    let mut files = |entries: Value| {
        host.dispatch(json!({"method":"workspace/files","params":{"entries":entries}}))
    };
    let archives: Vec<_> = (0..65)
        .map(|index| json!({"path":format!("a{index}.kpar")}))
        .collect();
    assert_eq!(
        files(json!(archives)).err().as_deref(),
        Some("Project exceeds 64 dependency archives or 8 MiB of archives")
    );
    let sources: Vec<_> = (0..257)
        .map(|index| json!({"path":format!("m{index}.sysml")}))
        .collect();
    assert_eq!(
        files(json!(sources)).err().as_deref(),
        Some("Project exceeds 256 sources or 8 MiB of model text")
    );
}
