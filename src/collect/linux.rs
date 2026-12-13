use std::collections::{HashMap, HashSet};
use std::ffi::{CStr, CString, c_int};
use std::fs;
use std::mem::MaybeUninit;
use std::path::Path;
use std::ptr;
use std::time::Instant;

use crate::collect::{Collector, UserCache};
use crate::model::{
    CoreUsage, CpuSnapshot, IoSnapshot, MemoryLabels, MemoryPressure, MemorySnapshot,
    PressureLevel, ProcessInfo, Snapshot, StorageMount, SystemInfo,
};

pub struct LinuxCollector {
    info: SystemInfo,
    clk_tck: f64,
    users: UserCache,
    prev_tick: Instant,
    prev_cores: Vec<[u64; 3]>,
    prev_proc_ticks: HashMap<(i32, u64), u64>,
    proc_exe_cache: HashMap<(i32, u64), Option<String>>,
    prev_disk: (u64, u64),
    prev_net: (u64, u64),
}

impl LinuxCollector {
    pub fn new() -> Self {
        let info = read_system_info();
        // SAFETY: Standard POSIX sysconf query.
        let hz = unsafe { libc::sysconf(libc::_SC_CLK_TCK) };
        let clk_tck = if hz > 0 { hz as f64 } else { 100.0 };
        let prev_cores = read_core_ticks();
        let prev_disk = read_disk_bytes();
        let prev_net = read_net_bytes();

        let mut collector = Self {
            info,
            clk_tck,
            users: UserCache::default(),
            prev_tick: Instant::now(),
            prev_cores,
            prev_proc_ticks: HashMap::new(),
            proc_exe_cache: HashMap::new(),
            prev_disk,
            prev_net,
        };
        let _ = collector.collect_processes(0.0);
        collector.prev_tick = Instant::now();
        collector
    }

    fn collect_cpu(&mut self) -> CpuSnapshot {
        let current = read_core_ticks();
        let mut cores = Vec::with_capacity(current.len());
        let mut sum_user = 0u64;
        let mut sum_sys = 0u64;
        let mut sum_idle = 0u64;

        for (idx, cur) in current.iter().enumerate() {
            let prev = self.prev_cores.get(idx).copied().unwrap_or(*cur);
            let du = cur[0].saturating_sub(prev[0]);
            let ds = cur[1].saturating_sub(prev[1]);
            let di = cur[2].saturating_sub(prev[2]);
            let total = du + ds + di;
            let pct = if total > 0 {
                ((du + ds) as f64 / total as f64) * 100.0
            } else {
                0.0
            };
            sum_user += du;
            sum_sys += ds;
            sum_idle += di;
            cores.push(CoreUsage {
                id: idx,
                tag: 'C',
                pct,
            });
        }
        self.prev_cores = current;

        let total_all = sum_user + sum_sys + sum_idle;
        if total_all == 0 {
            return CpuSnapshot {
                idle_pct: 100.0,
                cores,
                ..CpuSnapshot::default()
            };
        }
        let user_pct = (sum_user as f64 / total_all as f64) * 100.0;
        let sys_pct = (sum_sys as f64 / total_all as f64) * 100.0;
        let idle_pct = (sum_idle as f64 / total_all as f64) * 100.0;
        CpuSnapshot {
            total_pct: (user_pct + sys_pct).min(100.0),
            user_pct,
            sys_pct,
            idle_pct,
            cores,
        }
    }

