//! Fresh redefinition lookup on a completed KerML or SysML model.

use crate::kerml_bindings::{self, BindingJob, SOURCE_LIMITS};
use intersect_model::{
    core::frozen::Metamodel,
    definitions::{
        bundle::{DefinitionBundle, DefinitionSource, SourceKind},
        rcore_scope::{BindingKind, VerifiedScope, source_scope_bindings},
    },
    frozen_scopes::{Execution, RcoreScopes},
};

const SOURCE: &str = include_str!("../semantics/completed-reference-scope.rcore");
const URI: &str = "package:/kerml/completed-reference-scope.rcore";

/// The prepared scope for a new lookup of `Redefinition.redefinedFeature`.
/// The language pack's ordinary bindings continue to construct the model.
pub struct CompletedReferenceScope {
    bundle: DefinitionBundle,
    bindings: Vec<VerifiedScope>,
}

impl CompletedReferenceScope {
    /// Compile the language's read-side binding once for reuse across queries.
    pub fn compile() -> Result<Self, String> {
        let mut bundle = kerml_bindings::bundle();
        let mut source = DefinitionSource::new(URI, SourceKind::RcoreBehavior, SOURCE);
        source.dependencies = bundle
            .sources
            .iter()
            .map(|input| input.id.clone())
            .collect();
        let declarations = source_scope_bindings(&source, SOURCE_LIMITS)
            .map_err(|errors| format!("Read completed reference scope: {errors:?}"))?;
        let [declaration] = declarations.as_slice() else {
            return Err("Expected one completed reference scope declaration".into());
        };
        let job = BindingJob {
            source: source.id.clone(),
            declarations: vec![(declaration.declaration, BindingKind::Scope)],
        };
        bundle.sources.push(source);
        let bindings = kerml_bindings::compile_job(&bundle, &job, &|_| {})?;
        Ok(Self { bundle, bindings })
    }

    /// Bind against the completed model's metamodel and use the returned
    /// resolver with a read view. Candidate lookup does not write references.
    pub fn bind<'a>(&'a self, metamodel: &'a Metamodel) -> Result<RcoreScopes<'a>, String> {
        RcoreScopes::new(metamodel, &self.bundle, &self.bindings)
            .map(|scope| scope.with_execution(Execution::Fast))
            .map_err(|error| error.to_string())
    }
}
