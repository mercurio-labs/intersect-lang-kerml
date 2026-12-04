# The `intersect` command: a short tutorial

`intersect` checks KerML and SysML v2 files against the SysML v2 standard
library and exports them as JSON or XMI. It runs natively, with no Java. The
languages, their semantics and the prepared standard library come from one
file, a **language pack**.

This tutorial builds a pack, checks one of the Pilot example models and
exports it. Commands run from the repository root.

## 1. Build the command and a language pack

```sh
cargo build --release -p intersect-cli
target/release/intersect pack build . sysml.pack --library
```

`intersect pack build` compiles the pinned Pilot grammars, migrates the SysML
metamodel and compiles the Rcore bindings (name resolution, defaults and
implicit elements) into `sysml.pack`. This takes 15 to 25 minutes on a
16-core machine, almost all of it compiling the bindings, and is needed only
once per Intersect build. With `--library` it also parses the 94 files of the
standard library under ROOT and stores the result, and stores the compiled
view functions, so that a command starts in about two seconds.

A pack is tied to the build that made it. `intersect pack build` and the
commands that read the pack are one binary, so they always agree. After
rebuilding Intersect from changed sources, `intersect` refuses an old pack
("compiler identity differs"). Rebuild it with `intersect pack build .
sysml.pack --previous sysml.pack`, which reuses the parts that did not change.
A host with its own dependency graph, such as Mercurio, builds its pack with
a small binary of its own that calls `intersect_kerml_pack::main`.

## 2. The standard library

Every command but one asks the host: `check`, `info`, `eval`, `analyze` and
`export` to JSON or to an archive ask the language host, and the commands that
run a model (`bind`, `compose`, `run`, `verify`, `rerun`) ask its run part.
The host reads the standard library from the pack and never writes to the
pack, so the pack must be built with `--library` as in step 1. A pack built
without it is refused: "Pack has no standard library".

`export --format xmi` still loads the model itself, and can prepare the
library for such a pack. Give it `--library` once:

```sh
target/release/intersect export --pack sysml.pack --format xmi --out out \
  --library fixtures/native-pilot/v1/sources/sysml.library model.sysml
```

This prints `intersect: saved the library snapshot into sysml.pack`; it took
under 3 minutes on a busy 16-core machine.

## 3. Check models

```sh
target/release/intersect check --pack sysml.pack model.sysml other.kerml
```

`check` asks the language host, the same one the editors and the Workbench
use, and prints what it answers. A folder can be given instead of files: it
is a project, and the host chooses which of its files belong. Files with the
`.kerml` extension are read as KerML, the rest as SysML. All files load
together, on top of the standard library, so they may reference each other
and the library. Each problem is printed as

```text
names.sysml:3:12: error[link]: `Whel` is not a known type here. Did you mean `Wheel`? (Unresolved)
demo.sysml:3:3: error[parse]: SysML does not expect `part` here. The line before looks unfinished. It may be missing its `;`. (Syntax)
2 file(s) checked: 2 problem(s)
```

