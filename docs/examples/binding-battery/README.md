# Battery and power manager under one clock

A Modelica battery, built as an FMU, runs beside a SysML state machine. The
binding sends `BatteryLow` when the charge falls below the manager's threshold,
and sets the battery's load from the manager's state.

| File | What it is |
| --- | --- |
| [Battery.mo](Battery.mo) | The battery: `der(charge) = -loadPower / capacity`, 20 kJ, starting at 28.5% |
| [PowerManager.sysml](PowerManager.sysml) | The state machine and its threshold and wattage attributes |
| [BatteryPower.bind](BatteryPower.bind) | Who runs together, the 1 s clock and the two rules |
| [catalog.json](catalog.json) | Where `catalog:Battery` is, and the unit the FMU omits for `charge` |
| [recorded-trace.json](recorded-trace.json) | The version 2 trace of a 70 s run |

`Battery.fmu` is not in the repository. It holds a platform binary and the
OpenModelica runtime, so build it from the source.

## Build the FMU

You need an OpenModelica compiler with FMI 2.0 Co-Simulation export, a C
toolchain and CMake on the path. This example was built with OpenModelica
1.28.0-dev.2162.

```sh
mkdir -p build && cp Battery.mo build-fmu.mos build/
(cd build && omc build-fmu.mos) && cp build/Battery.fmu .
```

## Run

FMUs run through FMPy. Create a Python environment that has it:

```sh
python3 -m venv .venv && .venv/bin/pip install -r requirements.txt
```

Build the CLI and a matching SysML pack as the
[CLI tutorial](../../cli-tutorial.md) describes, then from this folder:

```sh
intersect bind --pack /path/to/sysml.pack --binding BatteryPower.bind --until 70 \
  --fmu-python .venv/bin/python --workspace-root . --out trace.json PowerManager.sysml
```

Expected output:

```text
BatteryPower: ran 70 s with 2 components, 3 signals, 73 entries
     43.000 s  delivered BatteryLow to manager  rule BatteryPower.bind:6-7  cause conserve
```

The charge reaches 20% at 42.5 s, so the first one-second sample below it is
at 43 s. From then on the load is 10 W instead of 40 W.

`--workspace-root .` gives the trace the element keys the Workbench uses when
this folder is opened, so the run can be shown on its diagrams.

`trace.json` should equal `recorded-trace.json` apart from floating-point
differences in `charge` between FMU builds.

## Verified with

OpenModelica 1.28.0-dev.2162 and FMPy 0.3.27 under Python 3.13 on macOS arm64.
Other platforms need their own FMU build and were not tried.
