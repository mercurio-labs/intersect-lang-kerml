//! Handwritten: what the pack builder and the Python package share about a
//! pack's generated Python. A model is read and asked through the language
//! host (`intersect-sysml-host`), not here.
use crate::{language_pack, native_pilot::NativePilotSession};
use intersect_model::{
    definitions::{bundle::DefinitionBundle, pack::LanguagePack},
    python::GeneratedPython,
};
use intersect_text::grammar::RuntimeAdmissionLoadMode;
use serde_json::json;
use sha2::{Digest, Sha256};

/// Check generated names over the pinned canonical structure before an expensive
/// pack compilation. Final artifacts still come from the actual prepared pack.
pub fn check_python_schema() -> Result<usize, String> {
    let source = crate::kerml_bindings::structure_source();
    let bundle = DefinitionBundle {
        version: 1,
        sources: vec![source.clone()],
        namespaces: vec![],
    };
    let schema = intersect_model::definitions::compiler::compile_structure_bundle_with_limits(
        &bundle,
        &source.id,
        "https://www.omg.org/spec/SysML/20250201",
        crate::kerml_bindings::SOURCE_LIMITS,
    )
    .map_err(|e| format!("Python schema preflight: {e:?}"))?;
    let generated = intersect_model::python::generate(&schema)?;
    Ok(generated.manifest["classes"]
        .as_object()
        .map_or(0, |classes| classes.len()))
}

/// Identity shared with the host-owned pack builder. This is a cache identity,
/// not authentication of a pack received from another party.
pub fn bindings_identity(bundle: &DefinitionBundle) -> String {
    let compiler = crate::sysml_bindings::compiler_identity();
    let mut digest = Sha256::new();
    for part in std::iter::once(compiler.as_str()).chain(
        bundle
            .sources
            .iter()
            .flat_map(|s| [s.id.uri.as_str(), s.id.sha256.as_str()]),
    ) {
        digest.update((part.len() as u64).to_le_bytes());
        digest.update(part.as_bytes());
    }
    format!(
        "{}:{:x}",
        crate::sysml_bindings::BINDING_RECIPE,
        digest.finalize()
    )
}

pub fn python_artifacts(pack: &LanguagePack) -> Result<GeneratedPython, String> {
    let session = NativePilotSession::from_pack(pack, RuntimeAdmissionLoadMode::HostCache)?;
    let mut generated = session.with_definitions(|kerml, _, _, _| {
        let mm = language_pack::frozen_metamodel(kerml)?;
        intersect_model::python::generate(mm.schema())
    })?;
    generated.manifest["compiler"] = json!(language_pack::expected_compiler());
    generated.manifest["pack_sha256"] = json!(format!("{:x}", Sha256::digest(pack.bytes())));
    generated.manifest["pack_recipe"] = json!(pack.manifest().recipe);
    generated.manifest["pack_parts"] = json!(pack.manifest().parts);
    Ok(generated)
}
