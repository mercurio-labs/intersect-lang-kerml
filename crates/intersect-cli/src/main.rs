//! Handwritten host (not generated): the `intersect` command.
//!
//! A client of the run host (`intersect_kerml_run`): the language host the
//! editors and the Workbench use, and the part that runs what it lowers.
//! `check`, `info`, `eval`, `analyze` and `export` to JSON or an archive read
//! the user's files, ask the host and print what it answers; `bind`, `run`,
//! `verify` and `rerun` ask its run requests; `operations` and `call` reach
//! it directly. Only `export --format xmi` still loads the model here, with
//! `intersect_kerml::sysml_host`.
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
//! Options: `--json` (problems and results as JSON lines), `--timing` (phase
//! times on stderr), and for the XMI export, which loads the model here,
//! `--library DIR` (the library sources, when the pack has no usable library
//! snapshot), `--read-only` (never write the pack) and `--no-library-cache`
//! (parse the library even when the pack holds a snapshot; debug).
//!
//! Exit status: 0 when every file loads without diagnostics, 1 when there are
//! diagnostics, 2 on a usage or host error.
mod host;

use std::process::ExitCode;

/// The parser and linker recurse deeply on large models; the host runs them
/// on a thread with this stack.
const STACK: usize = 64 * 1024 * 1024;

/// Compile the language host's view functions once and keep them in the
/// pack, so a host that loads it restores them instead of compiling at every
/// start. The pack tool runs this over a library pack before it writes the
/// pack or packages it for Python, so every copy carries them. A pack
/// without its library cannot be loaded by a host and gets none.
fn with_view_functions(pack: Vec<u8>) -> Result<Vec<u8>, String> {
    let (pack, report) = intersect_kerml_ide::with_view_functions(pack)
        .map_err(|error| format!("the view functions were not stored: {error}"))?;
    if let intersect_kerml_ide::ViewFunctionsReport::Stored(bytes) = report {
        eprintln!("stored the view functions in the pack ({bytes} bytes)");
    }
    Ok(pack)
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    // The pack tool has its own arguments, worker thread and exit codes.
    if args.first().map(String::as_str) == Some("pack") {
        return intersect_kerml_pack::run_args_finishing(&args[1..], with_view_functions);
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
