//! Handwritten. Lets a plain `cargo build` link this extension module where
//! the platform needs Python's symbols left for the interpreter to supply.
fn main() {
    pyo3_build_config::add_extension_module_link_args();
}
