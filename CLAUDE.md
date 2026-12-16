# zellij-hud

On-demand status bar + which-key tooltip for zellij. Hidden in base mode (zero footprint), appears as info popups on mode change.

## Language

- All code comments, commit messages, and documentation in English
- Conversations may be in Japanese

## Build, test, try

```sh
nix develop -c cargo build --release --target wasm32-wasip1   # plugin
nix develop -c cargo test                                     # host tests (library only)
nix run .#dev                                                 # rebuild + throwaway session `hud-test`
```

`nix run .#dev` copies your `~/.config/zellij` config with the `zellij-hud` alias pointed at the local build and recreates the session (extra args go to zellij, e.g. `nix run .#dev -- -n default`; env overrides: `ZELLIJ_HUD_SESSION`, `ZELLIJ_CONFIG_DIR`). The plugin must be loaded through that alias (the Daemon opens its popups by it), so `zellij plugin -- file:...` cannot show them.

## Development conventions

- Put decisions and layout math in the library as pure functions with unit tests (`decisions.rs`, `tooltip_layout.rs`, `tabs.rs`, ...); keep the binary to wiring and zellij-tile calls
- Verify behavior in `hud-test` before committing; zellij behavior questions are best answered from the zellij source of the matching version
- Debugging: plugin `eprintln!` goes to `/tmp/zellij-<uid>/zellij-log/zellij.log` (permission denials show up there too); `zellij action dismiss-info-popups` clears stuck popups

## Architecture: Daemon + HUD + Tooltip

Single WASM binary (`zellij-tile = "0.46.0"`), three roles distinguished by the `Role` enum.

### Roles

1. **Daemon**: Loaded via `load_plugins` (zellij runs one instance per client). Opens the HUD and Tooltip popups when its client enters a non-base mode; runs command widgets and forwards results/CWD to the HUD via pipe.
2. **HUD**: Info popup rendering the status bar on the bottom row. Closes itself on base mode.
3. **Tooltip**: Info popup rendering which-key keybinding hints right above the HUD. Resizes itself per mode, stays open in text input modes, closes itself on base mode.

Why popups: `show_self(true)` steals focus, and floating panes belong to one tab (they had to move themselves after every tab switch, which flickered and could lose the HUD). Info popups (`open_plugin_popup_with_options` with `PopupOptions { focused: false, corner }`, zellij 0.46+) never take focus, are visible only to the opening client, and are carried to the new tab by the server.

### Source files

The crate is split into a library (pure logic, host-testable) and the plugin binary (code calling zellij-tile shim functions, which cannot link on the host).

Binary (`impl State`):
- `src/main.rs` — `State` (fields grouped by role), shared helpers, `ZellijPlugin` impl dispatching to the role modules
- `src/daemon.rs` — Daemon role: opening the popups, reopening after a closed tab, command widgets, CWD polling, pipe forwarding
- `src/popup.rs` — HUD/Tooltip roles: seeding from config, following the owner's mode, HUD row layout, tooltip sizing
- `src/render.rs` — HUD render entry point (`render_format`), CWD formatting
- `src/flatten.rs` — Pass 1 of HUD rendering: format strings and widgets → `Vec<Span>`
- `src/tooltip.rs` — Which-key tooltip rendering

Library:
- `src/config/` — Configuration parsing (`HudConfig`), `Color`, `ThemePalette` and theme presets, `WidgetStyle` / `StyleDefaults` style presets
- `src/spans.rs` — `Span`/`SpanColor` IR, format-string tokenizer, pass 2 (resolve positional colors + emit ANSI)
- `src/decisions.rs` — Popup lifecycle decisions
- `src/tooltip_layout.rs` — Tooltip size and popup corners
- `src/keybinds.rs` — Keybinding extraction from `ModeInfo`
- `src/action_types.rs` — `ActionType` categorization (sort order, descriptions, icons, icon colors)
- `src/tabs.rs` — `TabInfo` helpers (visible changes, active tab id)
- `src/pipe.rs` — Pipe payload parsers
- `src/commands.rs` — Command widget output, shell escaping
- `src/input_mode.rs`, `src/role.rs`, `src/text.rs` — `InputMode` parsing, `Role` enum, visible width

## Key Technical Notes

### Rendering

- Use `print!()` not `println!()` — println causes blank output
- Position every row explicitly (`\x1b[{row};1H`) instead of relying on auto-wrap: wrapped rows are one logical line that zellij reflows on popup resize, showing garbled content for a frame
- Popups are always borderless; the tooltip draws its own frame (height = content + 2 border rows)
- Colors are emitted as raw ANSI via `Color` (`None`, `Rgb`, `EightBit`) `.fg()` / `.bg()`; `Color::None` emits nothing (terminal default)
- Two-pass HUD rendering: pass 1 (`flatten.rs`) flattens format strings into `Vec<Span>`, pass 2 (`spans.rs`) resolves positional color refs and emits ANSI
- Positional color refs: `prev_bg` / `next_bg` — forward pass resolves `prev_bg`, backward pass resolves `next_bg`, `bar_bg` as fallback. Tabs emit zero-width `bar_bg` anchor spans so refs resolve at tab boundaries
- `format_center` uses absolute centering: center content sits at the exact midpoint, left/right fill the rest

### Popups

