mod flatten;
pub(crate) mod render;
mod spawn;
mod tooltip;

use zellij_tile::prelude::*;

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;

use zellij_hud::{action_types, config, keybinds};
use zellij_hud::commands::{shell_escape, CMD_CONTEXT_USER, CommandOutput};
use zellij_hud::decisions::{daemon_action, popup_action, DaemonAction, PopupAction};
use zellij_hud::input_mode::mode_from_str;
use zellij_hud::pipe::{parse_client_prefixed, parse_cmd_update_payload};
use zellij_hud::role::Role;
use zellij_hud::tabs::{active_tab_id, tab_vanished, tabs_changed_visibly};
use zellij_hud::text::visible_len;
use zellij_hud::tooltip_layout::{tooltip_popup_size, tooltip_size};

use config::HudConfig;

pub(crate) const CONFIG_IS_HUD: &str = "is_hud";
pub(crate) const CONFIG_IS_TOOLTIP: &str = "is_tooltip";
/// Config key for the client a HUD/Tooltip popup belongs to.
pub(crate) const CONFIG_OWNER_CLIENT: &str = "owner_client";
/// Config keys seeding a popup with the Daemon's latest state, so it can
/// render immediately instead of waiting for its first events.
pub(crate) const CONFIG_INITIAL_MODE_INFO: &str = "initial_mode_info";
pub(crate) const CONFIG_INITIAL_TABS: &str = "initial_tabs";

/// Permissions requested by every role. Permissions are granted per plugin
/// instance, so the popups must request them too (silently granted from the
/// cache once the Daemon was allowed). Requesting the same set everywhere
/// keeps the single cache entry for this plugin URL intact.
const PERMISSIONS: &[PermissionType] = &[
    PermissionType::ReadApplicationState,
    PermissionType::ChangeApplicationState,
    PermissionType::MessageAndLaunchOtherPlugins,
    PermissionType::RunCommands,
];

/// On-demand status bar and keybinding tooltip for zellij.
///
/// Architecture: three roles in one plugin binary.
///
/// 1. **Daemon**: Runs in the background (one instance per client),
///    listens to ModeUpdate events and opens the HUD and Tooltip popups
///    when its client enters a non-base mode.
///
/// 2. **HUD**: An info popup rendering the status bar on the bottom row.
///    Closes itself when its client returns to the base mode.
///
/// 3. **Tooltip**: An info popup rendering which-key style keybinding
///    hints right above the HUD. Resizes itself on mode changes and closes
///    itself on the base mode.
pub(crate) struct State {
    pub(crate) role: Role,
    pub(crate) mode: InputMode,
    pub(crate) mode_info: Option<ModeInfo>,
    pub(crate) tabs: Vec<TabInfo>,
    pub(crate) has_permission: bool,
    /// Daemon-side: whether the popups are believed to be open.
    pub(crate) popups_open: bool,
    /// Daemon-side: `tab_id` of the client's active tab at the last TabUpdate.
    pub(crate) prev_active_tab_id: Option<usize>,
    /// Initial CWD of the plugin
    pub(crate) cwd: PathBuf,
    /// Session name
    pub(crate) session_name: String,
    /// Raw plugin config from load(), forwarded to the popups
    pub(crate) plugin_config: BTreeMap<String, String>,
    /// Parsed configuration
    pub(crate) hud_config: HudConfig,
    /// Whether the status bar is enabled
    pub(crate) enable_status_bar: bool,
    /// Whether the tooltip is enabled
    pub(crate) enable_tooltip: bool,
    /// Output from user-defined command widgets, keyed by widget name.
    pub(crate) command_outputs: HashMap<String, CommandOutput>,
    /// Per-command timer counters for interval tracking.
    pub(crate) command_timers: HashMap<String, u32>,
    /// This instance's client ID (from get_plugin_ids).
    pub(crate) own_client_id: ClientId,
    /// The client a popup belongs to. For the Daemon: same as own_client_id.
    /// zellij clones popups for every client; only the owner's instance reacts.
    pub(crate) owner_client: ClientId,
    /// Whether run_deferred_init() has already executed (prevents double-execution).
    pub(crate) init_done: bool,
    /// Tooltip-side: last requested popup size (height, width).
    pub(crate) tooltip_popup_size: (usize, usize),
}

