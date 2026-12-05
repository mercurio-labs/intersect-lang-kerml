//! The language-pack tool as an example of this crate, so that
//! `--example sysml_pack` builds it with the features of whatever else is
//! built in the same invocation. The tool itself is intersect-sysml-pack.
fn main() -> std::process::ExitCode {
    intersect_sysml_pack::main()
}
