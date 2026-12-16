mod daemon;
mod flatten;
mod popup;
pub(crate) mod render;
mod tooltip;

use zellij_tile::prelude::*;

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;

// Re-exported at the crate root for the rendering modules (`crate::keybinds`, ...).
use zellij_hud::{action_types, config, keybinds};
use zellij_hud::commands::CommandOutput;
use zellij_hud::keybinds::ModeActions;
use zellij_hud::role::Role;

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
    // ---- Shared ----
    pub(crate) role: Role,
    pub(crate) mode: InputMode,
    pub(crate) mode_info: Option<ModeInfo>,
    pub(crate) tabs: Vec<TabInfo>,
    pub(crate) has_permission: bool,
    /// CWD of the focused pane (Daemon polls it, the HUD displays it)
    pub(crate) cwd: PathBuf,
    /// Session name
    pub(crate) session_name: String,
    /// Raw plugin config from load() (the Daemon forwards it to the popups)
    pub(crate) plugin_config: BTreeMap<String, String>,
    /// Parsed configuration
    pub(crate) hud_config: HudConfig,
    /// Output from command widgets, keyed by widget name (the Daemon runs
    /// them, the HUD displays the forwarded results).
    pub(crate) command_outputs: HashMap<String, CommandOutput>,
    /// This instance's client ID (from get_plugin_ids).
    pub(crate) own_client_id: ClientId,
    /// The client a popup belongs to. For the Daemon: same as own_client_id.
    /// zellij clones popups for every client; only the owner's instance reacts.
    pub(crate) owner_client: ClientId,

    // ---- Daemon ----
    /// Whether the popups are believed to be open.
    pub(crate) popups_open: bool,
    /// `tab_id` of the client's active tab at the last TabUpdate.
    pub(crate) prev_active_tab_id: Option<usize>,
    /// Per-command timer counters for interval tracking.
    pub(crate) command_timers: HashMap<String, u32>,
    /// Whether daemon_init() has already executed (prevents double-execution).
    pub(crate) init_done: bool,

    // ---- Tooltip ----
    /// Last requested popup size (height, width).
    pub(crate) tooltip_popup_size: (usize, usize),
    /// Keybindings of the current mode, extracted once per mode change
    /// instead of on every render.
    pub(crate) mode_actions: ModeActions,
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
            command_outputs: HashMap::new(),
            command_timers: HashMap::new(),
            own_client_id: 0,
            owner_client: 0,
            init_done: false,
            tooltip_popup_size: (0, 0),
            mode_actions: ModeActions::default(),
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
        request_permission(PERMISSIONS);

        match self.role {
            Role::Daemon => self.daemon_load(configuration),
            Role::Hud | Role::Tooltip => self.popup_load(configuration),
        }
    }

    fn update(&mut self, event: Event) -> bool {
        match self.role {
            Role::Daemon => self.daemon_update(event),
            Role::Hud | Role::Tooltip => self.popup_update(event),
        }
    }

    fn pipe(&mut self, message: PipeMessage) -> bool {
        match self.role {
            Role::Daemon => false,
            Role::Hud | Role::Tooltip => self.popup_pipe(message),
        }
    }

    fn render(&mut self, rows: usize, cols: usize) {
        match self.role {
            Role::Daemon => {}
            Role::Hud => self.render_hud(cols),
            Role::Tooltip => self.render_tooltip_popup(rows, cols),
        }
    }
}