    fn collect_memory(&self) -> MemorySnapshot {
        let content = fs::read_to_string("/proc/meminfo").unwrap_or_default();
        let mut kv: HashMap<&str, u64> = HashMap::new();
        for line in content.lines() {
            if let Some((k, rest)) = line.split_once(':')
                && let Some(num) = rest.split_whitespace().next()
                && let Ok(val) = num.parse::<u64>()
            {
                kv.insert(k.trim(), val.saturating_mul(1024));
            }
        }

        let total = kv.get("MemTotal").copied().unwrap_or(self.info.total_mem_bytes);
        let free = kv.get("MemFree").copied().unwrap_or(0);
        let buffers = kv.get("Buffers").copied().unwrap_or(0);
        let file_cached = kv.get("Cached").copied().unwrap_or(0);
        let s_reclaimable = kv.get("SReclaimable").copied().unwrap_or(0);
        let s_unreclaim = kv.get("SUnreclaim").copied().unwrap_or(0);
        let page_tables = kv.get("PageTables").copied().unwrap_or(0);
        let kernel_stack = kv.get("KernelStack").copied().unwrap_or(0);
        let zswap = kv.get("Zswap").copied().unwrap_or(0);
        let avail = kv
            .get("MemAvailable")
            .copied()
            .unwrap_or_else(|| free + buffers + file_cached + s_reclaimable);

        let used = total.saturating_sub(avail);
        let wired = s_unreclaim
            .saturating_add(page_tables)
            .saturating_add(kernel_stack);
        let compressed = zswap;
        let app = used.saturating_sub(wired).saturating_sub(compressed);
        let cached = buffers
            .saturating_add(file_cached)
            .saturating_add(s_reclaimable);

        let swap_total = kv.get("SwapTotal").copied().unwrap_or(0);
        let swap_free = kv.get("SwapFree").copied().unwrap_or(0);
        let swap_used = swap_total.saturating_sub(swap_free);

        let pressure = read_memory_pressure(total, avail);

        MemorySnapshot {
            total,
            used,
            app,
            wired,
            compressed,
            compressed_raw: 0,
            cached,
            free,
            swap_total,
            swap_used,
            pressure,
            labels: MemoryLabels {
                app: "Anon",
                wired: "Kernel",
                compressed: "Zswap",
                cached: "Cache",
            },
        }
    }

    fn collect_io(&mut self, dt_secs: f64) -> IoSnapshot {
        let cur_disk = read_disk_bytes();
        let cur_net = read_net_bytes();
        let rx_delta = cur_net.0.saturating_sub(self.prev_net.0);
        let tx_delta = cur_net.1.saturating_sub(self.prev_net.1);
        let (net_iface, net_ip) = read_active_iface();
        let (disk_read_bps, disk_write_bps, net_rx_bps, net_tx_bps) = if dt_secs > 0.0 {
            (
                cur_disk.0.saturating_sub(self.prev_disk.0) as f64 / dt_secs,
                cur_disk.1.saturating_sub(self.prev_disk.1) as f64 / dt_secs,
                rx_delta as f64 / dt_secs,
                tx_delta as f64 / dt_secs,
            )
        } else {
            (0.0, 0.0, 0.0, 0.0)
        };
        self.prev_disk = cur_disk;
        self.prev_net = cur_net;
        IoSnapshot {
            disk_read_bps,
            disk_write_bps,
            net_rx_bps,
            net_tx_bps,
            net_rx_delta_bytes: rx_delta,
            net_tx_delta_bytes: tx_delta,
            net_iface,
            net_ip,
            mounts: read_mounts(),
        }
    }

    fn collect_processes(&mut self, dt_secs: f64) -> (Vec<ProcessInfo>, usize) {
        let Ok(entries) = fs::read_dir("/proc") else {
            return (Vec::new(), 0);
        };
        let mut procs = Vec::new();
        let mut live = HashSet::new();
        let mut running = 0usize;

        for entry in entries.flatten() {
            let Some(name_str) = entry.file_name().to_str().map(str::to_owned) else {
                continue;
            };
            let Ok(pid) = name_str.parse::<i32>() else {
                continue;
            };
            let proc_dir = entry.path();
            let Ok(stat) = fs::read_to_string(proc_dir.join("stat")) else {
                continue;
            };
            let Some((comm, state_ch, cpu_ticks, starttime)) = parse_proc_stat(&stat) else {
                continue;
            };
            let key = (pid, starttime);
            live.insert(key);

            let state = match state_ch {
                'R' => {
                    running += 1;
                    "RUN"
                }
                'S' | 'D' => "SLP",
                'T' | 't' => "STP",
                'Z' => "ZMB",
                'I' => "IDL",
                _ => "?",
            };

            let status = fs::read_to_string(proc_dir.join("status")).unwrap_or_default();
            let (uid, rss, anon, threads) = parse_proc_status(&status);
            let user = uid.map(|u| self.users.resolve(u)).unwrap_or_else(|| "?".into());

            let prev = self.prev_proc_ticks.insert(key, cpu_ticks);
            let cpu_pct = match prev {
                Some(p) if dt_secs > 0.0 => {
                    let delta_secs = cpu_ticks.saturating_sub(p) as f64 / self.clk_tck;
                    (delta_secs / dt_secs) * 100.0
                }
                _ => 0.0,
            };

            let exe_path = self
                .proc_exe_cache
                .entry(key)
                .or_insert_with(|| {
                    fs::read_link(proc_dir.join("exe"))
                        .ok()
                        .map(|p| p.to_string_lossy().into_owned())
                })
                .clone();

            procs.push(ProcessInfo {
                pid,
                start_key: starttime,
                user,
                name: comm,
                exe_path,
                cpu_pct,
                mem_primary: rss,
                mem_secondary: anon,
                threads,
                state,
            });
        }

        self.prev_proc_ticks.retain(|k, _| live.contains(k));
        self.proc_exe_cache.retain(|k, _| live.contains(k));
        (procs, running)
    }
}

