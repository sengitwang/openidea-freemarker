# FreeMarker for OpenIDEA

Editor support for the [FreeMarker](https://freemarker.apache.org/) template language (`.ftl`, `.ftlh`, `.ftl.html`) in [OpenIDEA](https://github.com/l0ng-ai/openidea), following the OpenIDEA plugin conventions (`plugin.toml` manifest + Rust/WASM component).

Repository: <https://github.com/sengitwang/openidea-freemarker> · Publisher: [`sengitwang`](https://github.com/sengitwang) · Plugin id: `sengitwang.freemarker`

## Features

- **File type**: detects `.ftl`, `.ftlh` and `.ftl.html` files (language id `freemarker`).
- **Syntax highlighting**: directives (`<#if>`, `<#list>`, `</#if>`, ...), interpolations (`${...}` / `#{...}`), `<#-- comments -->`, strings, numbers, `?built-ins`, variables, operators and punctuation.
- **Structure view**: macro, function, assign, include and import directives appear in the outline.
- **Folding**: directive blocks and multi-line comments fold.
- **Completion**: built-in directives and snippets after `<#`, built-ins after `?`, and keywords inside interpolations.
- **Hover docs**: hover over a directive (`<#if>`, `<#list>`, `<#macro>`, ...) or a built-in (`?size`, `?upper_case`, ...) to see a short description; hover over a macro call `<@name>` to see its `<#macro>` header.
- **Go to Declaration** (Ctrl+B): jumps from a macro call, variable reference or function name to its `<#macro>` / `<#function>` / `<#assign>` / `<#global>` / `<#local>` declaration in the same document.
- **Document highlights** (Ctrl+Shift+F7): highlights all whole-word occurrences of the identifier at the caret in the same document.
- **Formatting (Prettier style)**: a native port of `prettier-plugin-freemarker`, matching Prettier's output:
  - logical lines: lines longer than 80 columns are broken at spaces / between tags; multi-line `<@macro ... />` calls are joined into one line when they end with `/>`;
  - indentation by nesting: FTL blocks (`<#if>`, `<#list>`, `<#macro>`, `<#function>`, `<#switch>`, `<#attempt>`, `<#compress>`, `<#escape>`, block-form `<#assign>`/`<#local>`/`<#global>`), HTML tags, JSON `{}`/`[]` and `<@macro>`…`</@macro>`; `<#else>` / `<#elseif>` / `<#case>` / `<#default>` / `<#recover>` align with their block; leading closing tags dedent;
  - inline blocks stay on one line without changing depth (`<#if ...>...</#if>`, `<#assign ...>...</#assign>`, `<tag>...</tag>`, `<@macro>...</@macro>`, `<@macro .../>`); inline tags `span, b, i, em, strong, small, label, a` keep opening/closing on one line;
  - honors the editor's formatter indent options (the language definition sets 4-space indentation by default); output uses `\n` line endings like Prettier.
  - Whole file (Reformat Code) or the selected lines (selection uses the nesting state of the lines above it).

### 0.2.0 additions

- **Diagnostics (squiggles)**: unclosed or mismatched directive blocks, stray `</#...>`, `<#else>`/`<#case>` outside their block, unterminated `${...}`, unknown directives/built-ins (with "did you mean" suggestions) and duplicate macro/function declarations.
- **Quick fixes (Alt+Enter)**: insert the missing closing tag, remove a stray closing tag, close an interpolation, or apply a spelling suggestion.
- **Context-aware completion**: candidates are filtered by prefix and context (`</#` only closes blocks, branches only inside `if`/`switch`); interpolation completion includes declared variables. `signature-help` shows parameters for `?builtin(...)` and `<@macro ...>`.
- **Ctrl+W selection ranges**: word → interpolation/tag → directive block → HTML element.
- **Embedded languages**: `<script>` and `<style>` bodies are injected as JavaScript/CSS for highlighting.
- **Inlay hints**: loop variables show their source list; positional macro arguments show the formal parameter name.
- **Formatting refinements**: 2-space and 4-space presets (default 4), `<pre>`/`<textarea>` whitespace preserved verbatim, and selection-only formatting for documents over 256 KiB.

### 0.3.0 additions

- **Cross-file navigation** (needs the `project.read` capability, requested on install):
  - Go to Declaration from `<@ns.macroName>` / `${ns.var}` jumps into the template imported by `<#import "lib.ftl" as ns>`;
  - Clickable template paths inside `<#include>` / `<#import>` / `<#namespace>` literals (Ctrl+click or the document-links underline);
  - Hover over `ns.macroName` shows the macro header from the imported template;
  - Completion of project template paths inside include/import strings, and of the macros/functions of an imported namespace after `ns.`.
- **Semantic tokens**: the lexer's tokens are exported as LSP semantic tokens (keywords, strings, numbers, comments, variables, built-in functions, operators), so themes that support semantic highlighting render built-ins and directive syntax more precisely than TextMate alone.
- **More diagnostics**:
  - a macro/function declared but never used in the document (`unused-declaration`);
  - `?eval` / `?new` / `?interpret` flagged as an injection risk (`unsafe-builtin`);
  - `<#assign>` inside a macro/function suggests `<#local>` with a one-click quick fix (`assign-in-macro`).
- **End-tag inlay hints**: a closing `</#if>` / `</#list>` deep in nesting shows a hint naming its matching opening directive.

No language server is needed for any of these. FreeMarker has no LSP in OpenIDEA. Reformat Code uses the plugin formatter only after you pick it in **Settings › Editor › Code Style › Formatter › Plugin Formatters: freemarker → FreeMarker**; otherwise (Automatic) the IDE tries the language server and shows its "No language server available" hint. Cross-file navigation is provided natively through the `project.read` capability described below.

### 0.4.0 additions

- **Rename (Ctrl+R / Shift+F6, plugin API 1.21)**:
  - a macro, function or assignment declared in the document — renames every whole-word occurrence in the document;
  - an import alias — renames the `<#import ... as alias>` directive and every `alias.` member use;
  - a namespace member `ns.macroName` — renames the declaration and its call sites inside the imported template, plus every `ns.member` use in the importing document (other importers of the same library are not touched yet).
- **File actions**: on a `<#macro name ...>` header, "提取宏到独立文件" creates `macros/<name>.ftl` with the block and replaces it with `<#import "macros/<name>.ftl">` — an alias-less import merges into the current namespace, so every `<@name>` call site keeps working unchanged.
- **More diagnostics**: calls to undefined macros (with "did you mean" suggestions), unknown namespaces `<@ns.name>`, macro calls with missing required or unknown parameters, and unused `<#import>` aliases (quick fix removes the directive). Macros defined in `<#include>`d templates are correctly treated as known (include shares the namespace).
- **Diagnostic suppression**: a `<#-- freemarker-ignore -->` comment suppresses the problems of its own line and the next one.
- **Configurable formatter line width**: Settings › Plugins › FreeMarker › 格式化行宽 (`printWidth`, 40–200, default 80 = Prettier's default).
- **New snippets**: `<#compress>`, `<#attempt>`/`<#recover>`, `<#escape>`, `<#items>`, `<#sep>`, `<#nested>`, `<#global>`, `<#local>`.

## Installation

- From the OpenIDEA plugin marketplace: **Settings › Plugins › Marketplace**, search **FreeMarker**, install.
- Or download the `.oiplugin` from the [Releases](https://github.com/sengitwang/openidea-freemarker/releases) page and use **Settings › Plugins › gear menu › Install from plugin package file…**.

## Requirements

- OpenIDEA with plugin API `^1.24` (0.4.1 is compiled with the 1.24 SDK; rename needs 1.21 and formatting settings need the settings API). The 0.4.0 build targeted API 1.25 and could not be installed on 1.24-era IDEs — use 0.4.1 on those.
- For building: Rust via rustup, with the `wasm32-wasip2` target.

## Install the plugin tool (once)

```sh
cargo install --locked --git https://github.com/l0ng-ai/openidea --tag v0.1.50 ide-host --bin openidea-plugin
```

## Build, test and load

```sh
cargo test                 # unit tests against the SDK MockHost
openidea-plugin build      # -> dist/plugin.wasm + validation
openidea-plugin link       # link this folder into OpenIDEA for development
```

Then open **Settings › Plugins**, find **FreeMarker** under "Linked for development", accept its permissions (it asks for none), and reload the plugin after each rebuild.

To package for release:

```sh
openidea-plugin pack . --key <path-to-your-private-key> --publisher sengitwang
```

Keep the signing key outside this repository.

## Permissions

Since 0.3.0 the plugin requests `project.read`: reading templates in the open project is what powers cross-file Go to Declaration, template-path completion and clickable `<#import>`/`<#include>` paths. It does not write files, run processes or access the network. OpenIDEA asks for this permission once at install/upgrade time.

## Technical details

Highlighting, structure and folding come from a hand-written lexer exported as the `syntax-provider` (world `plugin-syntax`). Completion and Go to Declaration are exported via `providers`; hover documentation via `hover-provider`; document highlights and formatting via `language-features` (API 1.4). File detection, block comments and indentation are declared in `languages/freemarker.toml`. All offsets are UTF-8 byte offsets as required by the plugin API. Documents larger than 256 KiB skip syntax analysis to keep editing responsive.

## License

MIT
