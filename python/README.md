# Native KerML and SysML Python SDK

The distribution is `intersect-kerml`. Use `import intersect_sysml` in new
code. The original `intersect_kerml` import and its generated `kerml` and
`sysml` modules remain available for existing applications.


This package adds native model opening, complete stored-model inspection and
validated source-based creation. It asks the same language host as the
Workbench and the command line: which files are a project's, the analysis, the
element lists and each element's values are the host's answers
([operations](../docs/operations.md)), and this package presents them as Python
objects. Files, saving and transactions are the package's own.

## Build and test in place

Requires conventional CPython 3.11 or later, Rust and a native linker. From
the language repository root, with a pack this checkout built with `--library`
(the local gate's `target/ide-test.pack`; a path that names no file means a
first build):

```bash
python -B tools/python_check.py target/ide-test.pack
```

This builds the pack, generates the wrappers and the compatibility manifest,
builds the extension into the package with Cargo (`--python-out DIR
--extension`) and runs `python/tests` against `target/python-check/python`.
The pack tool and the extension are built under one build context
(`tools/compiler_build.py`), which is what lets the extension load the pack;
an extension built on its own is refused that pack. The command line's pack
tool (`intersect sysml pack build`) stores the host's view functions in the pack, so
the engine starts in about three seconds instead of compiling them each time.
The local gate runs this check.

## Build a local wheel

The same build with `--wheel` in place of `--extension` runs `maturin==1.13.3`
to make a wheel. This route was last qualified on 2026-11-11
([verification.md](verification.md)) and has not been rerun since the build
context and the host-backed package: treat it as unverified until it is.

```bash
python -m pip install maturin==1.13.3
python -B tools/compiler_build.py -- run --release --locked -p intersect-cli -- pack build . target/python-release/sysml.pack --library --python-out target/python-release/python --wheel
```

Use a fresh `--python-out` directory for each build. The ordinary pack-only
command still works without Python or maturin. The native crate is excluded
from the default Rust/WASM workspace. Its separate Cargo.lock is committed and
must agree with the workspace's on every package they share, which the check
above verifies; its dependencies do not enter the workbench build.

The first pack build compiles the grammars, language bindings and entire
standard library. It is a milestone operation and can take tens of minutes.
Pass `--previous PATH` to reuse parts whose identities still match. Generated
artifacts are staged before the standalone pack is written; the Python package
and its bundled pack are published together by renaming their staging directory.
A failed wheel build leaves the staging directory for inspection and preserves
the previously published output. Avoid reusing a failed staging directory.
The completed language build is also saved as `sysml.build-cache.pack` before
Python packaging. Use it with `--previous` to retry packaging without rebuilding
compatible language parts. Wrapper-name checks run before semantic compilation.

The SDK code uses the repository's MIT license. Bundled Pilot inputs retain their
EPL-2.0 notice; both notices are included under the installed package's resources.

## Open and inspect

```python
from intersect_sysml import Engine
from intersect_sysml.sysml import PartDefinition

with Engine() as engine:
    project = engine.open("models/vehicle")
    analysis = project.analyze()
    for diagnostic in analysis.diagnostics:
        print(diagnostic.severity, diagnostic.message, diagnostic.location)
        print(diagnostic.explanation, diagnostic.hint)
    with analysis.require_model() as model:
        for part in model.elements(PartDefinition):
            print(part.declared_name, part.id, part.source_location)
            print(part.stored_properties(raw=True))
```

`kerml` and `sysml` expose the same combined upstream metamodel and share class
identities. Element queries include subtypes; standard-library and dependency
elements are available with `include_libraries=True`. Unnamed elements and
relationship wrappers remain accessible. `container`, `children`, `get`, and
`is_instance` read the host's answer for the element. A diagnostic carries the
engine's wording in `message` and, where the host has one, the same problem in
the modeller's terms in `explanation` with a `hint`.

Read-only generated accessors currently support strings, booleans, integers,
enums and references, including collections. Unsupported codecs and derived or
volatile members have explicit reasons in `bindings.json` and raise
`UnsupportedError`. `get(feature, raw=True)` and `stored_properties(raw=True)`
expose other stored nominal values as immutable native JSON data. This preserves
their information without claiming an implemented Python scalar codec.
Python keywords and names reserved by the convenience API receive a trailing
underscore. For example, `MetadataFeature.metaclass_` addresses the native
`metaclass` feature; the wrapper's `metaclass` property reports its element type.

Each model is held by a language host of its own over the one loaded pack, so
it stays as it was after later analyses. IDs are scoped to a model, not durable
OMG identities. Closing a model or engine makes its handles fail explicitly.
Close unused models to release native memory; an engine keeps at most 64 models
open. Source positions use UTF-8 byte offsets with an exclusive end.

## Create and edit

```python
from intersect_sysml import Engine

with Engine() as engine:
    project = engine.new_project()
    with project.transaction() as transaction:
        transaction.put_source("vehicle.sysml", """
            package Vehicles {
                part def Vehicle;
                part vehicle : Vehicle;
            }
        """)
        transaction.validate().require_model()
        transaction.commit()
    project.save_as("models/vehicle")
```

Transactions add, replace or delete sources and compile a complete candidate
through the language package. Invalid candidates return diagnostics; commit
rejects them. Stale commits fail without changing the project. Exiting without
commit aborts. Source text is authoritative; general structured builders,
renames, model-to-text round trips, derived queries and evaluation are deferred.

Opening a folder reads `.project.json` when present and accepts folders without
one. KPAR usage resolves offline through `intersect-kpar`. No network fetch,
Rust build or cache regeneration occurs during import or model analysis.
Archive version constraints use the upstream resolver. Standard-library version
constraints remain unverified because the prepared pack has no project version.
The host says which files of a folder are a project's and which folders are
never part of one, and refuses a project over its limits in its own words:
4,096 listed files, 256 sources and 8 MiB of them, 64 dependency archives and
8 MiB of them. The bounded native JSON transport also has a 16 MiB request
limit.

`save()` checks loaded inputs for external changes. Each replacement is atomic,
but a whole-folder save is not. Interrupted saves retain `.intersect-save-*`
with `journal.json` and `old/` copies; reconcile those files before retrying.
`save_as()` requires a new destination and copies documents and sidecars while
excluding tooling folders and symbolic links.

## Compatibility and trust

The package checks schema fingerprint, generator/runtime API, native compiler
identities, pack recipe/parts and digest before exposing a model. The pack
builder and extension use the same pinned engine and features. Changing either
can require rebuilding the pack. Windows x64 with conventional CPython is the
initial target; other platforms and free-threaded interpreters are unqualified.

This implementation supports locally built wheels and packs from a trusted
matching toolchain. `Engine()` trusts the pack installed with that locally built
wheel. An external path requires `Engine(pack=path, trusted=True)` and still must
match the generated artifact manifest. Checksums detect mismatches; they do not
authenticate an artifact producer. Automated network pack installation and
signed public release distribution are not implemented.

The hosts are constructed and destroyed on a dedicated native thread. Python
calls release the GIL while waiting; calls on one engine are serialized through
a bounded queue. Engine parse/link/validation budgets still apply. Hard process
memory/time isolation and cancellation of an in-flight native request are not
provided by this initial host.

See [verification.md](verification.md) for the qualified artifact and checks.
