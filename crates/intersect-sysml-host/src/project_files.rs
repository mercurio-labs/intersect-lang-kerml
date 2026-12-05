//! What a SysML project folder holds. The deciding is shared with every
//! language; only the kinds below are SysML's own.
pub use intersect_view_host::project_files::{
    Budget, Entry, FileRule, FileRules, LIMITS, Limits, Pattern, ProjectFile, ProjectFiles, answer,
    project_files, workspace_uri,
};

/// SysML and KerML sources, the project descriptor, dependency archives, and
/// the files a run reads and writes, beside what every project may carry.
pub fn file_rules() -> FileRules {
    FileRules::new(
        &["sysml", "kerml"],
        vec![
            FileRule::new(
                "archive",
                Pattern::Extension("kpar".into()),
                Budget::Archive,
            ),
            FileRule::new(
                "descriptor",
                Pattern::RootName(".project.json".into()),
                Budget::Other,
            ),
            // A recorded run, shown on the diagrams of the model it was run from.
            FileRule::new(
                "trace",
                Pattern::Suffix(".trace.json".into()),
                Budget::Other,
            ),
            // A binding, and the catalog that says where its components are.
            FileRule::new("binding", Pattern::Extension("bind".into()), Budget::Other),
            FileRule::new(
                "catalog",
                Pattern::Name("catalog.json".into()),
                Budget::Other,
            ),
        ],
    )
}
