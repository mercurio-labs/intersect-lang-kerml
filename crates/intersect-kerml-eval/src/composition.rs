//! Handwritten generator: a binding from a SysML model.
//!
//! A part definition says who runs together and how they are connected. An
//! analysis case definition adds how long to run, what must hold, and which
//! variants to compare. This module reads the linked model and builds the
//! binding as a value; its `.bind` text is a printed view of it. It builds no
//! plan and runs nothing.
//!
//! Only a stated subset is read. Anything else is refused by name, never
//! skipped: a binding that silently left out part of the model would give an
//! answer about a different system.
//!
//! What is read from a part definition:
//!
//! - a part typed by a part definition takes part as the catalog component
//!   of that definition's name;
//! - a state usage typed by a state definition takes part as that machine;
//! - a connection into a machine's `in` attribute becomes one crossing rule
//!   for each `accept when` that watches it;
//! - a connection out of a machine's `out` attribute becomes an input chosen
//!   by the machine's state;
//! - any other connection is a connection.
//!
//! What is read from an analysis case definition: its subject, an attribute
//! `duration` in seconds, each `satisfy`'d requirement whose constraint
//! compares a measure with one of its attributes, and each part typed by the
//! subject's definition as a case that redefines values.

use crate::{EvalError, Evaluator, ObjId, Outcome, Value, state_lowering::LoweredStateMachine};
use intersect_run::{
    compose::{Binding, Participant, Quantity, Rule, Then},
    coordinator::Port,
    study::{Case, Comparison, Limit, Measure, MeasureKind, Requirement, Study},
};

/// The measures a requirement's constraint may call, by the name of the
/// calculation definition. A model declares them; this module gives them
/// their meaning.
const TIME_WHEN: &str = "timeWhen";
const VALUE_AT_END: &str = "valueAtEnd";
const MINIMUM_OF: &str = "minimumOf";
const MAXIMUM_OF: &str = "maximumOf";

/// Who takes part, as the generator sees them while it reads connections.
struct Member {
    usage: ObjId,
    alias: String,
    /// The lowered machine, for a state usage.
    machine: Option<LoweredStateMachine>,
}

