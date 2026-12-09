//! Native messaging host for the optional browser extension.
//!
//! The extension reports playback metadata. This process forwards that JSON
//! to the daemon. It does not read pixels, cookies, or EME state.

use std::io::{self, Read, Write};

use mwp_core::{decode_native_message, BrowserUpdate, Request};

use crate::client::exchange;

pub fn run() -> anyhow::Result<()> {
    let stdin = io::stdin();
    let mut input = stdin.lock();
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    loop {
        let n = input.read(&mut chunk)?;
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&chunk[..n]);
        while let Some((value, used)) = decode_native_message(&buf)? {
            buf.drain(..used);
            if let Ok(update) = serde_json::from_value::<BrowserUpdate>(value) {
                if let Ok(response) = exchange(&Request::BrowserUpdate { payload: update }) {
                    let _ = write_message(
                        &mut io::stdout(),
                        &serde_json::json!({ "hold": response.browser_hold }),
                    );
                }
            }
        }
        if buf.len() > 2 * 1024 * 1024 {
            return Err(anyhow::anyhow!(
                "native message buffer grew without a complete frame"
            ));
        }
    }
    Ok(())
}

pub fn write_message(stdout: &mut impl Write, value: &serde_json::Value) -> anyhow::Result<()> {
    let bytes = mwp_core::encode_native_message(value)?;
    stdout.write_all(&bytes)?;
    stdout.flush()?;
    Ok(())
}
