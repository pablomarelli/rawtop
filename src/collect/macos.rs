use std::collections::{HashMap, HashSet};
use std::ffi::{CStr, CString, c_char, c_int, c_uint, c_void};
use std::mem::{MaybeUninit, size_of};
use std::path::Path;
use std::ptr;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use crate::collect::{Collector, UserCache};
use crate::model::{
    CoreTier, CoreUsage, CpuSnapshot, IoSnapshot, MemoryLabels, MemoryPressure, MemorySnapshot,
    PressureLevel, ProcessInfo, Snapshot, StorageMount, SystemInfo,
};

// Mach constants from <mach/host_info.h> and <mach/processor_info.h>
const HOST_VM_INFO64: c_int = 4;
const PROCESSOR_CPU_LOAD_INFO: c_int = 2;
const CPU_STATE_USER: usize = 0;
const CPU_STATE_SYSTEM: usize = 1;
const CPU_STATE_IDLE: usize = 2;
const CPU_STATE_NICE: usize = 3;
const CPU_STATE_MAX: usize = 4;

// BSD process states from <sys/proc.h>
const SIDL: i8 = 1;
const SSTOP: i8 = 4;
const SZOMB: i8 = 5;

/// Frozen 64-bit Darwin `struct kinfo_proc` buffer (648 bytes on both arm64 and x86_64 macOS).
/// Field offsets verified against `<sys/sysctl.h>` / `<sys/proc.h>`.
#[repr(C, align(8))]
#[derive(Copy, Clone)]
struct KinfoProcRaw([u8; 648]);

impl KinfoProcRaw {
    fn zeroed() -> Self {
        Self([0u8; 648])
    }

    fn pid(&self) -> i32 {
        i32::from_ne_bytes(self.0[40..44].try_into().unwrap())
    }

    fn stat(&self) -> i8 {
        self.0[36] as i8
    }

    fn start_time(&self) -> (u64, u64) {
        let sec = i64::from_ne_bytes(self.0[0..8].try_into().unwrap()).max(0) as u64;
        let usec = i32::from_ne_bytes(self.0[8..12].try_into().unwrap()).max(0) as u64;
        (sec, usec)
    }

    fn uid(&self) -> u32 {
        u32::from_ne_bytes(self.0[420..424].try_into().unwrap())
    }

    fn comm(&self) -> String {
        let raw = &self.0[243..260];
        let end = raw.iter().position(|&b| b == 0).unwrap_or(raw.len());
        String::from_utf8_lossy(&raw[..end]).into_owned()
    }
}

const _: () = assert!(size_of::<KinfoProcRaw>() == 648);

/// Rev1 layout of Mach `vm_statistics64` (152 bytes, `HOST_VM_INFO64_REV1_COUNT = 38`).
/// Stable across macOS 10.9 through macOS 27+.
#[repr(C)]
#[derive(Default, Copy, Clone)]
struct VmStatistics64Rev1 {
    free_count: u32,
    active_count: u32,
    inactive_count: u32,
    wire_count: u32,
    zero_fill_count: u64,
    reactivations: u64,
    pageins: u64,
    pageouts: u64,
    faults: u64,
    cow_faults: u64,
    lookups: u64,
    hits: u64,
    purges: u64,
    purgeable_count: u32,
    speculative_count: u32,
    decompressions: u64,
    compressions: u64,
    swapins: u64,
    swapouts: u64,
    compressor_page_count: u32,
    throttled_count: u32,
    external_page_count: u32,
    internal_page_count: u32,
    total_uncompressed_pages_in_compressor: u64,
}

const _: () = assert!(size_of::<VmStatistics64Rev1>() == 152);

#[repr(C)]
#[derive(Default, Copy, Clone)]
struct XswUsage {
    xsu_total: u64,
    xsu_avail: u64,
    xsu_used: u64,
    xsu_pagesize: u32,
    xsu_encrypted: c_int,
}

#[repr(C)]
#[derive(Default, Copy, Clone)]
struct MachTimebaseInfo {
    numer: u32,
    denom: u32,
}

unsafe extern "C" {
    static mach_task_self_: c_uint;
    fn mach_host_self() -> c_uint;
    fn host_statistics64(
        host_priv: c_uint,
        flavor: c_int,
        host_info64_out: *mut c_int,
        host_info64_out_cnt: *mut c_uint,
    ) -> c_int;
    fn host_processor_info(
        host: c_uint,
        flavor: c_int,
        out_processor_count: *mut c_uint,
        out_processor_info: *mut *mut c_int,
        out_processor_info_cnt: *mut c_uint,
    ) -> c_int;
    fn vm_deallocate(target_task: c_uint, address: usize, size: usize) -> c_int;
    fn mach_timebase_info(info: *mut MachTimebaseInfo) -> c_int;
}

