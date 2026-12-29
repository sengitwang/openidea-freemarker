# FreeMarker for OpenIDEA

Editor support for the [FreeMarker](https://freemarker.apache.org/) template language (`.ftl`, `.ftlh`, `.ftlx`, `.ftl.html`, `.ftl.htm`, `.ftl.xml`, `.ftl.txt`, `.ftl.js`, `.ftl.css`, `.ftl.json` and `.ftl.ftl`) in [OpenIDEA](https://github.com/l0ng-ai/openidea), following the OpenIDEA plugin conventions (`plugin.toml` manifest + Rust/WASM component). UI strings and the reference manual are bilingual (Chinese/English).

Repository: <https://github.com/sengitwang/openidea-freemarker> · Publisher: [`sengitwang`](https://github.com/sengitwang) · Plugin id: `sengitwang.freemarker`

## Features

- **File type**: detects `.ftl`, `.ftlh`, `.ftlx` and `.ftl.*` templates such as `.ftl.html`, `.ftl.htm`, `.ftl.xml`, `.ftl.txt`, `.ftl.js`, `.ftl.css`, `.ftl.json` (language id `freemarker`).
- **Syntax highlighting**: directives (`<#if>`, `<#list>`, `</#if>`, ...), interpolations (`${...}` / `#{...}`), `<#-- comments -->`, strings, numbers, `?built-ins`, variables, operators and punctuation.
- **Structure view**: macro, function, assign, include and import directives appear in the outline with signature/value details and parent nesting (via the `document-symbols` provider).
- **Folding**: directive blocks and multi-line comments fold.
- **Completion**: built-in directives and snippets after `<#`, built-ins after `?`, scope-aware loop variables and macro/function parameters plus keywords and local declarations inside expressions and directive arguments (`<#if us`, `<#assign x = to`), macro-call attributes (`<@box title=us`), and imported-namespace macros, functions and `<#assign>`/`<#global>` variables after `ns.`.
- **Hover docs**: hover over a directive (`<#if>`, `<#list>`, `<#macro>`, ...) or a built-in (`?size`, `?upper_case`, ...) to see a short description; hover over a loop variable, macro/function parameter, local declaration, macro/function call or namespace member to see its kind, header (and matching header for loop/parameter scopes) and preceding `<#-- ... -->` documentation comment. Signature help covers `?builtin(...)`, `<@macro ...>` and local/imported `<#function>` calls.
- **Go to Declaration** (Ctrl+B): jumps from a macro call, variable reference or function name to its `<#macro>` / `<#function>` / `<#assign>` / `<#global>` / `<#local>` declaration, or to the header of the enclosing `<#list ... as item>` / `<#macro ...>` / `<#function ...>` for loop variables and parameters.
- **Rename**: scope-aware renaming of loop variables and macro/function parameters (a parameter rename also updates named arguments at macro call sites), document declarations (shadowed occurrences are skipped), import aliases, and namespace members across the importing and imported templates.
- **Go to Implementation / Type Definition**: Implementation resolves like Go to Declaration (macros, functions, imported members, scoped bindings); Type Definition jumps from an import alias, template path or `ns.member` to the imported template or the member's declaration.
- **Editor actions & commands**: hovering the left edge of an `<#import>` / `<#include>` / `<#namespace>` line reveals an **Open template** hover action (also in the editor context menu); macro call lines (`<@name ...>`, `<@ns.name ...>`) get a navigate gutter action that jumps to the macro declaration in the current or imported template. Backed by the `open-template` and `go-to-declaration` commands.
- **Document highlights** (Ctrl+Shift+F7): scope-aware highlighting of the identifier at the caret — loop variables and macro/function parameters highlight their declaration, unshadowed references and matching named arguments; declarations skip shadowed occurrences; import aliases and `ns.member` uses stay alias-aware; comments, strings and plain text are ignored.
- **Formatting (Prettier style)**: a native port of `prettier-plugin-freemarker`, matching Prettier's output:
  - logical lines: lines longer than 80 columns are broken at spaces / between tags; multi-line `<@macro ... />` calls are joined into one line when they end with `/>`;
  - indentation by nesting: FTL blocks (`<#if>`, `<#list>`, `<#macro>`, `<#function>`, `<#switch>`, `<#attempt>`, `<#compress>`, `<#escape>`, block-form `<#assign>`/`<#local>`/`<#global>`), HTML tags, JSON `{}`/`[]` and `<@macro>`…`</@macro>`; `<#else>` / `<#elseif>` / `<#case>` / `<#default>` / `<#recover>` align with their block; leading closing tags dedent;
  - inline blocks stay on one line without changing depth (`<#if ...>...</#if>`, `<#assign ...>...</#assign>`, `<tag>...</tag>`, `<@macro>...</@macro>`, `<@macro .../>`); inline tags `span, b, i, em, strong, small, label, a` keep opening/closing on one line;
  - honors the editor's formatter indent options (the language definition sets 4-space indentation by default); output uses `\n` line endings like Prettier.
  - Whole file (Reformat Code) or the selected lines (selection uses the nesting state of the lines above it).

### 0.12.0 additions

- **Diagnostics (opt-in checks)** — expression syntax errors (unbalanced brackets, bad operators, unterminated strings), call-site signature checks (unknown named arguments, missing required arguments, pipeline/function-call errors), per-directive argument validation, built-in argument counts and formats, lightweight type warnings, FreeMarker target-version/deprecation warnings, circular `<#import>` dependency detection, XSS checks for unescaped interpolations and `?no_esc` in HTML output, documentation-comment checks (`@param` names/missing), and project-scoped spell checking. New checks are off by default and enable through Settings › Plugins › FreeMarker › Diagnostics & Compatibility.
- **Quick fixes & code actions** — auto-import for undefined macros/functions (`<#import>` inserted or updated), create-missing-template from a missing `<#include>`/`<#import>` path, extract selection to `<#macro>` in a new macro file, generate documentation comments above macros/functions, and selection refactors (wrap in directive, extract to `<#assign>`, inline variable).
- **Navigation & call sites** — Go to Declaration, hover and rename for expression function calls, macro/function call-site actions (extract/inline snippets), named-argument completion with defaults and macro-call snippets. Cross-project rename now follows import aliases and updates call sites in all importing templates; template rename/move rewrites `<#include>`/`<#import>` path references across the workspace.
- **Language & expression support** — string interpolation, raw strings, lambda parameter scopes, special variables (`?`, `.data_model`, `.vars`, `.globals`, ...), `<#ftl>` output-format auto-escaping context, `<#assign>` in multi-line and bare forms, and a proper expression lexer/parser powering hover, diagnostics and type inference.
- **CSS & decorations** — CSS custom properties (`--name`, `var(--name)` definitions/uses, hover, completion, resolved color swatches and undefined-variable checks), `color()` wide-gamut syntax, CSS comments ignored in property scanning, and rainbow block/bracket pairing via the `syntax-decorations` provider.
- **Project features** — workspace template model with dependency graph, reverse dependencies, cycle detection, unused-template reports, the **FreeMarker Templates** explorer view / project view pane listing files, macros/functions, dependencies, cycles and unused templates, a project-wide **FreeMarker** search category, and a document indexer that links namespaced macro/function calls to their definitions across imported templates.
- **Commit checks** — pre-commit template validation (errors/metadata checks) with advisory mode.
- **Bilingual UI & docs** — switchable Chinese/English diagnostics, code action titles, hover text, settings pages, command errors and the offline reference manual (`open-docs` command / reference tab view), switchable through the Appearance & Language settings page (`language`: auto / zh / en).
- **Formatter & style config** — `.prettierrc` / `.prettierrc.json` and `.editorconfig` support (print width, indent, tabs, trailing blank lines), `prettier-ignore` / `ftl-ignore` comments, `fmt: off/on` regions, and grouped settings pages (Formatter, Diagnostics & Compatibility, Appearance & Language) with 17 settings.
- **MCP tools** — five read-only MCP tools: `list_project_macros`, `get_template_symbols`, `validate_template`, `resolve_import` and `explain_diagnostic`.
- **Menus, keymaps, snippets & commands** — 15 commands (`open-docs`, `check`, `format`, `wrap-selection`, `extract-assign`, `extract-macro`, `inline`, `convert-include-import`, `rename-template`, `create-template`, `extract-macro-file`, `generate-doc-comment`, ...), menus/keymaps for the editor, explorer and settings pages, 26 bilingual snippets, and per-directive argument checks.

### 0.11.0 additions

- **Hover actions**: new `hover-actions` provider. On every resolved `<#import>` / `<#include>` / `<#namespace>` tag (covering all lines of multi-line tags) it offers an **Open template** button with a navigate icon; clicking it runs the `open-template` command and opens the referenced project template in the editor. Hover actions also appear in the editor context menu.
- **Gutter actions**: the `language_features` provider now implements `gutter_actions` (`gutter-actions` provider kind). Each line with a local or namespaced macro call (`<@name ...>`, `<@ns.name ...>`) gets a navigate gutter button that runs `go-to-declaration` and jumps to the `<#macro>`/`<#function>` declaration — revealing and selecting it in the current editor when it is in the same file, or opening the imported template at the declaration otherwise (falling back to the imported template's start when the member is not declared there). One action per line; undefined macros get none.
- **Commands**: new `open-template` and `go-to-declaration` commands in `plugin.toml` (`open-template` takes the template path; `go-to-declaration` takes a JSON `{path, line, character}` target) with robust error reporting for missing or malformed arguments.
- **Bilingual metadata**: `description` and the complete `change-notes` history in `plugin.toml` are now bilingual — each version entry has an English line followed by a Chinese (中文) line.

### 0.10.0 additions

- **Scope-aware document highlights**: highlighting an identifier now follows binding scopes — loop variables and macro/function parameters highlight their declaration name, unshadowed references in their block and matching named arguments at local macro calls; document declarations skip references shadowed by a local binding; import aliases highlight the alias plus `alias.` uses; `ns.member` highlights only the same alias/member; built-ins highlight matching `?builtin` uses; data-model variables highlight only real code (not comments, strings or plain text).
- **Go to Implementation / Type Definition**: new `implementation` and `type-definition` providers. Implementation resolves like Go to Declaration (macros, functions, imported members, loop variables and parameters). Type Definition jumps from an import alias (`<#import ... as u>`), a template path literal or an `alias.` prefix to the imported template file, from `alias.member` to the member's declaration (or the imported file when not found), and otherwise falls back to the declaration.
- **Duplicate loop variables**: diagnostics warn about repeated names in `<#list ... as item, item>` and `<#items ... as row, row>` (`duplicate-loop-var`).
- **CSS Color 4**: color previews now recognise `lab()`, `lch()`, `oklab()` and `oklch()` (numbers or percentages, hue angle units `deg`/`grad`/`rad`/`turn`, optional `/ alpha`), plus `color(srgb ...)` and `color(srgb-linear ...)`, converted to sRGB for swatches and the color picker.

### 0.9.0 additions

- **Scope-aware rename**: rename loop variables (`<#list ... as item, index>`, `<#items as item>`) and macro/function parameters from their declaration header, their uses, or a macro call's named argument. A parameter rename also updates named arguments at macro call sites (`<@box title=...>`); a scoped rename edits only references bound to that declaration inside its block — shadowing inner/outer variables, comments, strings and plain text are left alone. Renaming a document declaration skips occurrences shadowed by a loop variable or parameter, while renaming a macro still updates `<@name>` call tags.
- **Duplicate checks**: diagnostics report duplicate macro/function parameter names (`duplicate-param`) and duplicate named arguments on local macro calls (`duplicate-macro-arg`).
- **CSS colors**: the full 148-name CSS named color palette (case-insensitive, whole-word) and `hwb()` (with angle units and optional alpha) are recognised alongside the existing syntaxes.

### 0.8.0 additions

- **Scope-aware expression completion**: loop variables from `<#list ... as item>` / `<#list ... as item, index>` and `<#items as item>`, plus parameters of the enclosing `<#macro>` / `<#function>` (both `name(a, b = 1)` and bare `name a b` headers), are offered with kind details while inside their block and disappear once it closes; declarations carry their kind (自定义指令 / 自定义函数 / 全局变量 / 局部变量). Completion also works inside directive arguments (`<#if `, `<#if to`, `<#assign x = us`), in macro-call attributes (`<@box title=us`), and for namespace members there (`<#if u.c`); right after `<@` only local macros are suggested.
- **Scoped hover & Go to Declaration**: hovering or jumping from a loop variable or parameter goes to its declaring header (and hovering shows the header line), shadowing document declarations; local `<#macro>`, `<#function>` and `<#assign>` references also get hover cards with their kind and header.
- **Document symbols**: the new `document-symbols` provider returns structure symbols with kinds (`macro`, `function`, `module`, `field`), macro/function parameter lists and assignment value details, and parent nesting for declarations inside blocks (the host outline prefers it over the plain syntax outline).
- **Lexer fixes**: numbers accept one optional fractional part and scientific notation (`1.5`, `2e3`, `1.5e-3`), so `1.2.3` lexes as two numbers and a dot instead of one token; chained built-ins such as `?trim?upper_case` are separate function-call tokens (hover, semantic tokens and signature help treat each one individually).
- **Outline name fix**: directive names in the structure view/outline no longer include parameter text when a space follows the name inside the parameter list (`<#macro card(a, b)>` is now `card`, not `card(a,`).
- **CSS colors**: `transparent` and `hsl()`/`hsla()` angle units (`deg`, `turn`, `grad`, `rad`) are recognised alongside the existing modern space/slash syntax.

### 0.7.0 additions

- **Live closing-tag labels**: the plugin subscribes to `document-changed` and `files-changed` with template-only path filters (`**/*.ftl`, `**/*.ftlh`, `**/*.ftl.html`) and refreshes the inline labels on every edit, including unsaved buffers; older hosts fall back to the unfiltered `files-changed` event and open editors.
- **Built-in checks in every expression**: `?builtin` diagnostics (unknown names with a quick fix, unsafe `?eval` / `?new` / `?interpret`) now scan directive and macro-call arguments too (`<#if x?uppercase>`, `<#assign a = s?uppercas>`, `<@box label=x?eval>`), still skipping strings and comments.
- **Imported macro parameter checks**: `<@ns.member ...>` calls are validated against the imported template's `<#macro>` declaration — unknown named arguments and missing required parameters are reported on the call and honour `<#-- freemarker-ignore -->`.
- **Functions & namespace members**: signature help and hover work for local and namespaced `<#function>` calls (`${fmt(1)}`, `${u.fmt(1)}`), hover cards distinguish macros, functions and variables, show the preceding `<#-- ... -->` documentation comment, and namespace completion now includes top-level `<#assign>` / `<#global>` variables.
- **CSS color previews**: `<style>` blocks and `style="..."` / `style='...'` attribute values get swatches for `#rgb`, `#rgba`, `#rrggbb`, `#rrggbbaa`, `rgb()/rgba()`, `hsl()/hsla()` and common named colors, with color-picker replacements in hex/rgb(a)/hsl(a); comments, strings and FreeMarker `${...}` / tag markup are skipped.

### 0.6.0 additions

- **Robust scanning**: the shared `find_close` scanner skips quoted strings (with `\` escapes) and nested `()` / `[]` / `{}`, so `<#assign s = "a > b">`, `<#if (a > b)>` and `${ {"k": 1} }` parse, fold, highlight and get signature help correctly; an unterminated string recovers at the end of its line.
- **Rename hygiene**: rename, prepare-rename and reference checks only consider real code (directive tags, macro call tags, interpolations); comments, string literals and plain template text are no longer rewritten, and the caret must be on an identifier in code.
- **Signature help**: picks the nearest enclosing call when `?builtin(...)` and `<@macro ...>` appear in the same expression, counts only top-level commas (strings and nested calls ignored), clamps the active parameter, and resolves `<@ns.macro ...>` parameters from the imported template.
- **Macro parameters & inlay hints**: `<#macro a b>` / `<#function f(x, y = 2, z = g(1, 2))>` headers are parsed by skipping the directive keyword, matching the declaration name exactly and splitting only top-level commas; hints use the cached tag/call scanners, so comments, strings and named arguments no longer produce spurious hints, and namespace macro calls resolve their parameters.
- **Macro-call highlighting**: `<@box ...>` / `<@ns.box ...>` / `</@box>` names are highlighted as function calls (semantic-token `function`), and named arguments (`w=1`) are highlighted as keywords without misreading `==` comparisons.
- **Project-aware diagnostics**: imported-member calls `<@ns.missing>` are checked against the imported template with a nearest-name suggestion and quick fix; missing `<#include>`/`<#import>` targets are reported on the path literal (only inside an open project); unused imports/declarations and unknown calls ignore comments, strings and plain text.
- **Performance & events**: template-reference and import-map scans share the parse cache; the lexer (and semantic tokens) stop at a token budget; `plugin.toml` now declares the `events` capability so closing-tag inline labels really refresh on open/save, external file changes and theme switches; template path matching is case-insensitive (`.FTL` etc.).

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

No language server is needed for any of these. FreeMarker has no LSP in OpenIDEA. Reformat Code uses the plugin formatter only after you pick it in **Settings › Editor › Code Style › Formatter › Plugin Formatters: freemarker → FreeMarker**; otherwise (Automatic) the IDE tries the language server and shows its "No language server available" hint. Find Usages is still an LSP-only operation because the plugin API has no provider for it; rename, however, is supported (scope-aware for loop variables and parameters, and including import aliases and namespace members across files).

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

- `project.read` (required) — reads `<#import>`/`<#include>` templates and project files for cross-file navigation, diagnostics, workspace model, explorer, search and MCP tools.
- `editor.read` (required) — lists open editors to refresh closing-tag labels and read the active document.
- `events` (required) — receives file open/save/changed and settings-changed events for live labels and cache invalidation.
- `project.write` (optional) — writes new files for auto-import, create-template, extract-macro-to-file, template rename and selection refactors.
- `editor.write` (optional) — applies workspace edits for the refactor/format/quick-fix commands.
- `vcs.read` (optional) — reads the staged change set and commit message for pre-commit template checks.

No process or network capabilities. Optional capabilities are declared so write/VCS actions can request them when used.

## Settings

Settings › Plugins › FreeMarker has three pages backed by schema files under `settings/` (17 bilingual settings):

- **Formatting** (`formatter.json`): `printWidth`, `indentSize`, `blankLinesAfterMacro`, `readProjectConfig` (honour `.prettierrc` / `.editorconfig` when formatting).
- **Diagnostics & Compatibility** (`diagnostics.json`): check toggles (`versionChecks`, `expressionChecks`, `directiveArgChecks`, `functionArgChecks`, `typeWarnings`, `xssChecks`, `spellCheck`), `targetVersion`, `commitWarnOnly` and `ignoreAware`.
- **Appearance & Language** (`appearance.json`): interface/documentation language (`language`: auto/zh/en), `rainbowBrackets` and `cssVariables`.

Project formatting options are read from `.editorconfig` and `.prettierrc` / `.prettierrc.json` in the workspace root when `readProjectConfig` is enabled. Precedence (lowest to highest): formatter defaults < `.editorconfig` < `.prettierrc` < plugin settings. New diagnostic checks are off by default.

## Commands, views and MCP tools

- 15 commands are declared in `plugin.toml`: `open-template`, `go-to-declaration`, `format`, `check`, `wrap-selection`, `extract-assign`, `extract-macro`, `inline`, `convert-include-import`, `rename-template`, `create-template`, `extract-macro-file`, `generate-doc-comment`, `open-docs` and `insert-example`.
- Views: the offline bilingual **FreeMarker Reference** tool window (with an "Insert example" button) and the **FreeMarker Templates** explorer view / project view pane (files, macros/functions, dependencies, cycles, unused templates).
- Search category **FreeMarker** searches project macros/functions and template references; the document indexer links namespaced macro/function calls to their definitions across imported templates.
- Five read-only MCP tools (`mcp/*.json`) expose `list_project_macros`, `get_template_symbols`, `validate_template`, `resolve_import` and `explain_diagnostic`.
- Pre-commit checks validate changed templates on commit (advisory or blocking), with checks exposed on the commit message toolbar.
- Metadata files are validated by the `metadata_consistency_with_plugin_toml` unit test and `snippets.json` / `settings/*.json` / `mcp/*.json` / `languages/freemarker.toml` are shipped with the plugin.

## Technical details

The Rust source is split into focused modules under `src/`: `model` (constants and data types), `cache` (content-addressed 8-slot LRU parse cache), `syntax` (lexer, structure, folding), `plugin` (activation and font inline labels), `config` (settings, project config, localization), `expr` (expression lexer/parser, types, built-ins, callables), `diagnostics`, `providers` (completion, inline suggestions, code actions, hover, rendered docs), `features` (inlay hints, injections, formatting/lenses/document links), `formatter`, `crossfile` (path resolution, rename helpers), `navigation` (rename, file actions, hints, semantic tokens), `actions` (15 commands), `project` (workspace model, explorer view, search, indexer, MCP, commit checks), `docs` (bilingual reference manual and reference tab), `extras` (CSS custom properties, special variables, lambda scopes, named-argument completion, type hover, built-in filtering), `refactor` (selection refactors, template rewrite helpers) and `decorations` (rainbow pairing marks and node depth).

Highlighting, structure and folding come from a hand-written lexer exported as the `syntax-provider`. Completion, inline suggestions, code actions, line markers and Go to Declaration are exported via `providers`, `completion-list` and `inline-suggestions`; hover and rendered docs via `hover-provider` and `rendered-doc`; document highlights, formatting, code lenses, gutter/hover actions and syntax decorations via `language-features`, `views` and `syntax-decorations`. File detection, block comments and indentation are declared in `languages/freemarker.toml`. All offsets are UTF-8 byte offsets as required by the plugin API; the SDK is referenced by relative path (`../../sdk/openidea-plugin-0.1.63`). Documents over 2 MiB are processed from the start up to that cap so large templates keep highlighting and structure.

## License

MIT
