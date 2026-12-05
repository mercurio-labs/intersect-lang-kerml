//! The requests the SysML host answers: its own, and the shared view requests it forwards.
pub use intersect_view_host::catalog::{Effect, Needs, Operation, Stability, merged, to_json};

// Schema fragments. `concat!` joins them into one literal per request.
macro_rules! revision {
    () => {
        r#""revision": {"type": "integer", "minimum": 0}"#
    };
}
macro_rules! document {
    () => {
        r#""textDocument": {
      "type": "object",
      "properties": {"uri": {"type": "string"}, "version": {"type": "integer"}},
      "required": ["uri"]
    }"#
    };
}
macro_rules! position {
    () => {
        r#""position": {
      "type": "object",
      "properties": {
        "line": {"type": "integer", "minimum": 0},
        "character": {"type": "integer", "minimum": 0}
      },
      "required": ["line", "character"]
    }"#
    };
}
macro_rules! object {
    ($required:literal, $($property:expr),+ $(,)?) => {
        concat!(
            "{\n  \"type\": \"object\",\n  \"properties\": {\n    ",
            object!(@join $($property),+),
            "\n  },\n  \"required\": ", $required, "\n}"
        )
    };
    (@join $first:expr) => { $first };
    (@join $first:expr, $($rest:expr),+) => {
        concat!($first, ",\n    ", object!(@join $($rest),+))
    };
}

const AT_POSITION: &str = object!(
    r#"["revision", "textDocument", "position"]"#,
    revision!(),
    document!(),
    position!()
);
const IN_DOCUMENT: &str = object!(r#"["revision", "textDocument"]"#, revision!(), document!());
const REVISION_ONLY: &str = object!(r#"["revision"]"#, revision!());
const EVALUATION_SITES: &str = object!(
    r#"["revision", "uri"]"#,
    revision!(),
    r#""uri": {"type": "string"}"#,
    position!()
);
const WORKSPACE_SYMBOL: &str = object!(
    r#"["revision", "query"]"#,
    revision!(),
    r#""query": {"type": "string"}"#
);
// How an evaluation is asked for. Left out, each has the value shown.
macro_rules! evaluation_settings {
    () => {
        r#""mode": {"enum": ["model-level", "extended"], "default": "model-level"},
    "budget": {"enum": ["interactive", "full"], "default": "interactive"},
    "target": {"type": "string"},
    "gated": {"type": "boolean", "default": false},
    "trace": {"type": "boolean", "default": false}"#
    };
}
const EVALUATION_EVALUATE: &str = object!(
    r#"["revision"]"#,
    revision!(),
    r#""expressionId": {"type": "string"}"#,
    r#""uri": {"type": "string"}"#,
    evaluation_settings!()
);
const EVALUATION_EXPRESSION: &str = object!(
    r#"["revision", "text"]"#,
    revision!(),
    r#""text": {"type": "string", "maxLength": 65536}"#,
    evaluation_settings!()
);
const MODEL_ELEMENTS: &str = object!(
    r#"["revision"]"#,
    revision!(),
    r#""class": {"type": "string"}"#,
    r#""scope": {"enum": ["project", "dependencies", "all"]}"#,
    r#""offset": {"type": "integer", "minimum": 0}"#,
    r#""limit": {"type": "integer", "minimum": 1, "maximum": 4096}"#
);
const MODEL_EXPORT: &str = object!(
    r#"["revision", "format"]"#,
    revision!(),
    r#""format": {"enum": ["json", "xmi", "kpar"]}"#,
    r#""project": {
      "type": "object",
      "properties": {
        "name": {"type": "string"},
        "version": {"type": "string"},
        "created": {"type": "string", "format": "date-time"}
      },
      "required": ["name", "version", "created"]
    }"#
);
const ANALYSIS_RUN: &str = object!(
    r#"["revision", "execution", "case"]"#,
    revision!(),
    r#""execution": {
      "type": "object",
      "properties": {
        "default": {"type": "string"},
        "profiles": {"type": "object", "additionalProperties": {"type": "object"}}
      },
      "required": ["profiles"]
    }"#,
    r#""profile": {"type": "string"}"#,
    r#""case": {"type": "string"}"#,
    r#""inputs": {"type": "array", "items": {"type": "object"}}"#,
    r#""events": {"type": "array", "items": {"type": "object"}}"#
);
const INTERSECT_INSPECT: &str = object!(r#"["id"]"#, r#""id": {"type": "string"}"#);
const INTERSECT_SOURCE: &str = object!(r#"["uri"]"#, r#""uri": {"type": "string"}"#);
const VIEWS_SCENE: &str = object!(
    "[\"revision\", \"viewKey\"],\n  \"additionalProperties\": false",
    revision!(),
    r#""viewKey": {"type": "string"}"#,
    r#""scope": {"type": ["object", "null"]}"#,
    r#""palette": {"type": ["object", "null"]}"#
);
const WORKSPACE_ANALYZE: &str = object!(
    r#"["revision", "sources"]"#,
    revision!(),
    r#""sources": {
      "type": "array",
      "items": {
        "type": "object",
        "properties": {"uri": {"type": "string"}, "text": {"type": "string"}},
        "required": ["uri", "text"]
      }
    }"#,
    r#""projectNodesOnly": {"type": "boolean", "default": false}"#,
    r#""descriptor": {"type": ["string", "null"]}"#,
    r#""archives": {
      "type": "array",
      "items": {
        "type": "object",
        "properties": {"uri": {"type": "string"}, "base64": {"type": "string"}},
        "required": ["uri", "base64"]
      }
    }"#,
    r#""roots": {"type": "array", "items": {"type": "string"}}"#,
    r#""continues": {"type": "boolean", "default": false}"#,
    r#""componentUsages": {"type": "array", "items": {"type": "string"}}"#
);

