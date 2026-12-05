"""Installed-wheel acceptance using the real engine and packaged standard library."""
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
import json
import tempfile
import unittest
import zipfile
from intersect_sysml import ClosedError, CompatibilityError, ConflictError, Engine, IntersectError, InvalidModelError, UnsupportedError
from intersect_sysml.sysml import Definition, PartDefinition, PartUsage


SOURCE = "package Vehicles { part def Vehicle; part vehicle : Vehicle; }"


class NativeSDK(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.engine = Engine()

    @classmethod
    def tearDownClass(cls):
        cls.engine.close()

    def project(self):
        project = self.engine.new_project()
        with project.transaction() as tx:
            tx.put_source("vehicle.sysml", SOURCE)
            tx.commit()
        return project

    def test_create_inspect_save_and_reopen(self):
        project = self.project()
        with project.analyze().require_model() as model:
            parts = list(model.elements(PartDefinition))
            self.assertEqual([part.declared_name for part in parts], ["Vehicle"])
            self.assertTrue(parts[0].is_instance(PartDefinition))
            self.assertEqual(parts[0].source_location.uri, "vehicle.sysml")
            self.assertIsNotNone(parts[0].container)
            with self.assertRaises((AttributeError, UnsupportedError)):
                parts[0].declared_name = "Changed"
        with self.assertRaises(ClosedError):
            _ = parts[0].id
        with tempfile.TemporaryDirectory() as directory:
            target = Path(directory) / "vehicle"
            project.save_as(target)
            reopened = self.engine.open(target)
            with reopened.analyze().require_model() as model:
                self.assertEqual(len(list(model.elements(PartDefinition))), 1)

    def test_each_model_is_kept_by_a_host_of_its_own(self):
        first = self.project().analyze().require_model()
        other = self.engine.new_project()
        with other.transaction() as tx:
            tx.put_source("rover.sysml", "package Rovers { part def Rover; part def Wheel; }")
            second = tx.commit()
        # A later analysis leaves an earlier model as it was, and closing one
        # leaves the other open.
        self.assertEqual([p.declared_name for p in first.elements(PartDefinition)], ["Vehicle"])
        self.assertEqual([p.declared_name for p in second.elements(PartDefinition)], ["Rover", "Wheel"])
        first.close()
        self.assertEqual(len(list(second.elements(PartDefinition))), 2)
        with self.assertRaises(ClosedError):
            list(first.elements())
        second.close()

    def test_elements_are_walked_and_read_through_the_host(self):
        text = "// 🌕 café\r\n" + SOURCE
        project = self.engine.new_project()
        with project.transaction() as tx:
            tx.put_source("vehicle.sysml", text)
            model = tx.commit()
        with model:
            definition, = model.elements(PartDefinition)
            # Positions are UTF-8 byte offsets whatever comes before them.
            location = definition.source_location
            self.assertEqual(text.encode("utf-8")[location.start:location.end].decode("utf-8"), "part def Vehicle;")
            self.assertTrue(definition.is_instance(Definition))
            self.assertTrue(definition.is_instance("Element"))
            self.assertFalse(definition.is_instance(PartUsage))
            with self.assertRaises(IntersectError):
                definition.is_instance("NoSuchClass")
            self.assertEqual(Definition(model, definition.id).id, definition.id)
            with self.assertRaises(TypeError):
                PartUsage(model, definition.id)
            # Up to the package and down again.
            package = definition.container.container
            self.assertEqual(package.declared_name, "Vehicles")
            self.assertIn(definition.id, [member.id for owner in package.children for member in owner.children])
            stored = definition.stored_properties(raw=True)
            self.assertEqual(stored["declaredName"], "Vehicle")
            self.assertEqual(stored["isAbstract"], False)
            self.assertEqual(definition.get("owningRelationship").id, definition.container.id)
            usage, = model.elements(PartUsage)
            typing, = usage.get("ownedRelationship")
            self.assertEqual(typing.metaclass, "FeatureTyping")
            # A library element says where it is in a file the project never held.
            library = next(iter(model.elements(PartDefinition, include_libraries=True)))
            self.assertIsNotNone(library.source_location.uri)

    def test_a_problem_is_reported_where_it_is_and_in_plain_terms(self):
        project = self.project()
        with project.transaction() as tx:
            tx.put_source("vehicle.sysml", "package Vehicles { part wheel : NoSuch; }")
            analysis = tx.validate()
        self.assertFalse(analysis.clean)
        self.assertIsNone(analysis.model)
        problem, = analysis.diagnostics
        self.assertEqual((problem.severity, problem.phase, problem.location.uri), ("error", "link", "vehicle.sysml"))
        self.assertEqual("package Vehicles { part wheel : NoSuch; }"[problem.location.start:problem.location.end], "NoSuch")
        self.assertIn("NoSuch", problem.explanation)

    def test_invalid_candidate_and_stale_transactions(self):
        project = self.project()
        with project.transaction() as bad:
            bad.put_source("vehicle.sysml", "package { certainly invalid ? ? ?")
            self.assertFalse(bad.validate().clean)
            with self.assertRaises(InvalidModelError):
                bad.commit()
        self.assertEqual(project.sources["vehicle.sysml"], SOURCE)
        first, second = project.transaction(), project.transaction()
        first.put_source("other.kerml", "package Other;")
        first.commit()
        with self.assertRaises(ConflictError):
            second.commit()
        second.abort()

    def test_multiple_threads_share_engine_without_moving_session(self):
        def analyze(index):
            project = self.engine.new_project()
            with project.transaction() as tx:
                tx.put_source(f"p{index}.kerml", f"package P{index};")
                with tx.commit() as model:
                    return len(list(model.elements()))
        with ThreadPoolExecutor(max_workers=2) as pool:
            self.assertTrue(all(n > 0 for n in pool.map(analyze, range(2))))

    def test_rejects_untrusted_and_mismatched_packs(self):
        with tempfile.TemporaryDirectory() as directory:
            pack = Path(directory) / "wrong.pack"
            pack.write_bytes(b"not this build's pack")
            with self.assertRaises(CompatibilityError):
                Engine(pack=pack)
            with self.assertRaises(CompatibilityError):
                Engine(pack=pack, trusted=True)

    def test_descriptor_and_offline_archive_dependency(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            (root / ".project.json").write_text(json.dumps({"name": "Main", "version": "1.0.0",
                "usage": [{"resource": "https://example.test/dependency.kpar", "versionConstraint": "^1.0"}]}), encoding="utf-8")
            (root / "main.sysml").write_text("package Main { part def Use :> Dependency::Imported; }", encoding="utf-8")
            with zipfile.ZipFile(root / "dependency.kpar", "w", compression=zipfile.ZIP_DEFLATED) as archive:
                archive.writestr(".project.json", json.dumps({"name": "Dependency", "version": "1.0.0"}))
                archive.writestr(".meta.json", json.dumps({"index": {"Dependency": "dependency.sysml"},
                    "created": "2026-11-11T00:00:00Z", "metamodel": "https://www.omg.org/spec/SysML/20250201"}))
                archive.writestr("dependency.sysml", "package Dependency { part def Imported; }")
            project = self.engine.open(root)
            with project.analyze().require_model() as model:
                self.assertEqual([p.declared_name for p in model.elements(PartDefinition)], ["Use"])
                imported = [p for p in model.elements(PartDefinition, include_libraries=True) if p.declared_name == "Imported"]
                self.assertEqual(len(imported), 1)
                self.assertIn("dependency.kpar!/", imported[0].source_location.uri)
            with tempfile.TemporaryDirectory() as destination:
                copied = Path(destination) / "copy"
                project.save_as(copied)
                for name in (".project.json", "dependency.kpar", "main.sysml"):
                    self.assertEqual((copied / name).read_bytes(), (root / name).read_bytes())


if __name__ == "__main__":
    unittest.main()
