# Helix for VS Code

Highlighting for `.helix` files, and diagnostics, hover, completion and go-to-definition from
the language server built into Helix, `helix lsp` (ADR 0078). Not published; to try it:

```bash
cd editors/vscode && npm install          # the language client, vscode-languageclient
code --extensionDevelopmentPath="$PWD"    # a VS Code window with the extension loaded
```

The server is `helix lsp` from your `PATH`; set `helix.path` to use another `helix`.
