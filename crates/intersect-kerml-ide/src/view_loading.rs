//! Language-owned library/KPAR loading behind the generic host's one candidate path.
use crate::{ArchiveInput, Loaded, Observer, Source};
use base64::Engine;
use intersect_kerml::sysml_host::{SysmlBindings, with_sysml_host};
use intersect_model::{core::frozen::FrozenStore, definitions::conversion::InvocationContext};
use intersect_text::grammar::RuntimePredictionMemoMode;
use intersect_view_host::{LoadedSources, ProjectMetadata, SourceLoader};
use serde_json::json;
use std::{
    cell::RefCell,
    collections::{BTreeMap, BTreeSet},
    rc::Rc,
};

#[derive(Default)]
pub(super) struct ProjectEnvironment {
    pub descriptor: Option<String>,
    pub archives: Vec<ArchiveInput>,
    /// The archives analysed as projects themselves, by URI. Any other
    /// archive is loaded only when a root uses it.
    pub roots: Vec<String>,
    /// What the last load found in the archives it read.
    pub findings: RefCell<ArchiveFindings>,
    #[cfg(feature = "components")]
    pub mounted: Option<crate::components::MountedSources>,
}
pub(super) struct Loader {
    pub loaded: Rc<Loaded>,
    pub project: Rc<RefCell<ProjectEnvironment>>,
}
pub(super) struct ResolvedSources {
    sources: Vec<Source>,
    reference_sources: BTreeMap<String, String>,
    metadata: ProjectMetadata,
    findings: ArchiveFindings,
}

/// What reading and resolving a project's archives found beside the model.
#[derive(Default)]
pub(super) struct ArchiveFindings {
    /// `{"severity", "uri", "message"}`, in the order found.
    pub problems: Vec<serde_json::Value>,
    /// The index of every loaded archive, to check against the model.
    pub index: Vec<IndexEntry>,
}

/// One `.meta.json` index entry: `name` is a top-level member of `path`.
pub(super) struct IndexEntry {
    /// The `.meta.json` that holds the entry, as a URI.
    pub meta: String,
    pub name: String,
    pub path: String,
    /// The resource `path` loads under.
    pub uri: String,
}
pub(super) fn resolve_project(
    environment: &ProjectEnvironment,
    project_sources: &[Source],
) -> Result<ResolvedSources, String> {
    let project = environment
        .descriptor
        .as_ref()
        .map(|s| intersect_kpar::Project::parse(s.as_bytes()))
        .transpose()
        .map_err(|e| e.to_string())?;
    let mut archives = vec![];
    if let Some(project) = &project {
        archives.push(intersect_kpar::ProjectArchive {
            uri: "workspace:/.project.json".into(),
            root: String::new(),
            project: project.clone(),
            meta: intersect_kpar::Meta::default(),
            sources: vec![],
            notes: vec![],
            warnings: vec![],
        });
    }
    let limits = crate::project_files::LIMITS;
    if environment.archives.len() > limits.archives {
        return Err("Workspace exceeds 64 dependency archives".into());
    }
    for archive in &environment.archives {
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(&archive.base64)
            .map_err(|e| format!("Invalid archive transport: {e}"))?;
        archives.push(
            intersect_kpar::read(&archive.uri, &bytes, &Default::default())
                .map_err(|e| e.to_string())?,
        );
    }
    // The descriptor is the first root. An archive named as a root is one too.
    let mut roots: Vec<usize> = project.iter().map(|_| 0).collect();
    for root in &environment.roots {
        let index = archives
            .iter()
            .position(|archive| &archive.uri == root)
            .ok_or_else(|| format!("Root archive was not supplied: {root}"))?;
        if !roots.contains(&index) {
            roots.push(index);
        }
    }
    let resolution = if !roots.is_empty() {
        Some(
            intersect_kpar::resolve(&archives, &roots).map_err(|errors| {
                errors
                    .iter()
                    .map(ToString::to_string)
                    .collect::<Vec<_>>()
                    .join("\n")
            })?,
        )
    } else {
        None
    };
    let mut sources = project_sources.to_vec();
    let mut reference_sources = BTreeMap::new();
    let mut dependency_uris = BTreeSet::new();
    let mut uris: BTreeSet<_> = sources.iter().map(|s| s.uri.clone()).collect();
    for uri in &uris {
        if reference_sources.contains_key(uri) {
            return Err(format!(
                "Project source collides with a library resource: {uri}"
            ));
        }
    }
    if let Some(resolution) = &resolution {
        for index in &resolution.order {
            for source in &archives[*index].sources {
                if !uris.insert(source.uri.clone()) || reference_sources.contains_key(&source.uri) {
                    return Err(format!(
                        "Dependency source collides with a loaded resource: {}",
                        source.uri
                    ));
                }
                dependency_uris.insert(source.uri.clone());
                reference_sources.insert(source.uri.clone(), source.text.clone());
                sources.push(Source {
                    uri: source.uri.clone(),
                    text: source.text.clone(),
                });
            }
        }
    }
    if sources.len() > limits.sources
        || sources
            .iter()
            .try_fold(0u64, |sum, s| sum.checked_add(s.text.len() as u64))
            .is_none_or(|bytes| bytes > limits.source_bytes)
    {
        return Err("Resolved workspace exceeds 256 sources or 8 MiB of model text".into());
    }
    let mut findings = ArchiveFindings::default();
    let problem = |severity: &str, uri: &str, message: String| json!({"severity": severity, "uri": uri, "message": message});
    if let Some(resolution) = &resolution {
        let mut provided = BTreeSet::new();
        for used in &resolution.standard_library {
            if provided.insert(&used.resource) {
                let unchecked = used
                    .version_constraint
                    .as_ref()
                    .map(|c| format!(" (versionConstraint '{c}' not checked)"))
                    .unwrap_or_default();
                findings.problems.push(problem(
                    "info",
                    &used.by,
                    format!(
                        "usage {} is provided by the pack's standard library{unchecked}",
                        used.resource
                    ),
                ));
            }
        }
        for index in &resolution.order {
            let archive = &archives[*index];
            for warning in &archive.warnings {
                findings
                    .problems
                    .push(problem("warning", &archive.uri, warning.clone()));
            }
            for note in &archive.notes {
                findings
                    .problems
                    .push(problem("info", &archive.uri, note.clone()));
            }
            for (name, path) in &archive.meta.index {
                // A path the archive does not hold is already a read warning.
                if archive.sources.iter().any(|source| &source.path == path) {
                    findings.index.push(IndexEntry {
                        meta: format!("{}!/{}.meta.json", archive.uri, archive.root),
                        name: name.clone(),
                        path: path.clone(),
                        uri: intersect_kpar::archive::entry_uri(
                            &archive.uri,
                            &format!("{}{path}", archive.root),
                        ),
                    });
                }
            }
        }
    }
    let descriptor = project.is_some();
    let dependencies = resolution.as_ref().map(|r| r.order.iter().filter(|i| !(descriptor && **i == 0))
            .map(|i|json!({"uri":archives[*i].uri,"name":archives[*i].project.name,"version":archives[*i].project.version}))
            .collect()).unwrap_or_default();
    Ok(ResolvedSources {
        sources,
        reference_sources,
        metadata: ProjectMetadata {
            project: project.map(|p| p.to_value()),
            dependency_uris: dependency_uris.into_iter().collect(),
            dependencies,
            notes: archives
                .iter()
                .flat_map(|a| a.notes.iter().chain(a.warnings.iter()))
                .cloned()
                .collect(),
        },
        findings,
    })
}
/// The top-level member names of each resource in `resources`: the declared
/// names of the root namespace's owned members and the names of its
/// memberships (aliases).
pub(super) fn top_level_names<'m>(
    model: &'m intersect_model::core::frozen::Model,
    resources: &BTreeSet<&str>,
) -> BTreeMap<&'m str, BTreeSet<&'m str>> {
    let mut names: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
    for object in model.objects() {
        let resource = object.resource();
        if !resources.contains(resource) {
            continue;
        }
        let Some((parent, _)) = object.container() else {
            continue;
        };
        let name = match parent.container() {
            // `object` is a membership of the root namespace.
            None => object
                .feature("memberName")
                .and_then(|feature| object.str(feature)),
            // `object` is the member a root membership owns.
            Some((grandparent, _)) if grandparent.container().is_none() => object
                .feature("declaredName")
                .and_then(|feature| object.str(feature)),
            Some(_) => None,
        };
        if let Some(name) = name.filter(|name| !name.is_empty()) {
            names.entry(resource).or_default().insert(name);
        }
    }
    names
}