impl Default for State {
    fn default() -> Self {
        Self {
            role: Role::Daemon,
            mode: InputMode::Locked,
            mode_info: None,
            tabs: Vec::new(),
            has_permission: false,
            popups_open: false,
            prev_active_tab_id: None,
            cwd: PathBuf::new(),
            session_name: String::new(),
            plugin_config: BTreeMap::new(),
            hud_config: HudConfig::default(),
            enable_status_bar: true,
            enable_tooltip: true,
            command_outputs: HashMap::new(),
            command_timers: HashMap::new(),
            own_client_id: 0,
            owner_client: 0,
            init_done: false,
            tooltip_popup_size: (0, 0),
        }
    }
}

impl State {
    /// Resolve the base mode from ModeInfo or config override.
    fn resolve_base_mode(&self) -> InputMode {
        self.mode_info
            .as_ref()
            .and_then(|mi| mi.base_mode)
            .unwrap_or(InputMode::Normal)
    }

    /// Update cwd from the currently focused terminal pane.
    fn update_cwd_from_focused_pane(&mut self) {
        if let Ok((_tab_idx, pane_id)) = get_focused_pane_info() {
            if let PaneId::Terminal(_) = pane_id {
                if let Ok(new_cwd) = get_pane_cwd(pane_id) {
                    self.cwd = new_cwd;
                }
            }
        }
    }

    /// Run all user-defined command widgets immediately.
    fn run_all_command_widgets(&self) {
        for (name, widget) in &self.hud_config.command_widgets {
            self.run_command_widget(name, &widget.command);
        }
    }

    /// Tick per-command interval counters. Run commands whose interval has elapsed.
    fn tick_command_widgets(&mut self) {
        let names_and_cmds: Vec<(String, String, u32)> = self
            .hud_config
            .command_widgets
            .iter()
            .filter(|(_, w)| w.interval > 0)
            .map(|(name, w)| (name.clone(), w.command.clone(), w.interval))
            .collect();

        for (name, command, interval) in names_and_cmds {
            let counter = self.command_timers.entry(name.clone()).or_insert(0);
            *counter += 1;
            if *counter >= interval {
                *counter = 0;
                self.run_command_widget(&name, &command);
            }
        }
    }

    /// Execute a user-defined command widget's shell command in the focused pane's cwd.
    fn run_command_widget(&self, name: &str, command: &str) {
        let mut ctx = BTreeMap::new();
        ctx.insert(CMD_CONTEXT_USER.to_string(), name.to_string());
        let cwd = self.cwd.to_string_lossy();
        let full_cmd = if cwd.is_empty() {
            command.to_string()
        } else {
            format!("cd {} && {}", shell_escape(&cwd), command)
        };
        run_command(&["sh", "-c", &full_cmd], ctx);
    }

    /// One-time setup after permission is granted.
    ///
    /// Called from PermissionRequestResult(Granted) or the first ModeUpdate
    /// after it. Guarded by `init_done`.
    fn run_deferred_init(&mut self) {
        if self.init_done {
            return;
        }
        self.init_done = true;
        if self.role == Role::Daemon {
            // Only matters when loaded as a pane (e.g. `zellij plugin`);
            // a `load_plugins` background instance has no pane to hide.
            hide_self();
            // Results are cached and forwarded to the HUD via config/pipe.
            self.run_all_command_widgets();
        }
    }

    /// Apply the system theme from ModeInfo styling (first time only).
    fn apply_system_theme_once(&mut self) {
        if !self.hud_config.use_system_theme {
            return;
        }
        if let Some(mi) = &self.mode_info {
            self.hud_config.apply_system_theme(&mi.style.colors, &self.plugin_config);
            self.hud_config.use_system_theme = false;
        }
    }