- `open_plugin_popup` does not resolve `zellij:OWN_URL`: the Daemon opens popups by the alias `zellij-hud`
- Popups in the same corner stack, the most recently opened nearest the corner; different corners can overlap. The Daemon opens the tooltip first, then the HUD, in the same bottom corner (`popup_corners`); top tooltips use the opposite edge
- The tooltip never closes while the HUD is up: reopening it would flip the stacking order (a restack via close/reopen flickers). Popups cannot be smaller than 1x1
- Closing the active tab destroys its popups without notification: the Daemon reopens them when the previously active `tab_id` vanishes from `TabUpdate`
- Permissions are per instance: popups must call `request_permission` too (granted silently from the cache), or their events are denied
- zellij clones popup instances for every client: only the owner client's instance (config `owner_client`) reacts, or another client's base mode would close the owner's popup
- Popups seed their state from config (`initial_mode_info`, `initial_tabs`, `cmd_result_*`) since early events may arrive before the permission grant
- Tooltip resizes from `render()` (compare actual vs wanted size, request once) and skips duplicate ModeUpdates, like zellij's own mode-hints popup
- `get_plugin_ids()` is synchronous — call in `load()`

### Timer

- The Daemon ticks every second (`set_timeout(1.0)` + `Event::Timer`) for CWD polling and command widget intervals
- `std::time::SystemTime::now()` works in wasm32-wasip1

### Permissions

- All roles request the same set: `ReadApplicationState`, `ChangeApplicationState` (open/resize popups), `MessageAndLaunchOtherPlugins` (pipes), `RunCommands`

## Configuration

User-facing reference: the [wiki](https://github.com/drop-stones/zellij-hud/wiki) and `examples/` (one fully explicit config per style). Defaults live in code: style presets in `src/config/style.rs` (`StyleDefaults::from_name`), everything else in `HudConfig::build_from_palette` (`src/config/mod.rs`), themes in `src/config/theme.rs`. Keep the wiki in sync when adding or changing keys.

### Design principles

- Composable widgets with zero rendering branches: every visual difference between styles is expressed through config (format strings + widget definitions), never through style-specific code paths
- Built-in and user-defined widgets render through the same pipeline; separators and decorations (powerline arrows, pill edges) are plain text widgets
- Widgets can reference other widgets in their format templates (recursive, max depth 5); spaces in format strings are literal

### Key naming

- Global: `theme`, `style`, `enable_status_bar`, `enable_tooltip`; layout: `format_left`, `format_center`, `format_right`, `bar_bg`
- Palette: `palette_{fg,bg,dim,surface,surface_bright,red,green,yellow,blue,magenta,cyan,orange}`
- Per mode: `mode_accent_{mode}` (color behind `"accent"`), `mode_content_{mode}` (mode widget text); `{mode}` is the snake_case `InputMode` name (`rename_tab`, `enter_search`, ...)
- Widget style: `{widget}_fg`, `{widget}_bg`, `{widget}_attr`, plus `{widget}_format` with a placeholder (`{content}`, `{name}`, `{cwd}`, `{stdout}`)
- Tabs: `tab_{active,inactive}_*` styles/formats, sub-placeholders `tab_{active,inactive}_{index,name,sync,fullscreen}_*` (unset fields inherit the tab style), `tab_separator_*`, `tab_{sync,fullscreen}_indicator`
- User widgets: `NAME_command` (+ `NAME_interval`) → command widget, hidden when it fails or prints nothing; `NAME_content` → text widget. Built-in command widgets: `time`, `date`, `memory`, `git_branch`
- Tooltip: `tooltip_*` (colors, `tooltip_bg`, `tooltip_separator`, `tooltip_position`, `tooltip_title`, `tooltip_border`)
- Reserved widget names (exact match, `RESERVED_PREFIXES`): `mode`, `session`, `tab_active`, `tab_inactive`, `tabs`, `cwd`, `bar`, `tooltip`, `palette`, `format`, `enable`, `theme`, `style`, `base_mode`, `mode_accent`, `mode_content`
- Color values: palette name, `"#rrggbb"`, `"8bit:N"`, `"accent"` (mode-dependent), `"prev_bg"` / `"next_bg"` (positional); empty = none

### Themes and styles

- Themes (system, tokyonight, catppuccin-mocha, nord, gruvbox-dark) only set the 12 palette colors; mode accent defaults are palette names (`blue`, `red`, ...) independent of the theme
- System theme: `fg` / `bg` from `text_unselected`, `dim = dim_color(fg)`, `surface` / `surface_bright = lighten_color(bg, +10/+20)`, accents reverse-mapped from `StyleDeclaration` fields (`ThemePalette::from_styling`)
- Styles (simple, minimal, powerline, bubble, custom) set format strings, widget styles and decorative text widgets; `custom` is a blank slate

### Base mode

- Taken from `ModeInfo.base_mode`, falling back to `Normal`; no config key

## TODO

- [ ] Consider upstream proposal: expose raw `Palette` to plugins so `Styling` reverse-mapping is unnecessary
- [ ] Tooltip multi-column layout (future: `tooltip_columns "auto"`)

## Upstream proposals (zellij)

### `zellij:OWN_URL` for popups

`open_plugin_popup` passes the URL straight to `RunPluginOrAlias::from_url`, while `load_new_plugin` and `pipe_message_to_plugin` resolve `zellij:OWN_URL` to the plugin's own location. zellij-hud therefore opens its popups by the fixed alias `zellij-hud`, which users must define with that name.

**Proposal**: Resolve `zellij:OWN_URL` in `open_plugin_popup` too.

### Temporarily hide an info popup

A popup is held back only until its first render; afterwards it occupies at least 1x1. The tooltip cannot disappear in text input modes without closing, and closing/reopening flips the corner stacking order with the HUD.

**Proposal**: An API to hide/show an info popup while keeping its place in the stack (e.g. re-entering the held-back state).

### Atomic popup resize + render

`set_popup_size` and the plugin's render reach the screen separately: the screen draws a frame with the old content at the new size before the fresh render arrives, so resizing popups (the tooltip on mode changes) briefly shows an intermediate state.

**Proposal**: Apply a popup resize together with the plugin's first render at the new size (keep the old geometry until then).
