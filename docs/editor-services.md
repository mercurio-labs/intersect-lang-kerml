# Resolved references and contextual completion

The shared `intersect-sysml-host::Host` dispatches `textDocument/definition` and
`textDocument/completion`. Native hosts and Rust/WASM consumers use the same
implementation; applications supply transport and presentation only.

## Diagnostics

Every diagnostic of an analysis says what it is about in fields (`phase`,
`code`, `feature`, `rule`, and for a name that did not resolve `name` and
`candidates`), so that no client takes its message apart. The engine's own
sentence stays in `message`. Beside it the host adds, in
`crates/intersect-sysml-host/src/explain.rs`:

- `explanation`: `{"message", "hint"?}`. What is wrong in the modeller's
  terms, and what to try. Code in either sentence is set between backticks.
- `follows`: `true` when the problem is only a consequence of another one: a
  name reported a second time by structural validation, or a lookup that
  cannot run until another name resolves. A client may show these less
  prominently, or leave them out while a problem that does not follow is
  shown. It must not hide every problem.
- `fixes`: `[{"title", "edits": [{"uri", "range", "newText"}]}]`, when one
  change to the source would settle the problem. Today that is a misspelt
  name with one likely correction, and only where the diagnostic covers
  exactly the name as written.

What is explained: the parser's three problems (`Syntax`, `TrailingInput`,
`Lexical`), with brace counts and the unfinished line before; a name that is
unknown, ambiguous or not yet looked up, with the import to add for a
standard library name and the nearest declared name for a misspelling; and a
name every state, action, part or item already has. Any other diagnostic keeps
the engine's wording without the element address in front.

Suggestions draw on the standard library's top-level packages and on the names
the project declares: those read from `def` and `package` declarations in the
source text, and those each source declared when the project last read
cleanly. A name from a reading that is no longer current can therefore be
suggested until the project reads cleanly again.

## While the text has an error

A reading with an error produces no model. An editor that is being typed in
has an error most of the time, so an analysis can say that it is an edit of
the one before, and the host then goes on answering from the last clean
reading.

- **The request says it is an edit.** `workspace/analyze` takes `continues`:
  true when the analysis is an edit of the project the host last read. An
  editor sends it with every analysis after the first of a project, and
  leaves it out when it opens another.
- **The answer says what it is made of.** `diagnostics` are the new
  reading's. `nodes` are the last clean reading's. `lastClean` is
  `{"revision", "changed"}`: the revision that reading had, and the sources
  whose text has changed since. It is null when the answer's model is its own
  reading's.
- **What the model is goes on being answered:** the outline, symbol search,
  inspection, views and their diagrams. A diagram's tools that change the
  model are off, and say why.
- **What the model computes waits.** `evaluation/*` and the `execution/*`
  requests that read the model are refused until a reading is clean: a value
  or a run would be of text that is no longer there.
- **A place in a changed source has no answer.** Hover and go to definition
  return null at a position in one. The outline of a changed source is the
  earlier one, with the ranges that text had.
- **Completion uses the text as it is now.**
- **Nothing is kept for an analysis that is not an edit:** one without
  `continues`, or one the host refuses. The host cannot tell one project from
  another, so a client that reuses it for another text leaves `continues`
  out.

The shared rule is in Intersect Views' `docs/architecture.md`, "A reading
with an error".

## Navigation

Text's construction parser retains exact active reference occurrences. The
frozen loader joins them with actual, uniquely resolved linker targets in
`FrozenLoad::navigation`. This is a per-load side table, not a spelling search
or an addition to the frozen snapshot encoding.

Definition requests require the current project revision and matching open
buffers. Responses are LSP location links with UTF-16 origin ranges and target
resource/ranges. Cross-file, dependency and prepared-library destinations use
their original source URIs. Unresolved, ambiguous, stale or source-less targets
do not produce invented locations. Navigation within prepared library source
references is not indexed by the project load; references from project source
to library declarations are supported. Target selection uses the declaration's
semantic range because a separate declaration-name span is not retained.

