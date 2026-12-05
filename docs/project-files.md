# What a SysML project folder holds

A project is a folder of files. The SysML host decides which files belong to
it, what kind each is and the name it knows each by. Clients ask with
`workspace/files`; none keeps its own copy of the rules. The request, the
answer and the limits are described once, in Intersect Views'
`docs/project-files.md`. This page lists only what SysML adds.

| Kind | Matches | Counts against |
| --- | --- | --- |
| `source` | `*.sysml`, `*.kerml` | 256 sources, 8 MiB of model text |
| `archive` | `*.kpar` | 64 archives, 8 MiB of archives |
| `descriptor` | `.project.json` in the project folder | 8 MiB for the file |
| `trace` | `*.trace.json` | 8 MiB for the file |
| `binding` | `*.bind` | 8 MiB for the file |
| `catalog` | `catalog.json` in any folder | 8 MiB for the file |
| `viewState` | `.views.json` in the project folder (shared) | 8 MiB for the file |
| `palette` | `*.palette.json` (shared) | 8 MiB for the file |

Matching ignores ASCII case. The first rule that matches decides, in the
order above, with the two shared kinds last.

The rules are `intersect_sysml_host::project_files::file_rules()`. A Rust
client that holds no host calls `project_files(&file_rules(), &entries)` and
gets the same answer as the request.

## Names

A file is known as `file:///workspace/` and its path below the project
folder, each segment percent-encoded. An element's durable key covers that
name, so a trace lines up with a diagram only when both named the file this
way. `workspace_uri` is the one implementation.

## Archives in an analysis

`workspace/analyze` takes the project's archives as `archives`, each with the
name the host gave it and its bytes in base64.

- **A project without a descriptor can be an archive.** `roots` names the
  archives that are the project itself. What they use is resolved among the
  other archives, as a descriptor's usages are. A root that is not among
  `archives` is refused.
- **What the host found in the archives is `archiveProblems`** in the answer:
  rows of `severity`, `uri` and `message`. A usage the pack's standard
  library serves is a note; an index entry that names no top-level member of
  its file is an error. They do not change `clean`, which is about the model.
- **An archive that cannot be used is a refusal, not a row:** a usage that
  resolves to nothing, a version that does not satisfy its constraint, a
  checksum that does not match.
