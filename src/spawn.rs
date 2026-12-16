use std::collections::BTreeMap;

use zellij_tile::prelude::*;

use zellij_hud::keybinds::get_actions_for_mode;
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
