//! `intersect analyze`: the command line reads the execution manifest, the
//! inputs and the events, asks the host to run the case, and prints what it
//! answers. Which profile is meant and what its engine does are the host's.
use super::{Options, client};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    fs,
    path::{Path, PathBuf},
};

#[derive(Default)]
pub(super) struct Arguments {
    manifest: Option<PathBuf>,
    profile: Option<String>,
    case: Option<String>,
    inputs: Option<PathBuf>,
    events: Option<PathBuf>,
}

impl Arguments {
    pub(super) fn set(&mut self, flag: &str, value: String) -> Result<(), String> {
        if value.trim().is_empty() || value.starts_with("--") {
            return Err(format!("{flag} needs a value"));
        }
        let previous = match flag {
            "--execution-profile" => self.manifest.replace(value.into()).is_some(),
            "--profile" => self.profile.replace(value).is_some(),
            "--case" => self.case.replace(value).is_some(),
            "--inputs" => self.inputs.replace(value.into()).is_some(),
            "--events" => self.events.replace(value.into()).is_some(),
            _ => return Err(format!("unknown analysis option '{flag}'")),
        };
        if previous {
            return Err(format!("{flag} may appear only once"));
        }
        Ok(())
    }

    pub(super) fn validate(&self) -> Result<(), String> {
        if self.manifest.is_none() || self.case.is_none() {
            return Err(
                "analyze requires --execution-profile LANGUAGE.toml and --case QNAME".into(),
            );
        }
        Ok(())
    }
}

fn read_config(path: &Path) -> Result<String, String> {
    fs::read_to_string(path).map_err(|error| format!("{}: {error}", path.display()))
}

fn digest(text: &str) -> String {
    format!("{:x}", Sha256::digest(text.as_bytes()))
}

/// The `execution` table of a language manifest, as the host takes it.
fn execution_table(manifest: &str) -> Result<Value, String> {
    let mut manifest: Value = toml::from_str(manifest).map_err(|error| error.to_string())?;
    match manifest["execution"].take() {
        Value::Null => Err("missing field `execution`".into()),
        table => Ok(table),
    }
}

/// A JSON file the request passes on, with its text for the provenance.
fn list(path: Option<&PathBuf>) -> Result<Option<(String, Value)>, String> {
    path.map(|path| {
        let text = read_config(path)?;
        let value =
            serde_json::from_str(&text).map_err(|error| format!("{}: {error}", path.display()))?;
        Ok((text, value))
    })
    .transpose()
}

pub(super) fn run(options: &Options) -> Result<bool, String> {
    let arguments = options
        .analysis
        .as_ref()
        .ok_or("missing analysis arguments")?;
    let path = arguments
        .manifest
        .as_ref()
        .ok_or("missing execution manifest")?;
    let manifest = read_config(path)?;
    let execution =
        execution_table(&manifest).map_err(|error| format!("{}: {error}", path.display()))?;
    let inputs = list(arguments.inputs.as_ref())?;
    let events = list(arguments.events.as_ref())?;
    let mut project = client::analysed(options)?;
    if !project.printed(options.json) {
        return Ok(false);
    }
    let mut params = json!({"execution": execution, "case": arguments.case});
    if let Some(profile) = &arguments.profile {
        params["profile"] = json!(profile);
    }
    if let Some((_, inputs)) = &inputs {
        params["inputs"] = inputs.clone();
    }
    if let Some((_, events)) = &events {
        params["events"] = events.clone();
    }
    let answer = project
        .ask("analysis/run", params)
        .map_err(|refusal| format!("{}: {refusal}", path.display()))?;
    for warning in answer["warnings"].as_array().into_iter().flatten() {
        eprintln!("warning: {}", warning.as_str().unwrap_or_default());
    }
    let problem = &answer["problem"];
    if !problem.is_null() {
        let place = problem["source"]["uri"].as_str().and_then(|uri| {
            let (line, column) = client::line_column(&problem["range"])?;
            Some((project.place(uri), line, column))
        });
        if options.json {
            let mut diagnostic = json!({
                "phase": "analysis",
                "severity": "error",
                "profile": answer["profile"],
                "case": arguments.case,
                "code": problem["code"],
                "message": problem["message"],
                "source": problem["source"],
            });
            if let Some((file, line, column)) = place {
                diagnostic["file"] = json!(file);
                diagnostic["line"] = json!(line);
                diagnostic["column"] = json!(column);
            }
            println!("{diagnostic}");
        } else {
            let at = place
                .map(|(file, line, column)| format!("{file}:{line}:{column}: "))
                .unwrap_or_default();
            println!(
                "{at}error[analysis]: {}",
                problem["message"].as_str().unwrap_or_default()
            );
        }
        return Ok(false);
    }
    if !options.json {
        print!("{}", answer["text"].as_str().unwrap_or_default());
        return Ok(true);
    }
    // What was run is the host's to say. What it was run from is known here.
    let field = if answer["solution"].is_null() {
        "trace"
    } else {
        "solution"
    };
    let mut provenance = json!({
        "manifest_sha256": digest(&manifest),
        "pack_sha256": project.pack_sha256,
        "library_key": answer["provenance"]["libraryKey"],
        "inputs_sha256": inputs.as_ref().map(|(text, _)| digest(text)),
        "sources": answer["provenance"]["sources"],
    });
    if answer["takesEvents"] == true {
        provenance["events_sha256"] = json!(events.as_ref().map(|(text, _)| digest(text)));
    }
    println!(
        "{}",
        json!({"profile": answer["profile"], "engine": answer["engine"],
            (field): answer[field], "provenance": provenance})
    );
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_execution_table_is_passed_on_as_the_manifest_wrote_it() -> Result<(), String> {
        let example = include_str!("../../../docs/examples/sysml-execution-profile/language.toml");
        let table = execution_table(example)?;
        assert!(table["profiles"]["thermostat"]["continuous"].is_object());
        assert!(table["profiles"]["thermostat"]["engine"].is_string());
        assert_eq!(
            execution_table("[package]\npackage_id = \"example\"\n"),
            Err("missing field `execution`".into())
        );
        assert!(execution_table("[execution").is_err());
        Ok(())
    }
}