    /// Daemon: open or forget the popups according to the current mode.
    fn sync_popups(&mut self) {
        let ready = self.has_permission && self.mode_info.is_some();
        match daemon_action(self.mode, self.resolve_base_mode(), self.popups_open, ready) {
            DaemonAction::Open => self.open_popups(),
            DaemonAction::MarkClosed => self.popups_open = false,
            DaemonAction::Nothing => {}
        }
    }

    /// Send a single command widget result to HUD popups via pipe.
    fn broadcast_cmd_update(&self, name: &str, stdout: &str) {
        pipe_message_to_plugin(
            MessageToPlugin::new("cmd_update")
                .with_payload(format!("{}:{}:{}", self.own_client_id, name, stdout)),
        );
    }

    /// Send current CWD to HUD popups via pipe.
    fn send_cwd_update(&self) {
        pipe_message_to_plugin(
            MessageToPlugin::new("cwd_update")
                .with_payload(format!(
                    "{}:{}",
                    self.own_client_id,
                    self.cwd.to_string_lossy()
                )),
        );
    }

    /// Tooltip: request the popup size for the current mode, from render().
    ///
    /// Mirrors zellij's own mode-hints popup: compare against the size
    /// actually being rendered, and request each wanted size only once (it
    /// may be clamped to the viewport and never match). The caller renders
    /// right away; zellij drops a render whose size no longer matches and
    /// asks for a fresh one at the new size.
    fn request_tooltip_size(&mut self, rows: usize, cols: usize) {
        let Some(mi) = &self.mode_info else {
            return;
        };
        let wanted = tooltip_popup_size(mi, self.mode, self.hud_config.tooltip_border);
        if (rows, cols) != wanted && self.tooltip_popup_size != wanted {
            self.tooltip_popup_size = wanted;
            let (height, width) = wanted;
            set_popup_size(width, height);
        }
    }

    /// Whether the current mode has nothing to list in the tooltip.
    fn tooltip_is_empty(&self) -> bool {
        self.mode_info.as_ref().map_or(true, |mi| {
            tooltip_size(mi, self.mode, self.hud_config.tooltip_border) == (0, 0)
        })
    }

    /// Tooltip for a mode without bindings: a single cell showing the mode icon.
    fn render_tooltip_icon(&self) {
        let c = &self.hud_config;
        let mode_switch = action_types::ActionType::SwitchToMode(self.mode);
        let icon = mode_switch.icon();
        let fg = c.resolve_color_with_accent("accent", &c.palette, self.mode).fg();
        let bg = c.resolve_color_with_accent(&c.tooltip_bg, &c.palette, self.mode).bg();
        print!("{bg}{fg}{icon}\x1b[0m");
    }
}

register_plugin!(State);

