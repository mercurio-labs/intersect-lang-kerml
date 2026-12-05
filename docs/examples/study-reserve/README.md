# A pass or fail from the model alone

The battery reserve study with no hand-written binding. The SysML model says
who runs together, how they are connected, what must hold and which designs to
compare. One command generates the binding, runs each case against the FMUs
and reports pass or fail.

| File | What it is |
| --- | --- |
| [station.sysml](station.sysml) | The station, its power manager, the `ChargeReserve` requirement and the `ReserveStudy` analysis case |
| [catalog.json](catalog.json) | Which engine and file run each part, and which output reports which crossing |
| [EventStation.mo](EventStation.mo) | The Modelica source of the two FMUs |
| [ReserveStudy.bind](ReserveStudy.bind) | The binding the model generates, kept here to read; nothing uses this copy |
| [recorded-report.xml](recorded-report.xml), [runs/](runs/) | The JUnit report and the two traces of a run. The traces were recorded before the command line named model files as the host does, so `rerun` refuses them as changed until they are recorded again |

## Run it

Build the FMUs and a Python with FMPy as the
[binding example](../binding-reserve/README.md) describes, then from this
folder:

```sh
intersect sysml verify --pack /path/to/sysml.pack --root ReserveStation::ReserveStudy \
  --fmu-python .venv/bin/python --report report.xml station.sysml
```

```text
ReserveStudy [baseline]: ran 340 s with 4 components, 3 signals, 346 entries
     42.500 s  delivered conserve to manager  rule ReserveStudy.bind:7-8  cause conserve
    242.500 s  recorded  ReserveReached at battery  rule ReserveStudy.bind:16-17  cause atReserve
  measure reserveSeconds is 242.5 s
  FAIL    reserveSeconds at least 300 s, found 242.5 s
ReserveStudy [early]: ran 340 s with 4 components, 3 signals, 346 entries
     17.500 s  delivered conserve to manager  rule ReserveStudy.bind:7-8  cause conserve
    317.500 s  recorded  ReserveReached at battery  rule ReserveStudy.bind:16-17  cause atReserve
  measure reserveSeconds is 317.5 s
  pass    reserveSeconds at least 300 s, found 317.5 s
```

The command exits 1, because one case fails its requirement. `verify` also
fails on a requirement the run does not settle. `--report` writes JUnit XML
for a file ending in `.xml` and JSON otherwise.

Two related commands:

```sh
intersect sysml compose --pack PACK --root ReserveStation::ReserveStudy station.sysml   # print the binding
intersect sysml run --pack PACK --root ReserveStation::Station --until 340 \
  --fmu-python .venv/bin/python --out trace.json station.sysml                    # run the station alone
```

## What the generator reads

From the part definition `Station`:

| In the model | In the binding |
| --- | --- |
| `part battery : ReserveBattery` | `battery is component "catalog:ReserveBattery"`, standing for that part |
| `state manager : PowerManager` | `manager is sysml "…::PowerManager"`, standing for that usage |
| `connect battery.charge to manager.charge`, where the machine has `accept when charge <= thresholdPercent / 100` | `when battery.charge crosses below manager.thresholdPercent % send conserve to manager` |
| `connect manager.requestedPower to load.requestedPower`, where each state has `entry assign requestedPower := …` | `set load.requestedPower from manager.state { … }` |
| any other `connect a.x to b.y` | `connect a.x to b.y` |

From the analysis case definition `ReserveStudy`:

| In the model | In the binding |
| --- | --- |
| `subject station : Station` | the composition above |
| `attribute duration … default 340` | `run until 340 s` |
| `satisfy requirement reserve : ChargeReserve`, whose constraint is `timeWhen(station.battery.charge <= reservePercent / 100) >= minimumSeconds` | a participant holding the requirement's values, a recorded moment `ReserveReached`, `measure reserveSeconds is time of ReserveReached in s` and `require reserveSeconds at least reserve.minimumSeconds s` |
| `part early : Station { state :>> manager { attribute :>> thresholdPercent = 25; } }` | `case early { manager.thresholdPercent is 25 }` |

A requirement's constraint compares one measure with one of the requirement's
attributes, by `>=` or `<=`. The measures are `timeWhen(condition)`,
`valueAtEnd(value)`, `minimumOf(value)` and `maximumOf(value)`. The model
declares them as calculation definitions, as `station.sysml` does at its top;
the generator gives them their meaning.

Each rule names the model element it comes from, and each of a component's
variables is matched by name to an attribute of the part it stands for. A
trace therefore says which transition, connection or requirement is behind an
event, and a value can be shown on the attribute it belongs to.

## What it refuses

The generator reads a stated subset and refuses the rest by name, since a
binding that left part of the model out would answer for a different system.
Among the things refused: an input or output of a machine that nothing is
connected to; a state that does not say what an output is; an `accept when`
that does not compare an input with an attribute by `<=` or `>=`. The
[solar study](../study-solar/README.md) shows the rest of what is read:
conditions met from below, states inside a state, requirements with several
comparisons, values that must hold throughout a run, and running a trace
again with `intersect sysml rerun`.

A value a case overrides must be declared with `default`, which SysML allows
to be redefined; one declared with `:=` or `=` cannot be.

If a component declares no crossing for a signal, a `crosses below` rule is
read on the clock instead, and the plan in the trace marks it
`insteadOfCrossing`.

## Verified with

OpenModelica 1.28.0-dev.2162 and FMPy 0.3.27 under Python 3.13 on macOS arm64.
