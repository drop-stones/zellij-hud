//! HUD and Tooltip roles: info popups opened by the Daemon. They seed their
//! state from the Daemon's config, follow their owner client's mode, and
//! close themselves when it returns to the base mode.

use std::collections::BTreeMap;
use std::path::PathBuf;

use zellij_tile::prelude::*;

use zellij_hud::action_types::ActionType;
use zellij_hud::commands::CommandOutput;
use zellij_hud::decisions::{popup_action, PopupAction};
use zellij_hud::input_mode::mode_from_str;
use zellij_hud::keybinds::{get_actions_for_mode, ModeActions};
use zellij_hud::pipe::{parse_client_prefixed, parse_cmd_update_payload};
use zellij_hud::role::Role;
use zellij_hud::tabs::tabs_changed_visibly;
use zellij_hud::text::visible_len;
use zellij_hud::tooltip_layout::tooltip_popup_size;

use crate::{State, CONFIG_INITIAL_MODE_INFO, CONFIG_INITIAL_TABS, CONFIG_OWNER_CLIENT};

impl State {
    pub(crate) fn popup_load(&mut self, configuration: BTreeMap<String, String>) {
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
            self.refresh_mode_actions();
            // Matches the size the Daemon opened us with.
            self.tooltip_popup_size =
                tooltip_popup_size(&self.mode_actions, self.hud_config.tooltip_border);
        }

        subscribe(&[
            EventType::ModeUpdate,
            EventType::TabUpdate,
            EventType::PermissionRequestResult,
        ]);
    }

    pub(crate) fn popup_update(&mut self, event: Event) -> bool {
        match event {
            Event::PermissionRequestResult(result) => {
                if result == PermissionStatus::Granted {
                    self.has_permission = true;
                }
                true
            }
            Event::ModeUpdate(mode_info) => {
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
                        if self.role == Role::Tooltip {
                            self.refresh_mode_actions();
                        }
                        true
                    }
                }
            }
            Event::TabUpdate(tabs) => {
                let old_tabs = std::mem::replace(&mut self.tabs, tabs);
                tabs_changed_visibly(&old_tabs, &self.tabs)
            }
            _ => false,
        }
    }

    pub(crate) fn popup_pipe(&mut self, message: PipeMessage) -> bool {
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

    /// HUD: render the status bar row.
    pub(crate) fn render_hud(&self, cols: usize) {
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

    /// Tooltip: request the right size, then draw the hints (or the mode
    /// icon for a mode without bindings).
    pub(crate) fn render_tooltip_popup(&mut self, rows: usize, cols: usize) {
        self.request_tooltip_size(rows, cols);
        if self.mode_actions.is_empty() {
            self.render_tooltip_icon();
        } else {
            self.render_tooltip(rows, cols);
        }
    }

    /// Tooltip: request the popup size for the current mode, from render().
    ///
    /// Mirrors zellij's own mode-hints popup: compare against the size
    /// actually being rendered, and request each wanted size only once (it
    /// may be clamped to the viewport and never match). The caller renders
    /// right away; zellij drops a render whose size no longer matches and
    /// asks for a fresh one at the new size.
    fn request_tooltip_size(&mut self, rows: usize, cols: usize) {
        let wanted = tooltip_popup_size(&self.mode_actions, self.hud_config.tooltip_border);
        if (rows, cols) != wanted && self.tooltip_popup_size != wanted {
            self.tooltip_popup_size = wanted;
            let (height, width) = wanted;
            set_popup_size(width, height);
        }
    }

    /// Tooltip: re-extract the current mode's keybindings.
    fn refresh_mode_actions(&mut self) {
        self.mode_actions = match &self.mode_info {
            Some(mi) => get_actions_for_mode(mi, self.mode),
            None => ModeActions::default(),
        };
    }

    /// Tooltip for a mode without bindings: a single cell showing the mode icon.
    fn render_tooltip_icon(&self) {
        let c = &self.hud_config;
        let mode_switch = ActionType::SwitchToMode(self.mode);
        let icon = mode_switch.icon();
        let fg = c.resolve_color_with_accent("accent", &c.palette, self.mode).fg();
        let bg = c.resolve_color_with_accent(&c.tooltip_bg, &c.palette, self.mode).bg();
        print!("{bg}{fg}{icon}\x1b[0m");
    }
}
