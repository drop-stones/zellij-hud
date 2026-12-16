//! Daemon role: runs in the background (one instance per client), opens the
//! HUD and Tooltip popups when its client enters a non-base mode, runs the
//! command widgets and forwards their results and the CWD to the HUD.

use std::collections::BTreeMap;

use zellij_tile::prelude::*;

use zellij_hud::commands::{shell_escape, CommandOutput, CMD_CONTEXT_USER};
use zellij_hud::decisions::{daemon_action, DaemonAction};
use zellij_hud::keybinds::get_actions_for_mode;
use zellij_hud::tabs::{active_tab_id, tab_vanished};
use zellij_hud::tooltip_layout::{popup_corners, tooltip_popup_size};

use crate::{
    State, CONFIG_INITIAL_MODE_INFO, CONFIG_INITIAL_TABS, CONFIG_IS_HUD, CONFIG_IS_TOOLTIP,
    CONFIG_OWNER_CLIENT,
};

/// Plugin alias the popups are opened with.
///
/// `open_plugin_popup` does not resolve `zellij:OWN_URL`, so the Daemon opens
/// its own plugin through the alias users define in their `plugins` block
/// (`zellij-hud location="..."`) and load via `load_plugins { "zellij-hud" }`.
pub(crate) const POPUP_PLUGIN_ALIAS: &str = "zellij-hud";

/// Requested HUD width; zellij clamps it to the full viewport width.
const HUD_WIDTH: usize = 10_000;

impl State {
    pub(crate) fn daemon_load(&mut self, configuration: BTreeMap<String, String>) {
        self.owner_client = self.own_client_id;
        self.plugin_config = configuration;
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

    pub(crate) fn daemon_update(&mut self, event: Event) -> bool {
        match event {
            Event::PermissionRequestResult(PermissionStatus::Granted) => {
                self.has_permission = true;
                self.daemon_init();
                // ModeUpdate may have arrived before the grant.
                self.sync_popups();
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
            }
            Event::ModeUpdate(mode_info) => {
                let is_initial = self.mode_info.is_none() && self.has_permission;
                self.session_name = mode_info.session_name.clone().unwrap_or_default();
                self.mode = mode_info.mode;
                self.mode_info = Some(mode_info);
                self.apply_system_theme_once();
                if is_initial {
                    self.daemon_init();
                }
                self.sync_popups();
            }
            Event::TabUpdate(tabs) => {
                // Closing the active tab destroys the popups silently.
                let reopen = self.popups_open && tab_vanished(self.prev_active_tab_id, &tabs);
                self.prev_active_tab_id = active_tab_id(&tabs);
                self.tabs = tabs;
                if reopen {
                    self.popups_open = false;
                    self.sync_popups();
                }
            }
            Event::Timer(_) => {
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
            _ => {}
        }
        // The Daemon draws nothing.
        false
    }

    /// One-time setup after permission is granted.
    ///
    /// Called from PermissionRequestResult(Granted) or the first ModeUpdate
    /// after it. Guarded by `init_done`.
    fn daemon_init(&mut self) {
        if self.init_done {
            return;
        }
        self.init_done = true;
        // Only matters when loaded as a pane (e.g. `zellij plugin -- zellij-hud`);
        // a `load_plugins` background instance has no pane to hide.
        hide_self();
        // Results are cached and forwarded to the HUD via config/pipe.
        self.run_all_command_widgets();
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

    /// Open the HUD and Tooltip as info popups (unfocused, visible only to
    /// this client, carried along by zellij on tab switches).
    ///
    /// The tooltip is opened first: popups sharing a corner stack with the
    /// most recently opened one nearest the corner, which keeps the HUD on
    /// the bottom row with the tooltip right above it.
    pub(crate) fn open_popups(&mut self) {
        let Some(mode_info) = &self.mode_info else {
            return;
        };
        let (tooltip_corner, hud_corner) = popup_corners(&self.hud_config.tooltip_position);

        if self.hud_config.enable_tooltip {
            let actions = get_actions_for_mode(mode_info, self.mode);
            let (height, width) = tooltip_popup_size(&actions, self.hud_config.tooltip_border);
            open_plugin_popup_with_options(
                POPUP_PLUGIN_ALIAS,
                self.popup_config(CONFIG_IS_TOOLTIP),
                0,
                0,
                width,
                height,
                popup_options(tooltip_corner),
            );
        }
        if self.hud_config.enable_status_bar {
            let mut config = self.popup_config(CONFIG_IS_HUD);
            // Include latest command widget results so the HUD renders complete.
            for (name, output) in &self.command_outputs {
                if output.exit_code == 0 && !output.stdout.is_empty() {
                    config.insert(format!("cmd_result_{}", name), output.stdout.clone());
                }
            }
            open_plugin_popup_with_options(
                POPUP_PLUGIN_ALIAS,
                config,
                0,
                0,
                HUD_WIDTH,
                1,
                popup_options(hud_corner),
            );
        }
        self.popups_open = true;
    }

    /// Configuration for a popup: the user's config plus the role flag and
    /// a snapshot of the Daemon's state.
    fn popup_config(&self, role_key: &str) -> BTreeMap<String, String> {
        let mut config = self.plugin_config.clone();
        config.insert(role_key.to_string(), "true".to_string());
        config.insert(CONFIG_OWNER_CLIENT.to_string(), self.own_client_id.to_string());
        config.insert("initial_mode".to_string(), format!("{:?}", self.mode));
        config.insert("session_name".to_string(), self.session_name.clone());
        config.insert("initial_cwd".to_string(), self.cwd.to_string_lossy().to_string());
        if let Some(json) = self.mode_info.as_ref().and_then(|mi| serde_json::to_string(mi).ok()) {
            config.insert(CONFIG_INITIAL_MODE_INFO.to_string(), json);
        }
        if let Ok(json) = serde_json::to_string(&self.tabs) {
            config.insert(CONFIG_INITIAL_TABS.to_string(), json);
        }
        config
    }
}

fn popup_options(corner: PopupCorner) -> PopupOptions {
    PopupOptions::default().focused(false).corner(corner)
}
