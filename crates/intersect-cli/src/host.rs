//! Command-line arguments, host requests and output files.
#[path = "host_analysis.rs"]
mod analysis;
#[path = "host_kpar.rs"]
mod archives;
#[path = "host_bind.rs"]
mod binding;
#[path = "host_client.rs"]
mod client;
#[path = "host_eval.rs"]
mod evaluation;
use std::path::{Path, PathBuf};

pub(crate) const USAGE: &str = "usage:
  intersect sysml pack build ROOT OUT.pack [--previous OLD.pack] [--library]
  intersect sysml pack host-pack|dump-json|check|check-library ...   (run `intersect sysml pack` for their arguments)
  intersect sysml operations [--json]
  intersect sysml call --pack PACK METHOD [--params JSON | --params-file FILE] [--workspace-root DIR] [FOLDER | FILE...]
  intersect sysml check  --pack PACK [--json] [--project-path DIR] [--workspace-root DIR] [--timing] FOLDER | FILE...
  intersect sysml export --pack PACK --format json|xmi --out DIR [OPTIONS] FILE...
  intersect sysml export --pack PACK --format kpar --out DIR --project-name NAME --project-version VERSION [OPTIONS] FILE...
  intersect sysml info   --pack PACK
  intersect sysml eval --pack PACK [--target QNAME] [--mode model-level|extended] [--gated] [--json] [--trace] [--explain] (--expr TEXT | --all) [FILE...]
  intersect sysml analyze --pack PACK --execution-profile LANGUAGE.toml [--profile NAME] --case QNAME [--inputs INPUTS.json] [--events EVENTS.json] [OPTIONS] FILE...
  intersect sysml bind --pack PACK --binding FILE.bind [--until SECONDS] [--catalog CATALOG.json] [--fmu-python PYTHON] [--out TRACE.json] [--report REPORT.json|.xml] [OPTIONS] FILE...
  intersect sysml compose --pack PACK --root QNAME [--out FILE.bind] [OPTIONS] FILE...
  intersect sysml run --pack PACK --root QNAME [--until SECONDS] [--catalog CATALOG.json] [--fmu-python PYTHON] [--out TRACE.json] [OPTIONS] FILE...
  intersect sysml verify --pack PACK --root QNAME [--report REPORT.json|.xml] [--catalog CATALOG.json] [--fmu-python PYTHON] [--out TRACE.json] [OPTIONS] FILE...
  intersect sysml rerun --pack PACK --recorded TRACE.json [--tolerance RELATIVE] [--catalog CATALOG.json] [--fmu-python PYTHON] [--out TRACE.json] [OPTIONS] FILE...
