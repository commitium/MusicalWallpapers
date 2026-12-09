use std::path::PathBuf;

pub fn runtime_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("XDG_RUNTIME_DIR") {
        return PathBuf::from(dir).join("musicalwallpapers");
    }
    let uid = unsafe { libc::getuid() };
    PathBuf::from(format!("/tmp/musicalwallpapers-{uid}"))
}

pub fn socket_path() -> PathBuf {
    runtime_dir().join("mwp.sock")
}

pub fn pid_path() -> PathBuf {
    runtime_dir().join("mwp.pid")
}

pub fn log_path() -> PathBuf {
    let base = std::env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("HOME")
                .map(|home| PathBuf::from(home).join(".local/state"))
        })
        .unwrap_or_else(|| PathBuf::from("/tmp"));
    base.join("musicalwallpapers/mwp.log")
}

pub fn default_config_path() -> PathBuf {
    if let Some(dir) = std::env::var_os("XDG_CONFIG_HOME") {
        return PathBuf::from(dir).join("musicalwallpapers/config.toml");
    }
    let mut home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    home.push(".config/musicalwallpapers/config.toml");
    home
}

pub fn read_pid() -> Option<u32> {
    let text = std::fs::read_to_string(pid_path()).ok()?;
    text.trim().parse().ok()
}

pub fn pid_alive(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    unsafe { libc::kill(pid as i32, 0) == 0 }
}
