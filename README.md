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

### 0.5.0 additions

- **Cross-file completion fixes**: `${ns.` and `${ns.bo` now merge imported-namespace members with local keywords/variables instead of being swallowed by `if items.is_empty()`; template-path completion raises the file cap from 50 to 400 per glob and normalises `..` segments.
- **Large templates**: syntax ceiling raised to 2 MiB (1 MiB for interactive providers); oversized documents still receive prefix highlighting, structure and folding instead of silently losing all analysis, and selection-only formatting is capped at 2 MiB.
- **Language coverage & performance**: FreeMarker 2.3.32 directives (`escape`, `noparse`, `visit`, `recurse`, `fallback`, `items`, `sep`, …) and built-ins (`sort_by`, `group_by`, `unique`, `take`, `drop`, `sum`, `then`, `switch`, `iso_utc`, `keep_after`, …); `-` is no longer treated as an identifier character; one content-addressed parse cache (8-slot LRU) is shared by highlighting/structure/diagnostics/completion/inlay hints, and included templates are read once per diagnostics pass.
- **API 1.26 features**: multi-variant inline ghost text (Show Next/Previous Inline Proposal), rendered `<#-- ... -->` documentation comments, gutter line markers (imports → template, declarations → first call), reference code lenses above `<#macro>`/`<#function>`, deferred `resolve_code_action` for deleting unused declarations, and theme-aware `set_font_labels` closing-tag labels.
- **Formatter settings**: `printWidth`, `indentSize` and `blankLinesAfterMacro` under Settings › Plugins › FreeMarker.

### 0.2.0 additions

- **Diagnostics (squiggles)**: unclosed or mismatched directive blocks, stray `</#...>`, `<#else>`/`<#case>` outside their block, unterminated `${...}`, unknown directives/built-ins (with "did you mean" suggestions) and duplicate macro/function declarations.
- **Quick fixes (Alt+Enter)**: insert the missing closing tag, remove a stray closing tag, close an interpolation, or apply a spelling suggestion.
- **Context-aware completion**: candidates are filtered by prefix and context (`</#` only closes blocks, branches only inside `if`/`switch`); interpolation completion includes declared variables. `signature-help` shows parameters for `?builtin(...)` and `<@macro ...>`.
- **Ctrl+W selection ranges**: word → interpolation/tag → directive block → HTML element.
- **Embedded languages**: `<script>` and `<style>` bodies are injected as JavaScript/CSS for highlighting.
- **Inlay hints**: loop variables show their source list; positional macro arguments show the formal parameter name.
- **Formatting refinements**: 2-space and 4-space presets (default 4), `<pre>`/`<textarea>` whitespace preserved verbatim, and selection-only formatting for documents over 2 MiB.

No language server is needed for any of these. FreeMarker has no LSP in OpenIDEA. Reformat Code uses the plugin formatter only after you pick it in **Settings › Editor › Code Style › Formatter › Plugin Formatters: freemarker → FreeMarker**; otherwise (Automatic) the IDE tries the language server and shows its "No language server available" hint. Rename and cross-file Find Usages are still LSP-only operations; the plugin API has no provider for them.

## Installation

- From the OpenIDEA plugin marketplace: **Settings › Plugins › Marketplace**, search **FreeMarker**, install.
- Or download the `.oiplugin` from the [Releases](https://github.com/sengitwang/openidea-freemarker/releases) page and use **Settings › Plugins › gear menu › Install from plugin package file…**.

## Requirements

- OpenIDEA with plugin API `^1.26` (SDK v0.1.63).
- For building: Rust via rustup, with the `wasm32-wasip2` target.

## Install the plugin tool (once)

```sh
cargo install --locked --git https://github.com/l0ng-ai/openidea --tag v0.1.63 ide-host --bin openidea-plugin
```

## Build, test and load

```sh
cargo test                 # unit tests against the SDK MockHost
openidea-plugin build      # -> dist/plugin.wasm + validation
openidea-plugin link       # link this folder into OpenIDEA for development
```

Then open **Settings › Plugins**, find **FreeMarker** under "Linked for development", accept its `project.read` permission (used for cross-file navigation, completion and diagnostics), and reload the plugin after each rebuild.

To package for release:

```sh
openidea-plugin pack . --key <path-to-your-private-key> --publisher sengitwang
```

Keep the signing key outside this repository.

## Permissions

`project.read` (required) — reads `<#import>`/`<#include>` templates in the open project for cross-file navigation, diagnostics and namespace-member completion. No process, write or network capabilities.

## Technical details

The Rust source is split into focused modules under `src/`: `model` (constants and data types), `cache` (content-addressed 8-slot LRU parse cache), `syntax` (lexer, structure, folding), `plugin` (activation and font inline labels), `diagnostics`, `providers` (completion, inline suggestions, code actions, hover, rendered docs), `features` (inlay hints, injections, formatting/lenses/document links), `formatter`, `crossfile` (path resolution, rename helpers) and `navigation` (rename, file actions, hints, semantic tokens).

Highlighting, structure and folding come from a hand-written lexer exported as the `syntax-provider`. Completion, inline suggestions, code actions, line markers and Go to Declaration are exported via `providers`, `completion-list` and `inline-suggestions`; hover and rendered docs via `hover-provider` and `rendered-doc`; document highlights, formatting and code lenses via `language-features`. File detection, block comments and indentation are declared in `languages/freemarker.toml`. All offsets are UTF-8 byte offsets as required by the plugin API; the SDK is referenced by relative path (`../../sdk/openidea-plugin-0.1.63`). Documents over 2 MiB are processed from the start up to that cap so large templates keep highlighting and structure.

## License

MIT
