//! The command line as a client of the language host.
//!
//! It lists a folder, reads the files the host accepts, and prints what the
//! host answers. Nothing here decides anything about a model: which files are
//! a project, what they are named and what a request means are the host's.
use intersect_kerml_ide::Host;
use serde_json::{Map, Value, json};
use std::path::{Path, PathBuf};

/// What `operations` and `call` were asked to do.
#[derive(Debug, PartialEq)]
pub(super) enum Request {
    Operations {
        json: bool,
    },
    Call {
        pack: PathBuf,
        method: String,
        params: Map<String, Value>,
        root: Option<PathBuf>,
        inputs: Vec<PathBuf>,
    },
}

/// The arguments after the command word.
pub(super) fn request(word: &str, args: &[String]) -> Result<Request, String> {
    let mut args = args.iter();
    fn value(args: &mut std::slice::Iter<'_, String>, flag: &str) -> Result<String, String> {
        args.next()
            .cloned()
            .ok_or_else(|| format!("{flag} needs a value"))
    }
    if word == "operations" {
        let mut json = false;
        for arg in args {
            match arg.as_str() {
                "--json" => json = true,
                other => return Err(format!("operations does not take '{other}'")),
            }
        }
        return Ok(Request::Operations { json });
    }
    let (mut pack, mut method, mut params, mut root) = (None, None, None, None);
    let mut inputs = Vec::new();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--pack" => pack = Some(PathBuf::from(value(&mut args, "--pack")?)),
            "--workspace-root" => root = Some(PathBuf::from(value(&mut args, "--workspace-root")?)),
            "--params" | "--params-file" if params.is_some() => {
                return Err("give the parameters once".into());
            }
            "--params" => params = Some(parameters(&value(&mut args, "--params")?)?),
            "--params-file" => {
                let path = value(&mut args, "--params-file")?;
                let text =
                    std::fs::read_to_string(&path).map_err(|error| format!("{path}: {error}"))?;
                params = Some(parameters(&text).map_err(|error| format!("{path}: {error}"))?);
            }
            option if option.starts_with("--") => {
                return Err(format!("call does not take '{option}'"));
            }
            word if method.is_none() => method = Some(word.to_owned()),
            path => inputs.push(PathBuf::from(path)),
        }
    }
    Ok(Request::Call {
        pack: pack.ok_or("call needs --pack PACK")?,
        method: method
            .ok_or("call needs the name of a request; `intersect operations` lists them")?,
        params: params.unwrap_or_default(),
        root,
        inputs,
    })
}

fn parameters(text: &str) -> Result<Map<String, Value>, String> {
    match serde_json::from_str(text) {
        Ok(Value::Object(object)) => Ok(object),
        Ok(_) => Err("the parameters must be a JSON object".into()),
        Err(error) => Err(format!("the parameters are not JSON: {error}")),
    }
}

/// One request to a host, as every client makes it.
fn ask(host: &mut Host, method: &str, params: Value) -> Result<Value, String> {
    host.dispatch(json!({"method": method, "params": params}))
}

pub(super) fn run(request: Request) -> Result<bool, String> {
    match request {
        Request::Operations { json } => {
            let catalog = ask(&mut Host::default(), "host/operations", json!({}))?;
            print!("{}", operations(&catalog, json)?);
        }
        Request::Call {
            pack,
            method,
            params,
            root,
            inputs,
        } => {
            let answer = call(&pack, &method, params, root.as_deref(), &inputs)?;
            println!(
                "{}",
                serde_json::to_string_pretty(&answer).map_err(|error| error.to_string())?
            );
        }
    }
    Ok(true)
}

/// What the host answers to one request, after it has analysed the project
/// in `inputs` when there is one.
fn call(
    pack: &Path,
    method: &str,
    mut params: Map<String, Value>,
    root: Option<&Path>,
    inputs: &[PathBuf],
) -> Result<Value, String> {
    let mut host = open(pack)?;
    if !inputs.is_empty() {
        let mut analysis = read(&mut host, &located(inputs, root)?)?;
        // The revision the project is analysed at, unless the caller named one.
        params.entry("revision").or_insert(json!(1));
        analysis.insert("revision".into(), params["revision"].clone());
        if method == "workspace/analyze" {
            // The caller's parameters win over what was read from disk.
            analysis.extend(std::mem::take(&mut params));
            params = analysis;
        } else {
            analysis.insert("projectNodesOnly".into(), json!(true));
            ask(&mut host, "workspace/analyze", Value::Object(analysis))?;
        }
    }
    ask(&mut host, method, Value::Object(params))
}

