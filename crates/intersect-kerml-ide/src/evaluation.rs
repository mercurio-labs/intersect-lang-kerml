//! Handwritten source-site selection and presentation over the shared evaluator.
use super::{Host, Observer, byte_position, name};
use intersect_kerml::{
    frozen_load::{FrozenLoad, LoadPhase},
    sysml_host::{SysmlBindings, phase_name, with_sysml_host},
};
use intersect_kerml_eval::{
    EvalError, EvalLimits, EvalMode, Evaluator, FrameView, Lookup, Model, ObjId, Outcome, Site,
    SiteKind, SourceMap, Trace, TraceEvent, Value as EvalValue, eval_source,
    format::{outcome_json, reason_text, values_text},
    trace_text, wrapper_expression,
};
use intersect_model::{core::frozen::FrozenStore, definitions::conversion::InvocationContext};
use intersect_text::{Source, grammar::RuntimePredictionMemoMode};
use serde_json::{Value, json};
use std::{collections::BTreeSet, rc::Rc};

#[cfg(test)]
#[path = "../../intersect-kerml-eval/tests/support/fixture.rs"]
mod fixture;

/// The longest text `evaluation/expression` reads.
const TYPED_TEXT_BYTES: usize = 64 * 1024;

/// How one evaluation is asked for. A field left out has the value the
/// request always had, so a client states what it wants and no default moves.
struct Settings {
    mode: EvalMode,
    /// The evaluator's own limits apply and every value is returned. Without
    /// it a runaway expression is stopped early and at most 256 values are
    /// returned, which is what an editor wants.
    full: bool,
    /// The element the expression is evaluated for, in place of the site's own.
    target: Option<String>,
    gated: bool,
    trace: bool,
}

impl Settings {
    fn of(params: &Value) -> Result<Self, String> {
        let second = |field: &str, first: &str, second: &str| match &params[field] {
            Value::Null => Ok(false),
            Value::String(word) if word == first => Ok(false),
            Value::String(word) if word == second => Ok(true),
            _ => Err(format!("Evaluation {field} is {first} or {second}")),
        };
        let flag = |field: &str| match &params[field] {
            Value::Null => Ok(false),
            Value::Bool(set) => Ok(*set),
            _ => Err(format!("Evaluation {field} is true or false")),
        };
        let target = match &params["target"] {
            Value::Null => None,
            Value::String(name) => Some(name.clone()),
            _ => return Err("Evaluation target is a qualified name".into()),
        };
        Ok(Self {
            mode: if second("mode", "model-level", "extended")? {
                EvalMode::Extended
            } else {
                EvalMode::ModelLevel
            },
            full: second("budget", "interactive", "full")?,
            target,
            gated: flag("gated")?,
            trace: flag("trace")?,
        })
    }

    fn evaluator<'m>(&self, model: &'m Model) -> Result<Evaluator<'m>, String> {
        let evaluator = Evaluator::new(model, self.mode).map_err(|e| e.to_string())?;
        Ok(if self.full {
            evaluator
        } else {
            evaluator.with_limits(EvalLimits {
                steps: 100_000,
                depth: 128,
            })
        })
    }

    /// The element named as the target, if one was.
    fn target(&self, evaluator: &Evaluator<'_>) -> Result<Option<ObjId>, String> {
        self.target
            .as_deref()
            .map(|name| evaluator.resolve_target(name))
            .transpose()
            .map_err(|e| e.to_string())
    }
}

/// Text a person typed, and the source it was wrapped in to be read.
struct Typed<'a> {
    text: &'a str,
    source: &'a Source,
    map: &'a SourceMap,
}

