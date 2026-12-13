use std::collections::HashMap;
use std::ffi::CStr;

use crate::model::{Snapshot, SystemInfo};

#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "linux")]
mod linux;

#[cfg(target_os = "macos")]
pub type PlatformCollector = macos::MacCollector;
#[cfg(target_os = "linux")]
pub type PlatformCollector = linux::LinuxCollector;

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
compile_error!("rawtop only supports macOS and Linux");

pub trait Collector {
    fn system_info(&self) -> &SystemInfo;
    fn collect(&mut self) -> Snapshot;
}

/// Caches UID -> username lookups to avoid repeated passwd/DirectoryService calls each tick.
#[derive(Default)]
pub(crate) struct UserCache {
    map: HashMap<u32, String>,
}

impl UserCache {
    pub fn resolve(&mut self, uid: u32) -> String {
        if let Some(name) = self.map.get(&uid) {
            return name.clone();
        }
        let name = lookup_username(uid).unwrap_or_else(|| uid.to_string());
        self.map.insert(uid, name.clone());
        name
    }
}

fn lookup_username(uid: u32) -> Option<String> {
    // SAFETY: Single-threaded collector; getpwuid result is immediately copied into an owned String.
    unsafe {
        let pw = libc::getpwuid(uid as libc::uid_t);
        if pw.is_null() || (*pw).pw_name.is_null() {
            return None;
        }
        CStr::from_ptr((*pw).pw_name)
            .to_str()
            .ok()
            .map(str::to_owned)
    }
}
