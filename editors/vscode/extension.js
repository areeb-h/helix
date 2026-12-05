// The Helix extension: the grammar highlights; everything else is `helix lsp` (ADR 0078),
// run over stdio as the language server for every `.helix` file.
const vscode = require("vscode");
const { LanguageClient } = require("vscode-languageclient/node");

let client;

function activate(context) {
  const command = vscode.workspace.getConfiguration("helix").get("path") || "helix";
  const server = { command, args: ["lsp"] };
  client = new LanguageClient(
    "helix",
    "Helix",
    { run: server, debug: server },
    { documentSelector: [{ scheme: "file", language: "helix" }, { scheme: "untitled", language: "helix" }] },
  );
  context.subscriptions.push({ dispose: () => client && client.stop() });
  return client.start().catch((e) => {
    vscode.window.showErrorMessage(`Helix: could not start \`${command} lsp\` (${e.message}). Set helix.path to the helix executable.`);
  });
}

function deactivate() {
  return client ? client.stop() : undefined;
}

module.exports = { activate, deactivate };