const COMPONENTS: Option<&str> = Some("components");

// Each entry supplies both the public description and a case for exhaustive dispatch,
// so a request cannot be answered without being listed.
macro_rules! sysml_requests {
    ($( $case:ident, $name:literal, $effect:ident, $stability:ident, $needs:ident, $feature:expr,
        $summary:literal, $schema:expr; )*) => {
        #[derive(Clone, Copy, PartialEq, Eq)]
        pub(super) enum Method { $( $case, )* }
        impl Method {
            pub(super) fn named(name: &str) -> Option<Self> {
                match name {
                    $( $name => Some(Self::$case), )*
                    _ => None,
                }
            }
        }

        /// The SysML host's own requests, whether or not their feature is compiled in.
        pub fn own() -> &'static [Operation] {
            &[$( Operation {
                name: $name, effect: Effect::$effect, stability: Stability::$stability,
                summary: $summary, needs: Needs::$needs, params_schema: $schema, feature: $feature,
            }, )*]
        }
    };
}

sysml_requests! {
    AnalysisRun, "analysis/run", Read, Preview, Analysis, None,
        "Runs one analysis case of the current model with the chosen execution profile and returns its solution or trace, or the problem that stopped it.",
        Some(ANALYSIS_RUN);
    ComponentsAbortProject, "components/abortProject", Change, Preview, Nothing, COMPONENTS,
        "Discards the prepared component project if its token matches.", None;
    ComponentsAdoptProject, "components/adoptProject", Change, Preview, Language, COMPONENTS,
        "Publishes the prepared component project and returns its analysis.", None;
    ComponentsCheckUsageSet, "components/checkUsageSet", Read, Preview, Language, COMPONENTS,
        "Checks that a project's component usages can be mounted together.", None;
    ComponentsPrepareProject, "components/prepareProject", Change, Preview, Language, COMPONENTS,
        "Prepares a project with an exact set of component usages and returns a token to adopt it.", None;
    ComponentsPrepareUsage, "components/prepareUsage", Change, Preview, Language, COMPONENTS,
        "Checks one downloaded component archive and holds it for a later project.", None;
    EvaluationEvaluate, "evaluation/evaluate", Read, Stable, Analysis, None,
        "Evaluates one expression of the current model, or with a source file's address every expression in it, and returns the values or the reason there are none.",
        Some(EVALUATION_EVALUATE);
    EvaluationExpression, "evaluation/expression", Read, Preview, Analysis, None,
        "Reads typed expression text beside the current model and evaluates it, or returns the problems the text has.",
        Some(EVALUATION_EXPRESSION);
    EvaluationSites, "evaluation/sites", Read, Stable, Analysis, None,
        "Lists the expressions in one source file that can be evaluated, or with a position the ones at it.",
        Some(EVALUATION_SITES);
    ExecutionCompose, "execution/compose", Read, Preview, Analysis, None,
        "Describes how the parts of a named definition run together.", None;
    ExecutionKey, "execution/key", Read, Preview, Analysis, None,
        "Returns the durable keys of a named element and of the features asked for.", None;
    ExecutionLower, "execution/lower", Read, Preview, Analysis, None,
        "Lowers one element to the engine that runs it and that engine's input.", None;
    ExecutionRoots, "execution/roots", Read, Stable, Analysis, None,
        "Lists what in the project can be run: studies, and definitions whose parts run together.",
        Some(REVISION_ONLY);
    ExecutionSites, "execution/sites", Read, Preview, Analysis, None,
        "Lists the elements in one source file that can be lowered to an engine.", None;
    ExecutionUnits, "execution/units", Read, Preview, Nothing, None,
        "Lists the units a binding may use.", None;
    HostOperations, "host/operations", Read, Preview, Nothing, None,
        "Lists the requests the host answers and describes their parameters and prerequisites.", None;
    Initialize, "initialize", Read, Preview, Nothing, None,
        "Returns the protocol version, the language identity and the editor capabilities.", None;
    IntersectInspect, "intersect/inspect", Read, Stable, Analysis, None,
        "Returns an element's class and the classes above it, its stored values and source range, what contains it and what it contains.",
        Some(INTERSECT_INSPECT);
    IntersectSource, "intersect/source", Read, Stable, Language, None,
        "Returns the text of a project, dependency or library source.", Some(INTERSECT_SOURCE);
    ModelElements, "model/elements", Read, Preview, Analysis, None,
        "Lists the elements of a class and its subclasses a page at a time: the project's own, those of what it uses as well, or the standard library's too.",
        Some(MODEL_ELEMENTS);
    ModelExport, "model/export", Read, Preview, Analysis, None,
        "Returns the current model's own and dependency sources as model JSON, XMI documents or one project archive.",
        Some(MODEL_EXPORT);
    Shutdown, "shutdown", Change, Preview, Nothing, None,
        "Unloads the language pack and clears the documents, sources and current analysis.", None;
    TextDocumentCompletion, "textDocument/completion", Read, Preview, Nothing, None,
        "Proposes completions at a position in an open document.", None;
    TextDocumentDefinition, "textDocument/definition", Read, Stable, Analysis, None,
        "Returns where the name at a position is declared.", Some(AT_POSITION);
    TextDocumentDidChange, "textDocument/didChange", Change, Preview, Nothing, None,
        "Replaces the text of an open document.", None;
    TextDocumentDidClose, "textDocument/didClose", Change, Preview, Nothing, None,
        "Forgets an open document.", None;
    TextDocumentDidOpen, "textDocument/didOpen", Change, Preview, Nothing, None,
        "Records an open document and its text.", None;
    TextDocumentDocumentSymbol, "textDocument/documentSymbol", Read, Stable, Analysis, None,
        "Lists the named elements declared in one source file, each inside the one that contains it.",
        Some(IN_DOCUMENT);
    TextDocumentHover, "textDocument/hover", Read, Stable, Analysis, None,
        "Describes the innermost named element at a position.", Some(AT_POSITION);
    ViewsPresentationCompatibility, "views/presentationCompatibility", Read, Preview, Language, None,
        "Returns the current presentation identity and the earlier ones a layout can be upgraded from.", None;
    ViewsScene, "views/scene", Read, Stable, Analysis, None,
        "Returns the scene for a view, with what the view exposes but does not draw named as problems.",
        Some(VIEWS_SCENE);
    WorkspaceAnalyze, "workspace/analyze", Change, Stable, Language, None,
        "Analyzes the supplied sources, descriptor and archives and returns project nodes and diagnostics, each explained in the modeller's terms.",
        Some(WORKSPACE_ANALYZE);
    WorkspaceFiles, "workspace/files", Read, Stable, Nothing, None,
        "Decides which files of a listed folder belong to the project, what kind each is and the name the host knows it by.",
        Some(intersect_view_host::catalog::WORKSPACE_FILES);
    WorkspaceSymbol, "workspace/symbol", Read, Stable, Analysis, None,
        "Lists the project's named elements whose name contains the query.", Some(WORKSPACE_SYMBOL);
}

/// A shared view request the SysML host passes to the view host unchanged.
pub(super) fn forwarded(name: &str) -> bool {
    name.starts_with("views/")
        && Method::named(name).is_none()
        && intersect_view_host::operations()
            .iter()
            .any(|entry| entry.name == name)
}

/// Every request this crate describes: its own, and the shared ones it forwards.
/// A shared request the SysML host neither answers nor forwards is left out.
pub fn described() -> Vec<&'static Operation> {
    merged(&[intersect_view_host::operations(), own()])
        .into_iter()
        .filter(|entry| Method::named(entry.name).is_some() || forwarded(entry.name))
        .collect()
}

/// The requests this build of the host answers.
pub fn operations() -> Vec<&'static Operation> {
    described()
        .into_iter()
        .filter(|entry| entry.feature != COMPONENTS || cfg!(feature = "components"))
        .collect()
}
