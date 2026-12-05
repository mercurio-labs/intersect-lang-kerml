# The run host

The language host says what a model can run and never runs it: it has no
clock. A **run host** wraps a language host and adds the part that does. It
answers the run requests below by asking the language host what the model
says and running the answer under the Run coordinator
([intersect-run](https://github.com/mercurio-labs/intersect-run)). Every other
request it passes to the language host unchanged, so an embedder holds one
host and sends it everything. Its `host/operations` answer lists both.

The crate is `intersect-sysml-run-host`. `RunHost::dispatch` takes the same request
the language host does.

The table is checked against `crates/intersect-sysml-run-host/src/catalog.rs` by a
test. Each request has a parameter schema in the `host/operations` answer.

| Request | Effect | Needs | Summary |
| --- | --- | --- | --- |
| `engine/deliver` | Change | Nothing | Delivers one event to an open run at a time and returns whether it was taken and the whole trace. |
| `engine/prepare` | Read | Analysis | Resolves a binding, a definition a binding is generated from, or a recorded trace against the current model and returns a prepared run, which names no model. |
| `engine/run` | Read | Nothing | Runs a prepared run, or one case of it, and returns the trace and what its requirements showed; for a recorded trace, whether the run was reproduced. |
| `engine/start` | Change | Analysis | Opens a run of one state definition of the current model and returns its session, what it declares and the trace so far. |
| `engine/stop` | Change | Nothing | Closes an open run. |

## One state machine, event by event

`engine/start` takes `revision` and the state definition, by `id` or by
`target`, its qualified name, and may take `instance`, the name the machine
has in the trace (`machine` if left out). It answers `session`, the `descriptor` of the
machine (its events and variables) and the `trace` so far. `engine/deliver`
takes `session`, `event` and `at`, a time in milliseconds no earlier than the
last, and answers `applied`, a `reason` when the event was not taken, and the
whole `trace`. `engine/stop` takes `session`.

## A binding: prepared, then run

Running a binding has two halves, because they need different things.

**`engine/prepare`** needs the model and no clock. It takes `revision` and
one of:

- `binding`, the text of a binding;
- `root`, the qualified name of a definition the language host generates a
  binding from (`execution/roots` lists them);
- `recorded`, a trace, to run its plan again.

`path` says where the binding is, as the client names its files, with `/`
between folders. It is used in messages and is where the search for the
catalog starts. A binding that names a component (`is component
"catalog:NAME"`, or the older `is fmu`) needs the project's catalog. Give
`catalogs`, the text of each of the project's catalog files by path (the files
`workspace/files` calls `catalog`), and the one used is the nearest
`catalog.json` in the binding's folder or in a folder above it. Or give
`catalog`, as `{path, text}`, to say which.

It answers a **prepared run**: a document that names no model, so any run
host can run it.

| Member | What it is |
| --- | --- |
| `format` | `intersect.run.prepared@1` |
| `name`, `label` | The binding's name, and its file or the name it would have |
| `binding` | The binding's text; a trace prepared to be run again has `recorded` instead |
| `cases` | The names of the study's cases, if it has any |
| `untilMs` | How long the binding says it runs, or null when it does not say |
| `requirements` | How many requirements the study states |
| `units`, `keys` | The units a binding may name, and the key of each model element the binding names |
| `participants` | Each participant by its alias: a `sysml` one as the engine and input the language host lowered it to, a `component` one as what the embedder is asked to start, the units its catalog states and the keys of the features of the element it stands for |

Everything that can be refused without running is refused here: a binding
that does not parse, an element that is not in the model, a participant kind
this host does not run, a catalog with no such entry, an entry whose engine is
not `fmi.cs@2` or `fmi.cs@3`.

**`engine/run`** needs a clock and no model. It takes `prepared`, and for a
binding `case`, the case to run, and `untilMs`, how long to run when the
binding does not say or to run for another length. Without `case` the binding
runs once as written, under its own name. It answers the `trace` and the
`report`: the study's measures and whether each requirement held.

For a prepared trace it takes `tolerance`, how far two numbers may differ
relative to their size (0, the default, asks for the same numbers), and
answers the new `trace`, `reproduced`, and the first `difference` in words.

Every component and plan counts milliseconds, and a run is at most one day.

## Components the host cannot run itself

An FMU runs outside the host. The embedder supplies the way to reach it, the
`Outside` trait, with three calls:

- `start(component)` starts one component and returns a session. `component`
  is the `component` member of a prepared participant: `id`; `catalog`, the
  catalog file as the client named it; `file`, relative to that catalog;
  `arguments` for the FMPy runner; `nanosPerTick`; and the `engine` and
  `build` hint the catalog states.
- `call(session, request)` makes one call of the component contract.
- `stop(session)` ends it. The run host calls this once for every session it
  started, when the run is over or did not begin.

Which Python has FMPy, and where the project's files are on disk, are the
embedder's to know. A run host with no `Outside` refuses a binding that names
a component, by name.

## What an embedder holds

A client that keeps the model in one place and runs long bindings in another,
as the Workbench does with two workers, sends `engine/prepare` to the host
that has the model and `engine/run` to a run host that has none. A client
with one host sends both to it.