impl Collector for LinuxCollector {
    fn system_info(&self) -> &SystemInfo {
        &self.info
    }

    fn collect(&mut self) -> Snapshot {
        let now = Instant::now();
        let dt_secs = now.duration_since(self.prev_tick).as_secs_f64();
        self.prev_tick = now;

        let cpu = self.collect_cpu();
        let memory = self.collect_memory();
        let io = self.collect_io(dt_secs);
        let (processes, running_procs) = self.collect_processes(dt_secs);
        let total_procs = processes.len();

        Snapshot {
            uptime_secs: read_uptime_secs(),
            load_avg: read_load_avg(),
            cpu,
            memory,
            io,
            processes,
            total_procs,
            running_procs,
            restricted_procs: 0,
        }
    }
}

fn read_system_info() -> SystemInfo {
    let hostname = fs::read_to_string("/proc/sys/kernel/hostname")
        .map(|s| s.trim().to_owned())
        .unwrap_or_else(|_| "localhost".into());
    let (release, arch) = read_uname();
    let os_label = format!("Linux {release} ({arch})");
    let cpu_brand = read_cpu_model();

    let total_mem_bytes = fs::read_to_string("/proc/meminfo")
        .ok()
        .and_then(|s| {
            s.lines()
                .find(|l| l.starts_with("MemTotal:"))
                .and_then(|l| l.split_whitespace().nth(1))
                .and_then(|n| n.parse::<u64>().ok())
                .map(|kib| kib * 1024)
        })
        .unwrap_or(0);

    // SAFETY: Standard POSIX sysconf query.
    let ps = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
    let page_size = if ps > 0 { ps as u64 } else { 4096 };
    // SAFETY: Trivial POSIX getter.
    let is_root = unsafe { libc::geteuid() == 0 };

    SystemInfo {
        hostname,
        os_label,
        cpu_brand,
        core_tiers: Vec::new(),
        total_mem_bytes,
        page_size,
        is_root,
        primary_mem_label: "rss",
        secondary_mem_label: "anon",
    }
}

fn read_uname() -> (String, String) {
    let mut uts = MaybeUninit::<libc::utsname>::uninit();
    // SAFETY: uts points to valid writable utsname storage.
    if unsafe { libc::uname(uts.as_mut_ptr()) } != 0 {
        return ("?".into(), std::env::consts::ARCH.into());
    }
    // SAFETY: uname succeeded and initialized uts.
    let uts = unsafe { uts.assume_init() };
    // SAFETY: release and machine are NUL-terminated C strings.
    let release = unsafe { CStr::from_ptr(uts.release.as_ptr()) }
        .to_string_lossy()
        .into_owned();
    let arch = unsafe { CStr::from_ptr(uts.machine.as_ptr()) }
        .to_string_lossy()
        .into_owned();
    (release, arch)
}

fn read_cpu_model() -> String {
    let Ok(content) = fs::read_to_string("/proc/cpuinfo") else {
        return "CPU".into();
    };
    for key in ["model name", "Model", "Hardware"] {
        for line in content.lines() {
            if let Some((k, v)) = line.split_once(':')
                && k.trim() == key
            {
                let val = v.trim();
                if !val.is_empty() {
                    return val.to_owned();
                }
            }
        }
    }
    "CPU".into()
}

fn read_uptime_secs() -> u64 {
    fs::read_to_string("/proc/uptime")
        .ok()
        .and_then(|s| s.split_whitespace().next().and_then(|v| v.parse::<f64>().ok()))
        .map(|v| v.max(0.0) as u64)
        .unwrap_or(0)
}

fn read_load_avg() -> [f64; 3] {
    let Ok(content) = fs::read_to_string("/proc/loadavg") else {
        return [0.0; 3];
    };
    let mut vals = content
        .split_whitespace()
        .take(3)
        .map(|s| s.parse::<f64>().unwrap_or(0.0));
    [
        vals.next().unwrap_or(0.0),
        vals.next().unwrap_or(0.0),
        vals.next().unwrap_or(0.0),
    ]
}