impl Typed<'_> {
    /// A span of the wrapping source as a range of the typed text. A span
    /// that reaches outside the typed text ends at its edge.
    fn range(&self, (start, end): (usize, usize)) -> Value {
        let within =
            |offset: usize| byte_position(self.text, offset.saturating_sub(self.map.prefix_bytes));
        json!({"start": within(start), "end": within(end)})
    }

    /// What reading the typed text found wrong with it.
    fn problems(&self, load: &FrozenLoad) -> Vec<Value> {
        // The linker reports an unresolved reference again, unlocated, after
        // the located problem for the same element. Each is said once.
        let located: BTreeSet<&str> = load
            .diagnostics
            .iter()
            .filter(|d| d.phase == LoadPhase::Link && d.start.is_some())
            .filter_map(|d| d.object.as_deref())
            .collect();
        load.diagnostics
            .iter()
            .filter(|d| {
                d.phase != LoadPhase::Link
                    || d.start.is_some()
                    || d.object
                        .as_deref()
                        .is_none_or(|object| !located.contains(object))
            })
            .map(|d| {
                let element = load
                    .model
                    .as_ref()
                    .zip(d.object.as_deref())
                    .and_then(|(model, id)| model.lookup(id))
                    .filter(|element| element.resource() == self.map.uri);
                let span = match (&d.resource, d.start) {
                    (Some(resource), Some(start)) if *resource == self.map.uri => {
                        Some((start, d.end.unwrap_or(start).max(start)))
                    }
                    _ if d.phase != LoadPhase::Parse => element.map(|element| element.span()),
                    _ => None,
                };
                // The message without the element identity a link problem
                // starts with: the range says where the element is.
                let message = d
                    .object
                    .as_deref()
                    .and_then(|object| d.message.strip_prefix(object))
                    .and_then(|rest| rest.strip_prefix('.'))
                    .unwrap_or(&d.message);
                let mut problem = json!({"severity": d.severity.as_str(),
                    "phase": phase_name(d.phase), "message": message});
                if let Some(code) = &d.code {
                    problem["code"] = json!(code);
                }
                if let Some(span) = span {
                    problem["range"] = self.range(span);
                }
                if d.phase == LoadPhase::Link && message.contains("no element named") {
                    problem["hint"] = json!(
                        "Library names are not imported into typed text. Qualify them, for example ControlFunctions::collect or SequenceFunctions::size."
                    );
                }
                problem
            })
            .collect()
    }
}

fn identity(model: &Model, id: ObjId) -> String {
    model.obj(id).map_or_else(
        || format!("object-index:{}", id.index()),
        |object| object.identity().into(),
    )
}

impl Host {
    pub(super) fn evaluation_model(
        &self,
        params: &Value,
    ) -> Result<&intersect_kerml_eval::Model, String> {
        self.check_revision(params)?;
        self.project_model()
            .ok_or_else(|| "No current project model; analyze the current buffers first".into())
    }

    pub(super) fn evaluation_sites(&self, params: &Value) -> Result<Value, String> {
        let model = self.evaluation_model(params)?;
        let uri = params["uri"]
            .as_str()
            .ok_or("Missing evaluation source URI")?;
        if !self.sources.contains_key(uri) {
            return Err("Evaluation requires a project or dependency source".into());
        }
        let evaluator = Evaluator::new(model, EvalMode::ModelLevel).map_err(|e| e.to_string())?;
        let sites = intersect_kerml_eval::sites(model, &[uri]).map_err(|e| e.to_string())?;
        let mut rows = sites
            .into_iter()
            .map(|site| self.site_json(site, &evaluator))
            .collect::<Result<Vec<_>, _>>()?;
        if let Some(position) = params.get("position") {
            let at = (|| Some((position["line"].as_u64()?, position["character"].as_u64()?)))()
                .ok_or("Invalid position")?;
            rows = sites_at(rows, at);
        }
        Ok(json!({"revision":self.revision,"sites":rows}))
    }

