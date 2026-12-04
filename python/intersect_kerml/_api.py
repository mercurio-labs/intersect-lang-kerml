"""Handwritten Python convenience API. Every answer about a project or a model is
the language host's; this module holds the files, the transactions and the
Python objects that present those answers."""
from __future__ import annotations

import base64
from dataclasses import dataclass
import hashlib
from itertools import accumulate
import json
import os
from pathlib import Path, PurePosixPath
import shutil
import stat
import threading
from types import MappingProxyType
from typing import Iterator, Mapping, TypeVar, cast
import uuid


class IntersectError(RuntimeError):
    """A native SDK or project operation failed."""


class CompatibilityError(IntersectError):
    pass


class InvalidModelError(IntersectError):
    def __init__(self, diagnostics: tuple[Diagnostic, ...]):
        self.diagnostics = diagnostics
        super().__init__("Analysis has no accepted model: " + "; ".join(d.message for d in diagnostics))


class ConflictError(IntersectError):
    pass


class UnsupportedError(IntersectError):
    pass


class ClosedError(IntersectError):
    pass


@dataclass(frozen=True)
class SourceLocation:
    uri: str | None
    start: int | None
    end: int | None
    # Positions are engine UTF-8 byte offsets, with an exclusive end.


@dataclass(frozen=True)
class Diagnostic:
    severity: str
    message: str
    location: SourceLocation
    code: str | None = None
    phase: str | None = None
    rule: str | None = None
    feature: str | None = None
    # The same problem in the modeller's terms, and what to do about it.
    explanation: str | None = None
    hint: str | None = None


def _freeze(value: object) -> object:
    if isinstance(value, dict):
        return MappingProxyType({k: _freeze(v) for k, v in value.items()})
    if isinstance(value, list):
        return tuple(_freeze(v) for v in value)
    return value


def _digest(data: bytes | None) -> str | None:
    return None if data is None else hashlib.sha256(data).hexdigest()


def _is_link(path: Path) -> bool:
    try:
        info = path.lstat()
    except FileNotFoundError:
        return False
    return stat.S_ISLNK(info.st_mode) or getattr(info, "st_reparse_tag", 0) == getattr(stat, "IO_REPARSE_TAG_MOUNT_POINT", -1)


# The host names a project's files below this root.
_WORKSPACE = "file:///workspace/"


def _shown(uri: str | None) -> str | None:
    """The host's name for a file, as a path below the project."""
    return uri[len(_WORKSPACE):] if uri is not None and uri.startswith(_WORKSPACE) else uri


class _Text:
    """One source's text, to turn the host's line and UTF-16 column into the
    UTF-8 byte offset this API reports."""

    def __init__(self, text: str):
        self._lines = text.split("\n")
        self._starts = list(accumulate((len(line.encode("utf-8")) + 1 for line in self._lines), initial=0))

    def offset(self, position: Mapping[str, int]) -> int:
        line = position["line"]
        if line >= len(self._lines):
            return self._starts[-1] - 1
        before = self._lines[line].encode("utf-16-le")[:2 * position["character"]]
        return self._starts[line] + len(before.decode("utf-16-le", "ignore").encode("utf-8"))

    def location(self, uri: str, span: Mapping[str, Mapping[str, int]] | None) -> SourceLocation:
        if span is None:
            return SourceLocation(_shown(uri), None, None)
        return SourceLocation(_shown(uri), self.offset(span["start"]), self.offset(span["end"]))