impl ZellijPlugin for State {
    fn load(&mut self, configuration: BTreeMap<String, String>) {
        if configuration.get(CONFIG_IS_HUD).map_or(false, |v| v == "true") {
            self.role = Role::Hud;
        } else if configuration.get(CONFIG_IS_TOOLTIP).map_or(false, |v| v == "true") {
            self.role = Role::Tooltip;
        }

        let ids = get_plugin_ids();
        self.own_client_id = ids.client_id;
        self.cwd = ids.initial_cwd;
        self.hud_config = HudConfig::from_config(&configuration);

        match self.role {
            Role::Hud | Role::Tooltip => {
                self.owner_client = configuration
                    .get(CONFIG_OWNER_CLIENT)
                    .and_then(|s| s.parse().ok())
                    .unwrap_or(self.own_client_id);

                // Seed state from the Daemon so the popup can render right away.
                if let Some(mode) = configuration.get("initial_mode").and_then(|s| mode_from_str(s)) {
                    self.mode = mode;
                }
                if let Some(name) = configuration.get("session_name") {
                    self.session_name = name.clone();
                }
                if let Some(cwd) = configuration.get("initial_cwd").filter(|s| !s.is_empty()) {
                    self.cwd = PathBuf::from(cwd);
                }
                self.mode_info = configuration
                    .get(CONFIG_INITIAL_MODE_INFO)
                    .and_then(|json| serde_json::from_str(json).ok());
                self.tabs = configuration
                    .get(CONFIG_INITIAL_TABS)
                    .and_then(|json| serde_json::from_str(json).ok())
                    .unwrap_or_default();
                if self.role == Role::Hud {
                    for (key, value) in &configuration {
                        if let Some(name) = key.strip_prefix("cmd_result_") {
                            self.command_outputs.insert(
                                name.to_string(),
                                CommandOutput {
                                    stdout: value.clone(),
                                    exit_code: 0,
                                },
                            );
                        }
                    }
                }
                self.plugin_config = configuration;
                self.apply_system_theme_once();
                if self.role == Role::Tooltip {
                    if let Some(mi) = &self.mode_info {
                        self.tooltip_popup_size =
                            tooltip_popup_size(mi, self.mode, self.hud_config.tooltip_border);
                    }
                }

                request_permission(PERMISSIONS);
                subscribe(&[
                    EventType::ModeUpdate,
                    EventType::TabUpdate,
                    EventType::PermissionRequestResult,
                ]);
            }
            Role::Daemon => {
                self.owner_client = self.own_client_id;
                self.enable_status_bar =
                    configuration.get("enable_status_bar").map_or(true, |v| v != "false");
                self.enable_tooltip =
                    configuration.get("enable_tooltip").map_or(true, |v| v != "false");
                self.plugin_config = configuration;

                request_permission(PERMISSIONS);
                subscribe(&[
                    EventType::ModeUpdate,
                    EventType::TabUpdate,
                    EventType::Timer,
                    EventType::PermissionRequestResult,
                    EventType::RunCommandResult,
                ]);
                // Recurring timer for CWD and command widgets (no permission needed).
                set_timeout(0.1);
            }
        }
    }

    fn update(&mut self, event: Event) -> bool {
        match event {
            Event::PermissionRequestResult(result) => {
                if result == PermissionStatus::Granted {
                    self.has_permission = true;
                    self.run_deferred_init();
                    if self.role == Role::Daemon {
                        // ModeUpdate may have arrived before the grant.
                        self.sync_popups();
                    }
                }
                true
            }
            Event::RunCommandResult(exit_code, ref stdout, _stderr, ref context) => {
                if let Some(name) = context.get(CMD_CONTEXT_USER) {
                    let stdout_str = std::str::from_utf8(stdout)
                        .unwrap_or("")
                        .trim()
                        .to_string();
                    self.command_outputs.insert(
                        name.clone(),
                        CommandOutput {
                            stdout: stdout_str.clone(),
                            exit_code: exit_code.unwrap_or(-1),
                        },
                    );
                    if self.popups_open {
                        self.broadcast_cmd_update(name, &stdout_str);
                    }
                }
                false
            }
            Event::ModeUpdate(mode_info) => match self.role {
                Role::Daemon => {
                    let is_initial = self.mode_info.is_none() && self.has_permission;
                    self.session_name = mode_info.session_name.clone().unwrap_or_default();
                    self.mode = mode_info.mode;
                    self.mode_info = Some(mode_info);
                    self.apply_system_theme_once();
                    if is_initial {
                        self.run_deferred_init();
                    }
                    self.sync_popups();
                    false
                }
                Role::Hud | Role::Tooltip => {
                    let is_owner = self.own_client_id == self.owner_client;
                    let base = mode_info.base_mode.unwrap_or_else(|| self.resolve_base_mode());
                    match popup_action(is_owner, mode_info.mode, base) {
                        PopupAction::Ignore => false,
                        PopupAction::Close => {
                            close_self();
                            false
                        }
                        PopupAction::Update => {
                            // zellij sends several identical ModeUpdates per mode
                            // switch; re-rendering each one mid-resize can show
                            // an intermediate state.
                            if self.mode_info.as_ref() == Some(&mode_info) {
                                return false;
                            }
                            self.session_name = mode_info.session_name.clone().unwrap_or_default();
                            self.mode = mode_info.mode;
                            self.mode_info = Some(mode_info);
                            self.apply_system_theme_once();
                            true
                        }
                    }
                }
            },
            Event::TabUpdate(tabs) => match self.role {
                Role::Daemon => {
                    // Closing the active tab destroys the popups silently.
                    let reopen = self.popups_open && tab_vanished(self.prev_active_tab_id, &tabs);
                    self.prev_active_tab_id = active_tab_id(&tabs);
                    self.tabs = tabs;
                    if reopen {
                        self.popups_open = false;
                        self.sync_popups();
                    }
                    false
                }
                Role::Hud | Role::Tooltip => {
                    let old_tabs = std::mem::replace(&mut self.tabs, tabs);
                    tabs_changed_visibly(&old_tabs, &self.tabs)
                }
            },
            Event::Timer(_) => {
                if self.role == Role::Daemon {
                    set_timeout(1.0);
                    if self.has_permission {
                        let old_cwd = self.cwd.clone();
                        self.update_cwd_from_focused_pane();
                        if self.cwd != old_cwd && self.popups_open {
                            self.send_cwd_update();
                        }
                        self.tick_command_widgets();
                    }
                }
                false
            }
            _ => false,
        }
    }

