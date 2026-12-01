use crate::kerml_bindings;
use intersect_model::{
    core::frozen::Metamodel,
    definitions::{
        bundle::{DefinitionBundle, DefinitionSource, SourceKind},
        rcore_getter::{compile_getter, source_getter_rules},
        schema::{Derivation, Expression},
    },
    frozen_scopes::FrozenScalarGetter,
};

pub(crate) struct GetterSource {
    bundle: DefinitionBundle,
    selectors: Vec<Derivation>,
}

impl GetterSource {
    pub(crate) fn new(
        bindings: &DefinitionBundle,
        metamodel: &Metamodel,
        uri: &str,
        text: &str,
    ) -> Result<Self, String> {
        let mut bundle = bindings.clone();
        let mut source = DefinitionSource::new(uri, SourceKind::RcoreBehavior, text);
        source.dependencies = bundle
            .sources
            .iter()
            .map(|source| source.id.clone())
            .collect();
        let selectors =
            source_getter_rules(&source, metamodel.schema(), kerml_bindings::SOURCE_LIMITS)
                .map_err(|errors| format!("{errors:?}"))?;
        bundle.sources.push(source);
        Ok(Self { bundle, selectors })
    }

    pub(crate) fn prepare<'a>(
        &self,
        feature: &str,
        metamodel: &'a Metamodel,
    ) -> Result<FrozenScalarGetter<'a>, String> {
        let rule = self
            .selectors
            .iter()
            .find(|rule| rule.feature == feature)
            .ok_or_else(|| format!("Missing source getter for {feature}"))?;
        let Expression::Source {
            source,
            declaration,
        } = &rule.expression
        else {
            return Err(format!("{feature} requires a source getter"));
        };
        let getter = compile_getter(
            &self.bundle,
            source,
            *declaration,
            &kerml_bindings::compile_limits(),
            kerml_bindings::SOURCE_LIMITS,
        )
        .map_err(|errors| format!("{errors:?}"))?;
        FrozenScalarGetter::prepare(&getter, metamodel).map_err(|error| error.to_string())
    }
}