fn read_core_ticks() -> Vec<[u64; 3]> {
    let Ok(content) = fs::read_to_string("/proc/stat") else {
        return Vec::new();
    };
    let mut cores = Vec::new();
    for line in content.lines() {
        let Some(rest) = line.strip_prefix("cpu") else {
            continue;
        };
        if !rest.starts_with(|c: char| c.is_ascii_digit()) {
            continue;
        }
        let nums: Vec<u64> = line
            .split_whitespace()
            .skip(1)
            .filter_map(|s| s.parse::<u64>().ok())
            .collect();
        if nums.len() >= 4 {
            let user = nums[0] + nums[1];
            let sys = nums[2]
                + nums.get(5).copied().unwrap_or(0)
                + nums.get(6).copied().unwrap_or(0)
                + nums.get(7).copied().unwrap_or(0);
            let idle = nums[3] + nums.get(4).copied().unwrap_or(0);
            cores.push([user, sys, idle]);
        }
    }
    cores
}

fn read_memory_pressure(total: u64, avail: u64) -> MemoryPressure {
    if let Ok(content) = fs::read_to_string("/proc/pressure/memory") {
        for line in content.lines() {
            if line.starts_with("some ") {
                for tok in line.split_whitespace() {
                    if let Some(v) = tok.strip_prefix("avg10=")
                        && let Ok(avg10) = v.parse::<f64>()
                    {
                        let level = if avg10 >= 25.0 {
                            PressureLevel::Critical
                        } else if avg10 >= 5.0 {
                            PressureLevel::Warn
                        } else {
                            PressureLevel::Normal
                        };
                        return MemoryPressure {
                            level,
                            headroom_pct: (100.0 - avg10).clamp(0.0, 100.0),
                            detail: format!("PSI {avg10:.1}%"),
                        };
                    }
                }
            }
        }
    }

    let avail_pct = if total > 0 {
        ((avail as f64 / total as f64) * 100.0).round() as u64
    } else {
        100
    };
    let level = if avail_pct <= 10 {
        PressureLevel::Critical
    } else if avail_pct <= 25 {
        PressureLevel::Warn
    } else {
        PressureLevel::Normal
    };
    MemoryPressure {
        level,
        headroom_pct: avail_pct.min(100) as f64,
        detail: format!("{avail_pct}% avail"),
    }
}

fn read_active_iface() -> (String, String) {
    let mut ipv4s: Vec<(String, String)> = Vec::new();
    let mut head: *mut libc::ifaddrs = ptr::null_mut();
    // SAFETY: getifaddrs allocates a linked list freed with freeifaddrs below.
    if unsafe { libc::getifaddrs(&mut head) } != 0 || head.is_null() {
        return ("offline".into(), "-".into());
    }
    let mut cur = head;
    while !cur.is_null() {
        // SAFETY: cur is a valid node in the getifaddrs linked list.
        unsafe {
            let ifa = &*cur;
            if !ifa.ifa_addr.is_null() && !ifa.ifa_name.is_null() {
                let flags = ifa.ifa_flags as c_int;
                if (*ifa.ifa_addr).sa_family as c_int == libc::AF_INET
                    && (flags & libc::IFF_LOOPBACK) == 0
                    && (flags & libc::IFF_UP) != 0
                    && (flags & libc::IFF_RUNNING) != 0
                {
                    let name = CStr::from_ptr(ifa.ifa_name).to_string_lossy().into_owned();
                    let sin = &*(ifa.ifa_addr as *const libc::sockaddr_in);
                    let b = sin.sin_addr.s_addr.to_ne_bytes();
                    ipv4s.push((name, format!("{}.{}.{}.{}", b[0], b[1], b[2], b[3])));
                }
            }
            cur = ifa.ifa_next;
        }
    }
    // SAFETY: head was allocated by getifaddrs.
    unsafe {
        libc::freeifaddrs(head);
    }
    ipv4s
        .into_iter()
        .find(|(n, _)| n.starts_with("eth") || n.starts_with("en") || n.starts_with("wl"))
        .unwrap_or_else(|| ("offline".into(), "-".into()))
}

