# A wider study from the model alone

A solar-charged station whose power manager has states inside a state, comes
back out of saving when the charge recovers, and is judged against three
requirements. It shows what the generator reads beyond the
[reserve study](../study-reserve/README.md): a condition met from below,
states inside a state, requirements with several comparisons, a value that
must hold throughout the run, and a value the language evaluates.

| File | What it is |
| --- | --- |
| [station.sysml](station.sysml) | The station, its power manager, three requirements and the `SolarStudy` analysis case |
| [catalog.json](catalog.json) | Which engine and file run each part, and which output reports which crossing |
| [SolarStation.mo](SolarStation.mo) | The Modelica source of the battery FMU |
| [SolarStudy.bind](SolarStudy.bind) | The binding the model generates, kept here to read and checked by a test |
| [recorded-report.xml](recorded-report.xml), [runs/](runs/) | The JUnit report and the three traces of a run |

## Run it

Build the battery FMU as the [binding example](../binding-reserve/README.md)
describes, with `build-fmu.mos` from this folder. The load is the reserve
study's `Load.fmu`. Then from this folder:

```sh
intersect sysml verify --pack /path/to/sysml.pack --root SolarStation::SolarStudy \
  --fmu-python .venv/bin/python --report report.xml --out runs/solar.trace.json station.sysml
```

```text
SolarStudy [clear]: ran 600 s with 6 components, 4 signals, 620 entries
     85.000 s  delivered conserve to manager  rule SolarStudy.bind:12-13  cause conserve
    245.000 s  recorded  RecoveryReached at battery  rule SolarStudy.bind:25-26  cause atTarget
    245.000 s  delivered resume to manager  rule SolarStudy.bind:15-16  cause resume
    325.000 s  delivered conserve to manager  rule SolarStudy.bind:12-13  cause conserve
    …
  pass    bandMinimum at least 0.15, found 0.19999999987999484
  pass    bandMaximum at most 0.3, found 0.285
  pass    recoverySeconds at most 300 s, found 245 s
  pass    massMaximum at most 12, found 10.5
SolarStudy [overcast]: ran 600 s with 6 components, 4 signals, 606 entries
     48.571 s  delivered conserve to manager  rule SolarStudy.bind:12-13  cause conserve
    368.571 s  delivered shed to manager  rule SolarStudy.bind:9-10  cause shed
  FAIL    bandMinimum at least 0.15, found 0.11999999988799966
  pass    bandMaximum at most 0.3, found 0.285
  FAIL    recoverySeconds at most 300 s, found no value
  pass    massMaximum at most 12, found 10.5
SolarStudy [heavy]: ran 600 s with 6 components, 4 signals, 620 entries
    …
  FAIL    massMaximum at most 12, found 13.5
```

With 20 W of sun the station drains at 40 W, saves at 10 W until it is back at
28%, and repeats. With 5 W it never recovers: it sheds to standby at 12% and
fails both the band and the recovery time. The heavy station behaves like the
clear one and fails only its mass.

## Run a trace again

A trace carries the plan it was run from and what each component was built
from and given. `rerun` builds the same components from the model and catalog
as they are now, runs the plan and compares:

```sh
intersect sysml rerun --pack /path/to/sysml.pack --recorded runs/solar-overcast.trace.json \
  --fmu-python .venv/bin/python station.sysml
```

```text
runs/solar-overcast.trace.json: reproduced: 6 components, 4 signals, 606 entries, exactly
```

The traces in `runs/` were recorded before the command line named model files
as the host does, so their element keys are the earlier ones and `rerun`
refuses them as changed. Record them again with the `verify` command above
before running one again.

It exits 1 and names the first entry that differs when the result is not the
same; `--tolerance 1e-9` allows numbers to differ by that much relative to
their size, and `--out` keeps the new trace. A component that has changed
since, such as a machine whose model was edited or a rebuilt FMU, is refused
before anything runs, by the digest the trace recorded for it.

## What the generator reads here

| In the model | In the binding |
| --- | --- |
| `transition resume first Conserving accept when charge >= resumePercent / 100 then Normal` | `when battery.charge crosses above manager.resumePercent % send resume to manager` |
| `state Conserving { entry assign requestedPower := savingWatts; then Saving; state Saving; state Standby { … } transition shed … }` | the machine keeps its hierarchy; `state` names the innermost state, so the output has a case for `Normal`, `Saving` and `Standby`, and `Saving` gives what `Conserving` assigns |
| `require constraint { station.battery.charge >= floorPercent / 100 and station.battery.charge <= ceilingPercent / 100 }` | `measure bandMinimum is minimum of battery.charge`, `measure bandMaximum is maximum of battery.charge` and a `require` for each |
| `require constraint { timeWhen(station.battery.charge >= resumePercent / 100) <= latestSeconds }` | `when battery.charge crosses above recovery.resumePercent % record RecoveryReached`, a measure of its time and a `require … at most` |
| `require constraint { station.totalMass <= 12.0 }` | `station is sysml "SolarStation::Station"`, holding the values the definition states, `measure massMaximum is maximum of station.totalMass` and `require massMaximum at most 12` |
| `part heavy : Station { attribute :>> batteryMass = 11.0; }`, where `totalMass = batteryMass + panelMass` | `case heavy { station.batteryMass is 11 station.totalMass is 13.5 }` |

A requirement may state several constraints, and a constraint may join several
comparisons with `and`. Each comparison is `>=` or `<=` between a value and a
number or an attribute of the requirement. A value with no measure around it
must hold throughout the run: `>=` is judged on the minimum the run recorded
and `<=` on the maximum. For a value that never changes, such as `totalMass`,
that is simply its value.

A value of the subject's own definition is evaluated by the language. For each
case it is evaluated again in that case, so a value computed from one the case
redefines, such as `totalMass` above, is given to the run as the case has it.

A machine met from above and from below needs a crossing of each direction on
the component that owns the signal. `catalog.json` marks the rising ones with
`"rising": true`. A rule with no crossing left to take is read on the clock
instead, and the plan in the trace marks it `insteadOfCrossing`.

## What it still refuses

Comparisons other than `>=` and `<=`; conditions joined by `or`; an assumed
constraint; an expression on the left of a comparison (state it as an
attribute of the subject and compare that); parallel states; a state that
holds states and does not say which is entered; state actions other than
`entry assign`. Each is refused by name.

## Verified with

OpenModelica 1.28.0-dev.2162 and FMPy 0.3.27 under Python 3.13 on macOS arm64.