// Minimal IOKit + CoreFoundation bindings for exact block storage byte counters.
type CfTypeRef = *const c_void;
type CfStringRef = *const c_void;
type CfDictionaryRef = *const c_void;
type CfNumberRef = *const c_void;
type IoObjectT = c_uint;
type IoIteratorT = c_uint;

const K_CF_STRING_ENCODING_UTF8: u32 = 0x0800_0100;
const K_CF_NUMBER_SINT64_TYPE: isize = 4;

#[link(name = "IOKit", kind = "framework")]
unsafe extern "C" {
    fn IOServiceMatching(name: *const c_char) -> *mut c_void;
    fn IOServiceGetMatchingServices(
        main_port: c_uint,
        matching: *mut c_void,
        existing: *mut IoIteratorT,
    ) -> c_int;
    fn IOIteratorNext(iterator: IoIteratorT) -> IoObjectT;
    fn IORegistryEntryCreateCFProperty(
        entry: IoObjectT,
        key: CfStringRef,
        allocator: *const c_void,
        options: u32,
    ) -> CfTypeRef;
    fn IOObjectRelease(object: IoObjectT) -> c_int;
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFStringCreateWithCString(
        alloc: *const c_void,
        c_str: *const c_char,
        encoding: u32,
    ) -> CfStringRef;
    fn CFDictionaryGetValue(the_dict: CfDictionaryRef, key: *const c_void) -> *const c_void;
    fn CFNumberGetValue(number: CfNumberRef, the_type: isize, value_ptr: *mut c_void) -> u8;
    fn CFRelease(cf: CfTypeRef);
}

struct CfKeys {
    statistics: CfStringRef,
    bytes_read: CfStringRef,
    bytes_write: CfStringRef,
}

impl CfKeys {
    fn new() -> Self {
        // SAFETY: Passing valid NUL-terminated UTF-8 C string literals.
        unsafe {
            Self {
                statistics: CFStringCreateWithCString(
                    ptr::null(),
                    c"Statistics".as_ptr(),
                    K_CF_STRING_ENCODING_UTF8,
                ),
                bytes_read: CFStringCreateWithCString(
                    ptr::null(),
                    c"Bytes (Read)".as_ptr(),
                    K_CF_STRING_ENCODING_UTF8,
                ),
                bytes_write: CFStringCreateWithCString(
                    ptr::null(),
                    c"Bytes (Write)".as_ptr(),
                    K_CF_STRING_ENCODING_UTF8,
                ),
            }
        }
    }
}

impl Drop for CfKeys {
    fn drop(&mut self) {
        // SAFETY: Each key was created with CFStringCreateWithCString (owned +1 retain).
        unsafe {
            if !self.statistics.is_null() {
                CFRelease(self.statistics);
            }
            if !self.bytes_read.is_null() {
                CFRelease(self.bytes_read);
            }
            if !self.bytes_write.is_null() {
                CFRelease(self.bytes_write);
            }
        }
    }
}

#[derive(Clone, Copy, Hash, PartialEq, Eq)]
struct ProcKey {
    pid: i32,
    start_sec: u64,
    start_usec: u64,
}

pub struct MacCollector {
    info: SystemInfo,
    timebase: MachTimebaseInfo,
    cf_keys: CfKeys,
    users: UserCache,
    prev_tick: Instant,
    prev_cores: Vec<[u32; CPU_STATE_MAX]>,
    prev_proc_cpu_ns: HashMap<ProcKey, u64>,
    proc_meta_cache: HashMap<ProcKey, (String, Option<String>)>,
    prev_disk: Option<(u64, u64)>,
    prev_net: HashMap<String, (u32, u32)>,
}

impl MacCollector {
    pub fn new() -> Self {
        let info = read_system_info();
        let mut timebase = MachTimebaseInfo { numer: 1, denom: 1 };
        // SAFETY: timebase is a valid mutable pointer to MachTimebaseInfo.
        unsafe {
            if mach_timebase_info(&mut timebase) != 0 || timebase.denom == 0 {
                timebase = MachTimebaseInfo { numer: 1, denom: 1 };
            }
        }
        let cf_keys = CfKeys::new();
        let prev_cores = read_core_ticks();
        let prev_disk = read_disk_bytes(&cf_keys);
        let (prev_net, _, _) = read_net_state();

        let mut collector = Self {
            info,
            timebase,
            cf_keys,
            users: UserCache::default(),
            prev_tick: Instant::now(),
            prev_cores,
            prev_proc_cpu_ns: HashMap::new(),
            proc_meta_cache: HashMap::new(),
            prev_disk,
            prev_net,
        };
        // Seed per-process CPU baseline so the very first real sample has accurate deltas.
        let _ = collector.collect_processes(0.0);
        collector.prev_tick = Instant::now();
        collector
    }

