//! Handwritten adapter that runs a lowered state machine's guards and effects
//! in the Rcore function VM, for a Run state-machine component.
//!
//! The functions were compiled from SysML by the lowering. The engine passes
//! attribute values by name; this adapter orders and types them.

use crate::state_lowering::LoweredHooks;
use intersect_model::{
    definitions::{
        bundle::{BUNDLE_VERSION, DefinitionBundle, DefinitionSource, SourceKind},
        rcore_behavior::{
            self,
            ast::Declaration,
            function_lowering::compile_function,
            ir,
            ir_v2::{DataWire, EntrySelection, Limits, ValueWire, VerifiedExecutable},
            modules::SymbolId,
            types::Scalar,
        },
    },
    rcore_behavior_functions::{ExecutionContext, ExecutionLimits, evaluate},
};
use intersect_run::{RunError, component::Values, state_machine::ChartHooks};
use serde_json::{Value, json};
use std::collections::BTreeMap;

const URI: &str = "memory:sysml-lowered.rcore";

pub struct RcoreChartHooks {
    bundle: DefinitionBundle,
    arguments: Vec<(String, String)>,
    functions: BTreeMap<String, VerifiedExecutable>,
    guards: BTreeMap<String, String>,
    effects: BTreeMap<String, Vec<(String, String)>>,
}

fn failed(message: impl Into<String>) -> RunError {
    RunError::Semantics(message.into())
}

impl RcoreChartHooks {
    /// Compile every function the hooks name. A machine with no guard or
    /// effect compiles to hooks that are never called.
    pub fn compile(hooks: &LoweredHooks) -> Result<Self, String> {
        let source = DefinitionSource::new(URI, SourceKind::RcoreBehavior, hooks.source.as_str());
        let mut functions = BTreeMap::new();
        let entry = source.id.clone();
        let document = (!hooks.source.is_empty()).then(|| rcore_behavior::parse(source.clone()));
        let bundle = DefinitionBundle {
            version: BUNDLE_VERSION,
            sources: vec![source],
            namespaces: vec![],
        };
        if let Some(document) = document {
            if !document.diagnostics.is_empty() {
                return Err(format!(
                    "lowered Rcore does not parse: {:?}",
                    document.diagnostics
                ));
            }
            let names = hooks.guards.values().chain(
                hooks
                    .effects
                    .values()
                    .flatten()
                    .map(|assignment| &assignment.function),
            );
            for name in names {
                let declaration = document
                    .declarations
                    .iter()
                    .position(|item| {
                        matches!(&item.value, Declaration::Function { name: function, .. }
                            if function.value == *name)
                    })
                    .ok_or_else(|| format!("lowered Rcore is missing function {name}"))?;
                let selection = EntrySelection {
                    symbol: SymbolId {
                        source: entry.clone(),
                        declaration,
                    },
                    types: vec![],
                    arguments: vec![],
                };
                let image = compile_function(&bundle, &entry, &selection, &Limits::default())
                    .map_err(|errors| format!("lowered Rcore function {name}: {errors:?}"))?;
                functions.insert(name.clone(), image);
            }
        }
        Ok(Self {
            bundle,
            arguments: hooks.arguments.clone(),
            functions,
            guards: hooks.guards.clone(),
            effects: hooks
                .effects
                .iter()
                .map(|(hook, assignments)| {
                    let pairs = assignments
                        .iter()
                        .map(|item| (item.variable.clone(), item.function.clone()))
                        .collect();
                    (hook.clone(), pairs)
                })
                .collect(),
        })
    }

    fn wire(kind: &str, value: &Value) -> Option<ir::Value> {
        let (scalar, payload) = match kind {
            "int" => (
                Scalar::Int64,
                json!({"kind": "int64", "value": value.as_i64()?.to_string()}),
            ),
            "real" => (
                Scalar::Float64,
                json!({"kind": "float64", "bits": format!("{:016x}", value.as_f64()?.to_bits())}),
            ),
            "bool" => (Scalar::Bool, json!(value.as_bool()?)),
            _ => return None,
        };
        Some(ir::Value {
            ty: ir::ValueType::Scalar(scalar),
            payload,
        })
    }

    fn call(&self, function: &str, values: &Values) -> Result<Value, RunError> {
        let image = self
            .functions
            .get(function)
            .ok_or_else(|| failed(format!("no compiled function {function}")))?;
        let program = image.program();
        let signature = &program.functions[program.entry.0 as usize].parameters;
        if signature.len() != self.arguments.len() {
            return Err(failed(format!(
                "function {function} has a different signature"
            )));
        }
        let mut arguments = Vec::with_capacity(signature.len());
        for (ty, (name, kind)) in signature.iter().zip(&self.arguments) {
            let value = values
                .get(name)
                .and_then(|value| Self::wire(kind, value))
                .ok_or_else(|| failed(format!("attribute {name} has no usable value")))?;
            arguments.push(ValueWire {
                ty: *ty,
                data: DataWire::Scalar(value),
            });
        }
        let result = evaluate(
            image,
            &arguments,
            &ExecutionContext::new(&self.bundle),
            &ExecutionLimits::default(),
        )
        .map_err(|error| failed(format!("{function}: {error}")))?;
        let DataWire::Scalar(ir::Value { ty, payload }) = result.value.data else {
            return Err(failed(format!("{function} did not return a scalar")));
        };
        let value = match ty {
            ir::ValueType::Scalar(Scalar::Bool) => payload.as_bool().map(Value::Bool),
            ir::ValueType::Scalar(Scalar::Int64) => payload["value"]
                .as_str()
                .and_then(|text| text.parse::<i64>().ok())
                .map(|number| json!(number)),
            ir::ValueType::Scalar(Scalar::Float64) => payload["bits"]
                .as_str()
                .and_then(|text| u64::from_str_radix(text, 16).ok())
                .map(f64::from_bits)
                .filter(|number| number.is_finite())
                .map(|number| json!(number)),
            _ => None,
        };
        value.ok_or_else(|| failed(format!("{function} returned an unusable value")))
    }
}

impl ChartHooks for RcoreChartHooks {
    fn guard(&self, name: &str, values: &Values) -> Result<bool, RunError> {
        let function = self
            .guards
            .get(name)
            .ok_or_else(|| failed(format!("unknown guard {name}")))?;
        self.call(function, values)?
            .as_bool()
            .ok_or_else(|| failed(format!("guard {name} is not Boolean")))
    }

    fn effect(&self, name: &str, values: &Values) -> Result<Values, RunError> {
        let assignments = self
            .effects
            .get(name)
            .ok_or_else(|| failed(format!("unknown effect {name}")))?;
        assignments
            .iter()
            .map(|(variable, function)| Ok((variable.clone(), self.call(function, values)?)))
            .collect()
    }
}