fn read_mounts() -> Vec<StorageMount> {
    let Ok(content) = fs::read_to_string("/proc/mounts") else {
        return Vec::new();
    };
    let mut seen_devs = HashSet::new();
    let mut mounts = Vec::new();
    for line in content.lines() {
        let mut parts = line.split_whitespace();
        let (Some(dev), Some(mp), Some(fs_type)) = (parts.next(), parts.next(), parts.next())
        else {
            continue;
        };
        if !dev.starts_with("/dev/") || dev.starts_with("/dev/loop") || !seen_devs.insert(dev) {
            continue;
        }
        let Ok(c_mp) = CString::new(mp) else {
            continue;
        };
        let mut st = MaybeUninit::<libc::statvfs>::zeroed();
        // SAFETY: c_mp is NUL-terminated and st is valid writable statvfs storage.
        if unsafe { libc::statvfs(c_mp.as_ptr(), st.as_mut_ptr()) } != 0 {
            continue;
        }
        // SAFETY: statvfs succeeded and populated st.
        let st = unsafe { st.assume_init() };
        let frsize = if st.f_frsize > 0 { st.f_frsize } else { st.f_bsize };
        let total = st.f_blocks.saturating_mul(frsize);
        if total == 0 {
            continue;
        }
        let avail = st.f_bavail.saturating_mul(frsize);
        mounts.push(StorageMount {
            mount_point: mp.to_owned(),
            fs_type: fs_type.to_ascii_uppercase(),
            total_bytes: total,
            used_bytes: total.saturating_sub(avail),
        });
    }
    mounts.sort_by(|a, b| {
        (a.mount_point != "/")
            .cmp(&(b.mount_point != "/"))
            .then_with(|| a.mount_point.cmp(&b.mount_point))
    });
    mounts
}

fn read_disk_bytes() -> (u64, u64) {
    let Ok(content) = fs::read_to_string("/proc/diskstats") else {
        return (0, 0);
    };
    let mut read_bytes = 0u64;
    let mut write_bytes = 0u64;
    for line in content.lines() {
        let fields: Vec<&str> = line.split_whitespace().collect();
        if fields.len() < 10 {
            continue;
        }
        let dev = fields[2];
        if dev.starts_with("loop")
            || dev.starts_with("ram")
            || dev.starts_with("dm-")
            || dev.starts_with("md")
            || dev.starts_with("zram")
            || !Path::new("/sys/block").join(dev).exists()
        {
            continue;
        }
        let r_sec = fields[5].parse::<u64>().unwrap_or(0);
        let w_sec = fields[9].parse::<u64>().unwrap_or(0);
        read_bytes = read_bytes.saturating_add(r_sec.saturating_mul(512));
        write_bytes = write_bytes.saturating_add(w_sec.saturating_mul(512));
    }
    (read_bytes, write_bytes)
}

fn read_net_bytes() -> (u64, u64) {
    let Ok(content) = fs::read_to_string("/proc/net/dev") else {
        return (0, 0);
    };
    let mut rx = 0u64;
    let mut tx = 0u64;
    for line in content.lines().skip(2) {
        let Some((iface, rest)) = line.split_once(':') else {
            continue;
        };
        if iface.trim() == "lo" {
            continue;
        }
        let nums: Vec<u64> = rest
            .split_whitespace()
            .filter_map(|s| s.parse::<u64>().ok())
            .collect();
        if nums.len() >= 9 {
            rx = rx.saturating_add(nums[0]);
            tx = tx.saturating_add(nums[8]);
        }
    }
    (rx, tx)
}

fn parse_proc_stat(stat: &str) -> Option<(String, char, u64, u64)> {
    let open = stat.find('(')?;
    let close = stat.rfind(')')?;
    if close <= open {
        return None;
    }
    let comm = stat[open + 1..close].to_owned();
    let fields: Vec<&str> = stat[close + 1..].split_whitespace().collect();
    if fields.len() < 20 {
        return None;
    }
    let state = fields[0].chars().next().unwrap_or('?');
    let utime = fields[11].parse::<u64>().ok()?;
    let stime = fields[12].parse::<u64>().ok()?;
    let starttime = fields[19].parse::<u64>().ok()?;
    Some((comm, state, utime.saturating_add(stime), starttime))
}

fn parse_proc_status(status: &str) -> (Option<u32>, Option<u64>, Option<u64>, Option<u32>) {
    let mut uid = None;
    let mut rss = None;
    let mut anon = None;
    let mut threads = None;
    for line in status.lines() {
        if let Some(rest) = line.strip_prefix("Uid:") {
            uid = rest.split_whitespace().next().and_then(|s| s.parse().ok());
        } else if let Some(rest) = line.strip_prefix("VmRSS:") {
            rss = rest
                .split_whitespace()
                .next()
                .and_then(|s| s.parse::<u64>().ok())
                .map(|k| k * 1024);
        } else if let Some(rest) = line.strip_prefix("RssAnon:") {
            anon = rest
                .split_whitespace()
                .next()
                .and_then(|s| s.parse::<u64>().ok())
                .map(|k| k * 1024);
        } else if let Some(rest) = line.strip_prefix("Threads:") {
            threads = rest.split_whitespace().next().and_then(|s| s.parse().ok());
        }
    }
    (uid, rss, anon, threads)
}
