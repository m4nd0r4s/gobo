// The Gobo extension: it starts `gobo-lsp` and hands it the files. No build step.
const fs = require('fs');
const path = require('path');
const vscode = require('vscode');
const { LanguageClient, TransportKind } = require('vscode-languageclient/node');

let client;

// Where to look for a binary built in this repo: every workspace folder and its parents
// (so opening `examples/debug` still finds the repo's `target/`), then the repo the
// extension itself lives in (`editors/vscode` -> repo root).
function searchRoots() {
  const roots = [];
  const add = (dir) => {
    while (dir && !roots.includes(dir)) {
      roots.push(dir);
      const up = path.dirname(dir);
      if (up === dir) break;
      dir = up;
    }
  };
  for (const folder of vscode.workspace.workspaceFolders || []) add(folder.uri.fsPath);
  add(path.resolve(__dirname, '..', '..'));
  return roots;
}

function findBinary(name, profiles) {
  const exe = process.platform === 'win32' ? `${name}.exe` : name;
  for (const root of searchRoots()) {
    for (const profile of profiles) {
      const candidate = path.join(root, 'target', profile, exe);
      if (fs.existsSync(candidate)) return candidate;
    }
  }
  return exe; // on the PATH
}

function serverCommand() {
  const configured = vscode.workspace.getConfiguration('gobo').get('server.path');
  if (configured) return configured;
  return findBinary('gobo-lsp', ['editor', 'release', 'debug']);
}

function settings() {
  const c = vscode.workspace.getConfiguration('gobo');
  return {
    renameAddsWas: c.get('rename.addWas'),
    assetsRoot: c.get('assetsRoot') || undefined,
    hints: {
      types: c.get('hints.types'),
      parameters: c.get('hints.parameters'),
      mutation: c.get('hints.mutation'),
      suspends: c.get('hints.suspends'),
    },
  };
}

// the `gobo` executable: `gobo dap` is the debug adapter for launch, `gobo test` runs tests
function cliCommand() {
  const configured = vscode.workspace.getConfiguration('gobo').get('cli.path');
  if (configured) return configured;
  return findBinary('gobo', ['release', 'debug', 'editor']);
}

async function start(context) {
  const command = serverCommand();
  const serverOptions = { command, args: [], transport: TransportKind.stdio };
  const clientOptions = {
    documentSelector: [
      { scheme: 'file', language: 'gobo' },
      { scheme: 'file', language: 'goboi' },
    ],
    synchronize: {
      fileEvents: vscode.workspace.createFileSystemWatcher('**/{*.gobo,*.goboi,gobo.toml}'),
    },
    initializationOptions: settings(),
  };
  client = new LanguageClient('gobo', 'Gobo language server', serverOptions, clientOptions);
  context.subscriptions.push(client);
  try {
    await client.start();
  } catch (e) {
    vscode.window.showErrorMessage(
      `Could not start ${command}: ${e.message}. Build it with "cargo build --profile editor -p gobo-lsp" or set gobo.server.path.`
    );
  }
}

async function activate(context) {
  context.subscriptions.push(
    vscode.commands.registerCommand('gobo.restartServer', async () => {
      if (client) await client.stop();
      await start(context);
    }),
    // the code lenses above a coroutine: the policy and the live tasks
    vscode.commands.registerCommand('gobo.reloadPolicy', (behaviour, name) => {
      vscode.window.showInformationMessage(
        `${behaviour}.${name}: add @reload(restart), @reload(finish) or @reload(abort) above it to choose what a hot reload does with a live task.`
      );
    }),
    vscode.commands.registerCommand('gobo.showTasks', async (behaviour, name) => {
      if (!client) return;
      const stats = await client.sendRequest('gobo/stats');
      const tasks = ((stats.tasks || {}).tasks || []).filter(
        (t) => t.behaviour === behaviour && t.root === name
      );
      const items = tasks.map((t) => ({
        label: `${t.entity || t.behaviour}`,
        description: t.paused ? 'paused' : t.waiting,
        detail: t.stack.map((f) => `${f.function}:${f.line}`).join(' < '),
      }));
      vscode.window.showQuickPick(items, { title: `${behaviour}.${name}: ${tasks.length} tasks` });
    }),
    // the lenses above a test: run it in a terminal, or debug it (launch through `gobo dap`)
    vscode.commands.registerCommand('gobo.runTest', (uri, name) => {
      const file = vscode.Uri.parse(uri).fsPath;
      const term = vscode.window.createTerminal('Gobo test');
      term.show();
      term.sendText(`${JSON.stringify(cliCommand())} test ${JSON.stringify(file)} ${JSON.stringify(name)}`);
    }),
    vscode.commands.registerCommand('gobo.debugTest', (uri, name) => {
      const file = vscode.Uri.parse(uri).fsPath;
      vscode.debug.startDebugging(vscode.workspace.getWorkspaceFolder(vscode.Uri.parse(uri)), {
        type: 'gobo',
        request: 'launch',
        name: `Gobo: debug ${name}`,
        program: file,
        test: name,
      });
    }),
    // launch: the stand-alone adapter (`gobo dap`); attach: the game's own debug port
    vscode.debug.registerDebugAdapterDescriptorFactory('gobo', {
      createDebugAdapterDescriptor(session) {
        const c = session.configuration;
        if (c.request === 'attach') {
          return new vscode.DebugAdapterServer(c.port || 4711, c.host || '127.0.0.1');
        }
        return new vscode.DebugAdapterExecutable(cliCommand(), ['dap']);
      },
    }),
    vscode.workspace.onDidChangeConfiguration((e) => {
      if (e.affectsConfiguration('gobo') && client) {
        client.sendNotification('workspace/didChangeConfiguration', { settings: { gobo: settings() } });
      }
    })
  );
  await start(context);
}

async function deactivate() {
  if (client) await client.stop();
}

module.exports = { activate, deactivate };
