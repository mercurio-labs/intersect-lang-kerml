# When does the battery reach its reserve?

Two Modelica models, built as FMUs, run beside a SysML power manager and a
SysML requirement. The battery reports the moment its charge crosses a level;
the binding reacts at that moment rather than at the next sample. Two bindings
differ in one name, the threshold at which the manager switches to low power,
and the question is how much longer the earlier switch keeps the station above
its 10% reserve.

| File | What it is |
| --- | --- |
| [EventStation.mo](EventStation.mo) | The battery, which raises `low` and `atReserve` when its charge is at or below a parameter, and the load |
| [PowerManager.sysml](PowerManager.sysml) | The station (battery, load and power manager), the manager's two thresholds and wattages, and the `ChargeReserve` requirement |
| [ReserveMeasurement.bind](ReserveMeasurement.bind) | Switches at `thresholdPercent`, 20% |
| [EarlyReserveMeasurement.bind](EarlyReserveMeasurement.bind) | Switches at `earlyThresholdPercent`, 25% |
| [catalog.json](catalog.json) | Where the FMUs are, and which output reports which crossing |
| [recorded-20-percent.trace.json](recorded-20-percent.trace.json), [recorded-25-percent.trace.json](recorded-25-percent.trace.json) | The version 2 traces of the two 340 s runs |

## What the binding says

```text
when battery.charge crosses below manager.thresholdPercent %
    send BatteryLow to manager

when battery.charge crosses below criterion.reservePercent %
    record ReserveReached
```

A crossing rule is matched to a crossing the battery declares. The level is
read from the SysML model before the run and given to the FMU as a parameter:
`manager.thresholdPercent %` becomes `threshold = 0.2`. During the run the
battery stops its step at the crossing, the load is advanced to the same time,
the event is delivered, the new load is applied, and the step resumes.

`criterion` is the requirement `BatteryDemo::ChargeReserve`. It has no
behaviour, so it takes part as the values its attributes state.

An FMU does not say what its outputs mean. `catalog.json` states that `low`
reports `charge` at or below `threshold`, and `atReserve` at or below
`reserveThreshold`.

Nor does it know the model it stands for. The binding says so:

```text
battery is fmu "catalog:ReserveBattery" for "BatteryDemo::station::battery"
manager is sysml "BatteryDemo::PowerManager" for "BatteryDemo::station::manager"
```

The trace then carries that part's element key, and a diagram of the station
can show the battery's charge on the battery and the manager's state on the
manager. Without `for`, a state machine stands for its definition. The recorded
`ReserveReached` moment names the requirement attribute that set its level.

## Build the FMUs

The FMUs are not in the repository. You need an OpenModelica compiler that
exports FMI 3.0 Co-Simulation with event mode and early return, a C toolchain
and CMake on the path.

```sh
mkdir -p build && cp EventStation.mo build-fmu.mos build/
(cd build && omc build-fmu.mos) && cp build/ReserveBattery.fmu build/Load.fmu .
```

## Run

Create a Python environment with FMPy, and build the CLI and a matching SysML
pack as the [CLI tutorial](../../cli-tutorial.md) describes. Then from this
folder:

```sh
python3 -m venv .venv && .venv/bin/pip install -r requirements.txt
intersect bind --pack /path/to/sysml.pack --binding ReserveMeasurement.bind --until 340 \
  --fmu-python .venv/bin/python --workspace-root . --out trace-20.json PowerManager.sysml
intersect bind --pack /path/to/sysml.pack --binding EarlyReserveMeasurement.bind --until 340 \
  --fmu-python .venv/bin/python --workspace-root . --out trace-25.json PowerManager.sysml
```

Expected output:

```text
ReserveMeasurement: ran 340 s with 4 components, 3 signals, 346 entries
     42.500 s  delivered BatteryLow to manager  rule ReserveMeasurement.bind:7-8  cause conserve
    242.500 s  recorded  ReserveReached at battery  rule ReserveMeasurement.bind:10-11  cause atReserve
EarlyReserveMeasurement: ran 340 s with 4 components, 3 signals, 346 entries
     17.500 s  delivered BatteryLow to manager  rule EarlyReserveMeasurement.bind:7-8  cause conserve
    317.500 s  recorded  ReserveReached at battery  rule EarlyReserveMeasurement.bind:10-11  cause atReserve
```

| Switch to low power | Switch happens at | Reserve reached at | At least 300 s of service |
| --- | --- | --- | --- |
| Below 20% | 42.5 s | 242.5 s | No |
| Below 25% | 17.5 s | 317.5 s | Yes |

Switching 25 s earlier saves 750 J, which at 10 W is the 75 s difference.
Recording every 5 s instead of every 1 s does not move either moment.

## Limits

Two components may stop their steps early at different times only if each can
save its state: the one that went further is brought back. A state machine can,
and so can an FMU that hands over its state; these two FMUs do. A crossing level
is fixed before the run, so it must be a model attribute with a value. Times
are whole milliseconds.

Each recorded trace carries the plan it ran under `plan.locked`, with the
SHA-256 of both FMU files and of the lowered SysML inputs, so it says exactly
what ran.

The same study with no hand-written binding, generated from a SysML model and
judged pass or fail, is in [study-reserve](../study-reserve/README.md).

## Verified with

OpenModelica 1.28.0-dev.2162 and FMPy 0.3.27 under Python 3.13 on macOS arm64.
Other platforms need their own FMU builds and were not tried.
