//! Handwritten unit table for hosts that run a binding beside a SysML model.
use intersect_run::component::Unit;
use std::collections::BTreeMap;

/// The units a SysML binding host understands, as data for the binding
/// language, which knows none of its own.
pub fn binding_units() -> BTreeMap<String, Unit> {
    let unit = |label: &str, base: &[(&str, i8)], factor: f64| {
        let unit = Unit {
            label: label.into(),
            base: base
                .iter()
                .map(|(symbol, power)| ((*symbol).into(), *power))
                .collect(),
            factor: (factor != 1.0).then_some(factor),
            offset: None,
        };
        (label.to_owned(), unit)
    };
    let watt = [("kg", 1), ("m", 2), ("s", -3)];
    let joule = [("kg", 1), ("m", 2), ("s", -2)];
    [
        unit("1", &[], 1.0),
        unit("%", &[], 0.01),
        unit("W", &watt, 1.0),
        unit("kW", &watt, 1000.0),
        unit("mW", &watt, 0.001),
        unit("J", &joule, 1.0),
        unit("s", &[("s", 1)], 1.0),
        unit("ms", &[("s", 1)], 0.001),
        unit("m", &[("m", 1)], 1.0),
        unit("cm", &[("m", 1)], 0.01),
    ]
    .into_iter()
    .collect()
}