class Engine:
    """Own one loaded pack and a language host for each open model. External
    packs require explicit trust in their producer."""

    def __init__(self, pack: str | os.PathLike[str] | None = None, *, trusted: bool = False):
        from . import _native, _generated
        resource = Path(__file__).parent
        manifest_path = resource / "bindings.json"
        if not manifest_path.is_file():
            raise CompatibilityError("Generated bindings are missing; build with --python-out")
        self._manifest = json.loads(manifest_path.read_text(encoding="utf-8"))
        if self._manifest.get("runtime_api") != 1:
            raise CompatibilityError("Unsupported Python runtime API version")
        if self._manifest["schema_fingerprint"] != _generated.SCHEMA_FINGERPRINT:
            raise CompatibilityError("Generated Python and binding manifest disagree")
        if pack is None:
            pack = resource / "resources" / "sysml.pack"
        elif not trusted:
            raise CompatibilityError("External pack requires trusted=True and a trusted matching producer")
        pack = Path(pack)
        if not pack.is_file():
            raise CompatibilityError("Prepared pack is missing; build a complete wheel with --library")
        if pack.stat().st_size > 512 * 1024 * 1024:
            raise CompatibilityError("Pack exceeds 512 MiB")
        with pack.open("rb") as stream:
            digest = hashlib.file_digest(stream, "sha256").hexdigest()
        if digest != self._manifest["pack_sha256"]:
            raise CompatibilityError("Pack digest does not match this binding build")
        self._closed = False
        try:
            self._native = _native.Engine(str(pack.resolve()))
            actual = self._call("manifest")
            for key in ("runtime_api", "generator", "schema_fingerprint", "compiler", "pack_sha256", "pack_recipe", "pack_parts"):
                if actual.get(key) != self._manifest.get(key):
                    raise CompatibilityError(f"Native runtime and Python bindings disagree on {key}")
        except Exception:
            if hasattr(self, "_native"):
                self._native.close()
            self._closed = True
            raise

    @property
    def capabilities(self) -> Mapping[str, object]:
        return cast(Mapping[str, object], _freeze(self._manifest["capabilities"]))

    def _call(self, method: str, host: int | None = None, **params):
        """Ask a model's host, or without one the pack's host, and return its answer."""
        if self._closed:
            raise ClosedError("Engine is closed")
        payload = json.dumps({"host": host, "params": params}, ensure_ascii=False)
        try:
            return json.loads(self._native.request(method, payload))
        except RuntimeError as error:
            raise IntersectError(str(error)) from error

    def open(self, folder: str | os.PathLike[str]) -> Project:
        return Project(self, Path(folder).resolve())

    def new_project(self) -> Project:
        return Project(self, None)

    def close(self) -> None:
        if not self._closed:
            self._closed = True
            self._native.close()

    def __enter__(self) -> Engine:
        return self

    def __exit__(self, *_exc) -> None:
        self.close()


_T = TypeVar("_T", bound="Element")


class Element:
    """Read-only element of one model, which never changes once it is read."""
    __slots__ = ("_model", "_id")
    _class_key = ""

    def __init__(self, model: Model | None = None, identity: str | None = None):
        if model is None or identity is None:
            raise UnsupportedError("Elements come from a model; author sources through a transaction")
        # An explicit handle constructor wraps an existing validated element;
        # it never creates a native object or changes its metaclass.
        if self._class_key and self._class_key not in model._inspect(identity)["classes"]:
            raise TypeError("Element does not conform to this generated wrapper class")
        self._model, self._id = model, identity

    @property
    def id(self) -> str:
        self._model._check()
        return self._id

    @property
    def metaclass(self) -> str:
        return self._model._inspect(self._id)["class"]

    @property
    def source_location(self) -> SourceLocation:
        data = self._model._inspect(self._id)
        return self._model._location(data["resource"], data["range"])

    @property
    def container(self) -> Element | None:
        data = self._model._inspect(self._id)["container"]
        return None if data is None else self._model.element(data["id"])

    def is_instance(self, metaclass: type[Element] | str) -> bool:
        key = _class_key(metaclass)
        if key not in self._model._engine._manifest["classes"]:
            raise IntersectError(f"Unknown metaclass {key}")
        return key in self._model._inspect(self._id)["classes"]

    @property
    def children(self) -> tuple[Element, ...]:
        return tuple(self._model.element(identity) for identity in self._model._inspect(self._id)["children"])

    def get(self, feature: str, *, raw: bool = False) -> object:
        return self._get(self._model._inspect(self._id), feature, raw)

    def _get(self, data: Mapping[str, object], feature: str, raw: bool) -> object:
        """A stored value from the host's answer, as the generated bindings type it."""
        manifest = self._model._engine._manifest
        description = manifest["classes"][data["class"]]["features"].get(feature)
        if description is None:
            raise AttributeError(feature)
        field = description["feature"]
        if description["unsupported"] and (not raw or field["derived"] or field.get("volatile")):
            raise UnsupportedError(description["unsupported"])
        values = cast(Mapping[str, object], data["values"])
        many = field["upper"] != 1
        if field["reference"]:
            stored = values.get(feature)
            targets = stored if isinstance(stored, list) else [] if stored is None else [stored]
            found = tuple(self._model._wrap(target["$ref"], target["class"]) for target in targets if target is not None)
            return found if many else found[0] if found else None
        if feature not in values:
            raise IntersectError("Feature is not stored")
        def decode(value):
            if value is None:
                return None
            if raw:
                return _freeze(value)
            enums = manifest["enums"]
            if field["target"] in enums:
                from . import _generated
                enum = getattr(_generated, enums[field["target"]]["python"])
                for member in enum:
                    if json.loads(member.value) == value:
                        return member
                raise IntersectError("Native enum value has no matching generated literal")
            return _freeze(value)
        value = values[feature]
        return tuple(decode(v) for v in cast(list, value)) if many else decode(value)

    def stored_properties(self, *, raw: bool = False) -> Mapping[str, object]:
        data = self._model._inspect(self._id)
        # Unsupported codecs remain explicit when using reflection as well.
        return MappingProxyType({name: self._get(data, name, raw) for name in cast(Mapping[str, object], data["values"])})