/// The catalog as text: one request a line, or the host's own JSON.
fn operations(catalog: &Value, json: bool) -> Result<String, String> {
    if json {
        return serde_json::to_string_pretty(catalog)
            .map(|text| text + "\n")
            .map_err(|error| error.to_string());
    }
    let rows = catalog["operations"]
        .as_array()
        .ok_or("the host did not list its requests")?;
    let text = |row: &Value, field: &str| row[field].as_str().unwrap_or_default().to_owned();
    let width = rows
        .iter()
        .map(|row| text(row, "name").len())
        .max()
        .unwrap_or(0);
    Ok(rows
        .iter()
        .map(|row| {
            format!(
                "{:width$}  {:6}  {}\n",
                text(row, "name"),
                text(row, "effect"),
                text(row, "summary")
            )
        })
        .collect())
}

/// A host with the language of `pack` loaded.
fn open(pack: &Path) -> Result<Host, String> {
    let bytes = std::fs::read(pack).map_err(|error| format!("{}: {error}", pack.display()))?;
    let mut host = Host::default();
    host.load_pack_for_analysis(bytes)
        .map_err(|error| format!("{}: {error}", pack.display()))?;
    Ok(host)
}

/// The files to offer the host: where the project folder is, and each file's
/// path below it with `/` between names.
#[derive(Debug, PartialEq)]
struct Listing {
    root: PathBuf,
    entries: Vec<(String, u64)>,
    /// Loose files were named one by one: each must be a project file.
    named: bool,
}

/// One folder is the project folder. Files are named below `root` when it is
/// given, and below the nearest folder that holds them all when it is not.
fn located(inputs: &[PathBuf], root: Option<&Path>) -> Result<Listing, String> {
    let real = |path: &Path| {
        path.canonicalize()
            .map_err(|error| format!("{}: {error}", path.display()))
    };
    if let [folder] = inputs
        && folder.is_dir()
    {
        if root.is_some() {
            return Err("--workspace-root goes with files; a folder is its own root".into());
        }
        return Ok(Listing {
            root: real(folder)?,
            entries: Vec::new(),
            named: false,
        });
    }
    let files = inputs
        .iter()
        .map(|path| {
            if path.is_dir() {
                return Err(format!(
                    "{}: give one project folder, or files",
                    path.display()
                ));
            }
            let size = std::fs::metadata(path)
                .map_err(|error| format!("{}: {error}", path.display()))?
                .len();
            Ok((real(path)?, size))
        })
        .collect::<Result<Vec<_>, String>>()?;
    let root = match root {
        Some(root) => real(root)?,
        None => files
            .iter()
            .filter_map(|(path, _)| path.parent())
            .map(Path::to_path_buf)
            .reduce(|shared, next| {
                shared
                    .ancestors()
                    .find(|folder| next.starts_with(folder))
                    .unwrap_or(Path::new("/"))
                    .to_path_buf()
            })
            .ok_or("no files")?,
    };
    let entries = files
        .iter()
        .map(|(path, size)| Ok((below(&root, path)?, *size)))
        .collect::<Result<_, String>>()?;
    Ok(Listing {
        root,
        entries,
        named: true,
    })
}

/// `path` below `root`, with `/` between names.
fn below(root: &Path, path: &Path) -> Result<String, String> {
    let rest = path
        .strip_prefix(root)
        .map_err(|_| format!("{} is outside {}", path.display(), root.display()))?;
    rest.iter()
        .map(|name| {
            name.to_str()
                .ok_or_else(|| format!("{}: the name is not Unicode", path.display()))
        })
        .collect::<Result<Vec<_>, _>>()
        .map(|names| names.join("/"))
}

