//! The pack's optional cache of this host's compiled view functions.
//!
//! Compiling the SysML view functions checks them against the whole SysML
//! schema, which takes far longer than everything else a pack load does. A
//! pack builder therefore runs that compile once (`with_view_functions`) and
//! stores the result in the pack's `views/sysml-functions` part; a host that
//! loads such a pack restores the functions instead of compiling them.
//!
//! The part is a cache. A pack without it, or with one that no longer fits
//! this host's functions, loads just the same: the host compiles, and the
//! load result's `viewFunctions` says so.
use crate::Host;
use intersect_kerml::language_pack;
use intersect_model::definitions::pack::LanguagePack;
use intersect_view_host::{SavedViewFunctions, ViewFunctionOrigin};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::path::Path;

const FORMAT: &str = "intersect.kerml.view-functions.v1";

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Payload {
    format: String,
    functions: SavedViewFunctions,
}

/// What a pack offers: nothing, saved functions, or a part that was refused.
pub(crate) type Offered = Result<SavedViewFunctions, String>;

/// The saved view functions of a pack whose sections its read verified.
pub(crate) fn offered(pack: &LanguagePack) -> Option<Offered> {
    let payload = match language_pack::pack_view_functions_payload(pack) {
        Ok(payload) => payload?,
        Err(error) => return Some(Err(error)),
    };
    Some(
        serde_json::from_slice::<Payload>(payload)
            .map_err(|error| format!("View functions part: {error}"))
            .and_then(|payload| {
                if payload.format == FORMAT {
                    Ok(payload.functions)
                } else {
                    Err("View functions part has another format".into())
                }
            }),
    )
}

/// How a loaded host came by its view functions.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) enum Origin {
    /// No pack is loaded.
    #[default]
    None,
    /// The pack carried them.
    Pack,
    /// The pack carried none, so they were compiled.
    Compiled,
    /// The pack carried some that could not be used, so they were compiled.
    Recompiled(String),
}
impl Origin {
    pub(crate) fn json(&self) -> Value {
        match self {
            Self::None => Value::Null,
            Self::Pack => json!({"origin": "pack"}),
            Self::Compiled => json!({"origin": "compiled"}),
            Self::Recompiled(reason) => json!({"origin": "compiled", "reason": reason}),
        }
    }
}

pub(crate) fn origin(host: &ViewFunctionOrigin, refused: Option<String>) -> Origin {
    match (host, refused) {
        (ViewFunctionOrigin::Restored, _) => Origin::Pack,
        (ViewFunctionOrigin::Recompiled(reason), _) => Origin::Recompiled(reason.clone()),
        (ViewFunctionOrigin::Compiled, Some(reason)) => Origin::Recompiled(reason),
        (ViewFunctionOrigin::Compiled, None) => Origin::Compiled,
    }
}

impl Host {
    /// How the loaded pack's view functions were obtained:
    /// `{"origin": "pack"}`, or `{"origin": "compiled"}` with a `reason` when
    /// the pack carried functions this host could not use. `null` before a
    /// pack is loaded. The pack load result carries the same value as
    /// `viewFunctions`.
    pub fn view_functions(&self) -> Value {
        self.view_functions.json()
    }
    /// This host's compiled view functions as the payload of the pack's
    /// view functions part.
    fn view_functions_payload(&self) -> Result<Vec<u8>, String> {
        let views = self.views.as_ref().ok_or("Load a language pack first")?;
        serde_json::to_vec(&Payload {
            format: FORMAT.into(),
            functions: views.saved_view_functions(),
        })
        .map_err(|error| error.to_string())
    }
}

/// What `with_view_functions` did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ViewFunctionsReport {
    /// The pack already carried this host's view functions; it is unchanged.
    Kept,
    /// The functions were compiled and stored; the payload is this many bytes.
    Stored(usize),
}

/// `pack` with the view functions this build's host compiles for it stored
/// as the pack's view functions part, so that hosts of this same build
/// restore them instead of compiling at every start. A pack that already
/// carries them is returned unchanged.
///
/// `pack` is the builder's own output, as for every pack load. The result is
/// loaded once more here and must restore the functions it was given.
pub fn with_view_functions(pack: Vec<u8>) -> Result<(Vec<u8>, ViewFunctionsReport), String> {
    let mut host = Host::default();
    host.load_pack_for_analysis(pack.clone())?;
    if host.view_functions == Origin::Pack {
        return Ok((pack, ViewFunctionsReport::Kept));
    }
    let payload = host.view_functions_payload()?;
    drop(host);
    let size = payload.len();
    let read = LanguagePack::read(pack).map_err(|error| format!("Language pack: {error}"))?;
    let bytes = language_pack::with_view_functions_part(&read, payload)?;
    drop(read);
    let mut check = Host::default();
    check.load_pack_for_analysis(bytes.clone())?;
    if check.view_functions != Origin::Pack {
        return Err(format!(
            "The stored view functions did not load: {}",
            check.view_functions.json()
        ));
    }
    Ok((bytes, ViewFunctionsReport::Stored(size)))
}

/// `with_view_functions` for the pack file at `path`, replaced atomically
/// (temporary file beside it, then rename) when the pack changes.
pub fn add_view_functions_to_file(path: &Path) -> Result<ViewFunctionsReport, String> {
    let pack = std::fs::read(path).map_err(|error| format!("{}: {error}", path.display()))?;
    let (bytes, report) = with_view_functions(pack)?;
    if report != ViewFunctionsReport::Kept {
        let mut name = path
            .file_name()
            .ok_or("The pack path names no file")?
            .to_owned();
        name.push(".view-functions.tmp");
        let temporary = path.with_file_name(name);
        std::fs::write(&temporary, &bytes)
            .and_then(|()| std::fs::rename(&temporary, path))
            .map_err(|error| format!("{}: {error}", path.display()))?;
    }
    Ok(report)
}