FILE is a .kerml or .sysml file or a project archive (.kpar).
Model commands use the host and a pack built with --library. Export requires a clean project.
options:
  --workspace-root DIR  name loose files as an editor that opened DIR does
                      (file:///workspace/PATH), so element keys match its diagrams
  --project-path DIR  folder of .kpar files that archive inputs' usage resolves against
                      (repeatable)
  --json              diagnostics and results as JSON lines on stdout
  --timing            phase times on stderr
";

#[derive(Clone, Copy, PartialEq, Eq)]
enum Command {
    Check,
    Export,
    Info,
    Eval,
    Analyze,
    Bind,
}

struct Options {
    command: Command,
    pack: PathBuf,
    library: Vec<PathBuf>,
    project_path: Vec<PathBuf>,
    workspace_root: Option<PathBuf>,
    project_name: Option<String>,
    project_version: Option<String>,
    read_only: bool,
    no_cache: bool,
    json: bool,
    timing: bool,
    format: Option<OutputFormat>,
    out: Option<PathBuf>,
    files: Vec<PathBuf>,
    expression: Option<String>,
    all: bool,
    target: Option<String>,
    /// The evaluation mode, in the host's word for it.
    mode: &'static str,
    gated: bool,
    trace: bool,
    explain: bool,
    analysis: Option<analysis::Arguments>,
    binding: Option<binding::Arguments>,
}

fn options(args: &[String]) -> Result<Options, String> {
    let mut args = args.iter();
    let word = args.clone().next().map(String::as_str);
    let command = match args.next().map(String::as_str) {
        Some("check") => Command::Check,
        Some("export") => Command::Export,
        Some("info") => Command::Info,
        Some("eval") => Command::Eval,
        Some("analyze") => Command::Analyze,
        Some("bind" | "compose" | "run" | "verify" | "rerun") => Command::Bind,
        Some("--help" | "-h" | "help") | None => return Err(USAGE.into()),
        Some(other) => return Err(format!("unknown command '{other}'\n{USAGE}")),
    };
    let mut options = Options {
        command,
        pack: PathBuf::new(),
        library: Vec::new(),
        project_path: Vec::new(),
        workspace_root: None,
        project_name: None,
        project_version: None,
        read_only: false,
        no_cache: false,
        json: false,
        timing: false,
        format: None,
        out: None,
        files: Vec::new(),
        expression: None,
        all: false,
        target: None,
        mode: "extended",
        gated: false,
        trace: false,
        explain: false,
        analysis: (command == Command::Analyze).then(analysis::Arguments::default),
        binding: (command == Command::Bind).then(|| {
            binding::Arguments::for_action(match word {
                Some("compose") => binding::Action::Compose,
                Some("verify") => binding::Action::Verify,
                Some("rerun") => binding::Action::Rerun,
                _ => binding::Action::Run,
            })
        }),
    };
    let mut pack = None;
    let mut eval_option = false;
    while let Some(arg) = args.next() {
        eval_option |= matches!(
            arg.as_str(),
            "--expr" | "--all" | "--target" | "--mode" | "--gated" | "--trace" | "--explain"
        );
        let mut value = |name: &str| {
            args.next()
                .cloned()
                .ok_or_else(|| format!("{name} needs a value\n{USAGE}"))
        };
        match arg.as_str() {
            "--execution-profile" | "--profile" | "--case" | "--inputs" | "--events" => {
                let analysis = options
                    .analysis
                    .as_mut()
                    .ok_or_else(|| format!("{arg} requires the analyze command"))?;
                analysis.set(arg, value(arg)?)?;
            }
            "--binding" | "--root" | "--catalog" | "--until" | "--fmu-python" | "--report"
            | "--recorded" | "--tolerance" => {
                let binding = options
                    .binding
                    .as_mut()
                    .ok_or_else(|| format!("{arg} requires the bind command"))?;
                binding.set(arg, value(arg)?)?;
            }
            "--expr" => {
                if options.expression.is_some() {
                    return Err("--expr may appear only once".into());
                }
                options.expression = Some(value("--expr")?);
            }
            "--all" => options.all = true,
            "--target" => options.target = Some(value("--target")?),
            "--mode" => {
                options.mode = match value("--mode")?.as_str() {
                    "model-level" => "model-level",
                    "extended" => "extended",
                    other => {
                        return Err(format!(
                            "unknown evaluation mode '{other}' (model-level or extended)"
                        ));
                    }
                }
            }
            "--gated" => options.gated = true,
            "--trace" => options.trace = true,
            "--explain" => options.explain = true,
            "--pack" => pack = Some(PathBuf::from(value("--pack")?)),
            "--library" => options.library.push(value("--library")?.into()),
            "--project-path" => options.project_path.push(value("--project-path")?.into()),
            "--workspace-root" => options.workspace_root = Some(value("--workspace-root")?.into()),
            "--project-name" => options.project_name = Some(value("--project-name")?),
            "--project-version" => options.project_version = Some(value("--project-version")?),
            "--out" | "-o" => options.out = Some(value("--out")?.into()),
            "--format" => {
                options.format = Some(match value("--format")?.as_str() {
                    "json" => OutputFormat::Json,
                    "xmi" => OutputFormat::Xmi,
                    "kpar" => OutputFormat::Kpar,
                    other => {
                        return Err(format!("unknown format '{other}' (json, xmi or kpar)"));
                    }
                })
            }
            "--read-only" => options.read_only = true,
            "--no-library-cache" => options.no_cache = true,
            "--json" => options.json = true,
            "--timing" => options.timing = true,
            flag if flag.starts_with("--") => {
                return Err(format!("unknown option '{flag}'\n{USAGE}"));
            }
            file => options.files.push(file.into()),
        }
    }
    options.pack = pack.ok_or_else(|| format!("--pack is required\n{USAGE}"))?;
    if command != Command::Eval && eval_option {
        return Err("evaluation options require the eval command".into());
    }
    if command == Command::Eval {
        if options.all == options.expression.is_some() {
            return Err("eval requires exactly one of --expr TEXT or --all".into());
        }
        if options.all && options.files.is_empty() {
            return Err("eval --all requires input files".into());
        }
        if options.format.is_some() || options.out.is_some() {
            return Err("eval does not take --format or --out".into());
        }
    }
    if let Some(analysis) = &options.analysis {
        analysis.validate()?;
        if options.format.is_some() || options.out.is_some() {
            return Err("analyze does not take --format or --out".into());
        }
    }
    if let Some(binding) = &options.binding {
        binding.validate()?;
        if options.format.is_some() {
            return Err("bind does not take --format".into());
        }
    }
    if (options.project_name.is_some() || options.project_version.is_some())
        && options.format != Some(OutputFormat::Kpar)
    {
        return Err("--project-name and --project-version need export --format kpar".into());
    }
    let library_archives = options
        .library
        .iter()
        .filter(|path| archives::is_archive(path))
        .count();
    if library_archives != options.library.len() && options.library.len() > 1 {
        return Err("--library takes one folder or one or more .kpar archives".into());
    }
    match command {
        Command::Info if !options.files.is_empty() => {
            return Err("info takes no files".into());
        }
        Command::Check | Command::Export | Command::Analyze | Command::Bind
            if options.files.is_empty() =>
        {
            return Err(format!("no input files\n{USAGE}"));
        }
        Command::Export if options.format.is_none() || options.out.is_none() => {
            return Err(format!("export needs --format and --out\n{USAGE}"));
        }
        Command::Export
            if options.format == Some(OutputFormat::Kpar)
                && (options.project_name.is_none() || options.project_version.is_none()) =>
        {
            return Err("export --format kpar needs --project-name and --project-version".into());
        }
        _ => {}
    }
    Ok(options)
}

/// What `export` writes: the model as JSON or XMI, or a project archive.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum OutputFormat {
    Json,
    Xmi,
    Kpar,
}

