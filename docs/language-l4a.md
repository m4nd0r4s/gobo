# Gobo L4a: editor intelligence (report)

L4a is the language server and the editor-facing tooling: `gobo-lsp` (diagnostics, quick fixes, completion,
hover, signature help, definition, references, rename, outline, inlay hints, semantic tokens, formatting, code
lenses, the task view), analysis that works on half-written code, the type-table leftovers (`gobo-i2v.38`),
a VS Code extension, and the tests. Guide: [guide/editor.md](guide/editor.md). What changed in the proposal is in
*Deviations (L4a)* at the end of [language-proposal.md](language-proposal.md).

## 1. What was built

| Piece | Where |
|---|---|
| **Incremental re-parse** over the lossless tree: the root's children are the items; an edit re-parses the items it touches plus one unchanged item on each side as context, checks that the parser *resynchronised* (same nodes, same text, same shape, strings and interpolations balanced), and splices the new entries into the flat array (the entries after the edit move by two integers). Anything unusual falls back to a full parse; the result is always **identical** to `parse_module` | `gobo-syntax/src/incremental.rs`, `green.rs` (`spliced`) |
| **`Parsed`** keeps the lexer's and the parser's diagnostics apart from lowering's, and per top-level item the number of parser diagnostics emitted before it, so diagnostics are attributed to the item that emitted them (a diagnostic names the *next* token) | `gobo-syntax/src/lib.rs`, `parser.rs` |
| **Fix-its in the compiler**: `Diagnostic.fixes` (title + edits). Did you mean (9 sites), call it (`time::dt` -> `time::dt()`), `as float` / `as int` / `2` -> `2.0`, the missing `match` arm (`Mood::Hiding => fail("not handled")`), `requires Transform`, `let` -> `var`. Related locations are `labels`: `E0230` lists the call chain hop by hop, a type mismatch has *expected `float` because of this type annotation / return type* | `gobo-core/src/check.rs`, `check/pat.rs`, `ecs.rs`, `coro.rs` |
| **`gobo_core::analysis`**: the check that keeps going. Runs every stage (parse, sugar, ECS desugar, check, `may_yield`) on whatever the parser recovered, returns every diagnostic in source order, the **partial HIR** and a **type trace** (the type of every expression and every local of the user's code; the prelude and interface are not traced) | `gobo-core/src/analysis.rs`, `check.rs` (`check_traced`, `Trace`) |
| **Tolerant type table** (`type_table_tolerant`): the declarations that checked are in it, a declaration with an error inside is left out, the diagnostics say why. The strict `type_table` is unchanged | `gobo-core/src/analysis.rs` |
| **`.38` leftovers**: packed `Vec2`/`Vec4`/`Quat`/`Color` were already builtin in the table, in every position (list, option, map, tuple) -> tested, no change needed; **new**: the Euler form of `Quat` (`quat_from_euler_deg`, `quat_to_euler_deg`, `Value::quat_euler_deg()`, and `Euler(0, 90, 0)` readable in `.data.ron`; Bevy's `YXZ` order, degrees, the pole is handled) | `gobo-core/src/schema.rs` |
| **`gobo-lsp`** (no dependency beyond the core: its own JSON, framing, line index): `Workspace` (documents, interfaces, asset provider, analysis cache) is the in-process API; `Server::handle` is the same as messages; `gobo-lsp` and `gobo lsp` run it over stdio | `crates/gobo-lsp/` |
| **VS Code extension** (TextMate grammar, language configuration, client launch, three commands) | `editors/vscode/` |

The feature list with what each shows is in the guide. Message coverage: `initialize`, `didOpen`/`didChange`
(incremental)/`didClose`, `publishDiagnostics`, `hover`, `completion`, `signatureHelp`, `definition`,
`references`, `documentHighlight`, `prepareRename`/`rename`, `documentSymbol`, `workspace/symbol`, `codeAction`,
`codeLens`, `inlayHint`, `semanticTokens/full` and `/full/delta`, `formatting`, `workspace/didChangeWatchedFiles`,
`didChangeWorkspaceFolders`, `didChangeConfiguration`; custom: `gobo/coroutines`, `gobo/taskView`,
`gobo/setInterface`, `gobo/stats`.

## 2. Design decisions

* **No `gobo-analysis` crate, no `salsa`.** The analysis is `gobo_core::analysis` plus the name index in
  `gobo-lsp`; the Studio links `gobo-lsp` (`Workspace`) directly. Incrementality is at the *parse*: the check
  of a whole 2,000-line file costs 3 ms (§3), so a query database would add machinery for no visible gain.
  The proposal's open question 3 stays closed: hand-rolled flat tree, no `rowan`.
* **Names are resolved on the original AST** (before the ECS and coroutine desugaring, so spans are the
  author's), with the checker's type trace for the one thing a scope walk cannot know: the type of the receiver
  in `x.field` / `x.method()`. Every identifier is checked against the source text at its span, so synthetic
  nodes of the desugaring never produce a definition or a reference.
* **Half-written code.** Completion after `x.` inserts a placeholder identifier and re-analyses; if the file
  still does not parse around the cursor it follows the written chain `a.b.c` through the declared types of
  the names in scope. The outline is built from the AST, not from the checker.
* **One analysis per batch.** The stdio loop reads every message already waiting, applies the edits, then
  analyses once.
* **Panics do not kill the server**: every request runs under `catch_unwind`; the binary should be built in
  the `editor` profile (`panic = "unwind"`; the release profile aborts).
* **Interfaces.** The checker takes one interface text: the project's `.goboi` files are merged (open
  documents replace their file; the host can register more in memory) and a definition in the merge is mapped
  back to its file.
* **Lints are the editor's**, not the compiler's (`W0xxx`, only shown when the file compiles); the compiler
  keeps `E0xxx`. The proposal's `G0xxx` naming was not adopted.

## 3. Numbers

Release build, Apple silicon. `cargo test -p gobo-lsp --release --test latency -- --nocapture`.

| | |
|---|---|
| **keystroke -> diagnostics, 2,040 lines (42 KB), 68 behaviours + 68 structs + 68 functions** | **median 3.6 ms, p95 3.7 ms, max 4.1 ms** over 200 edits (budget 50 ms; B7) |
| open + first analysis of that file | 4.6 ms |
| parse (tree and lowering) of that file: full / after a one-character edit | 1.1 ms / 0.85 ms (617 bytes of text re-parsed, the rest spliced) |
| hover / completion (scope) / completion after a dot (re-analyses) | 0.03 ms / 0.3 ms / 3.8 ms |
| semantic tokens (full) / document symbols / inlay hints (whole file) | 0.7 ms / 2.1 ms / 0.5 ms |

**Honest reading of the incremental parse.** It is *correct* (it equals a full parse on 126,000 fuzzed edits) and it re-parses 617 of 42,373 bytes, but it saves only about 20% of the parse step: the whole tree is still lowered to the AST (`gobo-i2v.68`), and that, with the check (about 1.5 ms), is what a keystroke costs. The budget is met by a factor of 13 without it; its value today is that the tree, the diagnostics and the item boundaries are patched, not rebuilt, and that it is the base for lowering item by item when files get large. A run under load (the CI gate compiling Bevy next to it) measured p50 3.6 ms, p95 4.9 ms, max 5.2 ms.

Test counts: syntax 4 incremental tests (the fuzz compares tree dump, AST, diagnostics, item marks of
`reparse` against `parse_module` for every edit: **126,000 edits** across seeds in this session, including
snippets that open strings and braces, cut multi-byte characters and edit interface files); core 11 analysis
tests, 4 packed/Euler tests, the existing pipeline fuzz now also runs `analyze` (80,000 mutated and random
inputs, no panic); gobo-lsp 27 protocol tests (every feature), 3 golden tests over the five guide examples
(15 files in `tests/golden/`; `GOBO_BLESS=1` rewrites them), 3 robustness tests (random edits through the
protocol with every feature asked at a random position after every edit, and the incremental diagnostics
compared with a fresh server's: **63,000 edits** in this session), the stdio test (the real binary over pipes),
the latency test. Two libFuzzer targets were added (`reparse`, `lsp`).

## 4. How to use it in VS Code

Exact steps are in [guide/editor.md](guide/editor.md) and `editors/vscode/README.md`:

```sh
cargo build --profile editor -p gobo-lsp
cd editors/vscode && npm install
code --extensionDevelopmentPath="$PWD" ../../crates/gobo-lsp/tests/examples
```

**What was verified and what was not.** The server was driven by `vscode-jsonrpc` (the library under
`vscode-languageclient`) over real pipes: handshake, diagnostics, hover, completion, tokens, shutdown, exit 0.
`vsce package` builds a `.vsix` from `editors/vscode/`. VS Code itself is not installed on this machine, so
the extension was **not run inside VS Code** in this session: the first manual run is the real check
(the commands and the grammar are the parts most likely to need a touch).

## 5. The Studio's minimum (S11 and S12)

**S11 "Script integration I"** (the `.gobo` kind, the script editor with highlight and diagnostics from the
analysis, the type table -> Details, exports in scenes, `@was` scene migration, hot reload hook): **the Gobo
side of the script editor is delivered.** Highlighting (semantic tokens with deltas and a TextMate grammar),
live diagnostics on half-written code at 3.6 ms, completion with host API from `.goboi` files, hover with the
Details line, go to definition, references, rename with `@was`, outline, format on save, a type table that
survives syntax errors, the Euler `Quat` for Details. What the Studio still has to do and Gobo does not:
the text widget, the glue that owns a `Workspace` and feeds it the asset database and the generated
interfaces (`prism_gobo`), patching scene files when a rename adds `@was` (the server adds the attribute; it
does not edit scenes), `@editor` hooks in the Edit World (`.46`) and `use asset` as a language feature
(`.47`: the parser does not accept `use asset "..." as name` yet, only the path completion exists).

**S12 "Script integration II"** (reload report, debugger UI, REPL console, test runner, extension host):
**only its editor side is delivered**: the coroutine list with `@reload` policy and resume points
(`gobo/coroutines`), the live task schema (`gobo/taskView`) turned into "waiting at line N" hints and lenses,
and the reload-policy lens. The debugger itself (DAP, breakpoints, stepping, threads), the REPL against a
running VM and the test runner panel are L4b; `gobo test` and the reload report (`ReloadReport`) already
exist headless.

So: **Gobo now meets the Studio's minimum for S11's script editor; S12 needs L4b and the Studio's
UI.**

## 6. Not done, and why

| Item | Why | Where |
|---|---|---|
| `use asset "..." as name` in the language (typed asset schemas) | needs Prism's asset schemas | `.47`; completion of the path exists |
| rename patching scene files | scenes belong to the Studio | follow-up |
| code actions *wrap in `race`*, *implement a trait*, *add `export`* | not needed for the minimum | follow-up |
| folding ranges, document links | the client's bracket/indent folding is fine | follow-up |
| capability errors (`studio` not granted), shadowing lint | no capability model yet | L5 |
| cross-file navigation | scripts do not import each other (only host modules) | when modules exist |
| the checker does not check **uninstantiated generic bodies** | shape-monomorphization checks instances only (so no error, hover or hint inside a generic function nobody calls) | L1b design |
| a diagnostics push per edit batch, not per file dependency | one file at a time is enough at 4 ms | |
| the extension in a real VS Code window | not installed here | first manual run |
| hover/definition for names inside **desugared** constructs that have no source token (`wait_until(\|\| ..)` bodies rewritten, `tween` places) | the index only trusts identifiers written at their span | follow-up |

## 7. Beads

Closed: `gobo-i2v.5` (L4a), `.58` (language-server work from L3), `.38` (tolerant table, packed types, Euler
`Quat`). Follow-ups are under `gobo-i2v` with the label `l4a-followup`: `bd list --label l4a-followup`.
