//! The command line as a client of the language host.
//!
//! It lists a folder, reads the files the host accepts, and prints what the
//! host answers. Nothing here decides anything about a model: which files are
//! a project, what they are named and what a request means are the host's.
use intersect_sysml_run_host::RunHost as Host;
use serde_json::{Map, Value, json};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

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
            .ok_or("call needs the name of a request; `intersect sysml operations` lists them")?,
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
pub(super) fn ask(host: &mut Host, method: &str, params: Value) -> Result<Value, String> {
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
    let mut host = open(file_bytes(pack)?, pack, None)?;
    if !inputs.is_empty() {
        let mut analysis = read(&mut host, &located(inputs, root)?, &[])?.request;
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

/// A host with the language of the pack at `pack`, whose bytes are `bytes`,
/// loaded. It is a run host, so it answers the run requests too; `python` is
/// the Python with FMPy it runs FMUs with, when the command line named one.
fn open(bytes: Vec<u8>, pack: &Path, python: Option<&Path>) -> Result<Host, String> {
    let mut host = Host::default().with_outside(super::binding::runner(python));
    let loaded = host
        .language()
        .load_pack_for_analysis(bytes)
        .map_err(|error| format!("{}: {error}", pack.display()))?;
    if loaded["viewFunctions"]["origin"] == "compiled" {
        eprintln!(
            "intersect: {} stores no view functions, so this run compiled them. `intersect sysml pack build` with --library stores them.",
            pack.display()
        );
    }
    Ok(host)
}

/// The files to offer the host: where the project folder is, and each file's
/// path below it with `/` between names.
#[derive(Debug, PartialEq)]
struct Listing {
    root: PathBuf,
    entries: Vec<(String, u64)>,
    /// Files named one by one, each as it was given. Empty for a folder.
    given: BTreeMap<String, PathBuf>,
    /// The folder as it was given, when the project is a folder.
    folder: Option<PathBuf>,
}

impl Listing {
    /// How to print the file at `path` below the root: as the user named it.
    fn shown(&self, path: &str) -> String {
        match (&self.folder, self.given.get(path)) {
            (_, Some(given)) => given.display().to_string(),
            (Some(folder), None) => folder.join(path).display().to_string(),
            (None, None) => path.to_owned(),
        }
    }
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
            given: BTreeMap::new(),
            folder: Some(folder.clone()),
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
    let mut entries = Vec::new();
    let mut given = BTreeMap::new();
    for ((path, size), input) in files.iter().zip(inputs) {
        let name = below(&root, path)?;
        if let Some(first) = given.insert(name.clone(), input.clone()) {
            return Err(format!(
                "{} and {} are the same file",
                first.display(),
                input.display()
            ));
        }
        entries.push((name, *size));
    }
    Ok(Listing {
        root,
        entries,
        given,
        folder: None,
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

/// A project as `workspace/analyze` takes it, and how to print each of its
/// files: the host's name for a file, then the path the user knows it by.
struct Project {
    request: Map<String, Value>,
    shown: BTreeMap<String, String>,
}

fn file_bytes(place: &Path) -> Result<Vec<u8>, String> {
    std::fs::read(place).map_err(|error| format!("{}: {error}", place.display()))
}

fn archive(uri: &str, place: &Path) -> Result<Value, String> {
    use base64::Engine;
    let encoded = base64::engine::general_purpose::STANDARD.encode(file_bytes(place)?);
    Ok(json!({"uri": uri, "base64": encoded}))
}

/// Ask the host which listed files are the project, then read those. An
/// archive named on the command line is a project to analyse; the archives
/// in the `project_path` folders are there for the ones it uses.
fn read(host: &mut Host, listing: &Listing, project_path: &[PathBuf]) -> Result<Project, String> {
    let mut entries = listing.entries.clone();
    if listing.folder.is_some() {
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
    let chosen = chosen(host, &entries)?;
    for (path, _) in &listing.entries {
        if !chosen.iter().any(|file| &file.path == path) {
            return Err(format!("{}: not a file of a project", listing.shown(path)));
        }
    }
    let (mut sources, mut archives, mut roots) = (Vec::new(), Vec::new(), Vec::new());
    let mut request = Map::new();
    let mut shown = BTreeMap::new();
    // Where the project's own archives are, so none is offered twice.
    let mut named = Vec::new();
    for file in &chosen {
        let place = listing.root.join(&file.path);
        let text = || {
            String::from_utf8(file_bytes(&place)?)
                .map(|text| text.trim_start_matches('\u{feff}').to_owned())
                .map_err(|_| format!("{}: not UTF-8 text", place.display()))
        };
        match file.kind.as_str() {
            "source" => sources.push(json!({"uri": file.uri, "text": text()?})),
            "descriptor" => {
                request.insert("descriptor".into(), json!(text()?));
            }
            "archive" => {
                archives.push(archive(&file.uri, &place)?);
                named.extend(place.canonicalize());
                if listing.given.contains_key(&file.path) {
                    roots.push(json!(file.uri));
                }
            }
            // View state, palettes and the rest are not part of an analysis.
            _ => continue,
        }
        shown.insert(file.uri.clone(), listing.shown(&file.path));
    }
    for (number, folder) in project_path.iter().enumerate() {
        let failed =
            |error: std::io::Error| format!("--project-path {}: {error}", folder.display());
        let mut here = Vec::new();
        for entry in std::fs::read_dir(folder).map_err(failed)? {
            let entry = entry.map_err(failed)?;
            let place = entry.path();
            if place.is_file() && !place.canonicalize().is_ok_and(|real| named.contains(&real)) {
                let size = entry.metadata().map_err(failed)?.len();
                here.push((below(folder, &place)?, size));
            }
        }
        here.sort();
        for file in chosen_of(host, &here)? {
            if file.kind == "archive" {
                // The host's name for the file, below this folder's own root.
                let uri = file.uri.replacen(
                    "file:///workspace/",
                    &format!("file:///project-path/{}/", number + 1),
                    1,
                );
                let place = folder.join(&file.path);
                archives.push(archive(&uri, &place)?);
                shown.insert(uri, place.display().to_string());
            }
        }
    }
    request.insert("sources".into(), Value::Array(sources));
    if !archives.is_empty() {
        request.insert("archives".into(), Value::Array(archives));
    }
    if !roots.is_empty() {
        request.insert("roots".into(), Value::Array(roots));
    }
    Ok(Project { request, shown })
}

/// One file the host chose: its path below the folder, the host's name for
/// it and its kind.
struct Chosen {
    path: String,
    uri: String,
    kind: String,
}

/// The listed files the host says are a project's.
fn chosen(host: &mut Host, entries: &[(String, u64)]) -> Result<Vec<Chosen>, String> {
    let listed: Vec<Value> = entries
        .iter()
        .map(|(path, bytes)| json!({"path": path, "bytes": bytes}))
        .collect();
    let answer = ask(host, "workspace/files", json!({"entries": listed}))?;
    answer["files"]
        .as_array()
        .ok_or("the host did not answer with the project's files")?
        .iter()
        .map(|file| {
            let text = |field: &str| file[field].as_str().map(str::to_owned);
            Some(Chosen {
                path: text("path")?,
                uri: text("uri")?,
                kind: text("kind")?,
            })
        })
        .collect::<Option<_>>()
        .ok_or_else(|| "the host named a project file without its path, name or kind".into())
}

/// `chosen` for a folder that may hold nothing the host knows.
fn chosen_of(host: &mut Host, entries: &[(String, u64)]) -> Result<Vec<Chosen>, String> {
    if entries.is_empty() {
        Ok(Vec::new())
    } else {
        chosen(host, entries)
    }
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

/// `intersect sysml check`: analyse the project and print each problem the host
/// found, in the host's words. True when the host calls the project clean.
pub(super) fn check(options: &super::Options) -> Result<bool, String> {
    Ok(analysed(options)?.printed(options.json))
}

/// The revision the command line analyses its one project at.
pub(super) const REVISION: u64 = 1;

/// A host that has analysed the project the command line named.
pub(super) struct Analysed {
    pub host: Host,
    /// The host's name for each file, and the path the user knows it by.
    pub shown: BTreeMap<String, String>,
    /// The SHA-256 of the pack the host was opened over.
    pub pack_sha256: String,
    /// The resources the project's model was read from: its own, then the
    /// files of the archives it uses.
    pub resources: Vec<String>,
    report: Report,
}

impl Analysed {
    /// Print what the analysis found. True when the project is clean, which
    /// is when the host will evaluate, run and export it.
    pub fn printed(&self, json: bool) -> bool {
        print!("{}", self.report.lines);
        if !json {
            eprintln!("{}", self.report.summary);
        }
        self.report.clean
    }

    /// The path a person knows a resource by.
    pub fn place(&self, uri: &str) -> String {
        place(uri, &self.shown)
    }

    /// One request about the analysed project. A refusal names the files as
    /// the person gave them.
    pub fn ask(&mut self, method: &str, mut params: Value) -> Result<Value, String> {
        params["revision"] = json!(REVISION);
        ask(&mut self.host, method, params).map_err(|refusal| named(&refusal, &self.shown))
    }
}

/// Open a host over the pack and have it analyse the files the command line
/// named. No files is a project with none, for a question that needs only
/// the standard library.
pub(super) fn analysed(options: &super::Options) -> Result<Analysed, String> {
    if !options.library.is_empty() || options.no_cache {
        return Err(
            "the standard library is read from the pack and is not prepared here. Build the pack with `intersect sysml pack build ROOT OUT.pack --library`".into(),
        );
    }
    let clock = std::time::Instant::now();
    let lap = |phase: &str| {
        if options.timing {
            eprintln!("{phase}: {} ms", clock.elapsed().as_millis());
        }
    };
    let bytes = file_bytes(&options.pack)?;
    let pack_sha256 = {
        use sha2::{Digest, Sha256};
        format!("{:x}", Sha256::digest(&bytes))
    };
    let python = options
        .binding
        .as_ref()
        .and_then(|binding| binding.python());
    let mut host = open(bytes, &options.pack, python)?;
    lap("pack loaded");
    let Project { mut request, shown } = if options.files.is_empty() {
        Project {
            request: Map::from_iter([("sources".to_owned(), json!([]))]),
            shown: BTreeMap::new(),
        }
    } else {
        let listing = located(&options.files, options.workspace_root.as_deref())?;
        read(&mut host, &listing, &options.project_path)?
    };
    request.insert("revision".into(), json!(REVISION));
    request.insert("projectNodesOnly".into(), json!(true));
    let own: Vec<String> = request["sources"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|source| source["uri"].as_str().map(str::to_owned))
        .collect();
    let analysis = ask(&mut host, "workspace/analyze", Value::Object(request))
        .map_err(|refusal| named(&refusal, &shown))?;
    lap("project analysed");
    let report = report(&analysis, &shown, own.len(), options.json);
    let used = analysis["dependencyUris"].as_array().into_iter().flatten();
    let resources = own
        .iter()
        .cloned()
        .chain(used.filter_map(|uri| uri.as_str().map(str::to_owned)))
        .collect();
    Ok(Analysed {
        host,
        shown,
        pack_sha256,
        resources,
        report,
    })
}

/// A line and column, each counted from one, for the start of a range the
/// host gave.
pub(super) fn line_column(range: &Value) -> Option<(u64, u64)> {
    let start = &range["start"];
    Some((
        start["line"].as_u64()? + 1,
        start["character"].as_u64()? + 1,
    ))
}

/// `intersect sysml info`: what the pack holds, as the host reads it.
pub(super) fn info(options: &super::Options) -> Result<bool, String> {
    let described = intersect_sysml_host::Host::describe_pack(file_bytes(&options.pack)?)
        .map_err(|error| format!("{}: {error}", options.pack.display()))?;
    let rows = |field: &str| described[field].as_array().into_iter().flatten();
    let text = |value: &Value| value.as_str().unwrap_or_default().to_owned();
    println!("{}", options.pack.display());
    for compiler in rows("compiler") {
        let state = match compiler["state"].as_str() {
            Some("matches") => "matches this build",
            Some("differs") => "DIFFERS from this build",
            _ => "unknown to this build",
        };
        println!("  compiler {}: {state}", text(&compiler["component"]));
    }
    for part in rows("parts") {
        println!("  part {}: key {}", text(&part["name"]), text(&part["key"]));
    }
    let library = &described["library"];
    let held = match library["state"].as_str() {
        Some("snapshot") => format!(
            "snapshot key {} ({} bytes)",
            text(&library["key"]),
            library["bytes"]
        ),
        Some("refused") => format!("refused: {}", text(&library["reason"])),
        _ => "none (build the pack with --library)".into(),
    };
    println!("  {}: {held}", text(&library["section"]));
    Ok(true)
}

/// `intersect sysml export`: the analysed project as the files the host returns,
/// written below `--out`.
pub(super) fn export(options: &super::Options) -> Result<bool, String> {
    let (Some(format), Some(out)) = (options.format, options.out.as_ref()) else {
        return Err("export needs --format and --out".into());
    };
    let mut project = analysed(options)?;
    if !project.printed(options.json) {
        eprintln!("intersect: nothing was exported. Fix the problems first.");
        return Ok(false);
    }
    let mut params = json!({"format": format.name()});
    if format == super::OutputFormat::Kpar {
        params["project"] = json!({
            "name": options.project_name,
            "version": options.project_version,
            "created": super::archives::created()?,
        });
    }
    let answer = project.ask("model/export", params)?;
    for file in answer["files"].as_array().into_iter().flatten() {
        let name = file["name"]
            .as_str()
            .ok_or("the host returned a file without a name")?;
        // The name is a path below the output folder, and nowhere else.
        let inside = Path::new(name)
            .components()
            .all(|part| matches!(part, std::path::Component::Normal(_)));
        if name.is_empty() || !inside {
            return Err(format!(
                "the host named a file outside the output folder: {name}"
            ));
        }
        let bytes = match (file["text"].as_str(), file["base64"].as_str()) {
            (Some(text), _) => text.as_bytes().to_vec(),
            (None, Some(encoded)) => {
                use base64::Engine;
                base64::engine::general_purpose::STANDARD
                    .decode(encoded)
                    .map_err(|error| format!("{name}: {error}"))?
            }
            (None, None) => return Err(format!("the host returned {name} without its content")),
        };
        let path = out.join(name);
        let folder = path.parent().unwrap_or(out);
        std::fs::create_dir_all(folder)
            .map_err(|error| format!("{}: {error}", folder.display()))?;
        super::write_atomic(&path, &bytes)?;
        eprintln!("wrote {} ({} bytes)", path.display(), bytes.len());
    }
    Ok(true)
}

/// What `check` prints for one analysis.
struct Report {
    /// One line a problem, for stdout.
    lines: String,
    /// The count of files and problems, for stderr.
    summary: String,
    clean: bool,
}

/// The path a person knows a resource by: a project file's, or for a file
/// inside an archive the archive's path, `!/` and the entry.
fn place(uri: &str, shown: &BTreeMap<String, String>) -> String {
    if let Some(path) = shown.get(uri) {
        return path.clone();
    }
    if let Some((archive, entry)) = uri.split_once("!/")
        && let Some(path) = shown.get(archive)
    {
        return format!("{path}!/{}", unescaped(entry));
    }
    uri.to_owned()
}

/// `text` with each address the host knows a file by replaced by the path a
/// person gave, so a refusal names their files.
fn named(text: &str, shown: &BTreeMap<String, String>) -> String {
    let mut addresses: Vec<_> = shown.iter().collect();
    addresses.sort_by_key(|(uri, _)| std::cmp::Reverse(uri.len()));
    addresses
        .into_iter()
        .fold(text.to_owned(), |text, (uri, path)| text.replace(uri, path))
}

/// `text` with each `%XX` turned back into its byte.
fn unescaped(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut plain = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while at < bytes.len() {
        let byte = text
            .get(at + 1..at + 3)
            .filter(|_| bytes[at] == b'%')
            .and_then(|hex| u8::from_str_radix(hex, 16).ok());
        plain.push(byte.unwrap_or(bytes[at]));
        at += if byte.is_some() { 3 } else { 1 };
    }
    String::from_utf8_lossy(&plain).into_owned()
}

/// `sources` is how many model files the project itself gave; the files of
/// the archives it uses are counted from the analysis.
fn report(
    analysis: &Value,
    shown: &BTreeMap<String, String>,
    sources: usize,
    json: bool,
) -> Report {
    let rows = |field: &str| analysis[field].as_array().into_iter().flatten();
    let text = |value: &Value| value.as_str().unwrap_or_default().to_owned();
    let mut lines = String::new();
    let (mut errors, mut others) = (0, 0);
    let mut count = |severity: &Value| {
        if severity == "error" {
            errors += 1;
        } else {
            others += 1;
        }
    };
    for problem in rows("archiveProblems") {
        count(&problem["severity"]);
        let file = place(&text(&problem["uri"]), shown);
        if json {
            lines += &json!({"severity": problem["severity"], "phase": "archive",
                "message": problem["message"], "file": file})
            .to_string();
        } else {
            lines += &format!(
                "{file}: {}[archive]: {}",
                text(&problem["severity"]),
                text(&problem["message"])
            );
        }
        lines.push('\n');
    }
    // A problem that only follows from another is left out of the text, as
    // the host allows, unless that would leave nothing to read.
    let all_follow = rows("diagnostics").all(|d| d["follows"] == true);
    for diagnostic in rows("diagnostics") {
        let file = diagnostic["uri"].as_str().map(|uri| place(uri, shown));
        let start = &diagnostic["range"]["start"];
        let position = file.as_ref().and_then(|file| {
            Some((
                file,
                start["line"].as_u64()? + 1,
                start["character"].as_u64()? + 1,
            ))
        });
        if json {
            let mut line = diagnostic.clone();
            if let Some((file, row, column)) = position {
                line["file"] = json!(file);
                line["line"] = json!(row);
                line["column"] = json!(column);
            }
            count(&diagnostic["severity"]);
            lines += &line.to_string();
            lines.push('\n');
            continue;
        }
        if diagnostic["follows"] == true && !all_follow {
            continue;
        }
        count(&diagnostic["severity"]);
        let explanation = &diagnostic["explanation"];
        let message = match explanation["message"].as_str() {
            Some(message) => match explanation["hint"].as_str() {
                Some(hint) => format!("{message} {hint}"),
                None => message.to_owned(),
            },
            None => text(&diagnostic["message"]),
        };
        let code = diagnostic["code"]
            .as_str()
            .map(|code| format!(" ({code})"))
            .unwrap_or_default();
        let at = position
            .map(|(file, row, column)| format!("{file}:{row}:{column}: "))
            .unwrap_or_default();
        lines += &format!(
            "{at}{}[{}]: {message}{code}\n",
            text(&diagnostic["severity"]),
            text(&diagnostic["phase"])
        );
    }
    let files = sources + rows("dependencyUris").count();
    let summary = match (errors, others) {
        (0, 0) => format!("{files} file(s) checked: no problems"),
        (errors, 0) => format!("{files} file(s) checked: {errors} problem(s)"),
        (errors, others) => {
            format!("{files} file(s) checked: {errors} problem(s), {others} warning(s) or note(s)")
        }
    };
    Report {
        lines,
        summary,
        clean: analysis["clean"] == true && errors == 0,
    }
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
        // A file is printed as the user named it.
        assert_eq!(listing.shown("a.sysml"), files[0].display().to_string());
        assert!(located(&[files[0].clone(), files[0].clone()], None).is_err());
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
            &[],
        )
        .unwrap();
        assert_eq!(
            project.shown["file:///workspace/model/a.sysml"],
            folder.join("model/a.sysml").display().to_string()
        );
        let project = project.request;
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
        let notes = folder.join("notes.txt");
        let error = read(
            &mut host,
            &located(std::slice::from_ref(&notes), None).unwrap(),
            &[],
        )
        .err()
        .unwrap();
        assert_eq!(
            error,
            format!("{}: not a file of a project", notes.display())
        );
        std::fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn a_refusal_names_the_files_a_person_gave() {
        let shown = BTreeMap::from([
            (
                "file:///workspace/Car.kpar".to_owned(),
                "Car.kpar".to_owned(),
            ),
            (
                "file:///project-path/1/Wheels.kpar".to_owned(),
                "deps/Wheels.kpar".to_owned(),
            ),
        ]);
        assert_eq!(
            named(
                "file:///workspace/Car.kpar!/.project.json: https://example.org/Wheels.kpar resolves to file:///project-path/1/Wheels.kpar version 1.2.0",
                &shown
            ),
            "Car.kpar!/.project.json: https://example.org/Wheels.kpar resolves to deps/Wheels.kpar version 1.2.0"
        );
    }

    #[test]
    fn a_report_prints_the_host_s_words_and_counts_what_it_shows() {
        let shown = BTreeMap::from([
            (
                "file:///workspace/car.sysml".to_owned(),
                "model/car.sysml".to_owned(),
            ),
            (
                "file:///project-path/1/lib.kpar".to_owned(),
                "deps/lib.kpar".to_owned(),
            ),
        ]);
        let at =
            json!({"start": {"line": 3, "character": 17}, "end": {"line": 3, "character": 21}});
        let analysis = json!({
            "clean": false,
            "dependencyUris": ["file:///project-path/1/lib.kpar!/Lib.sysml"],
            "archiveProblems": [
                {"severity": "info", "uri": "file:///project-path/1/lib.kpar", "message": "ignored notes.txt"},
            ],
            "diagnostics": [
                {"uri": "file:///workspace/car.sysml", "severity": "error", "phase": "link",
                 "code": "Unresolved", "message": "car.sysml#4.type: no element named 'Whel'", "range": at,
                 "explanation": {"message": "`Whel` is not a known type here.", "hint": "Did you mean `Wheel`?"}},
                {"uri": "file:///workspace/car.sysml", "severity": "error", "phase": "link",
                 "message": "unresolved reference", "follows": true, "range": at,
                 "explanation": {"message": "A name here is not known."}},
                {"uri": "file:///project-path/1/lib.kpar!/My%20Lib.sysml", "severity": "warning",
                 "phase": "validate", "message": "engine words",
                 "range": {"start": {"line": 0, "character": 0}, "end": {"line": 0, "character": 1}}},
                {"uri": null, "severity": "error", "phase": "link", "message": "nowhere"},
            ],
        });
        let text = report(&analysis, &shown, 1, false);
        let expected = [
            "deps/lib.kpar: info[archive]: ignored notes.txt",
            "model/car.sysml:4:18: error[link]: `Whel` is not a known type here. Did you mean `Wheel`? (Unresolved)",
            "deps/lib.kpar!/My Lib.sysml:1:1: warning[validate]: engine words",
            "error[link]: nowhere",
        ];
        assert_eq!(text.lines.lines().collect::<Vec<_>>(), expected);
        assert_eq!(
            text.summary,
            "2 file(s) checked: 2 problem(s), 2 warning(s) or note(s)"
        );
        assert!(!text.clean);

        // As JSON every problem is printed, each as the host gave it with its place added.
        let lines = report(&analysis, &shown, 1, true).lines;
        let rows: Vec<Value> = lines
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert_eq!(rows.len(), 5);
        assert_eq!(
            rows[0],
            json!({"severity": "info", "phase": "archive", "message": "ignored notes.txt", "file": "deps/lib.kpar"})
        );
        assert_eq!(
            (&rows[1]["file"], &rows[1]["line"], &rows[1]["column"]),
            (&json!("model/car.sysml"), &json!(4), &json!(18))
        );
        assert_eq!(rows[1]["explanation"]["hint"], "Did you mean `Wheel`?");
        assert_eq!(rows[2]["follows"], true);
        assert!(rows[4].get("file").is_none());

        // Nothing to say, and the host's verdict stands.
        let clean = report(&json!({"clean": true, "diagnostics": []}), &shown, 3, false);
        assert_eq!(
            (clean.lines.as_str(), clean.summary.as_str(), clean.clean),
            ("", "3 file(s) checked: no problems", true)
        );
        // When every problem follows from another, they are still shown.
        let only = json!({"clean": false, "diagnostics": [
            {"uri": null, "severity": "error", "phase": "link", "message": "m", "follows": true}]});
        assert_eq!(report(&only, &shown, 1, false).lines, "error[link]: m\n");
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

    /// A `.kpar` with these entries, written the way an exporter writes one.
    fn archive_of(project: Value, index: Value, model: &str) -> Result<Vec<u8>, String> {
        use sha2::{Digest, Sha256};
        let meta = json!({
            "checksum": {"model/car.sysml": {"algorithm": "SHA256",
                "value": format!("{:x}", Sha256::digest(model.as_bytes()))}},
            "created": "2026-12-03T00:00:00Z",
            "includesDerived": false, "includesImplied": false,
            "index": index,
            "metamodel": "https://www.omg.org/spec/SysML/20250201",
        });
        let entry = |path: &str, bytes: Vec<u8>| intersect_kpar::zip::ZipEntry {
            path: path.into(),
            bytes,
        };
        intersect_kpar::zip::write(&[
            entry(".project.json", project.to_string().into_bytes()),
            entry(".meta.json", meta.to_string().into_bytes()),
            entry("model/car.sysml", model.as_bytes().to_vec()),
        ])
        .map_err(|e| format!("{e:?}"))
    }

    #[test]
    #[cfg_attr(not(feature = "milestone-tests"), ignore = "milestone")]
    fn check_reads_an_archive_what_it_uses_and_its_index() -> Result<(), String> {
        let Some(pack) = std::env::var_os("INTERSECT_IDE_TEST_PACK") else {
            eprintln!("SKIPPED: INTERSECT_IDE_TEST_PACK is unset");
            return Ok(());
        };
        let pack = pack.to_string_lossy();
        let folder = std::env::temp_dir().join(format!("intersect-check-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        std::fs::create_dir_all(folder.join("deps")).map_err(|e| e.to_string())?;
        let write = |name: &str, bytes: Vec<u8>| {
            std::fs::write(folder.join(name), bytes).map_err(|e| e.to_string())
        };
        write(
            "deps/Wheels.kpar",
            archive_of(
                json!({"name": "Wheels", "version": "1.2.0"}),
                json!({"Wheels": "model/car.sysml"}),
                "package Wheels {\n  part def Wheel;\n}\n",
            )?,
        )?;
        let uses = json!({"name": "Car", "version": "1.0.0", "usage": [
            {"resource": "https://www.omg.org/spec/SysML/20250201/Systems-Library.kpar",
             "versionConstraint": "2.0.0"},
            {"resource": "https://example.org/Wheels.kpar", "versionConstraint": "1.0.0"},
        ]});
        let car = "package Car {\n  private import Wheels::*;\n  part wheel : Wheel;\n}\n";
        write(
            "Car.kpar",
            archive_of(uses.clone(), json!({"Car": "model/car.sysml"}), car)?,
        )?;
        write(
            "Indexed.kpar",
            archive_of(
                uses,
                json!({"Car": "model/car.sysml", "Truck": "model/car.sysml"}),
                car,
            )?,
        )?;
        let run = |arguments: &str| {
            let place = |name: &str| folder.join(name).to_string_lossy().into_owned();
            let mut words = words(&format!("check --pack {pack}"));
            for word in arguments.split_whitespace() {
                words.push(match word.strip_prefix('@') {
                    Some(name) => place(name),
                    None => word.to_owned(),
                });
            }
            analysed(&super::super::options(&words)?).map(|project| project.report)
        };

        // The archive is the project; what it uses comes from the project path,
        // and a standard library usage is noted, not checked.
        let named = |name: &str| folder.join(name).to_string_lossy().into_owned();
        let report = run("--project-path @deps @Car.kpar")?;
        assert!(report.clean, "{}", report.lines);
        assert_eq!(
            report.lines,
            format!(
                "{}: info[archive]: usage https://www.omg.org/spec/SysML/20250201/Systems-Library.kpar is provided by the pack's standard library (versionConstraint '2.0.0' not checked)\n",
                named("Car.kpar")
            )
        );
        assert_eq!(
            report.summary,
            "2 file(s) checked: 0 problem(s), 1 warning(s) or note(s)"
        );

        // Without the project path the usage is not resolved, in the person's file names.
        let refused = run("@Car.kpar").map(|report| report.lines).err();
        assert_eq!(
            refused,
            Some(format!(
                "{}!/.project.json: usage https://example.org/Wheels.kpar is not resolved: no archive named 'Wheels.kpar' was given or found on the project path",
                named("Car.kpar")
            ))
        );

        // An index entry must name a top-level member of its file.
        let report = run("--project-path @deps @Indexed.kpar")?;
        assert!(!report.clean);
        assert!(
            report.lines.contains(&format!(
                "{}!/.meta.json: error[archive]: index entry 'Truck': model/car.sysml declares no top-level member 'Truck'\n",
                named("Indexed.kpar")
            )),
            "{}",
            report.lines
        );
        let _ = std::fs::remove_dir_all(&folder);
        Ok(())
    }
}