## Completion

Full-document synchronization remains independent of accepted analysis.
Completion reparses the current source buffers into an isolated store over the
prepared library. A unique cursor marker and at most four parser-verified probe
variants identify the actual reference owner, feature and qualified spelling.
Repairs cover missing statement terminators and balanced closing delimiters;
they are not general error recovery. Full-buffer probes preserve declarations
after the cursor. Prefix probes support unfinished tails, but can omit later
declarations when the full buffer cannot parse.

Declared names, short names and membership aliases seed bounded queries. Each
suggestion must resolve uniquely through the exact source-authored scope bound
to the parser-identified reference feature. Scope rules decide visibility,
imports, shadowing, inheritance, qualified traversal and target conformance;
there is no global-symbol fallback. Existing scope limitations, including import
filter conditions and some visibility/escaped-name cases, remain unchanged.
The list is then narrowed to what can be written at the cursor
(`crates/intersect-sysml-host/src/narrowing.rs`), from the text of the line
before the cursor:

- After a declaring keyword (`part `) only `def` is offered, and after
  `part def ` or `package ` nothing: the next word is a name the modeller
  makes up.
- At a reference (after `:`, `:>`, `:>>`, `import`, `specializes`, `subsets`,
  `redefines`, `typed by`, `defined by`) keywords are dropped and the names
  that resolved are kept. Where none resolved, as happens while the line
  being typed cannot be read, the names the project last declared are
  offered, and after two letters the standard library's, each with the
  import it needs in its `detail`. Such an item has `"resolves": false`, and
  the answer is `isIncomplete`. After `:` only types are offered; after
  `import` only packages.
- Where a new member can start, snippets sort first, then the keywords a
  member usually starts with, then the rest.

A name that resolved is never removed.

Names requiring quotes are inserted quoted; names with unsupported quote,
backslash or namespace-separator escapes are omitted.

Limits are 256 KiB for the edited buffer, 2 MiB/256 sources for the probe batch,
20 million shared parser work units across attempts, and 128 deterministic
spelling queries with 100,000 scope reads per query and the existing bounded
scope executor. Truncated spelling inventories set `isIncomplete`. Larger or
unsupported contexts retain lexical keywords/snippets; comments, strings and
unfinished quoted names offer no suggestions. Parsing and scope queries cannot
publish a model or change accepted navigation/revisions. Hosts discard replies
after cancellation, buffer/workspace changes or worker restart.

## Development dependency pairing

The editor API uses additions since the published `0.1.0-alpha.1` crates.
The [workspace manifest](../Cargo.toml) records the exact public Git revisions
for Text, Model and build-support. The standalone consumer manifests and locks
use the same source identities. When the editor APIs are available in a new
registry release, update the matching adapters and all maintained locks together.

## Verification

The IDE quick tier covers lexical behavior, versions, Unicode positions and
probe repairs. Pack-dependent milestone cases cover cross-file/library
navigation, stale rejection, contextual names, aliases, short/quoted names,
ambiguity, private imports, qualified names, inheritance, declarations after
the cursor and incomplete edits. Existing evaluation and source-command tests
remain independent regression checks. Run through `tools/test_report.py` with
`INTERSECT_IDE_TEST_PACK` naming a matching trusted pack. Browser and real-WASM
acceptance live in Mercurio.

## Outline, symbol search and the expression at a position

`textDocument/documentSymbol` returns the named elements one source declares
as the editor protocol's nested symbols: each has `children`, and a `kind`
worked out from its class (package, namespace, enumeration, interface, class
for a definition, property otherwise). An element whose container is in
another source is a root.

`workspace/symbol` takes `{revision, query}` and returns the project's named
elements whose name contains the query, whatever its case, each with `kind`,
`containerName` and `location`. Dependencies and the library are not searched.

`evaluation/sites` takes an optional `position`. With one it returns only the
sites there: the innermost expression at the position, or failing that the
expressions of the innermost element there, and of those its value alone when
it has just one. An editor does not choose among the sites itself.
