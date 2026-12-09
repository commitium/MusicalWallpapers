//! Hyprland's private socket, used when the compositor does not send
//! `zwlr_foreign_toplevel_manager_v1` state.
//!
//! `fullscreen` is an integer: 0 is normal, 1 is fullscreen, 2 is maximized.
//! Only fullscreen pauses rendering. Maximized windows still leave other
//! monitors, and often the gaps, visible.

use serde_json::Value;
use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::time::Duration;

use super::Error;

pub fn hyprland_socket_path() -> Option<PathBuf> {
    let signature = std::env::var_os("HYPRLAND_INSTANCE_SIGNATURE")?;
    let runtime = std::env::var_os("XDG_RUNTIME_DIR")?;
    Some(
        PathBuf::from(runtime)
            .join("hypr")
            .join(signature)
            .join(".socket.sock"),
    )
}

pub fn hypr_clients_any_fullscreen(json: &str) -> Result<bool, Error> {
    let value: Value = serde_json::from_str(json).map_err(|err| Error::Backend(err.to_string()))?;
    let clients = value
        .as_array()
        .ok_or_else(|| Error::Backend("Hyprland j/clients did not return an array".into()))?;
    Ok(clients.iter().any(client_is_fullscreen))
}

fn client_is_fullscreen(client: &Value) -> bool {
    match client.get("fullscreen") {
        Some(Value::Number(number)) => number.as_i64() == Some(1),
        Some(Value::Bool(flag)) => *flag,
        _ => false,
    }
}

pub fn query_hyprland_fullscreen(socket: &std::path::Path) -> Result<bool, Error> {
    let mut stream = UnixStream::connect(socket).map_err(|err| Error::Backend(err.to_string()))?;
    stream.set_read_timeout(Some(Duration::from_millis(200)))?;
    stream.write_all(b"j/clients")?;
    let mut body = String::new();
    stream
        .read_to_string(&mut body)
        .map_err(|err| Error::Backend(err.to_string()))?;
    hypr_clients_any_fullscreen(&body)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fullscreen_integer_ignores_maximized() {
        let json = r#"[
            {"fullscreen": 0, "title": "terminal"},
            {"fullscreen": 2, "title": "editor"},
            {"fullscreen": 1, "title": "film"}
        ]"#;
        assert!(hypr_clients_any_fullscreen(json).unwrap());
        let maximized = r#"[{"fullscreen": 2}, {"fullscreen": 0}]"#;
        assert!(!hypr_clients_any_fullscreen(maximized).unwrap());
        let flag = r#"[{"fullscreen": false}, {"fullscreen": true}]"#;
        assert!(hypr_clients_any_fullscreen(flag).unwrap());
    }
}