    fn pipe(&mut self, message: PipeMessage) -> bool {
        if self.role != Role::Hud {
            return false;
        }
        let payload = message.payload.as_deref().unwrap_or("");
        match message.name.as_str() {
            "cmd_update" => {
                // Payload: "client_id:name:value".
                if let Some((client_id, name, value)) = parse_cmd_update_payload(payload) {
                    if client_id == self.owner_client {
                        self.command_outputs.insert(
                            name.to_string(),
                            CommandOutput {
                                stdout: value.to_string(),
                                exit_code: 0,
                            },
                        );
                        return true;
                    }
                }
                false
            }
            "cwd_update" => {
                // Payload: "client_id:path".
                if let Some((client_id, cwd)) = parse_client_prefixed(payload) {
                    if client_id == self.owner_client {
                        self.cwd = PathBuf::from(cwd);
                        return true;
                    }
                }
                false
            }
            _ => false,
        }
    }

    fn render(&mut self, rows: usize, cols: usize) {
        match self.role {
            Role::Hud => {
                let c = &self.hud_config;
                let bar_bg = c.resolve_color_with_accent(&c.bar_bg, &c.palette, self.mode);
                let bar_bg_esc = bar_bg.bg();
                let reset = "\x1b[0m";
                let left = self.render_format(&self.hud_config.format_left.clone(), &bar_bg);
                let center_fmt = self.hud_config.format_center.clone();
                let right = self.render_format(&self.hud_config.format_right.clone(), &bar_bg);

                let center = if center_fmt.is_empty() {
                    String::new()
                } else {
                    self.render_format(&center_fmt, &bar_bg)
                };

                let left_visible   = visible_len(&left);
                let center_visible = visible_len(&center);
                let right_visible  = visible_len(&right);

                // Distribute remaining space so that center sits at the absolute
                // middle of the bar.  Guarantee left_gap + right_gap == remaining
                // to prevent the total from exceeding cols on overflow.
                let remaining    = cols.saturating_sub(left_visible + center_visible + right_visible);
                let center_start = (cols.saturating_sub(center_visible)) / 2;
                let left_gap     = center_start.saturating_sub(left_visible).min(remaining);
                let right_gap    = remaining - left_gap;

                // gap_bg: always reset before gap spaces so the last widget's
                // background colour does not bleed into the empty space.
                let gap_bg = format!("{reset}{bar_bg_esc}");

                print!(
                    "{bar_bg_esc}{left}{gap_bg}{lg}{center}{gap_bg}{rg}{right}{reset}",
                    lg = " ".repeat(left_gap),
                    rg = " ".repeat(right_gap),
                );
            }
            Role::Tooltip => {
                self.request_tooltip_size(rows, cols);
                if self.tooltip_is_empty() {
                    self.render_tooltip_icon();
                } else {
                    self.render_tooltip(rows, cols);
                }
            }
            Role::Daemon => {}
        }
    }
}