in the host's own words, with the phase that found it: `parse`, `link` (name resolution),
`implicit`, `defaults`, `validate` (structural validation) or `check` (the
language's validation rules, `bind validate` in Rcore). A validation rule
may also report a warning or a note, printed as `warning[check]` or
`info[check]`; a problem with a code ends with it in parentheses:

```text
Imports.kerml:4:1: error[check]: Top level import must be private (validateImportTopLevelVisibility)
```

Rules ported from the Pilot use the Pilot's issue code verbatim; a
structural problem's code is its kind (`Multiplicity`, `TargetType`, ...).
A problem that only follows from another one is left out, unless every
problem does. The column counts UTF-16 units, as editors do.

With `--json`, each problem is one JSON object per line: the host's
diagnostic as it is (`severity` (`error`, `warning` or `info`), `phase`,
`message`, `code`, `rule`, `feature`, `name`, `range`, `uri`, and when the
host has them `explanation`, `fixes` and `follows`), with `file`, `line` and
`column` added. Every problem is printed, including those that follow from
another. `uri` is the host's name for the file, `file:///workspace/` and
its path below the project folder.

Exit status: 0 when no problem is an error (warnings and notes do not
count), 1 when one is, 2 for a usage or host error (a missing file, a
refused pack).

## 4. Export

```sh
target/release/intersect export --pack sysml.pack --format xmi --out out model.sysml
target/release/intersect export --pack sysml.pack --format json --out out model.sysml
```

JSON writes `out/model.json`, the Intersect model of the input files. The
language host answers it (`model/export`), and names each file as an editor
does, by its path below the project folder: `file:///workspace/model.sysml`.
A model with a problem is reported and not exported.

XMI writes one document per input file (`out/model.sysml.xmi`); references
into the standard library are references to the library resources, written
relative to the file's own path. This is the one export the host does not
answer yet, so the command loads the model itself, and the files must be
below the folder the command runs in. For PartTest, the XMI document is
219 KB and the JSON model 327 KB.

## 5. Inspect a pack

```sh
target/release/intersect info --pack sysml.pack
```

lists the pack's parts and its library snapshot key, and whether each
compiler component of the pack matches this `intersect` build (the
components that differ are why a pack is refused).

## 6. Ask the language host

The editors, the Workbench and this command share one language host. Two
commands reach it directly. They print what it answers and decide nothing
themselves.

```sh
target/release/intersect operations
```

lists every request the host answers: its name, whether it reads or changes,
and one line on what it does. `--json` prints the host's own list, with a
schema for the parameters of each stable request. [operations.md](operations.md)
is the same list as a page.

```sh
target/release/intersect call --pack sysml.pack workspace/symbol \
    --params '{"query": "wheel"}' models/vehicle
```

sends one request and prints the answer as JSON. The exit status is 0 when
the host answers and 2 when it refuses.

- **A folder is a project.** The host chooses which of its files belong, so
  the answer is the one an editor that opened the folder would get. Each file
  is named `file:///workspace/` and its path below the folder.
- **Files can be given instead.** They are named below `--workspace-root DIR`
  when it is given, and below the nearest folder that holds them all when it
  is not.
- **The project is analysed first, at revision 1.** `revision` is added to the
  parameters unless they already hold one.
- **`workspace/analyze` prints the analysis itself:** the problems, each with
  its explanation, and the project's named elements.
- **The pack needs its standard library.** Build the pack with `intersect
  pack build ROOT OUT.pack --library`, as in step 1. The host does not parse
  the library or write to the pack.

## Evaluate expressions

```text
intersect eval --pack PACK [--target QNAME] [--mode model-level|extended] [--gated] [--json] [--trace] [--explain] (--expr TEXT | --all) [FILE...]
```

`eval` asks the language host: `evaluation/expression` for `--expr` and
`evaluation/evaluate` for `--all`. It states the mode and asks for the
evaluator's full limits, where an editor asks for shorter ones.

`--expr` evaluates an expression, optionally in the context of a fully qualified
`--target` from the input files or library. The host reads the text beside the
model of the files, which it leaves as it was. `--all` requires files and evaluates their
feature values, result expressions and multiplicity bounds in containment order;
nested expressions are included in their enclosing site.
An explicit `--target` overrides each site's default evaluation context.

The default is `extended`: the model-level functions plus the extended
library functions (sequences, iteration, control functions) and inlining of
user `calc`/`function` bodies; metadata access (`@@`, `meta`, metaclass
reflection) is included. `model-level` restricts evaluation to the functions
the Pilot's model-level evaluator supports. `--gated` applies the model-level
`Expression::evaluate` gate. Unsupported or unbound expressions
remain visible in the result; `--explain` describes the reason.

Results go to stdout. Text uses Pilot-style value names, with `()` for an empty
sequence and `(not evaluable)` for an absent result. `--json` writes the
host's answer for each site as one JSON object: `site` (with its `file`,
`line` and `column` added), `mode`, `status`, `evaluable`, `messages`, `text`
and `outcome`, in which an integer is a string so that none loses digits.
`--trace` writes evaluation events to stderr, as JSON lines when combined
with `--json`. A problem in the typed text is placed in the text as typed.