    /// A site as a client sees it. Its context is the element it is
    /// evaluated for.
    fn site_json(&self, site: Site, evaluator: &Evaluator<'_>) -> Result<Value, String> {
        let model = self.project_model().ok_or("No current evaluation model")?;
        let expression = model
            .obj(site.expression)
            .ok_or("Evaluation expression no longer exists")?;
        let (start, end) = expression.span();
        let text = self
            .source(expression.resource())
            .and_then(|text| text.get(start..end))
            .ok_or("Expression has no valid source span")?;
        let mut owner = expression.container().map(|(parent, _)| parent);
        while let Some(element) = owner {
            if name(element).is_some() {
                break;
            }
            owner = element.container().map(|(parent, _)| parent);
        }
        let kind = match site.kind {
            SiteKind::FeatureValue => "feature-value",
            SiteKind::ResultExpression => "result-expression",
            SiteKind::MultiplicityBound => "multiplicity-bound",
        };
        // The language owns re-selection identity. Snapshot object IDs are never
        // reused by clients as if they were durable across model rebuilds.
        // Multiple bounds can share this key; clients must refuse ambiguity.
        let key = owner
            .map(super::views::key)
            .transpose()?
            .map(|key| format!("evaluation:{kind}:{key}"));
        // The label is whose expression this is, which may be a feature
        // with no name of its own: `:>> tank = garden` is labelled by the
        // name it redefines, below the element that declares it.
        let mut label = None;
        let mut labelled = expression.container().map(|(parent, _)| parent);
        while let Some(element) = labelled {
            label = evaluator
                .qualified_name(element.id())
                .map_err(|e| e.to_string())?;
            if label.is_some() {
                break;
            }
            labelled = element.container().map(|(parent, _)| parent);
        }
        Ok(
            json!({"id":expression.identity(),"key":key,"kind":kind,"uri":expression.resource(),"range":self.range(expression),
            "text":text,"label":label.unwrap_or_else(|| "Anonymous expression".into()),
            "ownerId":owner.map(|o|o.identity()),"ownerRange":owner.map(|o|self.range(o)),
            "context":context_json(model, evaluator, site.target)?}),
        )
    }

    /// `evaluation/evaluate`: one expression by its id, or with a source's
    /// address every expression in that source.
    pub(super) fn evaluate_site(&self, params: &Value) -> Result<Value, String> {
        let model = self.evaluation_model(params)?;
        let settings = Settings::of(params)?;
        if let Some(uri) = params["uri"].as_str() {
            if !params["expressionId"].is_null() {
                return Err("Give an expression id or a source address, not both".into());
            }
            return self.evaluate_source(model, uri, &settings);
        }
        let id = params["expressionId"]
            .as_str()
            .ok_or("Missing evaluation expression id")?;
        let object = model
            .lookup(id)
            .ok_or("Evaluation expression no longer exists")?;
        if !self.sources.contains_key(object.resource()) {
            return Err("Evaluation requires a project or dependency expression".into());
        }
        let site = intersect_kerml_eval::sites(model, &[object.resource()])
            .map_err(|e| e.to_string())?
            .into_iter()
            .find(|site| site.expression == object.id())
            .ok_or("Element is not a supported source evaluation site")?;
        let evaluator = settings.evaluator(model)?;
        let expression = site.expression;
        let target = settings.target(&evaluator)?.or(site.target);
        let description = self.site_json(Site { target, ..site }, &evaluator)?;
        let mut response = json!({"revision":self.revision,"site":description});
        self.evaluated(
            model,
            &evaluator,
            (expression, target),
            &settings,
            None,
            &mut response,
        )?;
        Ok(response)
    }

    /// Every site of one source, each answered as a single site is. One
    /// evaluator answers them all, so a file of a thousand expressions costs
    /// one pass over the model and not a thousand.
    fn evaluate_source(
        &self,
        model: &intersect_kerml_eval::Model,
        uri: &str,
        settings: &Settings,
    ) -> Result<Value, String> {
        if !self.sources.contains_key(uri) {
            return Err("Evaluation requires a project or dependency source".into());
        }
        let evaluator = settings.evaluator(model)?;
        let stated = settings.target(&evaluator)?;
        let results = intersect_kerml_eval::sites(model, &[uri])
            .map_err(|e| e.to_string())?
            .into_iter()
            .map(|site| {
                let expression = site.expression;
                let target = stated.or(site.target);
                let mut answer =
                    json!({"site": self.site_json(Site { target, ..site }, &evaluator)?});
                self.evaluated(
                    model,
                    &evaluator,
                    (expression, target),
                    settings,
                    None,
                    &mut answer,
                )?;
                Ok(answer)
            })
            .collect::<Result<Vec<_>, String>>()?;
        Ok(json!({"revision": self.revision, "results": results}))
    }

