//! Source-bound read of the derived SysML usage variability property.
use crate::scalar_getters::GetterSource;
use intersect_model::{
    core::frozen::{LinkView, Metamodel},
    definitions::bundle::DefinitionBundle,
    frozen_scopes::FrozenScalarGetter,
    rcore_behavior_functions::ExecutionLimits,
};

pub struct UsageVariability<'a> {
    getter: FrozenScalarGetter<'a>,
}

impl<'a> UsageVariability<'a> {
    pub fn prepare(bundle: &DefinitionBundle, metamodel: &'a Metamodel) -> Result<Self, String> {
        let source = GetterSource::new(
            bundle,
            metamodel,
            "package:/sysml/usage-variability.rcore",
            include_str!("../semantics/usage-variability.rcore"),
        )?;
        let getter = source.prepare("mayTimeVary", metamodel)?;
        Ok(Self { getter })
    }

    /// Read `Usage.mayTimeVary`, the derived redefinition of `Feature.isVariable`.
    pub fn read(
        &self,
        view: &LinkView<'_>,
        id: &str,
        limits: &ExecutionLimits,
    ) -> Result<bool, String> {
        self.getter
            .read(view, id, limits)
            .map_err(|error| error.to_string())?
            .as_bool()
            .ok_or_else(|| "Usage variability returned a non-Boolean value".into())
    }
}