impl Evaluator<'_> {
    fn declared(&self, id: ObjId, what: &str) -> Result<String, EvalError> {
        self.nav
            .string(id, "Element", "declaredName")?
            .map(str::to_owned)
            .ok_or_else(|| self.nav.error(id, format!("{what} needs a name")))
    }

    fn tag(&self, id: ObjId) -> Result<Option<String>, EvalError> {
        // Only a named element can be found again by name.
        if self.nav.string(id, "Element", "declaredName")?.is_none() {
            return Ok(None);
        }
        self.qualified_name(id)
    }

    /// The one type of a usage, which must be of the class expected.
    fn typed_by(&self, usage: ObjId, class: &str) -> Result<Option<ObjId>, EvalError> {
        for ty in self.nav.types(usage)? {
            if self.class_name(ty)? == class {
                return Ok(Some(ty));
            }
        }
        Ok(None)
    }

    /// The features a chain names, such as `battery.charge`.
    fn chain(&self, feature: ObjId) -> Result<Vec<ObjId>, EvalError> {
        self.nav.chaining_features(feature)
    }

    /// One end of a connection as `participant.variable`.
    fn connection_end(&self, end: ObjId, members: &[Member]) -> Result<Port, EvalError> {
        let unsupported = || {
            self.nav.error(
                end,
                "a connection end must be `<part>.<attribute>` of this definition",
            )
        };
        let [target] = self.nav.generals(end)?[..] else {
            return Err(unsupported());
        };
        let [part, attribute] = self.chain(target)?[..] else {
            return Err(unsupported());
        };
        let member = members
            .iter()
            .find(|member| member.usage == part)
            .ok_or_else(unsupported)?;
        Ok(Port {
            component: member.alias.clone(),
            variable: self.declared(attribute, "a connected attribute")?,
        })
    }

    /// A value watched through a subject, such as `station.battery.charge`,
    /// as `participant.variable`.
    fn watched(&self, expression: ObjId, members: &[Member]) -> Result<Port, EvalError> {
        let unsupported = || {
            self.nav.error(
                expression,
                "expected `<subject>.<part>.<attribute>` of the composed definition",
            )
        };
        if self.class_name(expression)? != "FeatureChainExpression" {
            return Err(unsupported());
        }
        for rel in self.nav.relationships(expression)? {
            if !matches!(
                self.class_name(rel)?,
                "OwningMembership" | "FeatureMembership"
            ) {
                continue;
            }
            for child in self.nav.owned(rel)? {
                if let [part, attribute] = self.chain(child)?[..]
                    && let Some(member) = members.iter().find(|member| member.usage == part)
                {
                    return Ok(Port {
                        component: member.alias.clone(),
                        variable: self.declared(attribute, "a watched attribute")?,
                    });
                }
            }
        }
        Err(unsupported())
    }

    /// Read a part definition into participants and rules.
    fn compose_parts(&self, definition: ObjId) -> Result<(Binding, Vec<Member>), EvalError> {
        if self.class_name(definition)? != "PartDefinition" {
            return Err(self.nav.error(
                definition,
                "a composition is generated from a part definition",
            ));
        }
        let mut members: Vec<Member> = Vec::new();
        let mut participants = Vec::new();
        let mut connections = Vec::new();
        for rel in self.nav.relationships(definition)? {
            for member in self.nav.owned(rel)? {
                match self.class_name(member)? {
                    "PartUsage" => {
                        let alias = self.declared(member, "a part")?;
                        let ty = self.typed_by(member, "PartDefinition")?.ok_or_else(|| {
                            self.nav
                                .error(member, "a composed part needs a part definition")
                        })?;
                        participants.push(Participant {
                            alias: alias.clone(),
                            kind: "component".into(),
                            target: format!("catalog:{}", self.declared(ty, "a part definition")?),
                            element: self.tag(member)?,
                            line: 0,
                        });
                        members.push(Member {
                            usage: member,
                            alias,
                            machine: None,
                        });
                    }
                    "StateUsage" => {
                        let alias = self.declared(member, "a state usage")?;
                        let ty = self.typed_by(member, "StateDefinition")?.ok_or_else(|| {
                            self.nav
                                .error(member, "a composed state usage needs a state definition")
                        })?;
                        let machine = self.lower_state_definition(ty)?;
                        participants.push(Participant {
                            alias: alias.clone(),
                            kind: "sysml".into(),
                            target: machine.definition.name.clone(),
                            element: self.tag(member)?,
                            line: 0,
                        });
                        members.push(Member {
                            usage: member,
                            alias,
                            machine: Some(machine),
                        });
                    }
                    "ConnectionUsage" => connections.push(member),
                    // Values a part definition holds are not part of how its
                    // parts run together.
                    "AttributeUsage" | "Documentation" | "Comment" | "Multiplicity" => {}
                    _ => {
                        return Err(self.nav.error(
                            member,
                            "a composition reads parts, state usages and connections; this member is not composed",
                        ));
                    }
                }
            }
        }
        if members.is_empty() {
            return Err(self
                .nav
                .error(definition, "the definition has no parts to compose"));
        }

        let mut rules = Vec::new();
        let mut elements = Vec::new();
        let mut recorded: Vec<Port> = Vec::new();
        let mut record = |port: &Port| {
            if !recorded.contains(port) {
                recorded.push(port.clone());
            }
        };
        // Every input and output of a machine must be connected, or the
        // machine would run on something the binding does not say.
        let mut wired: Vec<(String, String)> = Vec::new();
        for connection in connections {
            let ends = self
                .nav
                .relationships(connection)?
                .into_iter()
                .filter(|rel| {
                    self.class_name(*rel)
                        .is_ok_and(|class| class == "EndFeatureMembership")
                })
                .map(|rel| self.nav.owned(rel))
                .collect::<Result<Vec<_>, _>>()?
                .concat();
            let [from, to] = ends[..] else {
                return Err(self.nav.error(connection, "a connection has two ends"));
            };
            let (from, to) = (
                self.connection_end(from, &members)?,
                self.connection_end(to, &members)?,
            );
            let machine = |port: &Port| {
                members
                    .iter()
                    .find(|member| member.alias == port.component)
                    .and_then(|member| member.machine.as_ref())
            };
            let element = self.tag(connection)?;
            if let Some(target) = machine(&to) {
                // Into a machine: the events its conditions wait for.
                if !target.inputs.iter().any(|input| input.name == to.variable) {
                    return Err(self.nav.error(
                        connection,
                        format!("{to} is not an `in` attribute of the machine"),
                    ));
                }
                record(&from);
                wired.push((to.component.clone(), to.variable.clone()));
                for condition in target.conditions.iter().filter(|c| c.input == to.variable) {
                    rules.push(Rule::Crossing {
                        signal: from.clone(),
                        below: Quantity {
                            port: Port {
                                component: to.component.clone(),
                                variable: condition.level.clone(),
                            },
                            unit: condition.percent.then(|| "%".to_owned()),
                        },
                        then: Then::Send {
                            event: condition.event.clone(),
                            to: to.component.clone(),
                        },
                    });
                    // The rule answers to the transition that waits for it.
                    elements.push(Some(format!(
                        "{}::{}",
                        target.definition.name, condition.event
                    )));
                }
            } else if let Some(source) = machine(&from) {
                // Out of a machine: a value chosen by its state.
                let Some(output) = source
                    .outputs
                    .iter()
                    .find(|output| output.name == from.variable)
                else {
                    return Err(self.nav.error(
                        connection,
                        format!("{from} is not an `out` attribute of the machine"),
                    ));
                };
                wired.push((from.component.clone(), from.variable.clone()));
                rules.push(Rule::StateOutput {
                    target: to.clone(),
                    selector: Port {
                        component: from.component.clone(),
                        variable: "state".into(),
                    },
                    cases: source
                        .states
                        .iter()
                        .map(|state| {
                            (
                                state.name.clone(),
                                Quantity {
                                    port: Port {
                                        component: from.component.clone(),
                                        variable: output.by_state[&state.name].clone(),
                                    },
                                    unit: None,
                                },
                            )
                        })
                        .collect(),
                });
                elements.push(element);
            } else {
                record(&from);
                rules.push(Rule::Connect {
                    from: from.clone(),
                    to: to.clone(),
                });
                elements.push(element);
            }
        }
        for member in &members {
            let Some(machine) = &member.machine else {
                continue;
            };
            let ports = machine
                .inputs
                .iter()
                .map(|input| &input.name)
                .chain(machine.outputs.iter().map(|output| &output.name));
            for port in ports {
                if !wired.contains(&(member.alias.clone(), port.clone())) {
                    return Err(self.nav.error(
                        member.usage,
                        format!("{}.{port} is not connected to anything", member.alias),
                    ));
                }
            }
            record(&Port {
                component: member.alias.clone(),
                variable: "state".into(),
            });
        }
        rules.push(Rule::Record(recorded));
        elements.push(None);
        rules.push(Rule::RecordTransitions);
        elements.push(None);
        let binding = Binding {
            name: self.declared(definition, "the composed definition")?,
            participants,
            every: (1.0, "s".into()),
            rules: rules.into_iter().map(|rule| (rule, 0, 0)).collect(),
            rule_elements: elements,
            study: Study::default(),
        };
        Ok((binding, members))
    }

    /// One whole number or real an attribute's value evaluates to.
    fn stated_number(&self, attribute: ObjId, owner: ObjId) -> Result<f64, EvalError> {
        match self.evaluate_feature(attribute, Some(owner))? {
            Outcome::Values(values) => match values.as_slice() {
                [Value::Int(value)] => Ok(*value as f64),
                [Value::Real(value)] if value.is_finite() => Ok(*value),
                _ => Err(self.nav.error(attribute, "expected one number")),
            },
            _ => Err(self
                .nav
                .error(attribute, "the value could not be evaluated")),
        }
    }

    /// Read `<attribute>` or `<attribute> / 100` of a requirement as a limit.
    fn limit(
        &self,
        expression: ObjId,
        alias: &str,
        unit: Option<&str>,
    ) -> Result<Limit, EvalError> {
        let unsupported = || {
            self.nav.error(
                expression,
                "a requirement compares its measure with one of its own attributes",
            )
        };
        let (attribute, percent) = if self.class_name(expression)? == "OperatorExpression" {
            let [attribute, divisor] = self.nav.operands(expression)?[..] else {
                return Err(unsupported());
            };
            let hundred = matches!(
                self.evaluate(divisor, None)?,
                Outcome::Values(values) if matches!(values.as_slice(), [Value::Int(100)])
            );
            if self
                .nav
                .string(expression, "OperatorExpression", "operator")?
                != Some("/")
                || !hundred
            {
                return Err(unsupported());
            }
            (attribute, true)
        } else {
            (expression, false)
        };
        if self.class_name(attribute)? != "FeatureReferenceExpression" {
            return Err(unsupported());
        }
        let attribute = self.nav.referent(attribute)?.ok_or_else(unsupported)?;
        Ok(Limit::Parameter(Quantity {
            port: Port {
                component: alias.to_owned(),
                variable: self.declared(attribute, "a requirement attribute")?,
            },
            unit: if percent {
                Some("%".to_owned())
            } else {
                unit.map(str::to_owned)
            },
        }))
    }

    /// Read one satisfied requirement into a participant that holds its
    /// values, a measure, a requirement on it, and for `timeWhen` the rule
    /// that records the moment.
    fn compose_requirement(
        &self,
        satisfy: ObjId,
        members: &[Member],
        binding: &mut Binding,
    ) -> Result<(), EvalError> {
        let alias = self.declared(satisfy, "a satisfied requirement")?;
        let definition = self
            .typed_by(satisfy, "RequirementDefinition")?
            .ok_or_else(|| {
                self.nav
                    .error(satisfy, "`satisfy` needs a requirement definition")
            })?;
        let qualified = self.qualified_name(definition)?.ok_or_else(|| {
            self.nav
                .error(definition, "the requirement needs a qualified name")
        })?;
        let mut constraints = Vec::new();
        for rel in self.nav.relationships(definition)? {
            if self.class_name(rel)? == "RequirementConstraintMembership" {
                constraints.extend(self.nav.owned(rel)?);
            }
        }
        let [constraint] = constraints[..] else {
            return Err(self.nav.error(
                definition,
                "a studied requirement has one `require constraint`",
            ));
        };
        let unsupported = |at: ObjId| {
            self.nav.error(
                at,
                format!(
                    "expected `{TIME_WHEN}(…)`, `{VALUE_AT_END}(…)`, `{MINIMUM_OF}(…)` or `{MAXIMUM_OF}(…)` compared by `>=` or `<=` with an attribute; a requirement with no measure of a run is not studied here"
                ),
            )
        };
        let comparison = self
            .nav
            .result_expression(constraint)?
            .filter(|expression| {
                self.class_name(*expression)
                    .is_ok_and(|class| class == "OperatorExpression")
            })
            .ok_or_else(|| unsupported(constraint))?;
        let operator = match self
            .nav
            .string(comparison, "OperatorExpression", "operator")?
        {
            Some(">=") => Comparison::AtLeast,
            Some("<=") => Comparison::AtMost,
            _ => return Err(unsupported(comparison)),
        };
        let [measured, limit] = self.nav.operands(comparison)?[..] else {
            return Err(unsupported(comparison));
        };
        if self.class_name(measured)? != "InvocationExpression" {
            return Err(unsupported(measured));
        }
        let function = self
            .nav
            .instantiated_type(measured)?
            .map(|function| self.declared(function, "a measure"))
            .transpose()?
            .ok_or_else(|| unsupported(measured))?;
        let [argument] = self.nav.arguments(measured)?[..] else {
            return Err(unsupported(measured));
        };
        // The requirement takes part as the values its attributes state.
        binding.participants.push(Participant {
            alias: alias.clone(),
            kind: "sysml".into(),
            target: qualified.clone(),
            element: None,
            line: 0,
        });
        let name = format!(
            "{alias}{}",
            match function.as_str() {
                TIME_WHEN => "Seconds",
                VALUE_AT_END => "AtEnd",
                MINIMUM_OF => "Minimum",
                MAXIMUM_OF => "Maximum",
                _ => return Err(unsupported(measured)),
            }
        );
        let (kind, unit) = match function.as_str() {
            TIME_WHEN => {
                let (watched, level, percent) = self.threshold_parts(argument)?;
                let mut title = alias.clone();
                if let Some(first) = title.get_mut(0..1) {
                    first.make_ascii_uppercase();
                }
                let moment = format!("{title}Reached");
                // The moment is recorded before the rules that only observe.
                let at = binding
                    .rules
                    .iter()
                    .position(|(rule, _, _)| matches!(rule, Rule::Record(_)))
                    .unwrap_or(binding.rules.len());
                binding.rules.insert(
                    at,
                    (
                        Rule::Crossing {
                            signal: self.watched(watched, members)?,
                            below: Quantity {
                                port: Port {
                                    component: alias.clone(),
                                    variable: self.declared(level, "a requirement attribute")?,
                                },
                                unit: percent.then(|| "%".to_owned()),
                            },
                            then: Then::Record(moment.clone()),
                        },
                        0,
                        0,
                    ),
                );
                binding.rule_elements.insert(at, Some(qualified.clone()));
                (MeasureKind::TimeOf(moment), Some("s"))
            }
            VALUE_AT_END => (
                MeasureKind::At(self.watched(argument, members)?, None),
                None,
            ),
            MINIMUM_OF => (MeasureKind::Minimum(self.watched(argument, members)?), None),
            _ => (MeasureKind::Maximum(self.watched(argument, members)?), None),
        };
        binding.study.measures.push(Measure {
            name: name.clone(),
            kind,
            unit: unit.map(str::to_owned),
            line: 0,
        });
        binding.study.requirements.push(Requirement {
            measure: name,
            comparison: operator,
            limit: self.limit(limit, &alias, unit)?,
            element: Some(qualified),
            line: 0,
        });
        Ok(())
    }

    /// Read one case: a part typed by the subject's definition whose nested
    /// redefinitions give participants other values.
    fn compose_case(&self, case: ObjId, members: &[Member]) -> Result<Case, EvalError> {
        let mut overrides = Vec::new();
        for rel in self.nav.relationships(case)? {
            for inner in self.nav.owned(rel)? {
                if matches!(
                    self.class_name(inner)?,
                    "Multiplicity" | "Documentation" | "Comment"
                ) {
                    continue;
                }
                let redefined = self.nav.generals(inner)?;
                let Some(member) = members
                    .iter()
                    .find(|member| redefined.contains(&member.usage))
                else {
                    return Err(self.nav.error(
                        inner,
                        "a case redefines parts or state usages of the composed definition",
                    ));
                };
                for rel in self.nav.relationships(inner)? {
                    for attribute in self.nav.owned(rel)? {
                        if self.class_name(attribute)? != "AttributeUsage" {
                            continue;
                        }
                        let [original] = self.nav.generals(attribute)?[..] else {
                            return Err(self
                                .nav
                                .error(attribute, "a case value redefines one attribute"));
                        };
                        overrides.push((
                            Port {
                                component: member.alias.clone(),
                                variable: self.declared(original, "the redefined attribute")?,
                            },
                            self.stated_number(attribute, inner)?,
                        ));
                    }
                }
            }
        }
        Ok(Case {
            name: self.declared(case, "a case")?,
            overrides,
            line: 0,
        })
    }

    /// The feature of an element with a given name: one it declares, or one
    /// it has from its types. This is how a component's variable finds the
    /// model element it realises.
    pub fn feature_named(&self, element: ObjId, name: &str) -> Result<Option<ObjId>, EvalError> {
        let mut candidates = self.nav.owned_features(element)?;
        for ty in self.nav.types(element)? {
            candidates.extend(self.nav.all_features(ty)?);
        }
        for feature in candidates {
            if self.nav.string(feature, "Element", "declaredName")? == Some(name) {
                return Ok(Some(feature));
            }
        }
        Ok(None)
    }

    /// Generate a binding from a part definition, or a binding with a study
    /// from an analysis case definition. The binding has been printed and
    /// read back, so its rules are on the lines of its text.
    pub fn compose(&self, root: ObjId) -> Result<Binding, EvalError> {
        let binding = match self.class_name(root)? {
            "PartDefinition" => self.compose_parts(root)?.0,
            "AnalysisCaseDefinition" => {
                let mut subject = None;
                let mut duration = None;
                let mut satisfied = Vec::new();
                let mut cases = Vec::new();
                for rel in self.nav.relationships(root)? {
                    for member in self.nav.owned(rel)? {
                        match (self.class_name(rel)?, self.class_name(member)?) {
                            ("SubjectMembership", _) => {
                                subject = self.typed_by(member, "PartDefinition")?;
                            }
                            (_, "AttributeUsage")
                                if self.nav.string(member, "Element", "declaredName")?
                                    == Some("duration") =>
                            {
                                duration = Some(self.stated_number(member, root)?);
                            }
                            (_, "SatisfyRequirementUsage") => satisfied.push(member),
                            (_, "PartUsage") => cases.push(member),
                            (_, "Documentation" | "Comment" | "Multiplicity") => {}
                            // An analysis case carries bookkeeping the parser
                            // adds, such as its result and objective slots.
                            (_, "ReferenceUsage" | "RequirementUsage") => {}
                            _ => {
                                return Err(self.nav.error(
                                    member,
                                    "a study reads a subject, `duration`, satisfied requirements and case parts; this member is not studied",
                                ));
                            }
                        }
                    }
                }
                let subject = subject.ok_or_else(|| {
                    self.nav
                        .error(root, "a study needs a subject typed by a part definition")
                })?;
                let (mut binding, members) = self.compose_parts(subject)?;
                binding.name = self.declared(root, "the analysis case definition")?;
                binding.study.until = duration.map(|seconds| (seconds, "s".to_owned()));
                if binding.study.until.is_none() {
                    return Err(self.nav.error(
                        root,
                        "a study needs `attribute duration` with a value, in seconds",
                    ));
                }
                for satisfy in satisfied {
                    self.compose_requirement(satisfy, &members, &mut binding)?;
                }
                for case in cases {
                    if self.typed_by(case, "PartDefinition")? != Some(subject) {
                        return Err(self
                            .nav
                            .error(case, "a case is a part typed by the subject's definition"));
                    }
                    binding.study.cases.push(self.compose_case(case, &members)?);
                }
                binding
            }
            _ => {
                return Err(self.nav.error(
                    root,
                    "a binding is generated from a part definition or an analysis case definition",
                ));
            }
        };
        // Reading the printed text places every rule on a line, which is what
        // a rule is named by in a plan and a trace.
        Binding::parse(&binding.to_string()).map_err(|error| EvalError::Model {
            object: binding.name.clone(),
            message: format!("the generated binding does not read back: {error}"),
        })
    }
}
