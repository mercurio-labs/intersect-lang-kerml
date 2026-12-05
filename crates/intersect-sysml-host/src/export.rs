//! Handwritten: `model/export`, the current model as files a person can keep.
//!
//! The model's own and dependency sources are exported; the standard library
//! is not. The host owns no clock, so the client says when an archive was
//! made.
use super::{Host, view_loading};
use base64::Engine;
use intersect_kerml::sysml_host::{self, ExportFormat};
use intersect_kpar::{
    ArchiveFile, Language, Meta, Project, Usage,
    resolve::{STANDARD_LIBRARY_RELEASE, file_name, percent_decode, standard_library_iri},
    zip::check_path,
};
use intersect_model::core::frozen::Model;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet, HashMap};

/// A file an archive is written from: the resource it was read as, its path
/// in the archive and its text.
struct Written {
    uri: String,
    path: String,
    text: String,
}

/// The path a source is kept under: below the project folder for one of the
/// project's own, the archive's path and then the entry for a file inside an
/// archive, and failing either its file name.
fn kept_path(uri: &str) -> String {
    let below = uri
        .strip_prefix("file:///workspace/")
        .or_else(|| uri.strip_prefix("file:///"))
        .unwrap_or(uri);
    let path = percent_decode(below).replace("!/", "/");
    if check_path(&path).is_ok() {
        path
    } else {
        file_name(uri)
    }
}

impl Host {
    pub(super) fn export(&self, params: &Value) -> Result<Value, String> {
        let model = self.evaluation_model(params)?;
        if self.sources.is_empty() {
            return Err("The project has no sources to export".into());
        }
        let files = match params["format"].as_str() {
            Some("json") => self.exported(model)?,
            Some("xmi") => self.xmi_documents(model)?,
            Some("kpar") => vec![self.archived(model, &params["project"])?],
            _ => return Err("Export format is json, xmi or kpar".into()),
        };
        Ok(json!({"revision": self.revision, "files": files}))
    }

    /// Keep project-relative paths on disk and logical resource identities in
    /// the model. Library resources retain their original reference targets.
    fn xmi_documents(&self, model: &Model) -> Result<Vec<Value>, String> {
        let mut documents = BTreeMap::new();
        let mut paths = BTreeSet::new();
        for uri in self.sources.keys() {
            let path = format!("{}.xmi", kept_path(uri));
            check_path(&path).map_err(|error| error.to_string())?;
            if !paths.insert(path.to_lowercase()) {
                return Err(format!("Multiple XMI sources would write {path}"));
            }
            documents.insert(uri.clone(), intersect_kpar::archive::encode_path(&path));
        }
        intersect_model::xmi::XmiFormat
            .encode_frozen_named(model, &documents)?
            .into_iter()
            .map(|resource| {
                let text = String::from_utf8(resource.bytes).map_err(|_| "XMI is not UTF-8")?;
                Ok(json!({"name": percent_decode(&resource.uri), "text": text}))
            })
            .collect()
    }

    /// One JSON document holding every source of the project.
    fn exported(&self, model: &Model) -> Result<Vec<Value>, String> {
        let selected: Vec<String> = self.sources.keys().cloned().collect();
        sysml_host::export(model, &selected, ExportFormat::Json)?
            .into_iter()
            .map(|resource| {
                let text = String::from_utf8(resource.bytes)
                    .map_err(|_| "The exported document is not UTF-8 text")?;
                Ok(json!({"name": resource.uri, "text": text}))
            })
            .collect()
    }

