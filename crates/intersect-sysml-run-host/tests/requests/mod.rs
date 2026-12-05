//! The run host's list of requests: the language host's and its own.
use intersect_sysml_run_host::{
    RunHost,
    catalog::{operations, own, to_json},
};
use serde_json::{Value, json};
use std::fmt::Write;

fn request(host: &mut RunHost, method: &str, params: Value) -> Result<Value, String> {
    host.dispatch(json!({"method": method, "params": params}))
}

#[test]
fn a_run_host_lists_the_language_hosts_requests_and_its_own() -> Result<(), String> {
    let mut host = RunHost::default();
    let listed = operations();
    assert!(listed.windows(2).all(|pair| pair[0].name < pair[1].name));
    assert_eq!(
        request(&mut host, "host/operations", json!({}))?,
        to_json(&listed)?
    );
    for entry in intersect_sysml_host::catalog::operations() {
        assert!(listed.iter().any(|listed| listed.name == entry.name));
    }
    for entry in own() {
        assert!(entry.name.starts_with("engine/"), "{}", entry.name);
        let schema: Value = serde_json::from_str(entry.params_schema.ok_or(entry.name)?)
            .map_err(|error| format!("{}: {error}", entry.name))?;
        assert_eq!(schema["type"], "object", "{}", entry.name);
        // Each is answered here, not passed on to be refused.
        let unsupported = format!("Unsupported language method: {}", entry.name);
        assert_ne!(
            request(&mut host, entry.name, json!({})).err(),
            Some(unsupported)
        );
    }
    Ok(())
}

#[test]
fn other_requests_are_the_language_hosts() {
    let mut host = RunHost::default();
    // The language host's own answer, and its own refusals.
    assert!(request(&mut host, "workspace/files", json!({"entries": []})).is_ok());
    for name in ["engine/bind", "engine/binding", "model/invented"] {
        assert_eq!(
            request(&mut host, name, json!({})).err(),
            Some(format!("Unsupported language method: {name}"))
        );
    }
    assert_eq!(
        host.dispatch(json!({})).err().as_deref(),
        Some("Request has no method")
    );
    // A run request that needs the model is refused as the language host
    // refuses any other.
    let lower = host.language().dispatch(
        json!({"method": "execution/lower", "params": {"revision": 1, "target": "A::B"}}),
    );
    assert_eq!(
        request(
            &mut host,
            "engine/start",
            json!({"revision": 1, "target": "A::B"})
        )
        .err(),
        lower.err()
    );
}

#[test]
fn the_run_requests_are_documented_as_listed() -> Result<(), String> {
    let mut rows = String::new();
    for entry in own() {
        writeln!(
            rows,
            "| `{}` | {:?} | {:?} | {} |",
            entry.name, entry.effect, entry.needs, entry.summary
        )
        .map_err(|error| error.to_string())?;
    }
    let page = include_str!("../../../../docs/run-host.md");
    let table = page
        .split_once("| --- | --- | --- | --- |\n")
        .ok_or("Missing table header")?
        .1
        .split_once("\n\n")
        .ok_or("Missing the end of the table")?
        .0;
    assert_eq!(format!("{table}\n"), rows);
    Ok(())
}
