//! Effective labels of a frozen owning membership.
use crate::scalar_getters::GetterSource;
use intersect_model::{
    core::frozen::{LinkView, Metamodel},
    frozen_scopes::FrozenScalarGetter,
    rcore_behavior_functions::ExecutionLimits,
};

pub struct MembershipNames<'a> {
    name: FrozenScalarGetter<'a>,
    short_name: FrozenScalarGetter<'a>,
}

impl<'a> MembershipNames<'a> {
    pub fn prepare(
        bundle: &intersect_model::definitions::bundle::DefinitionBundle,
        metamodel: &'a Metamodel,
    ) -> Result<Self, String> {
        let source = GetterSource::new(
            bundle,
            metamodel,
            "package:/kerml/owning-membership-names.rcore",
            include_str!("../semantics/owning-membership-names.rcore"),
        )?;
        Ok(Self {
            name: source.prepare("ownedMemberName", metamodel)?,
            short_name: source.prepare("ownedMemberShortName", metamodel)?,
        })
    }

    pub fn read(
        &self,
        view: &LinkView<'_>,
        id: &str,
        limits: &ExecutionLimits,
    ) -> Result<(Option<String>, Option<String>), String> {
        let read = |getter: &FrozenScalarGetter<'_>| match getter
            .read(view, id, limits)
            .map_err(|error| error.to_string())?
        {
            serde_json::Value::Null => Ok(None),
            serde_json::Value::String(label) => Ok(Some(label)),
            _ => Err("Membership label must be an optional string".to_owned()),
        };
        Ok((read(&self.name)?, read(&self.short_name)?))
    }
}
