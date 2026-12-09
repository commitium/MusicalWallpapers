use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::time::Duration;

use anyhow::{anyhow, Context};
use mwp_core::{decode_response, encode_request, Request, Response, Status};

use crate::paths::{pid_alive, read_pid, socket_path};

pub fn exchange(request: &Request) -> anyhow::Result<Response> {
    let stream = UnixStream::connect(socket_path()).map_err(|_| {
        anyhow!(
            "MusicalWallpapers daemon is not running (no socket at {})",
            socket_path().display()
        )
    })?;
    stream.set_read_timeout(Some(Duration::from_secs(2))).ok();
    stream.set_write_timeout(Some(Duration::from_secs(2))).ok();
    let mut stream = stream;
    let line = encode_request(request)?;
    stream
        .write_all(format!("{line}\n").as_bytes())
        .context("writing to the daemon")?;
    let mut reader = BufReader::new(stream);
    let mut response = String::new();
    reader
        .read_line(&mut response)
        .context("reading from the daemon")?;
    if response.is_empty() {
        return Err(anyhow!("daemon closed the socket without a response"));
    }
    Ok(decode_response(&response)?)
}

pub fn status() -> Status {
    match exchange(&Request::Status) {
        Ok(response) => response.status.unwrap_or_else(Status::stopped),
        Err(_) => Status::stopped(),
    }
}

pub fn daemon_running() -> bool {
    read_pid().is_some_and(pid_alive) && socket_path().exists()
}
