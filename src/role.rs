//! The plugin's role marker.

/// Plugin role within the zellij-hud system.
///
/// One WASM binary, three roles distinguished at load time by config flags:
/// the Daemon runs in the background and opens the popups, the HUD popup
/// renders the status bar, the Tooltip popup renders the which-key
/// keybinding hints.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Role {
    /// Background daemon that opens the HUD and tooltip popups.
    #[default]
    Daemon,
    /// Status bar popup on the bottom row.
    Hud,
    /// Which-key tooltip popup, by default right above the HUD.
    Tooltip,
}
