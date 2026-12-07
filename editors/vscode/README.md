# Gobo for VS Code

Syntax highlighting (a TextMate grammar) and the `gobo-lsp` language server: diagnostics with quick fixes,
completion, hover, signature help, go to definition, references, rename, outline, inlay hints, code lenses,
semantic tokens and formatting. The features are described in `docs/guide/editor.md`.

## Build and run it by hand

```sh
# 1. the server (from the repository root)
cargo build --profile editor -p gobo-lsp          # -> target/editor/gobo-lsp

# 2. the extension (only vscode-languageclient is fetched; there is no compile step)
cd editors/vscode
npm install

# 3. a VS Code window with the extension loaded, on the example scripts
code --extensionDevelopmentPath="$PWD" ../../crates/gobo-lsp/tests/examples
```

Open `guard.gobo`: the outline lists the behaviour, hovering `sight` shows the Details line, `Ctrl+Space`
after `self.` lists the fields. The server is found in `target/editor/`, `target/release/` or
`target/debug/` of the opened folder, or on the `PATH`; set `gobo.server.path` to use another.

To make an installable file: `npx vsce package` (creates `gobo-0.0.1.vsix`; install it with
`code --install-extension gobo-0.0.1.vsix`). Publishing is not set up.

`node check.js` validates the extension's files and that the grammar knows every keyword of the lexer; it
needs no `npm install` and runs in `scripts/ci.sh`.
