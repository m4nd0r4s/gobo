// The Gobo extension: it starts `gobo-lsp` and hands it the files. No build step.
const fs = require('fs');
const path = require('path');
const vscode = require('vscode');
const { LanguageClient, TransportKind } = require('vscode-languageclient/node');

let client;

function serverCommand() {
  const configured = vscode.workspace.getConfiguration('gobo').get('server.path');
  if (configured) return configured;
  const exe = process.platform === 'win32' ? 'gobo-lsp.exe' : 'gobo-lsp';
  for (const folder of vscode.workspace.workspaceFolders || []) {
    for (const profile of ['editor', 'release', 'debug']) {
      const candidate = path.join(folder.uri.fsPath, 'target', profile, exe);
      if (fs.existsSync(candidate)) return candidate;
    }
  }
  return exe; // on the PATH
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

async function start(context) {
  const command = serverCommand();
  const serverOptions = { command, args: [], transport: TransportKind.stdio };
  const clientOptions = {
    documentSelector: [
      { scheme: 'file', language: 'gobo' },
      { scheme: 'file', language: 'goboi' },
    ],
    synchronize: {
      fileEvents: vscode.workspace.createFileSystemWatcher('**/*.{gobo,goboi}'),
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
