//! Per-connection graphical launch context. Never import these values into the daemon environment.
use serde::{Deserialize, Serialize};
use std::{env, os::unix::fs::MetadataExt, path::PathBuf, process::Command};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct GraphicalSession {
    pub wayland_display: String,
    pub niri_socket: Option<String>,
    pub x11_display: Option<String>,
}
impl GraphicalSession {
    pub fn current() -> Option<Self> {
        let wayland_display = env::var("WAYLAND_DISPLAY").ok().filter(|s| !s.is_empty())?;
        Some(Self {wayland_display,niri_socket:env::var("NIRI_SOCKET").ok(),x11_display:env::var("DISPLAY").ok()})
    }
    pub fn socket_path(&self) -> Option<PathBuf> {
        let path=PathBuf::from(&self.wayland_display);
        if path.is_absolute(){Some(path)}else{Some(PathBuf::from(env::var_os("XDG_RUNTIME_DIR")?).join(path))}
    }
    pub fn application_id(base:&str)->String {
        Self::current().and_then(|s|s.socket_path()).and_then(|p|p.metadata().ok()).map_or_else(||base.to_owned(),|m|format!("{base}.s{:x}_{:x}",m.dev(),m.ino()))
    }
    pub fn configure(&self,cmd:&mut Command){
        cmd.env("WAYLAND_DISPLAY",&self.wayland_display);
        for (key,value) in [("DISPLAY",&self.x11_display),("NIRI_SOCKET",&self.niri_socket)]{cmd.env_remove(key);if let Some(value)=value{cmd.env(key,value);}}
    }
}