    fn ticks_to_ns(&self, ticks: u64) -> u64 {
        ((ticks as u128 * self.timebase.numer as u128) / self.timebase.denom as u128) as u64
    }

    fn collect_cpu(&mut self) -> CpuSnapshot {
        let current = read_core_ticks();
        let mut cores = Vec::with_capacity(current.len());
        let mut sum_user: u64 = 0;
        let mut sum_sys: u64 = 0;
        let mut sum_idle: u64 = 0;

        for (idx, cur) in current.iter().enumerate() {
            let prev = self.prev_cores.get(idx).copied().unwrap_or(*cur);
            let du = cur[CPU_STATE_USER].wrapping_sub(prev[CPU_STATE_USER]) as u64
                + cur[CPU_STATE_NICE].wrapping_sub(prev[CPU_STATE_NICE]) as u64;
            let ds = cur[CPU_STATE_SYSTEM].wrapping_sub(prev[CPU_STATE_SYSTEM]) as u64;
            let di = cur[CPU_STATE_IDLE].wrapping_sub(prev[CPU_STATE_IDLE]) as u64;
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
        let vm = read_vm_stats().unwrap_or_default();
        let page = self.info.page_size;

        // Exact Activity Monitor accounting from Mach vm_statistics64:
        //   App        = (internal - purgeable) * page_size
        //   Wired      = wire_count * page_size
        //   Compressed = compressor_page_count * page_size
        //   Used       = App + Wired + Compressed
        //   Cached     = (external + purgeable) * page_size
        let app = (vm.internal_page_count.saturating_sub(vm.purgeable_count)) as u64 * page;
        let wired = vm.wire_count as u64 * page;
        let compressed = vm.compressor_page_count as u64 * page;
        let compressed_raw = vm.total_uncompressed_pages_in_compressor.saturating_mul(page);
        let used = app.saturating_add(wired).saturating_add(compressed);
        let cached = (vm.external_page_count as u64 + vm.purgeable_count as u64) * page;
        let free = vm.free_count as u64 * page;

        let swap = sysctl_struct::<XswUsage>("vm.swapusage").unwrap_or_default();
        let free_pct = sysctl_i32("kern.memorystatus_level");
        let pressure_raw = sysctl_i32("kern.memorystatus_vm_pressure_level").unwrap_or(1);
        let level = match pressure_raw {
            4 => PressureLevel::Critical,
            2 => PressureLevel::Warn,
            _ => PressureLevel::Normal,
        };
        let detail = match free_pct {
            Some(pct) => format!("{pct}% free"),
            None => String::new(),
        };
        let headroom_pct = free_pct.unwrap_or(100).clamp(0, 100) as f64;

        MemorySnapshot {
            total: self.info.total_mem_bytes,
            used,
            app,
            wired,
            compressed,
            compressed_raw,
            cached,
            free,
            swap_total: swap.xsu_total,
            swap_used: swap.xsu_used,
            pressure: MemoryPressure {
                level,
                headroom_pct,
                detail,
            },
            labels: MemoryLabels {
                app: "App",
                wired: "Wired",
                compressed: "Compressed",
                cached: "Cached",
            },
        }
    }

    fn collect_io(&mut self, dt_secs: f64) -> IoSnapshot {
        let cur_disk = read_disk_bytes(&self.cf_keys);
        let (disk_read_bps, disk_write_bps) = match (self.prev_disk, cur_disk) {
            (Some((pr, pw)), Some((cr, cw))) if dt_secs > 0.0 => (
                cr.saturating_sub(pr) as f64 / dt_secs,
                cw.saturating_sub(pw) as f64 / dt_secs,
            ),
            _ => (0.0, 0.0),
        };
        self.prev_disk = cur_disk;

        // shortcut: uses 32-bit if_data byte counters with wrapping_sub, upgrade to NET_RT_IFLIST2 if monitoring >32 Gbps links
        let (cur_net, net_iface, net_ip) = read_net_state();
        let mut rx_delta: u64 = 0;
        let mut tx_delta: u64 = 0;
        for (name, &(rx, tx)) in &cur_net {
            if let Some(&(prx, ptx)) = self.prev_net.get(name) {
                rx_delta += rx.wrapping_sub(prx) as u64;
                tx_delta += tx.wrapping_sub(ptx) as u64;
            }
        }
        self.prev_net = cur_net;

        let (net_rx_bps, net_tx_bps) = if dt_secs > 0.0 {
            (rx_delta as f64 / dt_secs, tx_delta as f64 / dt_secs)
        } else {
            (0.0, 0.0)
        };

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

    fn collect_processes(&mut self, dt_ns: f64) -> (Vec<ProcessInfo>, usize, usize) {
        let kprocs = list_kinfo_procs();
        let mut processes = Vec::with_capacity(kprocs.len());
        let mut live_keys = HashSet::with_capacity(kprocs.len());
        let mut running_procs = 0usize;
        let mut restricted_procs = 0usize;

        for kp in &kprocs {
            let pid = kp.pid();
            if pid <= 0 {
                continue;
            }
            let (start_sec, start_usec) = kp.start_time();
            let key = ProcKey {
                pid,
                start_sec,
                start_usec,
            };
            live_keys.insert(key);

            let (name, exe_path) = self
                .proc_meta_cache
                .entry(key)
                .or_insert_with(|| resolve_proc_meta(pid, kp))
                .clone();
            let user = self.users.resolve(kp.uid());

            let rusage = read_proc_rusage(pid);
            let task = read_proc_taskinfo(pid);

            // On XNU, BSD p_stat is SRUN for almost all live processes; pti_numrunning reflects
            // threads actually executing on CPU.
            let p_stat = kp.stat();
            let state = if p_stat == SZOMB {
                "ZMB"
            } else if p_stat == SSTOP {
                "STP"
            } else if task.as_ref().is_some_and(|t| t.pti_numrunning > 0) {
                running_procs += 1;
                "RUN"
            } else if p_stat == SIDL {
                "IDL"
            } else {
                "SLP"
            };

            let mem_primary = rusage.as_ref().map(|r| r.ri_phys_footprint);
            let mem_secondary = rusage
                .as_ref()
                .map(|r| r.ri_resident_size)
                .or_else(|| task.as_ref().map(|t| t.pti_resident_size));

            if mem_primary.is_none() {
                restricted_procs += 1;
            }

            let threads = task.as_ref().map(|t| t.pti_threadnum as u32);
            let total_cpu_ticks = rusage
                .as_ref()
                .map(|r| r.ri_user_time.saturating_add(r.ri_system_time))
                .or_else(|| {
                    task.as_ref()
                        .map(|t| t.pti_total_user.saturating_add(t.pti_total_system))
                });

            let cpu_pct = if let Some(ticks) = total_cpu_ticks {
                let cpu_ns = self.ticks_to_ns(ticks);
                let prev = self.prev_proc_cpu_ns.insert(key, cpu_ns);
                match prev {
                    Some(prev_ns) if dt_ns > 0.0 => {
                        let delta = cpu_ns.saturating_sub(prev_ns);
                        (delta as f64 / dt_ns) * 100.0
                    }
                    _ => 0.0,
                }
            } else {
                0.0
            };

            processes.push(ProcessInfo {
                pid,
                start_key: start_sec.wrapping_mul(1_000_000).wrapping_add(start_usec),
                user,
                name,
                exe_path,
                cpu_pct,
                mem_primary,
                mem_secondary,
                threads,
                state,
            });
        }

        // Prevent unbounded map growth as short-lived processes exit.
        self.prev_proc_cpu_ns.retain(|k, _| live_keys.contains(k));
        self.proc_meta_cache.retain(|k, _| live_keys.contains(k));

        (processes, running_procs, restricted_procs)
    }
}

impl Collector for MacCollector {
    fn system_info(&self) -> &SystemInfo {
        &self.info
    }

    fn collect(&mut self) -> Snapshot {
        let now = Instant::now();
        let dt = now.duration_since(self.prev_tick);
        let dt_secs = dt.as_secs_f64();
        let dt_ns = dt.as_nanos() as f64;
        self.prev_tick = now;

        let cpu = self.collect_cpu();
        let memory = self.collect_memory();
        let io = self.collect_io(dt_secs);
        let (processes, running_procs, restricted_procs) = self.collect_processes(dt_ns);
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
            restricted_procs,
        }
    }
}

fn read_system_info() -> SystemInfo {
    let hostname = read_hostname();
    let product_ver = sysctl_string("kern.osproductversion").unwrap_or_else(|| "?".into());
    let arch = read_arch();
    let os_label = format!("macOS {product_ver} ({arch})");
    let cpu_brand = sysctl_string("machdep.cpu.brand_string").unwrap_or_else(|| "Apple CPU".into());
    let core_tiers = read_core_tiers();
    let total_mem_bytes = sysctl_u64("hw.memsize").unwrap_or(0);
    let page_size = sysctl_u64("hw.pagesize").unwrap_or_else(|| {
        // SAFETY: Standard POSIX sysconf query.
        let p = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
        if p > 0 { p as u64 } else { 16384 }
    });
    // SAFETY: Trivial POSIX getter.
    let is_root = unsafe { libc::geteuid() == 0 };

    SystemInfo {
        hostname,
        os_label,
        cpu_brand,
        core_tiers,
        total_mem_bytes,
        page_size,
        is_root,
        primary_mem_label: "footprint",
        secondary_mem_label: "rss",
    }
}

fn read_core_tiers() -> Vec<CoreTier> {
    let n = sysctl_i32("hw.nperflevels").unwrap_or(0);
    let mut tiers = Vec::new();
    for idx in 0..n {
        let name = sysctl_string(&format!("hw.perflevel{idx}.name"))
            .unwrap_or_else(|| format!("L{idx}"));
        let count = sysctl_i32(&format!("hw.perflevel{idx}.logicalcpu")).unwrap_or(0);
        if count > 0 {
            let tag = name
                .chars()
                .next()
                .map(|c| c.to_ascii_uppercase())
                .unwrap_or('C');
            tiers.push(CoreTier {
                tag,
                count: count as usize,
            });
        }
    }
    tiers
}

fn read_hostname() -> String {
    let mut buf = [0u8; 256];
    // SAFETY: buf is a valid writable byte array with explicit length.
    let rc = unsafe { libc::gethostname(buf.as_mut_ptr() as *mut c_char, buf.len()) };
    if rc != 0 {
        return "localhost".into();
    }
    let len = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
    let raw = String::from_utf8_lossy(&buf[..len]);
    raw.trim_end_matches(".local").to_owned()
}

fn read_arch() -> String {
    let mut uts = MaybeUninit::<libc::utsname>::uninit();
    // SAFETY: uts points to valid uninitialized memory for uname to populate.
    if unsafe { libc::uname(uts.as_mut_ptr()) } != 0 {
        return std::env::consts::ARCH.into();
    }
    // SAFETY: uname returned 0, so uts is fully initialized.
    let uts = unsafe { uts.assume_init() };
    // SAFETY: uts.machine is a NUL-terminated C string inside utsname.
    unsafe { CStr::from_ptr(uts.machine.as_ptr()) }
        .to_string_lossy()
        .into_owned()
}

fn read_uptime_secs() -> u64 {
    let Some(boot) = sysctl_struct::<libc::timeval>("kern.boottime") else {
        return 0;
    };
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    now.saturating_sub(boot.tv_sec.max(0) as u64)
}

fn read_load_avg() -> [f64; 3] {
    let mut avg = [0.0f64; 3];
    // SAFETY: avg has capacity for 3 f64 entries.
    unsafe {
        libc::getloadavg(avg.as_mut_ptr(), 3);
    }
    avg
}

fn read_core_ticks() -> Vec<[u32; CPU_STATE_MAX]> {
    let mut num_cpus: c_uint = 0;
    let mut cpu_info: *mut c_int = ptr::null_mut();
    let mut num_cpu_info: c_uint = 0;

    // SAFETY: host_processor_info allocates a Mach VM buffer on success that we deallocate below.
    let kr = unsafe {
        host_processor_info(
            mach_host_self(),
            PROCESSOR_CPU_LOAD_INFO,
            &mut num_cpus,
            &mut cpu_info,
            &mut num_cpu_info,
        )
    };
    if kr != 0 || cpu_info.is_null() {
        return Vec::new();
    }

    let n = num_cpus as usize;
    let total_ints = num_cpu_info as usize;
    let mut result = Vec::with_capacity(n);

    // SAFETY: Kernel guarantees cpu_info points to num_cpu_info i32 elements.
    let slice = unsafe { std::slice::from_raw_parts(cpu_info, total_ints) };
    for i in 0..n {
        let base = i * CPU_STATE_MAX;
        if base + CPU_STATE_MAX <= slice.len() {
            result.push([
                slice[base] as u32,
                slice[base + 1] as u32,
                slice[base + 2] as u32,
                slice[base + 3] as u32,
            ]);
        }
    }

    // SAFETY: Deallocate the exact Mach VM region returned by host_processor_info.
    unsafe {
        vm_deallocate(
            mach_task_self_,
            cpu_info as usize,
            total_ints * size_of::<c_int>(),
        );
    }

    result
}

fn read_vm_stats() -> Option<VmStatistics64Rev1> {
    let mut vm = VmStatistics64Rev1::default();
    let mut count = (size_of::<VmStatistics64Rev1>() / size_of::<c_int>()) as c_uint;
    // SAFETY: vm is repr(C) and count matches HOST_VM_INFO64_REV1_COUNT (38).
    let kr = unsafe {
        host_statistics64(
            mach_host_self(),
            HOST_VM_INFO64,
            &mut vm as *mut VmStatistics64Rev1 as *mut c_int,
            &mut count,
        )
    };
    if kr == 0 { Some(vm) } else { None }
}

fn read_disk_bytes(keys: &CfKeys) -> Option<(u64, u64)> {
    // SAFETY: Standard IOKit service enumeration; every retained IO/CF handle is released on exit.
    unsafe {
        let matching = IOServiceMatching(c"IOBlockStorageDriver".as_ptr());
        if matching.is_null() {
            return None;
        }
        let mut iter: IoIteratorT = 0;
        // IOServiceGetMatchingServices consumes one reference to `matching`.
        if IOServiceGetMatchingServices(0, matching, &mut iter) != 0 {
            return None;
        }

        let mut total_read: u64 = 0;
        let mut total_write: u64 = 0;

        loop {
            let entry = IOIteratorNext(iter);
            if entry == 0 {
                break;
            }
            let stats = IORegistryEntryCreateCFProperty(entry, keys.statistics, ptr::null(), 0);
            if !stats.is_null() {
                if let Some(v) = cf_dict_i64(stats, keys.bytes_read) {
                    total_read = total_read.saturating_add(v.max(0) as u64);
                }
                if let Some(v) = cf_dict_i64(stats, keys.bytes_write) {
                    total_write = total_write.saturating_add(v.max(0) as u64);
                }
                CFRelease(stats);
            }
            IOObjectRelease(entry);
        }
        IOObjectRelease(iter);
        Some((total_read, total_write))
    }
}

unsafe fn cf_dict_i64(dict: CfDictionaryRef, key: CfStringRef) -> Option<i64> {
    // SAFETY: Caller guarantees dict and key are valid non-null CF references.
    unsafe {
        let val = CFDictionaryGetValue(dict, key);
        if val.is_null() {
            return None;
        }
        let mut out: i64 = 0;
        if CFNumberGetValue(val, K_CF_NUMBER_SINT64_TYPE, &mut out as *mut i64 as *mut c_void) != 0
        {
            Some(out)
        } else {
            None
        }
    }
}

fn read_net_state() -> (HashMap<String, (u32, u32)>, String, String) {
    let mut counters = HashMap::new();
    let mut ipv4s: Vec<(String, String)> = Vec::new();
    let mut head: *mut libc::ifaddrs = ptr::null_mut();
    // SAFETY: getifaddrs allocates a linked list freed with freeifaddrs before returning.
    if unsafe { libc::getifaddrs(&mut head) } != 0 || head.is_null() {
        return (counters, String::new(), String::new());
    }

    let mut cur = head;
    while !cur.is_null() {
        // SAFETY: cur is a valid node in the getifaddrs linked list.
        unsafe {
            let ifa = &*cur;
            if !ifa.ifa_addr.is_null() && !ifa.ifa_name.is_null() {
                let flags = ifa.ifa_flags as c_int;
                let family = (*ifa.ifa_addr).sa_family as c_int;
                let name = CStr::from_ptr(ifa.ifa_name).to_string_lossy().into_owned();
                if (flags & libc::IFF_LOOPBACK) == 0 {
                    if family == libc::AF_LINK && !ifa.ifa_data.is_null() {
                        let data = &*(ifa.ifa_data as *const libc::if_data);
                        counters.insert(name, (data.ifi_ibytes, data.ifi_obytes));
                    } else if family == libc::AF_INET
                        && (flags & libc::IFF_UP) != 0
                        && (flags & libc::IFF_RUNNING) != 0
                    {
                        let sin = &*(ifa.ifa_addr as *const libc::sockaddr_in);
                        let bytes = sin.sin_addr.s_addr.to_ne_bytes();
                        let ip = format!("{}.{}.{}.{}", bytes[0], bytes[1], bytes[2], bytes[3]);
                        ipv4s.push((name, ip));
                    }
                }
            }
            cur = ifa.ifa_next;
        }
    }

    // SAFETY: head was allocated by getifaddrs.
    unsafe {
        libc::freeifaddrs(head);
    }

    // Prefer physical Ethernet/Wi-Fi interfaces (en*) over tunnels/bridges.
    let best = ipv4s
        .iter()
        .find(|(n, _)| n == "en0")
        .or_else(|| ipv4s.iter().find(|(n, _)| n.starts_with("en")))
        .or_else(|| ipv4s.first());
    let (iface, ip) = match best {
        Some((n, ip)) => (n.clone(), ip.clone()),
        None => ("offline".into(), "-".into()),
    };
    (counters, iface, ip)
}

fn read_mounts() -> Vec<StorageMount> {
    // SAFETY: Passing NULL queries the number of mounted filesystems.
    let count = unsafe { libc::getfsstat(ptr::null_mut(), 0, libc::MNT_NOWAIT) };
    if count <= 0 {
        return Vec::new();
    }
    let cap = (count as usize) + 8;
    let mut buf = vec![unsafe { std::mem::zeroed::<libc::statfs>() }; cap];
    let bytes = (cap * size_of::<libc::statfs>()) as c_int;
    // SAFETY: buf holds `bytes` bytes of writable statfs structs.
    let filled = unsafe { libc::getfsstat(buf.as_mut_ptr(), bytes, libc::MNT_NOWAIT) };
    if filled <= 0 {
        return Vec::new();
    }

    let mut mounts = Vec::new();
    for st in &buf[..(filled as usize).min(cap)] {
        // SAFETY: f_mntonname and f_fstypename are NUL-terminated fixed C char arrays.
        let mp = unsafe { CStr::from_ptr(st.f_mntonname.as_ptr()) }
            .to_string_lossy()
            .into_owned();
        let fs = unsafe { CStr::from_ptr(st.f_fstypename.as_ptr()) }
            .to_string_lossy()
            .to_ascii_uppercase();
        if mp != "/" && !mp.starts_with("/Volumes/") {
            continue;
        }
        let bsize = st.f_bsize as u64;
        let total = st.f_blocks.saturating_mul(bsize);
        if total == 0 {
            continue;
        }
        // On APFS, `/` is a read-only snapshot sharing the container with `/System/Volumes/Data`.
        // `total - avail` accurately reflects container usage (matching Finder & Disk Utility).
        let avail = st.f_bavail.saturating_mul(bsize);
        let used = total.saturating_sub(avail);
        mounts.push(StorageMount {
            mount_point: mp,
            fs_type: fs,
            total_bytes: total,
            used_bytes: used,
        });
    }
    mounts.sort_by(|a, b| {
        (a.mount_point != "/")
            .cmp(&(b.mount_point != "/"))
            .then_with(|| a.mount_point.cmp(&b.mount_point))
    });
    mounts
}

fn list_kinfo_procs() -> Vec<KinfoProcRaw> {
    let mut mib = [libc::CTL_KERN, libc::KERN_PROC, libc::KERN_PROC_ALL, 0];
    let mut byte_len: usize = 0;

    // SAFETY: Querying required buffer size with null output pointer.
    if unsafe {
        libc::sysctl(
            mib.as_mut_ptr(),
            mib.len() as c_uint,
            ptr::null_mut(),
            &mut byte_len,
            ptr::null_mut(),
            0,
        )
    } != 0
        || byte_len == 0
    {
        return Vec::new();
    }

    // Add slack for processes spawned between size probe and read.
    let count = byte_len / size_of::<KinfoProcRaw>() + 64;
    let mut procs = vec![KinfoProcRaw::zeroed(); count];
    let mut actual_bytes = count * size_of::<KinfoProcRaw>();

    // SAFETY: procs buffer is `actual_bytes` bytes long and 8-byte aligned for kinfo_proc.
    if unsafe {
        libc::sysctl(
            mib.as_mut_ptr(),
            mib.len() as c_uint,
            procs.as_mut_ptr() as *mut c_void,
            &mut actual_bytes,
            ptr::null_mut(),
            0,
        )
    } != 0
    {
        return Vec::new();
    }

    let filled = (actual_bytes / size_of::<KinfoProcRaw>()).min(count);
    procs.truncate(filled);
    procs
}

fn read_proc_taskinfo(pid: i32) -> Option<libc::proc_taskinfo> {
    let mut info = MaybeUninit::<libc::proc_taskinfo>::zeroed();
    let expected = size_of::<libc::proc_taskinfo>() as c_int;
    // SAFETY: info points to a writable proc_taskinfo buffer of `expected` bytes.
    let n = unsafe {
        libc::proc_pidinfo(
            pid,
            libc::PROC_PIDTASKINFO,
            0,
            info.as_mut_ptr() as *mut c_void,
            expected,
        )
    };
    if n == expected {
        // SAFETY: proc_pidinfo filled the full struct.
        Some(unsafe { info.assume_init() })
    } else {
        None
    }
}

fn read_proc_rusage(pid: i32) -> Option<libc::rusage_info_v4> {
    let mut info = MaybeUninit::<libc::rusage_info_v4>::zeroed();
    // SAFETY: info points to a valid rusage_info_v4 buffer matching RUSAGE_INFO_V4.
    let rc = unsafe {
        libc::proc_pid_rusage(
            pid,
            libc::RUSAGE_INFO_V4,
            info.as_mut_ptr() as *mut libc::rusage_info_t,
        )
    };
    if rc == 0 {
        // SAFETY: proc_pid_rusage succeeded and populated info.
        Some(unsafe { info.assume_init() })
    } else {
        None
    }
}

fn resolve_proc_meta(pid: i32, kp: &KinfoProcRaw) -> (String, Option<String>) {
    // Prefer executable basename from proc_pidpath so names aren't truncated at 16 chars.
    let mut path_buf = vec![0u8; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
    // SAFETY: path_buf is PROC_PIDPATHINFO_MAXSIZE bytes long.
    let n = unsafe {
        libc::proc_pidpath(
            pid,
            path_buf.as_mut_ptr() as *mut c_void,
            path_buf.len() as u32,
        )
    };
    if n > 0 {
        let slice = &path_buf[..(n as usize).min(path_buf.len())];
        let path_str = String::from_utf8_lossy(slice).into_owned();
        if let Some(base) = Path::new(&path_str)
            .file_name()
            .and_then(|s| s.to_str())
            && !base.is_empty()
        {
            return (base.to_owned(), Some(path_str));
        }
    }

    let comm = kp.comm();
    if !comm.is_empty() {
        return (comm, None);
    }
    (format!("pid-{pid}"), None)
}

fn sysctl_struct<T: Default>(name: &str) -> Option<T> {
    let cname = CString::new(name).ok()?;
    let mut val = T::default();
    let mut len = size_of::<T>();
    // SAFETY: val is a valid writable buffer of size `len`.
    let rc = unsafe {
        libc::sysctlbyname(
            cname.as_ptr(),
            &mut val as *mut T as *mut c_void,
            &mut len,
            ptr::null_mut(),
            0,
        )
    };
    if rc == 0 && len == size_of::<T>() {
        Some(val)
    } else {
        None
    }
}

fn sysctl_u64(name: &str) -> Option<u64> {
    sysctl_struct::<u64>(name)
}

fn sysctl_i32(name: &str) -> Option<i32> {
    sysctl_struct::<i32>(name)
}

fn sysctl_string(name: &str) -> Option<String> {
    let cname = CString::new(name).ok()?;
    let mut len: usize = 0;
    // SAFETY: Querying required buffer length with null output pointer.
    if unsafe { libc::sysctlbyname(cname.as_ptr(), ptr::null_mut(), &mut len, ptr::null_mut(), 0) }
        != 0
        || len == 0
    {
        return None;
    }
    let mut buf = vec![0u8; len];
    // SAFETY: buf is `len` bytes long.
    if unsafe {
        libc::sysctlbyname(
            cname.as_ptr(),
            buf.as_mut_ptr() as *mut c_void,
            &mut len,
            ptr::null_mut(),
            0,
        )
    } != 0
    {
        return None;
    }
    let nul = buf.iter().position(|&b| b == 0).unwrap_or(len.min(buf.len()));
    Some(String::from_utf8_lossy(&buf[..nul]).trim().to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::thread;
    use std::time::Duration;

    #[test]
    fn collects_coherent_macos_memory_and_processes() {
        let mut collector = MacCollector::new();
        thread::sleep(Duration::from_millis(80));
        let snap = collector.collect();

        assert!(snap.memory.total > 0);
        assert!(snap.memory.used > 0);
        assert!(snap.memory.used <= snap.memory.total);
        // Activity Monitor invariant: Used == App + Wired + Compressed.
        assert_eq!(
            snap.memory.used,
            snap.memory.app + snap.memory.wired + snap.memory.compressed
        );
        assert!(!snap.cpu.cores.is_empty());
        assert!(!snap.processes.is_empty());

        // Current process must be visible with exact non-zero physical footprint.
        let my_pid = std::process::id() as i32;
        let me = snap.processes.iter().find(|p| p.pid == my_pid);
        assert!(me.is_some(), "current process should appear in process list");
        let me = me.unwrap();
        assert!(
            me.mem_primary.unwrap_or(0) > 0,
            "current process should report positive phys_footprint"
        );
    }
}
