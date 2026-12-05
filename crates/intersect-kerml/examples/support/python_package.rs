//! Handwritten build host for generated Python artifacts and local wheels.
use intersect_kerml::sdk;
use intersect_model::definitions::pack::LanguagePack;
use std::path::{Path, PathBuf};

/// What is built beside the generated Python.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Native {
    /// Nothing: the package has no extension and does not import.
    None,
    /// The extension, built by Cargo into the package, which then imports in
    /// place. The pack tool and the extension share one build context, which
    /// is what makes the pack this tool wrote load in that extension.
    Extension,
    /// A wheel, built by maturin.
    Wheel,
}

/// Build in a private sibling directory. The generated package contains its own
/// pack, so the manifest and runtime resource are published by one rename.
pub fn stage(
    root: &Path,
    output: &Path,
    bytes: &[u8],
    beside: Native,
) -> Result<(PathBuf, PathBuf), String> {
    let output = std::path::absolute(output).map_err(|e| e.to_string())?;
    let parent = output.parent().ok_or("Python output needs a parent")?;
    std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    let name = output
        .file_name()
        .and_then(|v| v.to_str())
        .ok_or("Invalid Python output name")?;
    let staging = parent.join(format!(".{name}.{}.staging", std::process::id()));
    std::fs::create_dir(&staging).map_err(|e| format!("Cannot stage Python output: {e}"))?;
    let package = staging.join("intersect_sysml");
    std::fs::create_dir_all(package.join("resources")).map_err(|e| e.to_string())?;
    let legacy = staging.join("intersect_kerml");
    std::fs::create_dir(&legacy).map_err(|e| e.to_string())?;
    for name in ["__init__.py", "kerml.py", "sysml.py"] {
        std::fs::copy(
            root.join("python/intersect_kerml").join(name),
            legacy.join(name),
        )
        .map_err(|e| e.to_string())?;
    }
    let pack = LanguagePack::read(bytes.to_vec()).map_err(|e| e.to_string())?;
    let mut generated = sdk::python_artifacts(&pack)?;
    generated.manifest["distribution_trust"] = serde_json::json!("local-matching-toolchain");
    let exported_names = generated.manifest["classes"]
        .as_object()
        .into_iter()
        .flat_map(|v| v.values())
        .chain(
            generated.manifest["enums"]
                .as_object()
                .into_iter()
                .flat_map(|v| v.values()),
        )
        .filter_map(|v| v["python"].as_str())
        .collect::<Vec<_>>();
    let exports = exported_names.join(", ");
    let public_names = serde_json::to_string(&exported_names).map_err(|e| e.to_string())?;
    let aliases = format!(
        "# GENERATED: combined KerML/SysML metamodel.\nfrom ._generated import {exports}\n__all__ = {public_names}\n"
    );
    generated.files.insert("kerml.py".into(), aliases.clone());
    generated.files.insert("sysml.py".into(), aliases);
    for (name, source) in generated.files {
        std::fs::write(package.join(name), source).map_err(|e| e.to_string())?;
    }
    for name in ["__init__.py", "_api.py", "_native.pyi"] {
        std::fs::copy(
            root.join("python/intersect_sysml").join(name),
            package.join(name),
        )
        .map_err(|e| e.to_string())?;
    }
    std::fs::write(
        package.join("bindings.json"),
        serde_json::to_vec_pretty(&generated.manifest).map_err(|e| e.to_string())?,
    )
    .map_err(|e| e.to_string())?;
    std::fs::write(package.join("resources/sysml.pack"), bytes).map_err(|e| e.to_string())?;
    for (input, output) in [
        ("LICENSE", "LICENSE-INTERSECT"),
        ("fixtures/native-pilot/v1/UPSTREAM-LICENSE", "LICENSE-PILOT"),
    ] {
        std::fs::copy(root.join(input), package.join("resources").join(output))
            .map_err(|e| e.to_string())?;
    }
    let native = root
        .join("crates/intersect-kerml-python/Cargo.toml")
        .canonicalize()
        .map_err(|e| e.to_string())?;
    let template =
        std::fs::read_to_string(root.join("python/pyproject.toml")).map_err(|e| e.to_string())?;
    let native = native
        .to_str()
        .ok_or("Native manifest path is not Unicode")?;
    let native = if let Some(path) = native.strip_prefix("\\\\?\\UNC\\") {
        format!("//{}", path.replace('\\', "/"))
    } else {
        native
            .strip_prefix("\\\\?\\")
            .unwrap_or(native)
            .replace('\\', "/")
    };
    let native_manifest = native;
    let quoted = serde_json::to_string(&native_manifest).map_err(|e| e.to_string())?;
    let configuration =
        template.replace("\"../crates/intersect-kerml-python/Cargo.toml\"", &quoted);
    std::fs::write(staging.join("pyproject.toml"), configuration).map_err(|e| e.to_string())?;
    let target = root
        .join("target")
        .canonicalize()
        .map_err(|e| e.to_string())?;
    if beside == Native::Extension {
        let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".into());
        let status = std::process::Command::new(cargo)
            .args([
                "build",
                "--release",
                "--locked",
                "--manifest-path",
                &native_manifest,
            ])
            .arg("--target-dir")
            .arg(&target)
            .status()
            .map_err(|e| format!("Cannot run cargo: {e}"))?;
        if !status.success() {
            return Err(format!(
                "Extension build failed; staged artifacts: {}",
                staging.display()
            ));
        }
        // Cargo names the library for the platform; Python imports it by the
        // module's name.
        let built = target.join("release").join(format!(
            "{}_native{}",
            std::env::consts::DLL_PREFIX,
            std::env::consts::DLL_SUFFIX
        ));
        let module = if cfg!(windows) {
            "_native.pyd"
        } else {
            "_native.abi3.so"
        };
        std::fs::copy(&built, package.join(module))
            .map_err(|e| format!("Cannot place {}: {e}", built.display()))?;
    }
    if beside == Native::Wheel {
        let mut command = std::process::Command::new("maturin");
        command
            .current_dir(&staging)
            .args(["build", "--release", "--locked", "--out", "wheels"]);
        // Identical engine features/profile and shared locked dependencies let
        // the pack tool and extension reuse the expensive native compilation.
        command.arg("--target-dir").arg(&target);
        // Development builds can select a local upstream core without baking a
        // workspace path into published dependency manifests.
        if let Ok(configuration) = std::env::var("INTERSECT_CARGO_CONFIG") {
            command.args(["--config", &configuration]);
        }
        let status = command
            .status()
            .map_err(|e| format!("Cannot run maturin: {e}"))?;
        if !status.success() {
            return Err(format!(
                "Wheel build failed; staged artifacts: {}",
                staging.display()
            ));
        }
    }
    Ok((staging, output))
}