/// Ask the host which listed files are the project, then read those: the
/// project as `workspace/analyze` takes it.
fn read(host: &mut Host, listing: &Listing) -> Result<Map<String, Value>, String> {
    let mut entries = listing.entries.clone();
    if !listing.named {
        // The host says which folders are never part of a project and how
        // many entries a listing may hold, so the walk can stop early.
        let rules = ask(host, "workspace/files", json!({"entries": []}))?;
        let ignored: Vec<&str> = rules["ignoredFolders"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect();
        let most = rules["limits"]["entries"].as_u64().unwrap_or(u64::MAX) as usize;
        walk(&listing.root, &listing.root, &ignored, most, &mut entries)?;
        entries.sort();
    }
    let listed: Vec<Value> = entries
        .iter()
        .map(|(path, bytes)| json!({"path": path, "bytes": bytes}))
        .collect();
    let chosen = ask(host, "workspace/files", json!({"entries": listed}))?;
    let files = chosen["files"]
        .as_array()
        .ok_or("the host did not answer with the project's files")?;
    if listing.named {
        for (path, _) in &entries {
            if !files.iter().any(|file| file["path"] == **path) {
                return Err(format!("{path}: not a file of a project"));
            }
        }
    }
    let (mut sources, mut archives, mut descriptor) = (Vec::new(), Vec::new(), Value::Null);
    for file in files {
        let (Some(path), Some(uri), Some(kind)) = (
            file["path"].as_str(),
            file["uri"].as_str(),
            file["kind"].as_str(),
        ) else {
            return Err("the host named a project file without its path, name or kind".into());
        };
        let place = listing.root.join(path);
        let bytes =
            || std::fs::read(&place).map_err(|error| format!("{}: {error}", place.display()));
        let text = || {
            String::from_utf8(bytes()?)
                .map(|text| text.trim_start_matches('\u{feff}').to_owned())
                .map_err(|_| format!("{}: not UTF-8 text", place.display()))
        };
        match kind {
            "source" => sources.push(json!({"uri": uri, "text": text()?})),
            "descriptor" => descriptor = json!(text()?),
            "archive" => {
                use base64::Engine;
                let encoded = base64::engine::general_purpose::STANDARD.encode(bytes()?);
                archives.push(json!({"uri": uri, "base64": encoded}));
            }
            // View state, palettes and the rest are not part of an analysis.
            _ => {}
        }
    }
    let mut request = Map::new();
    request.insert("sources".into(), Value::Array(sources));
    if !descriptor.is_null() {
        request.insert("descriptor".into(), descriptor);
    }
    if !archives.is_empty() {
        request.insert("archives".into(), Value::Array(archives));
    }
    Ok(request)
}

/// Every file under `folder`, skipping the folders the host ignores and
/// anything reached through a link. Stops one past `most`, which is enough
/// for the host to refuse the listing in its own words.
fn walk(
    root: &Path,
    folder: &Path,
    ignored: &[&str],
    most: usize,
    entries: &mut Vec<(String, u64)>,
) -> Result<(), String> {
    let failed = |error: std::io::Error| format!("{}: {error}", folder.display());
    for entry in std::fs::read_dir(folder).map_err(failed)? {
        let entry = entry.map_err(failed)?;
        let kind = entry.file_type().map_err(failed)?;
        let path = entry.path();
        if kind.is_dir() {
            let name = entry.file_name();
            if !ignored.iter().any(|folder| name.to_str() == Some(folder)) {
                walk(root, &path, ignored, most, entries)?;
            }
        } else if kind.is_file() {
            entries.push((below(root, &path)?, entry.metadata().map_err(failed)?.len()));
        }
        if entries.len() > most {
            return Ok(());
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(text: &str) -> Vec<String> {
        text.split_whitespace().map(str::to_owned).collect()
    }

    #[test]
    fn operations_takes_only_json() {
        assert_eq!(
            request("operations", &[]),
            Ok(Request::Operations { json: false })
        );
        assert_eq!(
            request("operations", &words("--json")),
            Ok(Request::Operations { json: true })
        );
        assert!(request("operations", &words("--pack p")).is_err());
    }

    #[test]
    fn call_takes_a_pack_a_request_name_parameters_and_a_project() {
        let args = [
            "--pack",
            "sysml.pack",
            "workspace/symbol",
            "--params",
            r#"{"query":"wheel"}"#,
            "models",
        ]
        .map(str::to_owned);
        assert_eq!(
            request("call", &args),
            Ok(Request::Call {
                pack: "sysml.pack".into(),
                method: "workspace/symbol".into(),
                params: parameters(r#"{"query":"wheel"}"#).unwrap(),
                root: None,
                inputs: vec!["models".into()],
            })
        );
        assert!(request("call", &words("workspace/symbol")).is_err());
        assert!(request("call", &words("--pack p")).is_err());
        assert!(request("call", &words("--pack p m --params [] ")).is_err());
        assert!(request("call", &words("--pack p m --params {} --params {}")).is_err());
        assert!(request("call", &words("--pack p m --json")).is_err());
    }

    #[test]
    fn the_listed_requests_are_the_host_s_own() {
        let catalog = ask(&mut Host::default(), "host/operations", json!({})).unwrap();
        let listed = operations(&catalog, false).unwrap();
        let rows = catalog["operations"].as_array().unwrap();
        assert_eq!(listed.lines().count(), rows.len());
        for row in rows {
            let name = row["name"].as_str().unwrap();
            assert!(
                listed.lines().any(|line| line.starts_with(name)
                    && line.ends_with(row["summary"].as_str().unwrap())),
                "{name}"
            );
        }
        assert_eq!(
            serde_json::from_str::<Value>(&operations(&catalog, true).unwrap()).unwrap(),
            catalog
        );
    }

    #[test]
    fn files_are_named_below_the_folder_that_holds_them_all() {
        let folder = std::env::temp_dir().join(format!("intersect-client-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        std::fs::create_dir_all(folder.join("model/parts")).unwrap();
        std::fs::create_dir_all(folder.join("target")).unwrap();
        std::fs::write(folder.join("model/a.sysml"), "package A;").unwrap();
        std::fs::write(folder.join("model/parts/b.sysml"), "package B;").unwrap();
        std::fs::write(folder.join("target/c.sysml"), "package C;").unwrap();
        std::fs::write(folder.join("notes.txt"), "not a model").unwrap();
        let real = folder.canonicalize().unwrap();

        let files = [
            folder.join("model/a.sysml"),
            folder.join("model/parts/b.sysml"),
        ];
        let listing = located(&files, None).unwrap();
        assert_eq!(listing.root, real.join("model"));
        assert_eq!(
            listing.entries,
            [("a.sysml".to_owned(), 10), ("parts/b.sysml".to_owned(), 10)]
        );
        let listing = located(&files, Some(&folder)).unwrap();
        assert_eq!(listing.entries[1].0, "model/parts/b.sysml");
        assert!(located(&files, Some(&folder.join("target"))).is_err());
        assert!(located(&[folder.clone(), files[0].clone()], None).is_err());
        assert!(located(std::slice::from_ref(&folder), Some(&folder)).is_err());

        // The host chooses: sources only, nothing under an ignored folder.
        let mut host = Host::default();
        let project = read(
            &mut host,
            &located(std::slice::from_ref(&folder), None).unwrap(),
        )
        .unwrap();
        let uris: Vec<&str> = project["sources"]
            .as_array()
            .unwrap()
            .iter()
            .map(|source| source["uri"].as_str().unwrap())
            .collect();
        assert_eq!(
            uris,
            [
                "file:///workspace/model/a.sysml",
                "file:///workspace/model/parts/b.sysml"
            ]
        );
        assert_eq!(project["sources"][0]["text"], "package A;");
        // A file named one by one must be a project file.
        let error = read(
            &mut host,
            &located(&[folder.join("notes.txt")], None).unwrap(),
        )
        .err()
        .unwrap();
        assert_eq!(error, "notes.txt: not a file of a project");
        std::fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    #[cfg_attr(not(feature = "milestone-tests"), ignore = "milestone")]
    fn a_call_prints_what_the_host_answers_about_a_folder() -> Result<(), String> {
        let Some(pack) = std::env::var_os("INTERSECT_IDE_TEST_PACK") else {
            eprintln!("SKIPPED: INTERSECT_IDE_TEST_PACK is unset");
            return Ok(());
        };
        let pack = Path::new(&pack);
        let folder = std::env::temp_dir().join(format!("intersect-call-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        std::fs::create_dir_all(folder.join("model")).map_err(|e| e.to_string())?;
        let file = folder.join("model/car.sysml");
        let text = "package Vehicle {\n  part def Wheel;\n  part def Car {\n    part wheel : Wheel[4];\n  }\n}\n";
        std::fs::write(&file, text).map_err(|e| e.to_string())?;
        let project = std::slice::from_ref(&folder);

        // The outline of a file, named as an editor that opened the folder names it.
        let params = parameters(r#"{"textDocument":{"uri":"file:///workspace/model/car.sysml"}}"#)?;
        let outline = call(pack, "textDocument/documentSymbol", params, None, project)?;
        assert_eq!(outline[0]["name"], "Vehicle", "{outline}");
        assert_eq!(outline[0]["children"][1]["children"][0]["name"], "wheel");

        // One file is named below the folder that holds it.
        let found = call(
            pack,
            "workspace/symbol",
            parameters(r#"{"query":"whe"}"#)?,
            None,
            std::slice::from_ref(&file),
        )?;
        assert_eq!(found[0]["location"]["uri"], "file:///workspace/car.sysml");

        // The analysis itself, with the host's explanation of a problem.
        std::fs::write(&file, text.replace(": Wheel", ": Whel")).map_err(|e| e.to_string())?;
        let analysis = call(pack, "workspace/analyze", Map::new(), None, project)?;
        assert_eq!(analysis["clean"], false);
        assert!(
            analysis["diagnostics"].as_array().is_some_and(|all| all
                .iter()
                .any(|d| d["explanation"]["hint"] == "Did you mean `Wheel`?")),
            "{analysis}"
        );
        // A request the host does not list is refused in the host's words.
        let refused = call(pack, "model/everything", Map::new(), None, project);
        assert_eq!(
            refused,
            Err("Unsupported language method: model/everything".into())
        );
        std::fs::remove_dir_all(&folder).map_err(|e| e.to_string())
    }
}