def _class_key(value: type[Element] | str | None) -> str | None:
    if value is None or isinstance(value, str):
        return value
    if not isinstance(value, type) or not issubclass(value, Element):
        raise TypeError("Expected a generated Element class or a metaclass name")
    return value._class_key


class Model:
    """One accepted model, held by a language host of its own until it is closed."""

    def __init__(self, engine: Engine, host: int, texts: dict[str, _Text]):
        self._engine, self._host, self._texts = engine, host, texts
        self._closed = False

    def _check(self) -> None:
        if self._closed or self._engine._closed:
            raise ClosedError("Model or engine is closed")

    def _call(self, method: str, **params):
        self._check()
        return self._engine._call(method, self._host, **params)

    def _inspect(self, identity: str) -> Mapping[str, object]:
        return self._call("intersect/inspect", id=identity)

    def _location(self, uri: str, span: Mapping[str, Mapping[str, int]] | None) -> SourceLocation:
        text = self._texts.get(uri)
        if text is None and span is not None:
            # A file of the standard library or of something the project uses.
            text = self._texts[uri] = _Text(self._call("intersect/source", uri=uri)["text"])
        return SourceLocation(_shown(uri), None, None) if text is None else text.location(uri, span)

    def _wrap(self, identity: str, metaclass: str) -> Element:
        from ._generated import REGISTRY
        element = object.__new__(REGISTRY[metaclass])
        element._model, element._id = self, identity
        return element

    def element(self, identity: str) -> Element:
        return self._wrap(identity, cast(str, self._inspect(identity)["class"]))

    def elements(self, metaclass: type[_T] | str | None = None, *, include_libraries: bool = False) -> Iterator[_T]:
        offset = 0
        while offset is not None:
            page = self._call("model/elements", revision=1, **{"class": _class_key(metaclass)},
                              scope="all" if include_libraries else "project", offset=offset, limit=256)
            for found in page["elements"]:
                yield cast(_T, self._wrap(found["id"], found["class"]))
            offset = page["next"]

    def close(self) -> None:
        if not self._closed:
            if not self._engine._closed:
                self._call("release")
            self._closed = True

    def __del__(self):
        try:
            self.close()
        except Exception:
            pass  # Interpreter shutdown must not raise from a finalizer.

    def __enter__(self) -> Model:
        self._check()
        return self

    def __exit__(self, *_exc) -> None:
        self.close()


@dataclass(frozen=True)
class Analysis:
    diagnostics: tuple[Diagnostic, ...]
    model: Model | None
    clean: bool
    notes: tuple[str, ...]

    def require_model(self) -> Model:
        if self.model is None:
            raise InvalidModelError(self.diagnostics)
        self.model._check()
        return self.model