Exit status is 0 when all evaluations ran, including unevaluated results;
1 for load diagnostics; 2 for usage, host or evaluator errors (with `--all`,
after every site has been reported).
Build a pack containing the standard library with
`intersect pack build . PACK --library`. Milestone tests use `INTERSECT_EVAL_PACK` to select that pack.

Three examples from the pinned `Expressions.kerml` corpus (stdout shown;
each returned status 0):

```sh
FILE="fixtures/native-pilot/v1/sources/kerml/src/examples/Simple Tests/Expressions.kerml"
target/release/intersect eval --pack sysml.pack --expr "Expressions::C::count" "$FILE"
# LiteralInteger 0
target/release/intersect eval --pack sysml.pack --expr "Expressions::test1" "$FILE"
# LiteralBoolean false
target/release/intersect eval --pack sysml.pack --expr "Expressions::test2" "$FILE"
# LiteralBoolean true
```

To evaluate every site with the model-level gate and functions:

```sh
target/release/intersect eval --pack sysml.pack --all --gated --mode model-level "$FILE"
```

This reports 25 sites, including results marked `(not evaluable)`. In the
default `extended` mode the recursive `Expressions::z` value reaches the
default depth limit of 256: that site is reported as `(error: evaluation
depth limit exceeded: 256)`, the other sites are still evaluated (all 25),
and the command exits 2. Sites that are not feature values are marked
`[result]` or `[multiplicity]`. These are native evaluation observations, not
Pilot comparison results.

Inside `--expr`, library functions are not imported: write
`->ControlFunctions::collect {...}` or `SequenceFunctions::size(...)`, or
evaluate against a `--target` whose file imports them.

## Run a SysML analysis case

An execution profile selects a versioned analysis engine for the linked SysML
model. In the [cistern example](examples/sysml-execution-profile/cistern.sysml),
the analysis usage binds the subject, the case defines an asserted equality,
and its return parameter declares the quantity type. KerML evaluation computes
the numeric values of the model-bound inputs, including the authored
`(2 + 4) [L]` capacity. The shared affine solver solves the equation for the
return parameter. The profile reports volume flow rates in litres per second.

The [authoring manifest](examples/sysml-execution-profile/language.toml)
supplies the default profile.

```toml
[execution]
default = "sizing"

[execution.profiles.sizing]
engine = "sysml.scalar-analysis@1"
```

Build the CLI and prepare an identity-matched SysML pack using the steps above.
The manifest is supplied alongside the pack.

```sh
python3.13 -B tools/compiler_build.py -- build --release --locked -p intersect-cli
FIXTURE=docs/examples/sysml-execution-profile
target/release/intersect analyze --pack sysml.pack --read-only \
  --execution-profile "$FIXTURE/language.toml" --case CisternAnalysis::sizeInlet \
  --inputs "$FIXTURE/four-seconds.json" "$FIXTURE/cistern.sysml"
# CisternAnalysis::sizeInlet [sizing] flow = 1.25 L/s
```

The input JSON is an array of named quantities. It binds parameters the
model leaves open. A caller can select another declared profile with
`--profile NAME`. With `--json`, the result includes the profile and engine,
the linked case, subject, input, result, and equation locations, and digests
for the manifest, pack, inputs, and model sources. Load and analysis diagnostics
exit with status 1. Invalid configuration and host errors exit with status 2.

This profile admits one affine asserted equality and one unbound scalar return.
It supports dimensionless scalars and uses litres, seconds, and litres per
second for volume, duration, and volume flow rate.
Explicit objectives, foreign bodies, and additional analysis steps receive
unsupported diagnostics. The evaluator library builds for
`wasm32-unknown-unknown`.

Cargo pins the shared execution engines to Model commit
`2b1ecebbb49a14da5c6244a7796db77d50cc687f`.

