// `node check.js`: the extension's files are valid and its grammar knows the language's keywords.
// Used by scripts/ci.sh; it needs no `npm install`.
const fs = require('fs');
const path = require('path');
const { execFileSync } = require('child_process');

const here = __dirname;
const read = (p) => fs.readFileSync(path.join(here, p), 'utf8');
let failed = false;
const fail = (m) => {
  console.error('FAIL: ' + m);
  failed = true;
};

for (const f of ['package.json', 'language-configuration.json', 'syntaxes/gobo.tmLanguage.json']) {
  try {
    JSON.parse(read(f));
  } catch (e) {
    fail(`${f}: ${e.message}`);
  }
}
try {
  execFileSync(process.execPath, ['--check', path.join(here, 'extension.js')]);
} catch (e) {
  fail('extension.js does not parse');
}

const pkg = JSON.parse(read('package.json'));
for (const g of pkg.contributes.grammars) {
  if (!fs.existsSync(path.join(here, g.path))) fail(`missing grammar ${g.path}`);
}
if (!fs.existsSync(path.join(here, pkg.main))) fail('missing main');

// every keyword the lexer knows must be in the grammar
const lexer = fs.readFileSync(path.join(here, '../../crates/gobo-syntax/src/lexer.rs'), 'utf8');
const body = lexer.slice(lexer.indexOf('fn keyword'));
const words = [...body.slice(0, body.indexOf('\n}\n')).matchAll(/"([a-z_]+)"\s*=>/g)].map((m) => m[1]);
const grammar = read('syntaxes/gobo.tmLanguage.json');
for (const w of words) {
  if (!new RegExp(`\\b${w}\\b`).test(grammar)) fail(`the grammar does not mention the keyword \`${w}\``);
}
for (const w of ['behaviour', 'coro', 'race', 'on', 'requires', 'component', 'system']) {
  if (!grammar.includes(w)) fail(`the grammar does not mention \`${w}\``);
}
if (words.length < 20) fail(`found only ${words.length} keywords in the lexer`);

// the multi-file example (L4d): a script root with a marker and files that `use` each other
const proj = path.join(here, 'examples/project');
const gobos = [];
(function walk(d) {
  for (const e of fs.readdirSync(d, { withFileTypes: true })) {
    if (e.name.startsWith('.')) continue;
    if (e.isDirectory()) walk(path.join(d, e.name));
    else if (e.name.endsWith('.gobo')) gobos.push(path.join(d, e.name));
  }
})(proj);
if (!fs.existsSync(path.join(proj, 'gobo.toml'))) fail('examples/project has no gobo.toml');
if (gobos.length < 3) fail('examples/project should have at least three .gobo files');
if (!gobos.some((f) => /^use [a-z_:]+(::\{|::\*|::[A-Z])/m.test(fs.readFileSync(f, 'utf8')))) {
  fail('examples/project does not use `use`');
}
// and it compiles and its tests pass, when a built `gobo` is around (ci builds target/editor)
for (const bin of ['target/editor/gobo', 'target/release/gobo', 'target/debug/gobo']) {
  const exe = path.join(here, '../..', bin);
  if (!fs.existsSync(exe)) continue;
  try {
    const out = execFileSync(exe, ['test', proj], { encoding: 'utf8' });
    if (!/test result: ok/.test(out)) fail('gobo test examples/project: ' + out);
    execFileSync(exe, ['check', proj]);
  } catch (e) {
    fail('examples/project: ' + (e.stdout || e.message));
  }
  break;
}

if (failed) process.exit(1);
console.log(`ok: the VS Code extension files are valid (${words.length} keywords checked)`);
