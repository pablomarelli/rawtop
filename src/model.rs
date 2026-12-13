use std::collections::VecDeque;

#[derive(Debug, Clone)]
pub struct CoreTier {
    pub tag: char,
    pub count: usize,
}

#[derive(Debug, Clone)]
pub struct SystemInfo {
    pub hostname: String,
    pub os_label: String,
    pub cpu_brand: String,
    pub core_tiers: Vec<CoreTier>,
    pub total_mem_bytes: u64,
    pub page_size: u64,
    pub is_root: bool,
    pub primary_mem_label: &'static str,
    pub secondary_mem_label: &'static str,
}

impl SystemInfo {
    pub fn tier_summary(&self) -> String {
        if self.core_tiers.is_empty() {
            return String::new();
        }
        let parts: Vec<String> = self
            .core_tiers
            .iter()
            .map(|t| format!("{}{}", t.count, t.tag))
            .collect();
        format!("({})", parts.join(" "))
    }
}

#[derive(Debug, Clone, Default)]
pub struct CoreUsage {
    pub id: usize,
    pub tag: char,
    pub pct: f64,
}

#[derive(Debug, Clone, Default)]
pub struct CpuSnapshot {
    pub total_pct: f64,
    pub user_pct: f64,
    pub sys_pct: f64,
    pub idle_pct: f64,
    pub cores: Vec<CoreUsage>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PressureLevel {
    #[default]
    Normal,
    Warn,
    Critical,
}

impl PressureLevel {
    pub fn label(self) -> &'static str {
        match self {
            Self::Normal => "NORMAL",
            Self::Warn => "WARN",
            Self::Critical => "CRITICAL",
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct MemoryPressure {
    pub level: PressureLevel,
    /// Kernel memory headroom percentage (0..100; higher = healthier).
    pub headroom_pct: f64,
    pub detail: String,
}

#[derive(Debug, Clone, Copy)]
pub struct MemoryLabels {
    pub app: &'static str,
    pub wired: &'static str,
    pub compressed: &'static str,
    pub cached: &'static str,
}

impl Default for MemoryLabels {
    fn default() -> Self {
        Self {
            app: "App",
            wired: "Wired",
            compressed: "Compressed",
            cached: "Cached",
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct MemorySnapshot {
    pub total: u64,
    pub used: u64,
    pub app: u64,
    pub wired: u64,
    pub compressed: u64,
    pub compressed_raw: u64,
    pub cached: u64,
    pub free: u64,
    pub swap_total: u64,
    pub swap_used: u64,
    pub pressure: MemoryPressure,
    pub labels: MemoryLabels,
}

impl MemorySnapshot {
    pub fn used_pct(&self) -> f64 {
        if self.total == 0 {
            return 0.0;
        }
        (self.used as f64 / self.total as f64) * 100.0
    }

    pub fn compression_ratio(&self) -> Option<f64> {
        if self.compressed == 0 || self.compressed_raw == 0 {
            return None;
        }
        Some(self.compressed_raw as f64 / self.compressed as f64)
    }
}

#[derive(Debug, Clone, Default)]
pub struct StorageMount {
    pub mount_point: String,
    pub fs_type: String,
    pub total_bytes: u64,
    pub used_bytes: u64,
}

impl StorageMount {
    pub fn used_pct(&self) -> f64 {
        if self.total_bytes == 0 {
            return 0.0;
        }
        (self.used_bytes as f64 / self.total_bytes as f64) * 100.0
    }
}

#[derive(Debug, Clone, Default)]
pub struct IoSnapshot {
    pub disk_read_bps: f64,
    pub disk_write_bps: f64,
    pub net_rx_bps: f64,
    pub net_tx_bps: f64,
    pub net_rx_delta_bytes: u64,
    pub net_tx_delta_bytes: u64,
    pub net_iface: String,
    pub net_ip: String,
    pub mounts: Vec<StorageMount>,
}

#[derive(Debug, Clone)]
pub struct ProcessInfo {
    pub pid: i32,
    pub start_key: u64,
    pub user: String,
    pub name: String,
    pub exe_path: Option<String>,
    pub cpu_pct: f64,
    pub mem_primary: Option<u64>,
    pub mem_secondary: Option<u64>,
    pub threads: Option<u32>,
    pub state: &'static str,
}

impl ProcessInfo {
    pub fn display_mem(&self, mode: MemDisplayMode) -> Option<u64> {
        match mode {
            MemDisplayMode::Primary => self.mem_primary,
            MemDisplayMode::Secondary => self.mem_secondary,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MemDisplayMode {
    #[default]
    Primary,
    Secondary,
}

impl MemDisplayMode {
    pub fn toggle(self) -> Self {
        match self {
            Self::Primary => Self::Secondary,
            Self::Secondary => Self::Primary,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SortField {
    #[default]
    Mem,
    Cpu,
    Pid,
}

impl SortField {
    pub fn label(self) -> &'static str {
        match self {
            Self::Mem => "MEM",
            Self::Cpu => "CPU",
            Self::Pid => "PID",
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct Snapshot {
    pub uptime_secs: u64,
    pub load_avg: [f64; 3],
    pub cpu: CpuSnapshot,
    pub memory: MemorySnapshot,
    pub io: IoSnapshot,
    pub processes: Vec<ProcessInfo>,
    pub total_procs: usize,
    pub running_procs: usize,
    pub restricted_procs: usize,
}

#[derive(Debug, Clone)]
pub struct RingHistory {
    cap: usize,
    data: VecDeque<f64>,
}

impl RingHistory {
    pub fn new(cap: usize) -> Self {
        Self {
            cap: cap.max(1),
            data: VecDeque::with_capacity(cap.max(1)),
        }
    }

    pub fn push(&mut self, value: f64) {
        if self.data.len() == self.cap {
            self.data.pop_front();
        }
        self.data.push_back(value);
    }

    pub fn as_vec(&self) -> Vec<f64> {
        self.data.iter().copied().collect()
    }

    pub fn max_value(&self) -> f64 {
        self.data.iter().copied().fold(0.0_f64, f64::max)
    }
}

const KIB: f64 = 1024.0;
const MIB: f64 = KIB * 1024.0;
const GIB: f64 = MIB * 1024.0;
const TIB: f64 = GIB * 1024.0;

pub fn format_bytes(bytes: u64) -> String {
    let b = bytes as f64;
    if b >= TIB {
        format!("{:.2} TiB", b / TIB)
    } else if b >= GIB {
        format!("{:.2} GiB", b / GIB)
    } else if b >= MIB {
        format!("{:.1} MiB", b / MIB)
    } else if b >= KIB {
        format!("{:.0} KiB", b / KIB)
    } else {
        format!("{bytes} B")
    }
}

pub fn format_bytes_compact(bytes: u64) -> String {
    let b = bytes as f64;
    if b >= TIB {
        format!("{:.1}T", b / TIB)
    } else if b >= GIB {
        format!("{:.2}G", b / GIB)
    } else if b >= MIB {
        format!("{:.1}M", b / MIB)
    } else if b >= KIB {
        format!("{:.0}K", b / KIB)
    } else {
        format!("{bytes}B")
    }
}

pub fn format_rate(bps: f64) -> String {
    let b = bps.max(0.0);
    if b >= GIB {
        format!("{:.2} GiB/s", b / GIB)
    } else if b >= MIB {
        format!("{:.1} MiB/s", b / MIB)
    } else if b >= KIB {
        format!("{:.0} KiB/s", b / KIB)
    } else {
        format!("{:.0} B/s", b)
    }
}

pub fn format_uptime(secs: u64) -> String {
    let days = secs / 86_400;
    let hours = (secs % 86_400) / 3_600;
    let mins = (secs % 3_600) / 60;
    if days > 0 {
        format!("{days}d {hours:02}h {mins:02}m")
    } else if hours > 0 {
        format!("{hours}h {mins:02}m")
    } else {
        format!("{mins}m {:02}s", secs % 60)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_bytes_and_rates_accurately() {
        assert_eq!(format_bytes(0), "0 B");
        assert_eq!(format_bytes(16 * 1024), "16 KiB");
        assert_eq!(format_bytes(512 * 1024 * 1024), "512.0 MiB");
        assert_eq!(format_bytes(24 * 1024 * 1024 * 1024), "24.00 GiB");
        assert_eq!(format_bytes_compact(879 * 1024 * 1024), "879.0M");
        assert_eq!(format_rate(1_572_864.0), "1.5 MiB/s");
        assert_eq!(format_rate(-10.0), "0 B/s");
    }

    #[test]
    fn formats_uptime() {
        assert_eq!(format_uptime(95), "1m 35s");
        assert_eq!(format_uptime(3 * 3600 + 7 * 60), "3h 07m");
        assert_eq!(format_uptime(2 * 86400 + 5 * 3600 + 9 * 60), "2d 05h 09m");
    }

    #[test]
    fn ring_history_respects_capacity() {
        let mut h = RingHistory::new(3);
        for v in [10.0, 20.0, 30.0, 40.0] {
            h.push(v);
        }
        assert_eq!(h.as_vec(), vec![20.0, 30.0, 40.0]);
        assert_eq!(h.max_value(), 40.0);
    }
}