    /// `evaluation/expression`: read typed text beside the model the host
    /// holds, and evaluate it. The model the host holds is not changed.
    pub(super) fn evaluate_text(&self, params: &Value) -> Result<Value, String> {
        let held = self.evaluation_model(params)?;
        let settings = Settings::of(params)?;
        let text = params["text"].as_str().ok_or("Missing expression text")?;
        if text.len() > TYPED_TEXT_BYTES {
            return Err("Expression text exceeds 64 KiB".into());
        }
        let (source, map) =
            eval_source(settings.target.as_deref(), text, 0).map_err(|e| e.to_string())?;
        let typed = Typed {
            text,
            source: &source,
            map: &map,
        };
        let load = self.read_beside(held, &source)?;
        let mut response = json!({"revision": self.revision, "problems": typed.problems(&load)});
        let clean =
            load.resolved == load.references && !load.diagnostics.iter().any(|d| d.is_error());
        let Some(model) = load.model.as_ref().filter(|_| clean) else {
            response["status"] = json!("invalid");
            return Ok(response);
        };
        let evaluator = settings.evaluator(model)?;
        let expression = wrapper_expression(model, &map.uri).map_err(|e| e.to_string())?;
        let target = settings.target(&evaluator)?;
        let span = model
            .obj(expression)
            .ok_or("The typed expression was not read")?
            .span();
        response["site"] = json!({"id": identity(model, expression), "kind": "expression",
            "range": typed.range(span), "context": context_json(model, &evaluator, target)?});
        self.evaluated(
            model,
            &evaluator,
            (expression, target),
            &settings,
            Some(&typed),
            &mut response,
        )?;
        Ok(response)
    }