    /// The project's own files, and those of the archives analysed as
    /// projects, as one project archive. What they use is not included: the
    /// archive's `usage` names it, with the standard library archives the
    /// files reference.
    fn archived(&self, model: &Model, project: &Value) -> Result<Value, String> {
        let stated = |field: &str| {
            project[field]
                .as_str()
                .filter(|text| !text.is_empty())
                .ok_or_else(|| format!("An archive export needs project.{field}"))
        };
        let (name, version, created) = (stated("name")?, stated("version")?, stated("created")?);
        let environment = self.project.try_borrow().map_err(|e| e.to_string())?;
        let mut written: Vec<Written> = self
            .texts
            .iter()
            .map(|(uri, text)| Written {
                uri: uri.clone(),
                path: kept_path(uri),
                text: text.clone(),
            })
            .collect();
        let mut usage: Vec<Usage> = Vec::new();
        let mut uses = |project: &Project| {
            for used in &project.usage {
                if !usage.contains(used) {
                    usage.push(used.clone());
                }
            }
        };
        if let Some(descriptor) = &environment.descriptor {
            uses(&Project::parse(descriptor.as_bytes()).map_err(|e| e.to_string())?);
        }
        for root in &environment.roots {
            let input = environment
                .archives
                .iter()
                .find(|archive| &archive.uri == root)
                .ok_or_else(|| format!("Root archive was not supplied: {root}"))?;
            let bytes = base64::engine::general_purpose::STANDARD
                .decode(&input.base64)
                .map_err(|e| format!("Invalid archive transport: {e}"))?;
            let archive = intersect_kpar::read(&input.uri, &bytes, &Default::default())
                .map_err(|e| e.to_string())?;
            uses(&archive.project);
            written.extend(archive.sources.into_iter().map(|source| Written {
                uri: source.uri,
                path: source.path,
                text: source.text,
            }));
        }
        written.sort_by(|a, b| a.path.cmp(&b.path));
        let resources: BTreeSet<&str> = written.iter().map(|file| file.uri.as_str()).collect();
        let names = view_loading::top_level_names(model, &resources);
        let mut index = BTreeMap::new();
        for file in &written {
            for name in names.get(file.uri.as_str()).into_iter().flatten() {
                index
                    .entry((*name).to_owned())
                    .or_insert_with(|| file.path.clone());
            }
        }
        // Implicit specializations need not be stored references: every file
        // depends on the KerML Semantic Library, and SysML files on the
        // Systems Library.
        let mut implied = BTreeSet::new();
        if !written.is_empty() {
            implied.insert(format!(
                "https://www.omg.org/spec/KerML/{STANDARD_LIBRARY_RELEASE}/Semantic-Library.kpar"
            ));
        }
        if written
            .iter()
            .any(|file| Language::of_path(&file.path) == Some(Language::SysML))
        {
            implied.insert(format!(
                "https://www.omg.org/spec/SysML/{STANDARD_LIBRARY_RELEASE}/Systems-Library.kpar"
            ));
        }
        implied.extend(referenced_standard_libraries(model, &resources));
        for iri in implied {
            if !usage.iter().any(|used| used.resource == iri) {
                usage.push(Usage {
                    resource: iri,
                    ..Usage::default()
                });
            }
        }
        let project = Project {
            name: name.to_owned(),
            version: version.to_owned(),
            usage,
            ..Project::default()
        };
        let meta = Meta {
            index,
            created: created.to_owned(),
            ..Meta::default()
        };
        let files: Vec<ArchiveFile> = written
            .into_iter()
            .map(|file| ArchiveFile {
                path: file.path,
                text: file.text,
            })
            .collect();
        let bytes = intersect_kpar::write(&project, &meta, &files).map_err(|e| e.to_string())?;
        let stem: String = name
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || "-_.".contains(c) {
                    c
                } else {
                    '-'
                }
            })
            .collect();
        Ok(json!({"name": format!("{stem}.kpar"),
            "base64": base64::engine::general_purpose::STANDARD.encode(bytes)}))
    }
}

/// The OMG standard library archives the `written` resources reference.
fn referenced_standard_libraries(model: &Model, written: &BTreeSet<&str>) -> BTreeSet<String> {
    let inverse = model.inverse();
    let mut by_resource: HashMap<&str, Option<String>> = HashMap::new();
    let mut found = BTreeSet::new();
    for object in model.objects() {
        let resource = object.resource();
        if written.contains(resource) {
            continue;
        }
        let Some(iri) = by_resource
            .entry(resource)
            .or_insert_with(|| standard_library_iri(resource))
            .clone()
        else {
            continue;
        };
        if found.contains(&iri) {
            continue;
        }
        let referenced = inverse.referrers(object.id()).iter().any(|(source, _)| {
            model
                .obj(*source)
                .is_some_and(|source| written.contains(source.resource()))
        });
        if referenced {
            found.insert(iri);
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::kept_path;

    #[test]
    fn a_source_is_kept_under_its_path_below_the_project_folder() {
        assert_eq!(
            kept_path("file:///workspace/models/Simple%20Tests/a.sysml"),
            "models/Simple Tests/a.sysml"
        );
        // A file inside an archive is kept below the archive's own path.
        assert_eq!(
            kept_path("file:///workspace/Car.kpar!/model/car.sysml"),
            "Car.kpar/model/car.sysml"
        );
        assert_eq!(
            kept_path("file:///project-path/1/Wheels.kpar!/w.sysml"),
            "project-path/1/Wheels.kpar/w.sysml"
        );
        // A name that is no safe relative path is cut to its file name.
        assert_eq!(kept_path("memory:/../b.kerml"), "b.kerml");
    }
}
