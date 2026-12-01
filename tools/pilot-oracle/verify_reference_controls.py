"""Replay the reference or scalar construction observations with the pinned Java Pilot."""

import argparse
import hashlib
import json
from os import pathsep
from pathlib import Path
import re
import subprocess
import tempfile


PILOT_SHA256 = "b1ad9d64b1f0c75730facf25a5e2856bc9df2bb4bd39476df2fdf5ae68cd9350"
HERE = Path(__file__).resolve().parent


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--jdk", type=Path, required=True)
    parser.add_argument("--jar", type=Path, required=True)
    parser.add_argument("--construction", action="store_true")
    args = parser.parse_args()

    jar = args.jar.resolve()
    digest = hashlib.sha256()
    with jar.open("rb") as source:
        for chunk in iter(lambda: source.read(1024 * 1024), b""):
            digest.update(chunk)
    if digest.hexdigest() != PILOT_SHA256:
        parser.error("the Pilot jar checksum differs from the pinned 0.62.0 release")

    fixture = "construction-controls.json" if args.construction else "reference-controls.json"
    expected = json.loads((HERE / fixture).read_bytes())
    by_file = {case["file"]: case for case in expected}
    if len(by_file) != len(expected):
        raise ValueError("Duplicate reference control filename")

    with tempfile.TemporaryDirectory(prefix="pilot-reference-") as work:
        inputs = Path(work) / "inputs"
        classes = Path(work) / "classes"
        inputs.mkdir()
        classes.mkdir()
        for name, case in by_file.items():
            if not re.fullmatch(r"[0-9]+\.(kerml|sysml)", name):
                raise ValueError(f"Invalid control filename: {name}")
            (inputs / name).write_bytes(case["source"].encode("utf-8"))
        jdk = args.jdk.resolve() / "bin"
        subprocess.run(
            [jdk / "javac", "-cp", jar, "-d", classes,
             HERE / "PilotOracle.java", HERE / "ExampleRun.java", HERE / "PilotReferenceOracle.java"],
            check=True,
        )
        replay = subprocess.check_output(
            [jdk / "java", "-cp", pathsep.join((str(jar), str(classes))),
             "PilotReferenceOracle", inputs, *(["--construction"] if args.construction else [])],
            encoding="utf-8",
        )
    actual = [json.loads(line) for line in replay.splitlines()]
    if [case["file"] for case in actual] != list(by_file):
        raise AssertionError("Java returned different reference control filenames")
    if args.construction:
        count = sum(verify_construction(by_file[row["file"]], row) for row in actual)
        print(f"Verified {len(actual)} Pilot construction controls and {count} selected objects")
        return
    for row in actual:
        case = by_file[row["file"]]
        if row != {key: value for key, value in case.items() if key != "source"}:
            raise AssertionError(f"Java reference observations differ for {row['file']}: {row}")

    print(f"Verified {len(actual)} Pilot reference controls and "
          f"{sum(len(row['references']) for row in actual)} explicit occurrences")


def verify_construction(case, row):
    if row["accepted"] != case["accepted"]:
        raise AssertionError(f"Java acceptance differs for {row['file']}: {row['errors']}")
    stages = {
        stage: {node["path"]: node for node in row[stage]}
        for stage in ("parserConstruction", "construction")
    }
    for expected in case["objects"]:
        for stage, objects in stages.items():
            node = objects[expected["path"]]
            attributes = {key: node["attributes"][key] for key in expected[stage]}
            if node["kind"] != expected["kind"] or attributes != expected[stage]:
                raise AssertionError(
                    f"Java {stage} differs for {row['file']} {expected['path']}: {node}"
                )
            assigned = expected.get("assignmentStates", {}).get(stage, {})
            actual = {key: key in node["setAttributes"] for key in assigned}
            if actual != assigned:
                raise AssertionError(
                    f"Java {stage} assignments differ for {row['file']} {expected['path']}: {actual}"
                )
    return len(case["objects"])


if __name__ == "__main__":
    main()