impl OutputFormat {
    /// The host's word for the format.
    fn name(self) -> &'static str {
        match self {
            Self::Json => "json",
            Self::Xmi => "xmi",
            Self::Kpar => "kpar",
        }
    }
}

fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let mut name = path
        .file_name()
        .ok_or_else(|| format!("{}: not a file path", path.display()))?
        .to_os_string();
    name.push(format!(".tmp-{}", std::process::id()));
    let temporary = path.with_file_name(name);
    let written = std::fs::write(&temporary, bytes)
        .map_err(|error| format!("{}: {error}", temporary.display()))
        .and_then(|()| {
            std::fs::rename(&temporary, path)
                .map_err(|error| format!("{}: {error}", path.display()))
        });
    if written.is_err() {
        let _ = std::fs::remove_file(&temporary);
    }
    written
}

/// Run one command; `Ok(false)` when the input has diagnostics.
pub fn run(args: &[String]) -> Result<bool, String> {
    // These two ask the language host and print what it answers.
    if let Some(word @ ("operations" | "call")) = args.first().map(String::as_str) {
        return client::run(client::request(word, &args[1..])?);
    }
    let options = options(args)?;
    match (options.command, &options.binding) {
        (Command::Check, _) => client::check(&options),
        (Command::Info, _) => client::info(&options),
        (Command::Export, _) => client::export(&options),
        (Command::Eval, _) => evaluation::run(&options),
        (Command::Analyze, _) => analysis::run(&options),
        (Command::Bind, Some(binding)) => binding::run(binding, &options),
        (Command::Bind, None) => Err("missing binding options".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(text: &str) -> Vec<String> {
        text.split_whitespace().map(str::to_owned).collect()
    }

    #[test]
    fn check_needs_a_pack_and_files() -> Result<(), String> {
        assert!(options(&args("check a.sysml")).is_err());
        assert!(options(&args("check --pack p.pack")).is_err());
        let parsed = options(&args("check --pack p.pack --read-only a.sysml b.kerml"))?;
        assert!(parsed.read_only);
        assert_eq!(parsed.files.len(), 2);
        Ok(())
    }

    #[test]
    fn analyze_requires_a_profile_manifest_case_and_model_files() -> Result<(), String> {
        let selected = options(&args(
            "analyze --pack p.pack --execution-profile run.toml --case P::size --profile scalar --inputs values.json --json a.sysml",
        ))?;
        assert!(selected.command == Command::Analyze);
        assert!(selected.analysis.is_some() && selected.json);
        assert_eq!(selected.files, [PathBuf::from("a.sysml")]);

        for invalid in [
            "analyze --pack p.pack --case P::size a.sysml",
            "analyze --pack p.pack --execution-profile run.toml a.sysml",
            "analyze --pack p.pack --execution-profile run.toml --case P::size",
            "analyze --pack p.pack --execution-profile run.toml --case P::size --case P::other a.sysml",
            "analyze --pack p.pack --execution-profile run.toml --case --json a.sysml",
            "analyze --pack p.pack --execution-profile run.toml --case P::size --expr 1 a.sysml",
            "analyze --pack p.pack --execution-profile run.toml --case P::size --out output a.sysml",
            "check --pack p.pack --execution-profile run.toml a.sysml",
        ] {
            assert!(options(&args(invalid)).is_err(), "{invalid}");
        }
        Ok(())
    }

    #[test]
    fn eval_parses_expression_and_all_options() -> Result<(), String> {
        let expression = vec![
            "eval",
            "--pack",
            "p.pack",
            "--expr",
            "1 + 2",
            "--target",
            "P::'a b'",
            "--mode",
            "extended",
            "--json",
            "--trace",
            "--explain",
            "--gated",
        ];
        let parsed = options(
            &expression
                .into_iter()
                .map(str::to_owned)
                .collect::<Vec<_>>(),
        )?;
        assert!(parsed.command == Command::Eval);
        assert_eq!(parsed.expression.as_deref(), Some("1 + 2"));
        assert_eq!(parsed.target.as_deref(), Some("P::'a b'"));
        assert_eq!(parsed.mode, "extended");
        assert!(parsed.json && parsed.trace && parsed.explain && parsed.gated);
        let parsed = options(&args("eval --pack p.pack --all a.sysml b.kerml"))?;
        assert!(parsed.all);
        assert_eq!(parsed.files.len(), 2);
        assert_eq!(parsed.mode, "extended");
        let parsed = options(&args("eval --pack p.pack --all --mode model-level a.sysml"))?;
        assert_eq!(parsed.mode, "model-level");
        Ok(())
    }

    #[test]
    fn eval_rejects_missing_conflicting_and_malformed_arguments() {
        for command in [
            "eval --pack p.pack",
            "eval --expr 1",
            "eval --pack p.pack --all",
            "eval --pack p.pack --all --expr 1 a.sysml",
            "eval --pack p.pack --expr",
            "eval --pack p.pack --expr 1 --expr 2",
            "eval --pack p.pack --expr 1 --mode bad",
            "eval --pack p.pack --expr 1 --out out",
            "check --pack p.pack --trace a.sysml",
            "info --pack p.pack --mode model-level",
        ] {
            assert!(options(&args(command)).is_err(), "{command}");
        }
    }

    #[test]
    #[cfg_attr(not(feature = "milestone-tests"), ignore = "milestone")]
    fn eval_expression_against_library_pack() -> Result<(), String> {
        let Some(pack) = std::env::var_os("INTERSECT_IDE_TEST_PACK") else {
            eprintln!("SKIPPED: INTERSECT_IDE_TEST_PACK is unset");
            return Ok(());
        };
        assert!(run(&[
            "eval".into(),
            "--pack".into(),
            pack.to_string_lossy().into_owned(),
            "--read-only".into(),
            "--expr".into(),
            "1 + 2".into(),
            "--json".into()
        ])?);
        Ok(())
    }

    /// `export` writes the files the host names below `--out`, and nothing
    /// when the model has a problem.
    #[test]
    #[cfg_attr(not(feature = "milestone-tests"), ignore = "milestone")]
    fn export_writes_the_files_the_host_names() -> Result<(), String> {
        let Some(pack) = std::env::var_os("INTERSECT_IDE_TEST_PACK") else {
            eprintln!("SKIPPED: INTERSECT_IDE_TEST_PACK is unset");
            return Ok(());
        };
        let dir = std::env::temp_dir().join(format!("intersect-export-{}", std::process::id()));
        let model = dir.join("model");
        std::fs::create_dir_all(&model).map_err(|e| e.to_string())?;
        let file = model.join("parts.sysml");
        std::fs::write(&file, "package P { part def A; part a : A; }")
            .map_err(|e| e.to_string())?;
        let export = |format: &str, out: &str, file: &Path| {
            let mut arguments: Vec<String> = ["export", "--pack"].map(String::from).into();
            arguments.push(pack.to_string_lossy().into_owned());
            arguments.extend(["--read-only", "--format", format, "--out"].map(String::from));
            arguments.push(dir.join(out).to_string_lossy().into_owned());
            if format == "kpar" {
                arguments.extend(
                    ["--project-name", "Parts List", "--project-version", "1.0.0"]
                        .map(String::from),
                );
            }
            arguments.push(file.to_string_lossy().into_owned());
            run(&arguments)
        };
        assert!(export("json", "json", &file)?);
        let json =
            std::fs::read_to_string(dir.join("json/model.json")).map_err(|e| e.to_string())?;
        assert!(json.contains("file:///workspace/parts.sysml"), "{json}");
        assert!(export("kpar", "kpar", &file)?);
        let archive = std::fs::read(dir.join("kpar/Parts-List.kpar")).map_err(|e| e.to_string())?;
        assert!(archive.starts_with(b"PK"));
        assert!(export("xmi", "xmi", &file)?);
        assert!(dir.join("xmi/parts.sysml.xmi").is_file());
        // A model with a problem is reported and not exported.
        let broken = model.join("broken.sysml");
        std::fs::write(&broken, "package B { part b : Missing; }").map_err(|e| e.to_string())?;
        assert!(!export("json", "broken", &broken)?);
        assert!(!dir.join("broken").exists());
        assert!(!export("xmi", "broken-xmi", &broken)?);
        assert!(!dir.join("broken-xmi").exists());
        std::fs::remove_dir_all(&dir).map_err(|e| e.to_string())?;
        Ok(())
    }

    /// `analyze` reads the profile table, and the host runs the case.
    #[test]
    #[cfg_attr(not(feature = "milestone-tests"), ignore = "milestone")]
    fn analyze_runs_a_case_through_the_host() -> Result<(), String> {
        let Some(pack) = std::env::var_os("INTERSECT_IDE_TEST_PACK") else {
            eprintln!("SKIPPED: INTERSECT_IDE_TEST_PACK is unset");
            return Ok(());
        };
        let fixture = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../docs/examples/sysml-execution-profile");
        let analyze = |extra: &[&str]| {
            let mut arguments: Vec<String> = ["analyze", "--pack"].map(String::from).into();
            arguments.push(pack.to_string_lossy().into_owned());
            arguments.push("--execution-profile".into());
            arguments.push(fixture.join("language.toml").to_string_lossy().into_owned());
            arguments.extend(["--case", "CisternAnalysis::sizeInlet", "--json"].map(String::from));
            arguments.extend(extra.iter().map(|word| (*word).to_owned()));
            arguments.push(fixture.join("cistern.sysml").to_string_lossy().into_owned());
            run(&arguments)
        };
        let inputs = fixture
            .join("four-seconds.json")
            .to_string_lossy()
            .into_owned();
        assert!(analyze(&["--inputs", &inputs])?);
        // A case with no value for an input is a problem, not a failure.
        assert!(!analyze(&[])?);
        // A profile the table does not hold is a failure.
        assert!(analyze(&["--profile", "nobody"]).is_err_and(|e| e.contains("nobody")));
        Ok(())
    }

    #[test]
    #[cfg_attr(not(feature = "milestone-tests"), ignore = "milestone")]
    fn eval_all_reports_every_site_when_one_fails() -> Result<(), String> {
        let Some(pack) = std::env::var_os("INTERSECT_IDE_TEST_PACK") else {
            eprintln!("SKIPPED: INTERSECT_IDE_TEST_PACK is unset");
            return Ok(());
        };
        let dir = std::env::temp_dir().join(format!("intersect-eval-all-{}", std::process::id()));
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        let file = dir.join("recursive.sysml");
        std::fs::write(&file, "package R { attribute r = r + 1; attribute s = 2; }")
            .map_err(|e| e.to_string())?;
        for json in [false, true] {
            let mut arguments: Vec<String> = vec![
                "eval".into(),
                "--pack".into(),
                pack.to_string_lossy().into_owned(),
                "--read-only".into(),
                "--all".into(),
            ];
            if json {
                arguments.push("--json".into());
            }
            arguments.push(file.to_string_lossy().into_owned());
            // The recursive site fails, the later site is still evaluated,
            // and the command reports failure (exit status 2) at the end.
            let error = run(&arguments)
                .err()
                .ok_or("expected an evaluation error")?;
            assert!(error.contains("1 of 2 site(s)"), "{error}");
        }
        std::fs::remove_dir_all(&dir).map_err(|e| e.to_string())?;
        Ok(())
    }

    #[test]
    fn export_needs_a_format_and_an_output() {
        assert!(options(&args("export --pack p.pack a.sysml")).is_err());
        assert!(options(&args("export --pack p.pack --format yaml --out o a.sysml")).is_err());
        let parsed = options(&args("export --pack p.pack --format xmi --out o a.sysml"));
        assert!(parsed.is_ok_and(|o| o.format == Some(OutputFormat::Xmi)));
        assert!(options(&args("export --pack p.pack --format kpar --out o a.kpar")).is_err());
        let parsed = options(&args(
            "export --pack p.pack --format kpar --out o --project-name P --project-version 1.0.0 a.kpar",
        ));
        assert!(parsed.is_ok_and(|o| o.format == Some(OutputFormat::Kpar)));
        assert!(options(&args("check --pack p.pack --project-name P a.sysml")).is_err());
    }

    #[test]
    fn library_takes_one_folder_or_archives() {
        let parsed = options(&args(
            "check --pack p.pack --library a.kpar --library b.kpar --project-path deps --project-path more x.kpar",
        ));
        assert!(parsed.is_ok_and(|o| o.library.len() == 2 && o.project_path.len() == 2));
        assert!(
            options(&args(
                "check --pack p.pack --library dir --library b.kpar x.sysml"
            ))
            .is_err()
        );
    }

    #[test]
    fn unknown_commands_and_options_are_refused() {
        assert!(options(&args("lint --pack p.pack a.sysml")).is_err());
        assert!(options(&args("check --pack p.pack --fast a.sysml")).is_err());
        assert!(options(&args("info --pack p.pack a.sysml")).is_err());
        assert!(options(&[]).is_err());
    }
}
