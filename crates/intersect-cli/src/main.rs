//! Handwritten host (not generated): the `intersect` command.
//!
//! Loads a user's `.kerml` and `.sysml` files against the SysML v2 standard
//! library prepared in a language pack. It reports diagnostics, evaluates expressions,
//! executes analysis cases, and exports the loaded model as JSON or XMI.
//! Loading uses `intersect_kerml::sysml_host`. Expression evaluation and analysis
//! execution use `intersect_kerml_eval`.
//! `operations` and `call` are a client of the language host
//! (`intersect_kerml_ide`): they print what it answers.
//!
//! ```text
//! intersect operations [--json]
//! intersect call   --pack PACK METHOD [--params JSON | --params-file FILE] [FOLDER | FILE...]
//! intersect check  --pack PACK [OPTIONS] FILE...
//! intersect export --pack PACK --format json|xmi --out DIR [OPTIONS] FILE...
//! intersect info   --pack PACK
//! intersect eval   --pack PACK (--expr TEXT | --all) [OPTIONS] [FILE...]
//! intersect analyze --pack PACK --execution-profile LANGUAGE.toml [--profile NAME] --case QNAME [--inputs INPUTS.json] [--events EVENTS.json] [OPTIONS] FILE...
//! ```
//!
//! Options: `--library DIR` (the library sources, when the pack has no
//! usable library snapshot and stores no sources), `--read-only` (never
//! write the pack), `--no-library-cache` (parse the library even when the
//! pack holds a snapshot; debug), `--json` (diagnostics and analysis results as JSON lines),
//! `--timing` (phase times on stderr).
//!
//! Exit status: 0 when every file loads without diagnostics, 1 when there are
//! diagnostics, 2 on a usage or host error.
mod host;

use std::process::ExitCode;

/// The parser and linker recurse deeply on large models; the host runs them
/// on a thread with this stack.
const STACK: usize = 64 * 1024 * 1024;

/// The pack a `pack build ROOT OUT.pack ... --library` wrote.
fn library_pack(args: &[String]) -> Option<&std::path::Path> {
    match args {
        [build, _root, out, rest @ ..]
            if build == "build" && rest.iter().any(|a| a == "--library") =>
        {
            Some(std::path::Path::new(out))
        }
        _ => None,
    }
}

/// Compile the language host's view functions once and keep them in the
/// pack, so a host that loads it restores them instead of compiling at every
/// start. A pack without its library cannot be loaded by a host, so only a
/// library pack gets them.
fn with_view_functions(pack: &std::path::Path) -> ExitCode {
    let pack = pack.to_owned();
    let stored = std::thread::Builder::new()
        .stack_size(STACK)
        .spawn(move || {
            intersect_kerml_ide::add_view_functions_to_file(&pack).map(|report| (pack, report))
        })
        .map_err(|error| format!("cannot start the worker thread: {error}"))
        .and_then(|worker| {
            worker
                .join()
                .unwrap_or_else(|_| Err("internal error: the worker thread panicked".into()))
        });
    match stored {
        Ok((pack, intersect_kerml_ide::ViewFunctionsReport::Stored(bytes))) => {
            eprintln!(
                "stored the view functions in {} ({bytes} bytes)",
                pack.display()
            );
            ExitCode::SUCCESS
        }
        Ok(_) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("intersect: the view functions were not stored: {error}");
            ExitCode::from(2)
        }
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    // The pack tool has its own arguments, worker thread and exit codes.
    if args.first().map(String::as_str) == Some("pack") {
        let built = intersect_kerml_pack::run_args(&args[1..]);
        return match library_pack(&args[1..]) {
            Some(pack) if built == ExitCode::SUCCESS => with_view_functions(pack),
            _ => built,
        };
    }
    let worker = std::thread::Builder::new()
        .stack_size(STACK)
        .spawn(move || host::run(&args));
    let outcome = match worker {
        Ok(handle) => handle
            .join()
            .unwrap_or_else(|_| Err("internal error: the worker thread panicked".into())),
        Err(error) => Err(format!("cannot start the worker thread: {error}")),
    };
    match outcome {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::from(1),
        Err(error) => {
            eprintln!("intersect: {error}");
            ExitCode::from(2)
        }
    }
}