The qualification script runs the checked fixture, a model-bound duration, a
unit conversion, and the rejection controls against an already prepared pack.

```sh
python3.13 -B tools/verify_sysml_execution_profile.py target/release/intersect sysml.pack
```

### Run state-driven sizing

The [stateful cistern](examples/sysml-execution-profile/stateful-cistern.sysml)
adds a two-mode controller to the tank. Select the `stateful` profile to run
the linked state machine and scalar analysis in the same native command.
The profile binds the active state's numeric `durationSeconds` to the
analysis input `fillTime` in seconds. The scenario supplies qualified event
types in millisecond order. Events at the same tick run in file order.

```sh
FIXTURE=docs/examples/sysml-execution-profile
target/release/intersect analyze --pack sysml.pack --read-only \
  --execution-profile "$FIXTURE/language.toml" --profile stateful \
  --case StatefulCistern::sizeInlet --events "$FIXTURE/cistern-events.json" \
  "$FIXTURE/stateful-cistern.sysml"
```

Start, `Boost`, and `Reset` give `0.5`, `1.25`, and `0.5 L/s`. Events sent in
the wrong state produce rejected observations. Add `--json` for the linked
state, transition, parameter, and equation locations, along with file digests.
This profile supports one flat controller with unguarded item-triggered
transitions and one binding to an open scalar analysis input.

```sh
python3.13 -B tools/verify_sysml_stateful_cistern.py target/release/intersect sysml.pack
```

### Run a thermostat-controlled enclosure

The [thermostat](examples/sysml-execution-profile/thermostat.sysml) links a
heater state machine and an affine heat-balance analysis. The
`intersect.coupled-ode@1` profile feeds the current temperature and active
state's heater power into that analysis to compute the slope at each RK4
stage. The model supplies the initial temperature and switch thresholds.
This profile integrates one scalar, with temperatures expressed as numeric
degrees Celsius and the derivative as degrees Celsius per second.

```sh
FIXTURE=docs/examples/sysml-execution-profile
target/release/intersect analyze --pack sysml.pack --read-only --json \
  --execution-profile "$FIXTURE/language.toml" --profile thermostat \
  --case Thermostat::temperatureRate "$FIXTURE/thermostat.sysml"
```

The trace contains 121 regular temperature samples and the intervening
threshold crossings over 30 minutes. A crossing at a sample tick applies its
linked transition before the sample is recorded. At 120 W the first shutoff
is at 430.023 seconds. Changing the authored heating value to 250 W moves
the first shutoff to 122.599 seconds.

```sh
python3.13 -B tools/verify_sysml_thermostat.py target/release/intersect sysml.pack
```

Use `--reference` with the Rcore thermostat trace JSON to compare sample and
crossing times, modes, and temperatures across the two language adapters.

## Project archives (`.kpar`)

A KerML project interchange archive (`.kpar`, a ZIP file with
`.project.json` and `.meta.json`) can be given wherever a file can:

```sh
target/release/intersect check --pack sysml.pack vehicles.kpar
target/release/intersect check --pack sysml.pack --project-path deps vehicles.kpar
```

The project is where the archive's one `.project.json` is: its root or a
folder (the OMG library archives use one folder). Its `.kerml` and
`.sysml` files load under `<archive>!/<path in the archive>`, and problems name them that way
(`vehicles.kpar!/model/Car.sysml:12:5: ...`). Reading checks the metadata,
verifies SHA224/256/384/512 checksums, and refuses what is not loaded
rather than skipping it: JSON or XMI model files, nested archives,
`includesDerived`/`includesImplied` set to true, a metamodel other than
OMG KerML or SysML. Each `.meta.json` index entry must name a top-level
member of its file. Problems and notes from archives print with the phase
`archive`.

Dependencies (`usage`) resolve offline. The OMG standard library archives
(`https://www.omg.org/spec/{KerML,SysML}/<release>/<Library>.kpar`) are
provided by the pack's library; their version constraints are noted, not
checked. Any other usage resolves to the one archive whose file name is
the IRI's last segment, among the inputs and the `.kpar` files in each
`--project-path` folder, and its `versionConstraint` (Semantic Versioning,
`1.0.0` meaning `^1.0.0`) must match that archive's `version`.