    /// A model that is the held one and `source` read on top of it. The held
    /// model's elements count as already linked, as the library's do when a
    /// project is read.
    fn read_beside(&self, held: &Model, source: &Source) -> Result<FrozenLoad, String> {
        let loaded = self.loaded.as_ref().ok_or("Load a language pack first")?;
        let preparation = InvocationContext::new(Rc::new(Observer));
        with_sysml_host(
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
                    FrozenStore::from_model(held.clone()),
                    std::slice::from_ref(source),
                    &|_| {},
                )
            },
        )
    }

    /// Evaluate one expression for `target` and put what came of it into
    /// `response`.
    fn evaluated(
        &self,
        model: &Model,
        evaluator: &Evaluator<'_>,
        (expression, target): (ObjId, Option<ObjId>),
        settings: &Settings,
        typed: Option<&Typed<'_>>,
        response: &mut Value,
    ) -> Result<(), String> {
        response["mode"] = json!(match settings.mode {
            EvalMode::ModelLevel => "model-level",
            EvalMode::Extended => "extended",
        });
        response["evaluable"] = json!(
            evaluator
                .is_model_level_evaluable(expression)
                .map_err(|e| e.to_string())?
        );
        let result = if settings.trace {
            let mut trace = Trace::default();
            for (uri, text) in &self.sources {
                trace = trace.with_source(uri, text);
            }
            if let Some(typed) = typed {
                trace = trace.with_source(&typed.source.uri, &typed.source.text);
            }
            let result =
                evaluator.evaluate_observed(expression, target, settings.gated, &mut trace);
            response["trace"] = json!({
                "events": trace.events.iter()
                    .map(|event| self.trace_json(model, typed, event)).collect::<Vec<_>>(),
                "text": trace_text(model, &trace, typed.map(|typed| typed.map)),
            });
            result
        } else if settings.gated {
            evaluator.evaluate_gated(expression, target)
        } else {
            evaluator.evaluate(expression, target)
        };
        match result {
            Ok(mut outcome) => {
                let mut partial = false;
                if let Outcome::Values(values) = &mut outcome {
                    partial = values
                        .iter()
                        .any(|value| matches!(value, EvalValue::Unevaluated { .. }));
                    let shown = if settings.full { values.len() } else { 256 };
                    response["totalValues"] = json!(values.len());
                    response["truncated"] = json!(values.len() > shown);
                    values.truncate(shown);
                }
                let mut wire = outcome_json(model, &outcome);
                // i64 values must survive JSON transport into JavaScript exactly.
                if let Outcome::Values(values) = &outcome {
                    for (row, value) in wire["values"]
                        .as_array_mut()
                        .ok_or("Missing evaluator values")?
                        .iter_mut()
                        .zip(values)
                    {
                        if let EvalValue::Int(value) = value {
                            row["value"] = json!(value.to_string());
                        }
                    }
                }
                let reasons = match &outcome {
                    Outcome::NotEvaluable(reason) => vec![reason_text(model, reason)],
                    Outcome::Values(values) => values
                        .iter()
                        .filter_map(|v| match v {
                            EvalValue::Unevaluated { reason, .. } => {
                                Some(reason_text(model, reason))
                            }
                            _ => None,
                        })
                        .collect(),
                };
                response["status"] = json!(if matches!(outcome, Outcome::NotEvaluable(_)) {
                    "not-evaluable"
                } else if reasons.is_empty() && !partial {
                    "values"
                } else {
                    "partial"
                });
                response["messages"] = json!(reasons);
                response["text"] = json!(values_text(model, &outcome));
                response["outcome"] = wire;
            }
            Err(error) => {
                response["status"] = json!(if matches!(
                    error,
                    EvalError::StepLimit(_) | EvalError::DepthLimit(_)
                ) {
                    "budget-exceeded"
                } else {
                    "error"
                });
                response["messages"] = json!([error.to_string()]);
                response["outcome"] = Value::Null;
            }
        }
        Ok(())
    }

    /// Where an element is: its source and range, or for typed text its
    /// range in what was typed.
    fn place(&self, model: &Model, typed: Option<&Typed<'_>>, id: ObjId) -> Value {
        let Some(object) = model.obj(id) else {
            return Value::Null;
        };
        match typed {
            Some(typed) if object.resource() == typed.map.uri => {
                json!({"range": typed.range(object.span())})
            }
            _ => json!({"uri": object.resource(), "range": self.range(object)}),
        }
    }

    fn trace_json(&self, model: &Model, typed: Option<&Typed<'_>>, event: &TraceEvent) -> Value {
        let frame = |frame: &FrameView| match frame {
            FrameView::Type { ty } => json!({"kind":"type","type":identity(model,*ty)}),
            FrameView::Arguments { expression, bound } => json!({
                "kind":"arguments", "expression":identity(model,*expression),
                "bound":bound.iter().map(|(parameter, values)| json!({
                    "parameter":identity(model,*parameter),
                    "outcome":outcome_json(model,&Outcome::Values(values.clone()))})).collect::<Vec<_>>()
            }),
        };
        let (step, depth, element, mut value) = match event {
            TraceEvent::Enter {
                step,
                depth,
                expression,
                context,
            } => (
                *step,
                *depth,
                *expression,
                json!({"event":"enter","expression":identity(model,*expression),
                    "context":context.iter().map(frame).collect::<Vec<_>>()}),
            ),
            TraceEvent::Exit {
                step,
                depth,
                expression,
                outcome,
            } => (
                *step,
                *depth,
                *expression,
                json!({"event":"exit","expression":identity(model,*expression),
                    "outcome":outcome_json(model,outcome)}),
            ),
            TraceEvent::Apply {
                step,
                depth,
                invocation,
                function,
                arguments,
            } => (
                *step,
                *depth,
                *invocation,
                json!({"event":"apply","invocation":identity(model,*invocation),"function":function,
                    "arguments":arguments.iter()
                        .map(|outcome| outcome.as_ref().map(|outcome| outcome_json(model,outcome)))
                        .collect::<Vec<_>>()}),
            ),
            TraceEvent::Skipped {
                step,
                depth,
                invocation,
                operand,
            } => (
                *step,
                *depth,
                *invocation,
                json!({"event":"skipped","invocation":identity(model,*invocation),"operand":operand}),
            ),
            TraceEvent::Lookup {
                step,
                depth,
                feature,
                frame: looked,
                found,
            } => {
                let found = match found {
                    Lookup::Value(value) => {
                        json!({"kind":"value","expression":identity(model,*value)})
                    }
                    Lookup::Unbound(feature) => {
                        json!({"kind":"unbound","feature":identity(model,*feature)})
                    }
                    Lookup::Bound => json!({"kind":"bound"}),
                    Lookup::NotHere => json!({"kind":"not-here"}),
                };
                (
                    *step,
                    *depth,
                    *feature,
                    json!({"event":"lookup","feature":identity(model,*feature),
                        "frame":frame(looked),"found":found}),
                )
            }
        };
        value["step"] = json!(step);
        value["depth"] = json!(depth);
        value["location"] = self.place(model, typed, element);
        value
    }
}