class Project:
    def __init__(self, engine: Engine, folder: Path | None):
        folder = None if folder is None else Path(folder).resolve()
        self._engine, self._folder = engine, folder
        self._sources: dict[str, str] = {}
        self._baseline: dict[str, bytes] = {}
        # The sources the folder held when it was read, to remove deleted ones on save.
        self._read_sources: set[str] = set()
        self._descriptor: str | None = None
        self._archives: dict[str, bytes] = {}
        self._revision = 0
        self._lock = threading.RLock()
        if folder is not None:
            if not folder.is_dir() or folder.is_symlink():
                raise ValueError("Project root must be a folder")
            # The host says which folders are never part of a project and how
            # many entries a listing may hold, then which listed files belong.
            rules = engine._call("workspace/files", entries=[])
            ignored, most = set(rules["ignoredFolders"]), rules["limits"]["entries"]
            found: dict[str, Path] = {}
            for directory, dirs, files in os.walk(folder, followlinks=False):
                dirs[:] = sorted(d for d in dirs if d not in ignored and not d.startswith(".intersect-save-")
                                 and not _is_link(Path(directory, d))
                                 and Path(directory, d).resolve().is_relative_to(folder))
                for filename in sorted(files):
                    path = Path(directory, filename)
                    if not _is_link(path) and path.resolve().is_relative_to(folder):
                        found[path.relative_to(folder).as_posix()] = path
                if len(found) > most:
                    break  # One past the limit is enough for the host to refuse the listing.
            sizes = {name: path.stat().st_size for name, path in sorted(found.items())}
            for file in self._files(sizes).values():
                name, kind = file["path"], file["kind"]
                if kind not in ("source", "descriptor", "archive"):
                    continue  # View state, palettes and the rest are not part of an analysis.
                with found[name].open("rb") as stream:
                    data = stream.read(sizes[name] + 1)
                if len(data) != sizes[name]:
                    raise IntersectError(f"Project file changed while it was read: {name}")
                self._baseline[name] = data
                if kind == "source":
                    self._sources[name] = data.decode("utf-8-sig")
                    self._read_sources.add(name)
                elif kind == "descriptor":
                    self._descriptor = data.decode("utf-8-sig")
                else:
                    self._archives[name] = data

    def _files(self, sizes: Mapping[str, int]) -> dict[str, dict[str, str]]:
        """The listed files the host says are a project's, by path, each with
        the host's name for it and its kind. The host refuses a listing over
        its limits in its own words."""
        entries = [{"path": name, "bytes": size} for name, size in sorted(sizes.items())]
        return {file["path"]: file for file in self._engine._call("workspace/files", entries=entries)["files"]}

    def _source_name(self, name: str) -> str:
        """A path a transaction gave, as the project names that source."""
        path = PurePosixPath(name.replace("\\", "/"))
        if not path.parts or path.is_absolute() or any(p in ("..", ".git") or ":" in p for p in path.parts):
            raise ValueError("Source must be a relative path inside the project")
        file = self._files({path.as_posix(): 0}).get(path.as_posix())
        if file is None or file["kind"] != "source":
            raise ValueError("Source must be a file the language reads as a source")
        return path.as_posix()

    @property
    def sources(self) -> Mapping[str, str]:
        with self._lock:
            return MappingProxyType(dict(self._sources))

    def _analyze(self, sources: dict[str, str]) -> Analysis:
        engine = self._engine
        sizes = {name: len(text.encode("utf-8")) for name, text in sources.items()}
        if self._descriptor is not None:
            sizes[".project.json"] = len(self._descriptor.encode("utf-8"))
        sizes.update((name, len(data)) for name, data in self._archives.items())
        files = self._files(sizes)
        request: dict[str, object] = {"revision": 1, "projectNodesOnly": True,
            "sources": [{"uri": files[name]["uri"], "text": text} for name, text in sources.items()],
            "archives": [{"uri": files[name]["uri"], "base64": base64.b64encode(data).decode("ascii")}
                         for name, data in self._archives.items()]}
        if self._descriptor is not None:
            request["descriptor"] = self._descriptor
        texts = {files[name]["uri"]: _Text(text) for name, text in sources.items()}
        # A host of its own holds the model for as long as Python keeps it.
        host = engine._call("open")
        try:
            data = engine._call("workspace/analyze", host, **request)
        except BaseException:
            engine._call("release", host)
            raise
        def diagnostic(d):
            text, explanation = texts.get(d["uri"]), d.get("explanation") or {}
            location = SourceLocation(_shown(d["uri"]), None, None) if text is None else text.location(d["uri"], d.get("range"))
            return Diagnostic(d["severity"], d["message"], location, d.get("code"), d.get("phase"),
                              d.get("rule"), d.get("feature"), explanation.get("message"), explanation.get("hint"))
        diagnostics = tuple(diagnostic(d) for d in (*data["diagnostics"], *data["archiveProblems"]))
        if data["clean"]:
            model = Model(engine, host, texts)
        else:
            engine._call("release", host)
            model = None
        return Analysis(diagnostics, model, data["clean"], tuple(str(note) for note in data["notes"]))

    def analyze(self) -> Analysis:
        with self._lock:
            return self._analyze(dict(self._sources))

    def transaction(self) -> Transaction:
        with self._lock:
            return Transaction(self, self._revision, dict(self._sources))

    def save(self) -> None:
        with self._lock:
            if self._folder is None:
                raise ValueError("Use save_as for an in-memory project")
            folder = self._folder
            desired = dict(self._baseline)
            for name in self._read_sources - set(self._sources):
                del desired[name]
            for name, text in self._sources.items():
                original = self._baseline.get(name)
                desired[name] = original if original is not None and original.decode("utf-8-sig") == text else text.encode("utf-8")
            names = set(self._baseline) | set(desired)
            def checked(name):
                path = folder / name
                if path.resolve().parent != folder and not path.resolve().is_relative_to(folder):
                    raise ConflictError(f"Path leaves project: {name}")
                if _is_link(path) or any(_is_link(parent) for parent in path.parents if parent != folder.parent):
                    raise ConflictError(f"Symbolic link in save path: {name}")
                return path
            def unchanged(path, expected):
                if expected is None:
                    return not path.exists()
                if not path.exists() or path.stat().st_size != len(expected):
                    return False
                with path.open("rb") as stream:
                    return stream.read(len(expected) + 1) == expected
            for name in names:
                path = checked(name)
                if not unchanged(path, self._baseline.get(name)):
                    raise ConflictError(f"External change: {name}")
            changed = {name for name in names if self._baseline.get(name) != desired.get(name)}
            if not changed:
                return
            stage = folder / (".intersect-save-" + uuid.uuid4().hex)
            stage.mkdir()
            for name in changed:
                for section, data in (("old", self._baseline.get(name)), ("new", desired.get(name))):
                    if data is not None:
                        path = stage / section / name
                        path.parent.mkdir(parents=True, exist_ok=True)
                        path.write_bytes(data)
            (stage / "journal.json").write_text(json.dumps({"format": 1, "files": {
                name: {"old": _digest(self._baseline.get(name)), "new": _digest(desired.get(name))}
                for name in sorted(changed)}}, indent=2), encoding="utf-8")
            try:
                for name in sorted(changed):
                    path = checked(name)
                    if not unchanged(path, self._baseline.get(name)):
                        raise ConflictError(f"External change during save: {name}")
                    path.parent.mkdir(parents=True, exist_ok=True)
                    if name in desired:
                        os.replace(stage / "new" / name, path)
                    else:
                        path.unlink()
            except Exception as error:
                raise ConflictError(f"Save interrupted; recovery files and journal remain at {stage}: {error}") from error
            self._baseline = desired
            self._read_sources = set(self._sources)
            # The fresh private staging directory is verified before recursive cleanup.
            if stage.resolve().parent == folder and stage.name.startswith(".intersect-save-"):
                shutil.rmtree(stage)

    def save_as(self, folder: str | os.PathLike[str]) -> None:
        with self._lock:
            target = Path(folder).absolute()
            if target.exists():
                raise ConflictError("save_as requires a new destination folder")
            if self._folder is not None and target.resolve().is_relative_to(self._folder):
                raise ConflictError("Destination must be outside the original project")
            target.mkdir(parents=True)
            # Preserve documents and sidecars from a folder project. Skip tooling,
            # links and recovery directories, and never copy the destination into itself.
            if self._folder is not None:
                def ignore(directory, names):
                    return [name for name in names if name in {".git", "target", "node_modules", "dist", ".venv", ".worktrees"}
                            or name.startswith(".intersect-save-") or _is_link(Path(directory, name))]
                shutil.copytree(self._folder, target, dirs_exist_ok=True, ignore=ignore)
            self._folder = target.resolve()
            self.save()


