# tree-sitter-gobo

A [tree-sitter](https://tree-sitter.github.io) grammar for Gobo, for `.gobo` scripts and `.goboi`
interface files. It follows `crates/gobo-syntax` (the real lexer and parser), not the TextMate
grammar.

```
grammar.js        the grammar (items, types, statements, expressions, patterns)
src/scanner.c     external scanner: statement ends at newlines, contextual keywords
src/parser.c ...  GENERATED, committed so Nix and editors build without the tree-sitter CLI
queries/          highlights, locals, indents, folds, injections
test/corpus/      corpus tests (`tree-sitter test`)
```

Two things are not context-free, so the scanner handles them the way the real parser does:

- A statement ends at a newline. `-x`, `(a, b)` or `[1]` on the next line start a new statement
  instead of continuing the line above.
- `behaviour`, `component`, `coro`, `race`, `query<..>`, `res<..>()`, `e.get<C>()` and friends are
  keywords only where the parser's look-ahead says so; everywhere else they are plain names
  (`fn all(self)`, `let query = 1`).

## Regenerate and test

```sh
cd editors/tree-sitter-gobo
npx tree-sitter-cli generate   # grammar.js + scanner.c -> src/parser.c, grammar.json, node-types.json
npx tree-sitter-cli test       # test/corpus
npx tree-sitter-cli parse path/to/file.gobo
npx tree-sitter-cli highlight path/to/file.gobo
```

Commit the regenerated `src/` together with the grammar change.

## Neovim

Register the file types:

```lua
vim.filetype.add({ extension = { gobo = "gobo", goboi = "gobo" } })
```

### With nvim-treesitter (`main` branch)

```lua
vim.api.nvim_create_autocmd("User", {
  pattern = "TSUpdate",
  callback = function()
    require("nvim-treesitter.parsers").gobo = {
      install_info = {
        path = vim.fn.expand("~/dev/.personal/gobo/editors/tree-sitter-gobo"),
        queries = "queries",
      },
    }
  end,
})
```

Then `:TSInstall gobo`, and `vim.treesitter.start()` from a `FileType gobo` autocmd.

### With nvim-treesitter (`master` branch)

```lua
local parsers = require("nvim-treesitter.parsers").get_parser_configs()
parsers.gobo = {
  install_info = {
    url = vim.fn.expand("~/dev/.personal/gobo/editors/tree-sitter-gobo"),
    files = { "src/parser.c", "src/scanner.c" },
  },
  filetype = "gobo",
}
```

Then `:TSInstall gobo` and link the queries:
`ln -s ~/dev/.personal/gobo/editors/tree-sitter-gobo/queries ~/.config/nvim/queries/gobo`.

### Without nvim-treesitter

```sh
cd editors/tree-sitter-gobo
mkdir -p ~/.config/nvim/parser ~/.config/nvim/queries
cc -shared -fPIC -O2 -I src src/parser.c src/scanner.c -o ~/.config/nvim/parser/gobo.so
ln -sfn "$PWD/queries" ~/.config/nvim/queries/gobo
```

Neovim 0.10+ finds `parser/gobo.so` and `queries/gobo/*.scm` on its own; start highlighting with
`vim.treesitter.start()` in a `FileType gobo` autocmd. Folds:
`vim.wo.foldexpr = "v:lua.vim.treesitter.foldexpr()"`. `queries/indents.scm` is read by
nvim-treesitter's indent module.

## Nix

`src/parser.c` and `src/scanner.c` are committed, so a plain C build is enough:

```nix
pkgs.tree-sitter.buildGrammar {
  language = "gobo";
  version = "0.1.0";
  src = ./editors/tree-sitter-gobo;
}
```

## Notes

- Doc comments (`///`) are their own node, `doc_comment`; the injection query treats them as
  Markdown. Gobo has no block comments.
- A word is a keyword only where a keyword can appear, so keywords used as names in places where
  the real parser would reject them (`let in = 1`) are accepted.
- The grammar accepts a few things the compiler rejects later (a lower-case struct literal name,
  `a < b < c`): those are diagnostics, not syntax.