/// The element an expression is evaluated for, by identity and name.
fn context_json(
    model: &Model,
    evaluator: &Evaluator<'_>,
    target: Option<ObjId>,
) -> Result<Value, String> {
    let context = target.and_then(|id| model.obj(id));
    let name = context
        .map(|o| evaluator.qualified_name(o.id()))
        .transpose()
        .map_err(|e| e.to_string())?
        .flatten();
    Ok(json!({"id": context.map(|o| o.identity()),
        "name": name.unwrap_or_else(|| "No target frame".into())}))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[cfg_attr(not(feature = "milestone-tests"), ignore = "milestone")]
    fn retained_model_evaluation_preserves_integer_precision_and_context() -> Result<(), String> {
        let mut b = fixture::FixtureBuilder::new();
        let package = b.package("P");
        let rover = b.part_def(package, "Rover");
        let a = b.int(2_147_483_647);
        let multiplier = b.int(4_194_304);
        let product = b.op("*", &[a, multiplier]);
        let remainder = b.int(4_194_305);
        let big = b.op("+", &[product, remainder]);
        b.attribute(rover, "big", Some(big));
        let unset = b.attribute(rover, "unset", None);
        let missing = b.feature_ref_to(unset);
        b.attribute(rover, "missing", Some(missing));
        let cycle = b.attribute(rover, "cycle", None);
        let recursive = b.feature_ref_to(cycle);
        b.value(cycle, recursive);
        fn sequence(
            b: &mut fixture::FixtureBuilder,
            start: i64,
            end: i64,
        ) -> intersect_kerml_eval::ObjId {
            if end - start == 1 {
                return b.int(start);
            }
            let middle = start + (end - start) / 2;
            let left = sequence(b, start, middle);
            let right = sequence(b, middle, end);
            b.op(",", &[left, right])
        }
        let many = sequence(&mut b, 0, 300);
        b.attribute(rover, "many", Some(many));
        let model = b.build();
        let id = |id| {
            model
                .obj(id)
                .map(|o| o.identity().to_owned())
                .ok_or("Missing fixture object")
        };
        let (big, missing, recursive, many) = (id(big)?, id(missing)?, id(recursive)?, id(many)?);
        let host = Host {
            fixture_model: Some(model),
            revision: 7,
            sources: std::collections::BTreeMap::from([(
                "memory:/eval.kerml".into(),
                String::new(),
            )]),
            ..Host::default()
        };
        let result = host.evaluate_site(&json!({"revision":7,"expressionId":big}))?;
        assert_eq!(result["status"], "values");
        assert_eq!(result["outcome"]["values"][0]["value"], "9007199254740993");
        assert_eq!(result["site"]["context"]["name"], "P::Rover");
        let result = host.evaluate_site(&json!({"revision":7,"expressionId":missing}))?;
        assert_eq!(result["status"], "partial", "{result}");
        assert!(
            !result["messages"]
                .as_array()
                .ok_or("Missing messages")?
                .is_empty()
        );
        let result = host.evaluate_site(&json!({"revision":7,"expressionId":recursive}))?;
        assert_eq!(result["status"], "budget-exceeded", "{result}");
        let result = host.evaluate_site(&json!({"revision":7,"expressionId":many}))?;
        assert_eq!(result["status"], "values", "{result}");
        assert_eq!(result["totalValues"], 300);
        assert_eq!(result["truncated"], true);
        assert_eq!(
            result["outcome"]["values"]
                .as_array()
                .ok_or("Missing sequence")?
                .len(),
            256
        );
        Ok(())
    }
}

