//! Command dispatcher for generic Intersect tools and the SysML language host.
//! The SysML commands share one build of the language host and pack builder.
mod host;

use std::{
    ffi::OsString,
    process::{Command, ExitCode},
};

/// The parser and linker recurse deeply on large models; the host runs them
/// on a thread with this stack.
const STACK: usize = 64 * 1024 * 1024;

/// Compile the language host's view functions once and keep them in the
/// pack, so a host that loads it restores them instead of compiling at every
/// start. The pack tool runs this over a library pack before it writes the
/// pack or packages it for Python, so every copy carries them. A pack
/// without its library cannot be loaded by a host and gets none.
fn with_view_functions(pack: Vec<u8>) -> Result<Vec<u8>, String> {
    let (pack, report) = intersect_sysml_host::with_view_functions(pack)
        .map_err(|error| format!("the view functions were not stored: {error}"))?;
    if let intersect_sysml_host::ViewFunctionsReport::Stored(bytes) = report {
        eprintln!("stored the view functions in the pack ({bytes} bytes)");
    }
    Ok(pack)
}

const HELP: &str = "Usage:
  intersect sysml COMMAND ...   Check, evaluate, export, run or package SysML and KerML
  intersect codegen ...         Generate bindings with intersect-codegen
  intersect model serve ...     Start intersect-model-server

Use 'intersect sysml --help' for the modeling commands. Install the generic
tools beside this executable or on PATH. Existing unqualified SysML commands
are also accepted.";

fn companion(name: &str, args: &[OsString]) -> ExitCode {
    let filename = format!("{name}{}", std::env::consts::EXE_SUFFIX);
    let sibling = std::env::current_exe()
        .ok()
        .map(|exe| exe.with_file_name(&filename));
    let program = sibling
        .filter(|path| path.is_file())
        .unwrap_or_else(|| filename.into());
    match Command::new(&program).args(args).status() {
        Ok(status) => ExitCode::from(status.code().unwrap_or(1) as u8),
        Err(error) => {
            eprintln!("intersect: cannot start {}: {error}", program.display());
            ExitCode::from(2)
        }
    }
}

fn main() -> ExitCode {
    let raw: Vec<_> = std::env::args_os().skip(1).collect();
    let first = raw.first().and_then(|arg| arg.to_str());
    match first {
        Some("codegen") => return companion("intersect-codegen", &raw[1..]),
        Some("model") if raw.get(1).and_then(|arg| arg.to_str()) == Some("serve") => {
            return companion("intersect-model-server", &raw[2..]);
        }
        Some("--help" | "-h" | "help") => {
            println!("{HELP}");
            return ExitCode::SUCCESS;
        }
        Some("model") | None => {
            eprintln!("{HELP}");
            return ExitCode::from(2);
        }
        _ => {}
    }
    let args = if first == Some("sysml") {
        &raw[1..]
    } else {
        &raw[..]
    };
    if matches!(
        args.first().and_then(|arg| arg.to_str()),
        Some("--help" | "-h" | "help")
    ) {
        print!("{}", host::USAGE);
        return ExitCode::SUCCESS;
    }
    let Ok(args) = args
        .iter()
        .map(|arg| arg.clone().into_string())
        .collect::<Result<Vec<_>, _>>()
    else {
        eprintln!("intersect sysml: arguments must be UTF-8");
        return ExitCode::from(2);
    };
    // The pack tool has its own arguments, worker thread and exit codes.
    if args.first().map(String::as_str) == Some("pack") {
        return intersect_sysml_pack::run_args_finishing(&args[1..], with_view_functions);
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
