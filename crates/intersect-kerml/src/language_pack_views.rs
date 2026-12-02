//! Host-built, digest-checked cache of compiled SysML view functions.
//!
//! The view functions belong to the host above this crate (the IDE host and
//! its view rules), so the payload is opaque here. This module only gives it
//! a place in the pack: an optional part keyed on the SysML program it was
//! compiled against and on the compiler, stored as one required binary
//! section. The host decides what the bytes are and whether they still fit
//! its functions; a host that finds no part, or one it cannot use, compiles.
//!
//! Trust is the pack's: the bytes are the host's own output, read only from a
//! section whose digest the pack read has checked. Never a download.
use super::*;

const KIND: &str = "intersect.kerml.view-functions.v1";
const MAX_PAYLOAD: usize = 256 << 20;

fn program() -> &'static str {
    RecipePart::Program(ProgramRole::SysML).name()
}

/// The part key: this kind, the SysML program section the functions were
/// compiled against, and the compiler identity.
fn key(program_digest: &str) -> Result<String, String> {
    Ok(FileDigest::of(
        &canonical_json(&(KIND, program_digest, expected_compiler())).map_err(|e| e.to_string())?,
    )
    .sha256)
}

fn entry(program_digest: &str, output_digest: String) -> Result<PackPart, String> {
    let mut components: Vec<_> = PROGRAM_COMPONENTS
        .iter()
        .map(|name| (*name).to_owned())
        .collect();
    components.sort();
    Ok(PackPart {
        name: VIEW_FUNCTIONS_SECTION.into(),
        components,
        inputs: vec![],
        depends: vec![program().into()],
        input_digest: key(program_digest)?,
        output_digest,
    })
}

fn program_digest(pack: &LanguagePack) -> Result<&str, String> {
    Ok(&pack
        .section_entry(program())
        .ok_or("Language pack has no SysML program section")?
        .digest
        .sha256)
}

/// The view functions payload of `pack`, when it has one: only from a part
/// whose key is the one recomputed here for this pack's SysML program and
/// this compiler, and whose section carries the part's digests. `None` when
/// the pack has no such part. Use only with a pack whose sections were
/// verified by its read.
pub fn pack_view_functions_payload(pack: &LanguagePack) -> Result<Option<&[u8]>, String> {
    check_layout(pack.manifest())?;
    let Some(part) = pack
        .manifest()
        .parts
        .iter()
        .find(|p| p.name == VIEW_FUNCTIONS_SECTION)
    else {
        return Ok(None);
    };
    if *part != entry(program_digest(pack)?, part.output_digest.clone())? {
        return Err("View functions part belongs to another compiler or SysML program".into());
    }
    let section = pack
        .section_entry(VIEW_FUNCTIONS_SECTION)
        .ok_or("Missing view functions section")?;
    if section.kind != KIND
        || section.encoding != intersect_model::definitions::pack::PackSectionEncoding::Binary
        || section.flags != PackSectionFlags::REQUIRED
        || section.part_digest != part.input_digest
        || section.output_digest != part.output_digest
        || section.digest.sha256 != part.output_digest
    {
        return Err("Invalid view functions section metadata".into());
    }
    pack.required_section(VIEW_FUNCTIONS_SECTION)
        .map(Some)
        .map_err(|e| e.to_string())
}

/// `pack` with `payload` as its view functions part, replacing any it had.
/// Every other part is kept byte for byte.
pub fn with_view_functions_part(pack: &LanguagePack, payload: Vec<u8>) -> Result<Vec<u8>, String> {
    if payload.is_empty() || payload.len() > MAX_PAYLOAD {
        return Err("View functions payload exceeds its bound".into());
    }
    let part = entry(program_digest(pack)?, FileDigest::of(&payload).sha256)?;
    replace_optional_part(pack, VIEW_FUNCTIONS_SECTION, KIND, Some((part, payload)))
}

/// `pack` without a view functions part: its host compiles them at start.
pub fn without_view_functions_part(pack: &LanguagePack) -> Result<Vec<u8>, String> {
    replace_optional_part(pack, VIEW_FUNCTIONS_SECTION, KIND, None)
}
