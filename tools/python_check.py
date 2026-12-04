#!/usr/bin/env python3
"""Run the Python package's tests against this checkout, without a wheel.

Handwritten host tool. The pack tool stages the generated package from an
existing pack and builds the extension into it, both under one build context;
then python/tests run against that package. The wheel itself (maturin,
python/README.md) is not built or checked here.
Usage: python -B tools/python_check.py PACK
  PACK  a pack this checkout built with --library, reused part by part
"""
from pathlib import Path
import os
import shutil
import subprocess
import sys
import tomllib


def main() -> int:
    if len(sys.argv) != 2:
        raise SystemExit(__doc__)
    root = Path(__file__).resolve().parent.parent
    pack = Path(sys.argv[1]).resolve()

    # The extension is built under the workspace's build context, which is
    # true of it only while the two lockfiles agree on every shared package.
    def locked(path: str) -> dict[str, set[str]]:
        found: dict[str, set[str]] = {}
        for package in tomllib.loads((root / path).read_text(encoding="utf-8"))["package"]:
            found.setdefault(package["name"], set()).add(f"{package['version']} {package.get('source')}")
        return found
    workspace, extension = locked("Cargo.lock"), locked("crates/intersect-kerml-python/Cargo.lock")
    differing = sorted(name for name in workspace.keys() & extension.keys() if not extension[name] <= workspace[name])
    if differing:
        raise SystemExit("the Python crate's Cargo.lock differs from the workspace's for: " + ", ".join(differing))

    out = root / "target/python-check"
    shutil.rmtree(out, ignore_errors=True)
    out.mkdir(parents=True)

    def run(*command: str | os.PathLike[str], **more) -> None:
        if subprocess.call([str(part) for part in command], cwd=root, **more) != 0:
            raise SystemExit(f"failed: {' '.join(str(part) for part in command)}")

    # The command line carries the pack tool and is built with the host, as
    # the extension is, so the pack it writes is one the extension loads.
    run(sys.executable, "-B", "tools/compiler_build.py", "--", "run", "--profile", "test-fast",
        "-p", "intersect-cli", "--locked", "--",
        "pack", "build", ".", out / "sysml.pack", "--library", "--previous", pack,
        "--python-out", out / "python", "--extension")
    run(sys.executable, "-B", "-m", "unittest", "discover", "-s", "python/tests", "-v",
        env=dict(os.environ, PYTHONPATH=str(out / "python")))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