impl SourceLoader for Loader {
    fn load(&self, project_sources: &[Source]) -> Result<LoadedSources, String> {
        let environment = self.project.try_borrow().map_err(|e| e.to_string())?;
        #[cfg(feature = "components")]
        if let Some(mounted) = &environment.mounted {
            return mounted.load(&self.loaded, project_sources);
        }
        let resolved = resolve_project(&environment, project_sources)?;
        environment.findings.replace(resolved.findings);
        let mut reference_sources = self.loaded.texts.clone();
        for source in &resolved.sources {
            if reference_sources.contains_key(&source.uri) {
                return Err(format!(
                    "Project or dependency source collides with a library resource: {}",
                    source.uri
                ));
            }
        }
        reference_sources.extend(resolved.reference_sources);
        let loaded = &self.loaded;
        let preparation = InvocationContext::new(Rc::new(Observer));
        let load = with_sysml_host(
            &loaded.session,
            &preparation,
            SysmlBindings {
                bundle: &loaded.bundle,
                scopes: &loaded.scopes,
                identity: &loaded.identity,
            },
            RuntimePredictionMemoMode::On,
            |host| {
                host.load_sources(
                    FrozenStore::from_model(loaded.library.clone()),
                    &resolved.sources,
                    &|_| {},
                )
            },
        )?;
        Ok(LoadedSources {
            load: load.into(),
            reference_sources,
            metadata: resolved.metadata,
        })
    }
}

pub(super) fn project_buffers(
    host: &intersect_view_host::Host,
    analysis: &serde_json::Value,
) -> BTreeMap<String, String> {
    let mut sources = host.sources().clone();
    if let Some(uris) = analysis["dependencyUris"].as_array() {
        for uri in uris.iter().filter_map(|v| v.as_str()) {
            if let Some(text) = host.source(uri) {
                sources.insert(uri.into(), text.into());
            }
        }
    }
    sources
}
