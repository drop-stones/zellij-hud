//! Pure decision functions extracted from `State`'s event handlers.
//!
//! Each function takes the bits of state that drive a behaviour choice and
//! returns what the bin-side caller should do next, so the popup lifecycle
//! can be covered by host tests.

use zellij_tile::prelude::InputMode;

/// What the Daemon should do after a `ModeUpdate` in the popup architecture.
#[derive(Debug, PartialEq, Eq)]
pub enum DaemonAction {
    /// Open the HUD/Tooltip popups (entered a non-base mode).
    Open,
    /// The popups close themselves on base mode; forget that they are open.
    MarkClosed,
    /// Nothing to do (already open, or not ready yet).
    Nothing,
}

/// Decide the Daemon's reaction to a mode change.
///
/// `ready` means permission is granted and enough state (ModeInfo) is known
/// to open the popups. The Daemon never closes popups itself: each popup
/// closes on its own when it sees the base mode.
pub fn daemon_action(
    mode: InputMode,
    base_mode: InputMode,
    popups_open: bool,
    ready: bool,
) -> DaemonAction {
    if mode == base_mode {
        return if popups_open {
            DaemonAction::MarkClosed
        } else {
            DaemonAction::Nothing
        };
    }
    if !popups_open && ready {
        DaemonAction::Open
    } else {
        DaemonAction::Nothing
    }
}

/// What a HUD/Tooltip popup should do after a `ModeUpdate`.
#[derive(Debug, PartialEq, Eq)]
pub enum PopupAction {
    /// Back in base mode: close self.
    Close,
    /// Non-base mode: adopt the new mode and re-render.
    Update,
    /// Event from a client other than the owner: ignore it.
    Ignore,
}

/// Decide a popup's reaction to a mode change.
///
/// zellij clones plugin instances for every connected client, so a popup's
/// clones also receive other clients' mode changes. Only the instance whose
/// client is the popup's owner may react; otherwise another client returning
/// to base mode would close the owner's popup.
pub fn popup_action(is_owner: bool, mode: InputMode, base_mode: InputMode) -> PopupAction {
    if !is_owner {
        PopupAction::Ignore
    } else if mode == base_mode {
        PopupAction::Close
    } else {
        PopupAction::Update
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // ---- daemon_action ----

    #[test]
    fn daemon_opens_on_entering_non_base_mode() {
        assert_eq!(
            daemon_action(InputMode::Pane, InputMode::Locked, false, true),
            DaemonAction::Open,
        );
    }

    #[test]
    fn daemon_does_not_reopen_while_open() {
        // Mode changes within non-base modes are handled by the popups.
        assert_eq!(
            daemon_action(InputMode::Tab, InputMode::Locked, true, true),
            DaemonAction::Nothing,
        );
    }

    #[test]
    fn daemon_waits_until_ready() {
        assert_eq!(
            daemon_action(InputMode::Pane, InputMode::Locked, false, false),
            DaemonAction::Nothing,
        );
    }

    #[test]
    fn daemon_marks_closed_on_base_mode() {
        assert_eq!(
            daemon_action(InputMode::Locked, InputMode::Locked, true, true),
            DaemonAction::MarkClosed,
        );
        assert_eq!(
            daemon_action(InputMode::Locked, InputMode::Locked, false, true),
            DaemonAction::Nothing,
        );
    }

    // ---- popup_action ----

    #[test]
    fn popup_closes_on_base_mode() {
        assert_eq!(
            popup_action(true, InputMode::Locked, InputMode::Locked),
            PopupAction::Close,
        );
    }

    #[test]
    fn popup_updates_on_non_base_mode_including_text_input() {
        for mode in [InputMode::Pane, InputMode::RenameTab, InputMode::EnterSearch] {
            assert_eq!(popup_action(true, mode, InputMode::Locked), PopupAction::Update);
        }
    }

    #[test]
    fn popup_clone_of_other_client_ignores_mode_changes() {
        for mode in [InputMode::Locked, InputMode::Pane] {
            assert_eq!(popup_action(false, mode, InputMode::Locked), PopupAction::Ignore);
        }
    }
}
