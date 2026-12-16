//! Helpers for the inter-instance pipe protocol.
//!
//! The daemon forwards command widget results and CWD changes to the HUD
//! popup via `pipe_message_to_plugin` using string payloads. These pure parsers live here so the bin-side handlers
//! stay focused on side effects.

use zellij_tile::prelude::ClientId;

/// Parse a `"client_id:rest"` payload — the common envelope of the pipe
/// messages (e.g. cwd_update). Returns the parsed client_id and a borrowed
/// slice of the remainder, leaving payload-specific parsing to the caller.
pub fn parse_client_prefixed(payload: &str) -> Option<(ClientId, &str)> {
    let (id_str, rest) = payload.split_once(':')?;
    let cid: ClientId = id_str.parse().ok()?;
    Some((cid, rest))
}

/// Parse a `"client_id:name:value"` cmd_update pipe payload.
///
/// `value` is everything after the second `:`, so colons inside the command
/// output are preserved (`splitn(3, ':')`).
pub fn parse_cmd_update_payload(payload: &str) -> Option<(ClientId, &str, &str)> {
    let mut parts = payload.splitn(3, ':');
    let cid_str = parts.next()?;
    let name = parts.next()?;
    let value = parts.next()?;
    let cid: ClientId = cid_str.parse().ok()?;
    Some((cid, name, value))
}

#[cfg(test)]
mod tests {
    use super::*;

    // ---- parse_client_prefixed ----

    #[test]
    fn parse_client_prefixed_returns_id_and_rest() {
        assert_eq!(parse_client_prefixed("12:hello"), Some((12, "hello")));
        // The rest is the entire suffix verbatim — including any further colons.
        assert_eq!(
            parse_client_prefixed("7:{\"key\":\"value\"}"),
            Some((7, "{\"key\":\"value\"}")),
        );
        // Empty rest is allowed (an empty path / empty JSON would fall through
        // to the caller's own validation).
        assert_eq!(parse_client_prefixed("42:"), Some((42, "")));
    }

    #[test]
    fn parse_client_prefixed_rejects_malformed_envelope() {
        assert_eq!(parse_client_prefixed(""), None);
        assert_eq!(parse_client_prefixed("noseparator"), None);
        assert_eq!(parse_client_prefixed("abc:rest"), None);
        assert_eq!(parse_client_prefixed("4294967296:rest"), None); // > ClientId::MAX
        assert_eq!(parse_client_prefixed(":rest"), None);
    }

    // ---- parse_cmd_update_payload ----

    #[test]
    fn parse_cmd_update_payload_returns_three_parts() {
        assert_eq!(
            parse_cmd_update_payload("12:git_branch:main"),
            Some((12, "git_branch", "main")),
        );
    }

    #[test]
    fn parse_cmd_update_payload_preserves_colons_in_value() {
        // Colons inside the command output (e.g., "12:34" timestamps) must
        // stay intact because the parser uses `splitn(3, ':')`. Pin that.
        assert_eq!(
            parse_cmd_update_payload("1:time:12:34:56"),
            Some((1, "time", "12:34:56")),
        );
    }

    #[test]
    fn parse_cmd_update_payload_allows_empty_value() {
        // Some widgets may emit an empty stdout; the envelope must still
        // round-trip rather than silently dropping the message.
        assert_eq!(
            parse_cmd_update_payload("5:weather:"),
            Some((5, "weather", "")),
        );
    }

    #[test]
    fn parse_cmd_update_payload_rejects_too_few_parts() {
        assert_eq!(parse_cmd_update_payload(""), None);
        assert_eq!(parse_cmd_update_payload("12"), None);
        assert_eq!(parse_cmd_update_payload("12:name"), None);
    }

    #[test]
    fn parse_cmd_update_payload_rejects_non_numeric_client_id() {
        assert_eq!(parse_cmd_update_payload("abc:foo:bar"), None);
        assert_eq!(parse_cmd_update_payload("4294967296:foo:bar"), None);
    }
}
