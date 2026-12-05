# SysML host operations

Every request the SysML host answers: its own, and the shared view requests it
passes to the view host. A request that is not listed here is refused with
`Unsupported language method: NAME`. A client reads the same list at run time
with `host/operations`, which works before a language pack is loaded.

- **Effect:** `Read` leaves the host as it was; `Change` alters its state.
- **Stability:** a `Stable` request has a parameter schema in the
  `host/operations` answer. A `Preview` request may have none yet, and may change.
- **Needs:** `Language` is a loaded pack; `Analysis` is a current
  `workspace/analyze` result. A `views/` request that is passed to the view
  host needs a loaded pack whatever its row says.
- **Feature:** a request with a feature is answered only by a host built with
  it, and `host/operations` lists it only there.

The table is checked against `crates/intersect-sysml-host/src/catalog.rs` by a
test.

| Request | Effect | Stability | Needs | Feature | Summary |
| --- | --- | --- | --- | --- | --- |
| `analysis/run` | Read | Preview | Analysis |  | Runs one analysis case of the current model with the chosen execution profile and returns its solution or trace, or the problem that stopped it. |
| `components/abortProject` | Change | Preview | Nothing | components | Discards the prepared component project if its token matches. |
| `components/adoptProject` | Change | Preview | Language | components | Publishes the prepared component project and returns its analysis. |
| `components/checkUsageSet` | Read | Preview | Language | components | Checks that a project's component usages can be mounted together. |
| `components/prepareProject` | Change | Preview | Language | components | Prepares a project with an exact set of component usages and returns a token to adopt it. |
| `components/prepareUsage` | Change | Preview | Language | components | Checks one downloaded component archive and holds it for a later project. |
| `evaluation/evaluate` | Read | Stable | Analysis |  | Evaluates one expression of the current model, or with a source file's address every expression in it, and returns the values or the reason there are none. |
| `evaluation/expression` | Read | Preview | Analysis |  | Reads typed expression text beside the current model and evaluates it, or returns the problems the text has. |
| `evaluation/sites` | Read | Stable | Analysis |  | Lists the expressions in one source file that can be evaluated, or with a position the ones at it. |
| `execution/compose` | Read | Preview | Analysis |  | Describes how the parts of a named definition run together. |
| `execution/key` | Read | Preview | Analysis |  | Returns the durable keys of a named element and of the features asked for. |
| `execution/lower` | Read | Preview | Analysis |  | Lowers one element to the engine that runs it and that engine's input. |
| `execution/roots` | Read | Stable | Analysis |  | Lists what in the project can be run: studies, and definitions whose parts run together. |
| `execution/sites` | Read | Preview | Analysis |  | Lists the elements in one source file that can be lowered to an engine. |
| `execution/units` | Read | Preview | Nothing |  | Lists the units a binding may use. |
| `host/operations` | Read | Preview | Nothing |  | Lists the requests the host answers and describes their parameters and prerequisites. |
| `initialize` | Read | Preview | Nothing |  | Returns the protocol version, the language identity and the editor capabilities. |
| `intersect/inspect` | Read | Stable | Analysis |  | Returns an element's class and the classes above it, its stored values and source range, what contains it and what it contains. |
| `intersect/source` | Read | Stable | Language |  | Returns the text of a project, dependency or library source. |
| `model/elements` | Read | Preview | Analysis |  | Lists the elements of a class and its subclasses a page at a time: the project's own, those of what it uses as well, or the standard library's too. |
| `model/export` | Read | Preview | Analysis |  | Returns the current model's own and dependency sources as model JSON, XMI documents or one project archive. |
| `shutdown` | Change | Preview | Nothing |  | Unloads the language pack and clears the documents, sources and current analysis. |
| `textDocument/completion` | Read | Preview | Nothing |  | Proposes completions at a position in an open document. |
| `textDocument/definition` | Read | Stable | Analysis |  | Returns where the name at a position is declared. |
| `textDocument/didChange` | Change | Preview | Nothing |  | Replaces the text of an open document. |
| `textDocument/didClose` | Change | Preview | Nothing |  | Forgets an open document. |
| `textDocument/didOpen` | Change | Preview | Nothing |  | Records an open document and its text. |
| `textDocument/documentSymbol` | Read | Stable | Analysis |  | Lists the named elements declared in one source file, each inside the one that contains it. |
| `textDocument/hover` | Read | Stable | Analysis |  | Describes the innermost named element at a position. |
| `views/abortCommand` | Change | Preview | Nothing |  | Discards the pending edit if its token matches and acknowledges the request. |
| `views/catalog` | Read | Stable | Analysis |  | Lists the views available at the requested workspace revision. |
| `views/commitCommand` | Change | Preview | Analysis |  | Publishes the prepared edit after checking the buffer receipt and returns the new analysis. |
| `views/gridTargets` | Read | Preview | Analysis |  | Reports whether the selected grid tool can act on a cell or member. |
| `views/labelTargets` | Read | Preview | Analysis |  | Reports whether the selected label part can be edited. |
| `views/laneTargets` | Read | Preview | Analysis |  | Reports whether a step can be placed at the requested lane position. |
| `views/locate` | Read | Preview | Analysis |  | Finds the model element at a source position. |
| `views/notation` | Read | Preview | Language |  | Returns the active notation or null when none is defined. |
| `views/prepareCommand` | Change | Preview | Analysis |  | Returns a checked edit proposal and token or a command error. |
| `views/preparePresentation` | Change | Preview | Language |  | Installs a presentation on a freshly initialized host and returns its context and rule sets. |
| `views/presentationCompatibility` | Read | Preview | Language |  | Returns the current presentation identity and the earlier ones a layout can be upgraded from. |
| `views/rendering` | Read | Preview | Analysis |  | Returns the rendering selection for a view at the requested revision. |
| `views/ruleSets` | Read | Preview | Language |  | Lists the identifiers and labels of the language’s rule sets. |
| `views/scene` | Read | Stable | Analysis |  | Returns the scene for a view, with what the view exposes but does not draw named as problems. |
| `views/start` | Read | Preview | Analysis |  | Returns the scope a view starts with when its file names nothing: every named element for a table, the top-level ones for a graph. |
| `views/targets` | Read | Preview | Analysis |  | Lists the eligible target symbols for a tool in a view. |
| `workspace/analyze` | Change | Stable | Language |  | Analyzes the supplied sources, descriptor and archives and returns project nodes and diagnostics, each explained in the modeller's terms. |
| `workspace/files` | Read | Stable | Nothing |  | Decides which files of a listed folder belong to the project, what kind each is and the name the host knows it by. |
| `workspace/symbol` | Read | Stable | Analysis |  | Lists the project's named elements whose name contains the query. |