For `export --format xmi`, the standard library can come from the
OMG archives too: repeat `--library` for each `.kpar`. Their files load as `<archive>!/<file>`, so
the pack prepares a separate snapshot for them once.

To write the input files as an archive:

```sh
target/release/intersect export --pack sysml.pack --format kpar --out out   --project-name Vehicles --project-version 1.0.0 model.sysml parts.sysml
```

writes `out/Vehicles.kpar`: the files' text unchanged, an index of their
top-level members, SHA256 checksums, and a `usage` of each OMG standard
library archive they reference, always the Semantic Library and, for SysML
files, the Systems Library (plus the usages of input archives).
Dependencies loaded from the project path are not written. `created` is
the current time, or `SOURCE_DATE_EPOCH` when set; equal inputs and time
give equal bytes. The format is described in
[the format reference](kpar-format-reference.md).

## Options

| Option | Meaning |
|---|---|
| `--library DIR` | Standard library sources, when the pack has no usable snapshot; or `--library FILE.kpar`, repeated, for library archives. Only for `export --format xmi`; every other command reads the library from the pack |
| `--project-path DIR` | Folder of `.kpar` files that archive inputs' `usage` resolves against (repeatable) |
| `--project-name`, `--project-version` | Project name and version of `export --format kpar` |
| `--read-only` | Never write the library snapshot into the pack. Only `export --format xmi` ever does |
| `--no-library-cache` | Parse the library even when the pack holds a snapshot (debug). For the same commands as `--library` |
| `--workspace-root DIR` | The folder that the files given are named below |
| `--json` | Problems and results as JSON lines |
| `--timing` | Phase times on stderr |

## Run a binding

A binding names the models that run together, their clock and the rules that
exchange values and events between them. `intersect bind` asks the host's run
part, which resolves each participant to a component and runs them under the
Run coordinator. The [run host](run-host.md) page describes the two requests
it makes, which any client can make.

```text
binding BatteryPower {
    battery is fmu "catalog:Battery"
    manager is sysml "BatteryDemo::PowerManager"

    every 1 s {
        when battery.charge falls below manager.thresholdPercent %
            send BatteryLow to manager

        set battery.loadPower from manager.state {
            Normal gives manager.normalWatts W
            LowPower gives manager.lowPowerWatts W
        }
    }
}
```

```sh
intersect bind --pack sysml.pack --binding BatteryPower.bind --until 70 \
  --fmu-python /path/to/python --out trace.json PowerManager.sysml
```

- A `sysml` participant names a state definition in the given model files. It is
  lowered from the linked model; see the supported subset in the
  [state lowering](../crates/intersect-kerml-eval/src/state_lowering.rs).
- An `fmu` participant names an entry in a catalog. The catalog is the nearest
  `catalog.json` beside the binding or in a folder above it, unless `--catalog`
  gives another. An entry
  has a `file`, relative to the catalog, and may state `units` for variables
  whose unit the FMU omits.
- FMUs are FMI 2.0 Co-Simulation and run through FMPy. Give a Python that has
  FMPy with `--fmu-python` or the `INTERSECT_FMPY_PYTHON` variable. The FMU must
  hold a binary for this platform.
- `--until` is the run length in seconds and must end on a communication point.
- `--out` writes the version 2 trace. Without it, `--json` prints the trace.
- The model files are named as the host names them: below the folder that
  holds them all, as an editor that opened that folder does. The trace's
  element keys cover each file's name, so a trace made here can be shown on
  diagrams in the Workbench. `--workspace-root DIR` names them below `DIR`
  instead.
- The standard library comes from the pack, as for `check`: build the pack
  with `--library`.

The command prints each delivered event with the binding lines that sent it and
the model element that reacted. Rules that act at a crossing are not supported
yet.