class Transaction:
    def __init__(self, project: Project, revision: int, sources: dict[str, str]):
        self._project, self._revision, self._sources = project, revision, sources
        self._analysis: Analysis | None = None
        self._closed = False

    def _check(self):
        if self._closed:
            raise ClosedError("Transaction is closed")

    def put_source(self, path: str, text: str) -> None:
        self._check()
        if not isinstance(text, str):
            raise TypeError("Source text must be str")
        self._sources[self._project._source_name(path)] = text
        self._analysis = None

    def delete_source(self, path: str) -> None:
        self._check()
        del self._sources[self._project._source_name(path)]
        self._analysis = None

    def validate(self) -> Analysis:
        self._check()
        self._analysis = self._project._analyze(dict(self._sources))
        return self._analysis

    def commit(self) -> Model:
        self._check()
        with self._project._lock:
            if self._revision != self._project._revision:
                raise ConflictError("Transaction base revision is stale")
            analysis = self._analysis if self._analysis is not None else self.validate()
            model = analysis.require_model()
            self._project._sources = dict(self._sources)
            self._project._revision += 1
            self._closed = True
            return model

    def abort(self) -> None:
        self._closed = True
        self._analysis = None

    def __enter__(self) -> Transaction:
        self._check()
        return self

    def __exit__(self, *_exc) -> None:
        if not self._closed:
            self.abort()