type Point = (u64, u64);
fn span(range: &Value) -> Option<(Point, Point)> {
    let point = |at: &Value| Some((at["line"].as_u64()?, at["character"].as_u64()?));
    Some((point(&range["start"])?, point(&range["end"])?))
}

/// Of `sites`, the ones at a position: the innermost expression there, or
/// failing that the expressions of the innermost element there, and of those
/// its value alone when it has just one.
fn sites_at(sites: Vec<Value>, at: Point) -> Vec<Value> {
    let innermost = |field: &str| -> Vec<usize> {
        let found: Vec<(usize, (Point, Point))> = sites
            .iter()
            .enumerate()
            .filter_map(|(index, site)| Some((index, span(&site[field])?)))
            .filter(|(_, (start, end))| *start <= at && at < *end)
            .collect();
        found
            .iter()
            .filter(|(_, outer)| {
                !found
                    .iter()
                    .any(|(_, inner)| inner != outer && outer.0 <= inner.0 && inner.1 <= outer.1)
            })
            .map(|(index, _)| *index)
            .collect()
    };
    let mut chosen = innermost("range");
    if chosen.is_empty() {
        chosen = innermost("ownerRange");
        let values: Vec<usize> = chosen
            .iter()
            .copied()
            .filter(|index| sites[*index]["kind"] == "feature-value")
            .collect();
        if values.len() == 1 {
            chosen = values;
        }
    }
    sites
        .into_iter()
        .enumerate()
        .filter(|(index, _)| chosen.contains(index))
        .map(|(_, site)| site)
        .collect()
}

#[cfg(test)]
mod position_tests {
    use super::*;

    fn range(start: Point, end: Point) -> Value {
        json!({"start": {"line": start.0, "character": start.1},
               "end": {"line": end.0, "character": end.1}})
    }
    fn site(id: &str, kind: &str, at: (Point, Point), owner: (Point, Point)) -> Value {
        json!({"id": id, "kind": kind, "range": range(at.0, at.1), "ownerRange": range(owner.0, owner.1)})
    }
    fn ids(sites: &[Value]) -> Vec<&str> {
        sites
            .iter()
            .filter_map(|site| site["id"].as_str())
            .collect()
    }

    #[test]
    fn the_site_at_a_position_is_the_innermost_expression_or_its_owner_s() {
        // attribute mass[1..2] = a + b;   on line 3, columns 2 to 32
        let owner = ((3, 2), (3, 32));
        let sites = vec![
            site("value", "feature-value", ((3, 25), (3, 30)), owner),
            site("lower", "multiplicity-bound", ((3, 17), (3, 18)), owner),
            site("upper", "multiplicity-bound", ((3, 20), (3, 21)), owner),
            site(
                "other",
                "feature-value",
                ((5, 10), (5, 12)),
                ((5, 2), (5, 13)),
            ),
            // An expression inside the value: the innermost one wins.
            site("inner", "result-expression", ((3, 29), (3, 30)), owner),
        ];
        assert_eq!(ids(&sites_at(sites.clone(), (3, 26))), ["value"]);
        assert_eq!(ids(&sites_at(sites.clone(), (3, 29))), ["inner"]);
        assert_eq!(ids(&sites_at(sites.clone(), (3, 17))), ["lower"]);
        // The end of a range is outside it.
        assert_eq!(ids(&sites_at(sites.clone(), (3, 30))), ["value"]);
        // On the element but on no expression: its one value.
        assert_eq!(ids(&sites_at(sites.clone(), (3, 4))), ["value"]);
        assert!(sites_at(sites.clone(), (4, 0)).is_empty());
        // Without a single value, every expression of the element.
        let bounds = vec![sites[1].clone(), sites[2].clone()];
        assert_eq!(ids(&sites_at(bounds, (3, 4))), ["lower", "upper"]);
    }
}
