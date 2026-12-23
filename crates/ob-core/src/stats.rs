//! Live machine load + context telemetry, matching T3 Code's Machine load and
//! Context window cards: CPU utilization %, memory used/total, disk used/total,
//! PSI-based pressure levels and the provider-reported context window.
//!
//! Every value is sampled locally; context usage comes only from real
//! provider-reported token counters (see `crate::usage`). Nothing is estimated
//! from prompt text and there is no guessed context limit.

use crate::protocol::Agent;
use crate::usage::TokenUsage;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Instant;

const GIB: u64 = 1024 * 1024 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct ResourceStats {
    pub sampled_at: i64,

    // ---- Machine load (T3 Code: CPU %, Memory used/total, Disk used/total) ----
    /// Host/cgroup CPU utilization percent (0..100); `None` until the second
    /// sample (same behaviour as T3 Code's first frame).
    pub cpu_utilization: Option<f32>,
    pub cpu_count: u32,
    pub total_memory_bytes: u64,
    pub available_memory_bytes: u64,
    pub used_memory_bytes: u64,
    /// Cgroup `memory.max` when finite, otherwise host RAM.
    pub memory_limit_bytes: u64,
    pub memory_limit_source: String,
    pub storage_path: String,
    pub storage_used_bytes: u64,
    pub storage_total_bytes: u64,
    pub storage_available_bytes: u64,

    // ---- OpenBot Alt process breakdown (details popover) ----
    pub pss_bytes: u64,
    pub rss_bytes: u64,
    pub process_count: u32,
    pub process_cpu_percent: f32,
    pub cpu_used_cores: f32,
    pub cpu_limit_cores: f32,
    pub cpu_host_percent: f32,

    // ---- Pressure levels: none | elevated | severe (T3 Code tone source) ----
    pub cpu_pressure: String,
    pub memory_pressure: String,
    pub io_pressure: String,
    pub disk_pressure: String,

    // ---- Context window (provider-reported only) ----
    pub context_available: bool,
    pub context_used_tokens: Option<u64>,
    pub context_limit_tokens: Option<u64>,
    pub context_remaining_tokens: Option<u64>,
    pub context_used_pct: Option<f32>,
    pub context_input_tokens: Option<u64>,
    pub context_cached_input_tokens: Option<u64>,
    pub context_cache_creation_tokens: Option<u64>,
    pub context_output_tokens: Option<u64>,
    pub context_reasoning_tokens: Option<u64>,
    pub context_total_tokens: Option<u64>,
    pub context_auto_compact_threshold: Option<u64>,
    pub context_cost_usd: Option<f64>,
    pub context_source: String,
    pub context_model: String,
    pub context_updated_at: Option<i64>,
    pub context_report_status: String,
}

fn default_level() -> String { "none".into() }

impl ResourceStats {
    fn ensure_defaults(&mut self) {
        if self.memory_limit_source.is_empty() { self.memory_limit_source = "host".into(); }
        if self.cpu_pressure.is_empty() { self.cpu_pressure = default_level(); }
        if self.memory_pressure.is_empty() { self.memory_pressure = default_level(); }
        if self.io_pressure.is_empty() { self.io_pressure = default_level(); }
        if self.disk_pressure.is_empty() { self.disk_pressure = default_level(); }
    }
}

/// Collect a host + process snapshot. CPU needs two samples; call once at
/// daemon startup to prime it, then per poll.
pub fn collect(data_dir: &Path) -> ResourceStats {
    let mut s = ResourceStats {
        sampled_at: chrono::Utc::now().timestamp(),
        ..Default::default()
    };
    let (total, avail) = meminfo();
    s.total_memory_bytes = total;
    s.available_memory_bytes = avail;
    s.used_memory_bytes = total.saturating_sub(avail);
    if let Some(limit) = cgroup_memory_limit() {
        s.memory_limit_bytes = limit;
        s.memory_limit_source = "cgroup".into();
    } else {
        s.memory_limit_bytes = total;
        s.memory_limit_source = "host".into();
    }
    #[cfg(target_os = "linux")]
    {
        let (pss, rss, count, proc_pct) = linux_process_usage();
        s.pss_bytes = pss;
        s.rss_bytes = rss;
        s.process_count = count;
        s.process_cpu_percent = proc_pct;
        let (util, used_cores, limit_cores, host_pct, count) = linux_cpu_usage();
        s.cpu_utilization = util;
        s.cpu_used_cores = used_cores;
        s.cpu_limit_cores = limit_cores;
        s.cpu_host_percent = host_pct.unwrap_or(0.0);
        s.cpu_count = count;
    }
    #[cfg(not(target_os = "linux"))]
    {
        let n = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1) as u32;
        s.cpu_count = n;
        s.cpu_limit_cores = n as f32;
        // Portable fallback: load average / cores as an approximation only on non-Linux.
        if let Ok(load) = std::fs::read_to_string("/proc/loadavg") {
            if let Some(first) = load.split_whitespace().next().and_then(|v| v.parse::<f32>().ok()) {
                let pct = (first / n.max(1) as f32 * 100.0).clamp(0.0, 100.0);
                s.cpu_utilization = Some(pct);
                s.cpu_used_cores = pct / 100.0 * n as f32;
                s.cpu_host_percent = pct;
            }
        }
    }
    let probe = if data_dir.exists() { data_dir.to_path_buf() } else { std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")) };
    if let (Ok(total), Ok(free), Ok(avail)) = (fs2::total_space(&probe), fs2::free_space(&probe), fs2::available_space(&probe)) {
        s.storage_used_bytes = total.saturating_sub(free);
        s.storage_total_bytes = total;
        s.storage_available_bytes = avail;
        s.storage_path = data_dir.display().to_string();
    }
    apply_pressure(&mut s);
    s
}

fn apply_pressure(s: &mut ResourceStats) {
    #[cfg(target_os = "linux")]
    let (cpu_some, mem_some, mem_full, io_full) = read_pressure();
    #[cfg(not(target_os = "linux"))]
    let (cpu_some, mem_some, mem_full, io_full): (Option<f32>, Option<f32>, Option<f32>, Option<f32>) = (None, None, None, None);

    let cpu_util = s.cpu_utilization.unwrap_or(0.0);
    let cpu_busy = cpu_util >= 80.0;
    s.cpu_pressure = if (cpu_some.unwrap_or(0.0) >= 60.0 && cpu_busy) || cpu_util >= 96.0 {
        "severe".into()
    } else if (cpu_some.unwrap_or(0.0) >= 25.0 && cpu_busy) || cpu_util >= 85.0 {
        "elevated".into()
    } else {
        "none".into()
    };
    let avail_share = if s.total_memory_bytes > 0 { s.available_memory_bytes as f32 / s.total_memory_bytes as f32 } else { 1.0 };
    s.memory_pressure = if mem_full.unwrap_or(0.0) >= 10.0 || avail_share < 0.05 {
        "severe".into()
    } else if (mem_some.unwrap_or(0.0) >= 10.0 && avail_share < 0.10) || avail_share < 0.08 {
        "elevated".into()
    } else {
        "none".into()
    };
    s.io_pressure = if io_full.unwrap_or(0.0) >= 20.0 {
        "severe".into()
    } else if io_full.unwrap_or(0.0) >= 5.0 {
        "elevated".into()
    } else {
        "none".into()
    };
    s.disk_pressure = disk_pressure_level(s.storage_available_bytes, s.storage_total_bytes);
    s.ensure_defaults();
}

fn disk_pressure_level(free: u64, total: u64) -> String {
    if total == 0 { return "none".into(); }
    let severe_limit = (5 * GIB).min(total / 20);
    let elevated_limit = (20 * GIB).min((total as f64 * 0.15) as u64);
    if free < severe_limit { "severe".into() }
    else if free < elevated_limit { "elevated".into() }
    else { "none".into() }
}

/// Apply a real provider-reported context snapshot (T3 Code parity). Never
/// estimates and never falls back to a guessed window.
pub fn apply_usage(stats: &mut ResourceStats, usage: Option<&TokenUsage>) {
    stats.context_available = false;
    stats.context_used_tokens = None;
    stats.context_limit_tokens = None;
    stats.context_remaining_tokens = None;
    stats.context_used_pct = None;
    stats.context_input_tokens = None;
    stats.context_cached_input_tokens = None;
    stats.context_cache_creation_tokens = None;
    stats.context_output_tokens = None;
    stats.context_reasoning_tokens = None;
    stats.context_total_tokens = None;
    stats.context_auto_compact_threshold = None;
    stats.context_cost_usd = None;
    stats.context_source.clear();
    stats.context_model.clear();
    stats.context_updated_at = None;
    stats.context_report_status.clear();
    let Some(u) = usage.filter(|u| u.available) else { return };
    stats.context_available = true;
    stats.context_used_tokens = Some(u.used_tokens);
    let max = u.max_tokens.filter(|m| *m > 0);
    stats.context_limit_tokens = max;
    stats.context_remaining_tokens = max.map(|m| m.saturating_sub(u.used_tokens));
    stats.context_used_pct = max.map(|m| ((u.used_tokens as f64 / m as f64) * 100.0).clamp(0.0, 100.0) as f32);
    stats.context_input_tokens = Some(u.input_tokens);
    stats.context_cached_input_tokens = Some(u.cached_input_tokens);
    stats.context_cache_creation_tokens = Some(u.cache_creation_tokens);
    stats.context_output_tokens = Some(u.output_tokens);
    stats.context_reasoning_tokens = Some(u.reasoning_output_tokens);
    stats.context_total_tokens = Some(u.total_tokens);
    stats.context_auto_compact_threshold = u.auto_compact_threshold.filter(|v| *v > 0);
    stats.context_cost_usd = u.cost_usd;
    stats.context_source = u.source.clone();
    stats.context_model = u.model.clone();
    stats.context_updated_at = Some(u.updated_at);
    stats.context_report_status = u.report_status.clone();
}

/// Kept for source compatibility: fills context purely from stored real usage
/// when the caller does not have it separately.
pub fn apply_context(
    stats: &mut ResourceStats,
    _agent: Option<&Agent>,
    _cfg: &crate::config::Config,
    _messages: &[crate::protocol::ChatMessage],
    usage: Option<&TokenUsage>,
) {
    apply_usage(stats, usage);
}

// ---------------------------------------------------------------------------
// Host memory / cgroup limits
// ---------------------------------------------------------------------------

fn parse_meminfo(text: &str) -> (u64, u64) {
    let field = |name: &str| -> Option<u64> {
        text.lines().find_map(|line| {
            let rest = line.strip_prefix(name)?;
            let kb: u64 = rest.split_whitespace().next()?.parse().ok()?;
            Some(kb.saturating_mul(1024))
        })
    };
    let total = field("MemTotal:").unwrap_or(0);
    let available = field("MemAvailable:").or_else(|| field("MemFree:")).unwrap_or(0);
    (total, available)
}

fn meminfo() -> (u64, u64) {
    #[cfg(target_os = "linux")]
    {
        let text = std::fs::read_to_string("/proc/meminfo").unwrap_or_default();
        parse_meminfo(&text)
    }
    #[cfg(not(target_os = "linux"))]
    {
        (0, 0)
    }
}

fn cgroup2_self_path() -> Option<String> {
    let text = std::fs::read_to_string("/proc/self/cgroup").ok()?;
    text.lines().find_map(|line| line.strip_prefix("0::").map(|p| p.trim().to_string()))
}

fn cgroup_dirs() -> Vec<PathBuf> {
    let base = PathBuf::from("/sys/fs/cgroup");
    let mut out = Vec::new();
    let mut full = base.clone();
    if let Some(rel) = cgroup2_self_path() {
        for seg in rel.trim_matches('/').split('/').filter(|s| !s.is_empty()) {
            full.push(seg);
        }
    }
    loop {
        out.push(full.clone());
        if full == base || !full.pop() { break; }
    }
    out
}

fn cgroup_memory_limit() -> Option<u64> {
    if cfg!(not(target_os = "linux")) { return None; }
    for dir in cgroup_dirs() {
        if let Ok(raw) = std::fs::read_to_string(dir.join("memory.max")) {
            let raw = raw.trim();
            if raw != "max" {
                if let Ok(v) = raw.parse::<u64>() {
                    if v > 0 { return Some(v); }
                }
            }
        }
    }
    None
}

/// Parse cgroup v2 `cpu.max` ("<quota> <period>" or "max <period>").
fn parse_cpu_max(raw: &str) -> Option<f64> {
    let mut it = raw.split_whitespace();
    let quota = it.next()?;
    let period: f64 = it.next().unwrap_or("100000").parse().ok()?;
    if quota == "max" || period <= 0.0 { return None; }
    let q: f64 = quota.parse().ok()?;
    if q <= 0.0 { None } else { Some(q / period) }
}

fn cgroup_cpu_limit_cores() -> Option<f32> {
    if cfg!(not(target_os = "linux")) { return None; }
    let mut best: Option<f32> = None;
    for dir in cgroup_dirs() {
        if let Ok(raw) = std::fs::read_to_string(dir.join("cpu.max")) {
            if let Some(v) = parse_cpu_max(&raw) {
                let v = v as f32;
                if v > 0.05 { best = Some(best.map(|b| b.min(v)).unwrap_or(v)); }
            }
        }
    }
    best
}

fn cgroup_cpu_usage_usec() -> Option<u64> {
    if cfg!(not(target_os = "linux")) { return None; }
    for dir in cgroup_dirs() {
        if let Ok(text) = std::fs::read_to_string(dir.join("cpu.stat")) {
            for line in text.lines() {
                if let Some(rest) = line.strip_prefix("usage_usec ") {
                    if let Ok(v) = rest.trim().parse::<u64>() { return Some(v); }
                }
            }
        }
    }
    None
}

/// Read Linux PSI averages in percent (some/full avg10 or avg60).
#[cfg(target_os = "linux")]
fn read_pressure() -> (Option<f32>, Option<f32>, Option<f32>, Option<f32>) {
    fn psi(path: &str, kind: &str, window: &str) -> Option<f32> {
        let text = std::fs::read_to_string(path).ok()?;
        for line in text.lines() {
            if let Some(rest) = line.strip_prefix(kind) {
                for tok in rest.split_whitespace() {
                    if let Some(v) = tok.strip_prefix(&format!("{window}=")) {
                        return v.parse::<f32>().ok();
                    }
                }
            }
        }
        None
    }
    (
        psi("/proc/pressure/cpu", "some", "avg60"),
        psi("/proc/pressure/memory", "some", "avg10"),
        psi("/proc/pressure/memory", "full", "avg10"),
        psi("/proc/pressure/io", "full", "avg10"),
    )
}

// ---------------------------------------------------------------------------
// Linux processes + CPU sampling
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Default)]
struct HostCpuState {
    at: Option<Instant>,
    total: u64,
    idle: u64,
    cgroup_usage: Option<u64>,
}

#[derive(Clone, Copy, Default)]
struct ProcCpuState {
    at: Option<Instant>,
    ticks: u64,
}

static HOST_CPU_STATE: Mutex<Option<HostCpuState>> = Mutex::new(None);
static PROC_CPU_STATE: Mutex<Option<ProcCpuState>> = Mutex::new(None);

/// Parse the aggregate `cpu ...` line from /proc/stat into (total, idle).
fn parse_proc_stat_cpu(line: &str) -> Option<(u64, u64)> {
    let rest = line.strip_prefix("cpu ")?;
    let vals: Vec<u64> = rest.split_whitespace().filter_map(|v| v.parse().ok()).collect();
    if vals.len() < 4 { return None; }
    let total: u64 = vals.iter().take(8).sum();
    let idle = vals[3] + vals.get(4).copied().unwrap_or(0);
    Some((total, idle))
}

fn read_proc_stat_cpu() -> Option<(u64, u64)> {
    let text = std::fs::read_to_string("/proc/stat").ok()?;
    text.lines().find_map(parse_proc_stat_cpu)
}

#[cfg(target_os = "linux")]
fn linux_cpu_usage() -> (Option<f32>, f32, f32, Option<f32>, u32) {
    let count = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1) as u32;
    let host_count = count.max(1) as f32;
    let limit = cgroup_cpu_limit_cores().map(|q| q.min(host_count)).unwrap_or(host_count).max(0.1);
    let (total, idle) = read_proc_stat_cpu().unwrap_or((0, 0));
    let cg_usage = cgroup_cpu_usage_usec();
    let now = Instant::now();
    let mut host_pct: Option<f32> = None;
    let mut cg_pct: Option<f32> = None;
    {
        let mut guard = HOST_CPU_STATE.lock().unwrap();
        if let Some(prev) = *guard {
            if let Some(at) = prev.at {
                let dt = at.elapsed().as_secs_f64();
                if dt > 0.05 && total > prev.total {
                    let dtotal = (total - prev.total) as f64;
                    let didle = idle.saturating_sub(prev.idle) as f64;
                    if dtotal > 0.0 {
                        host_pct = Some(((1.0 - didle / dtotal) * 100.0).clamp(0.0, 100.0) as f32);
                    }
                }
                if dt > 0.05 {
                    if let (Some(cur), Some(old)) = (cg_usage, prev.cgroup_usage) {
                        if cur >= old {
                            let used_cores = (cur - old) as f64 / 1_000_000.0 / dt;
                            let quota = cgroup_cpu_limit_cores().map(|q| q as f64).unwrap_or(host_count as f64).max(0.1);
                            cg_pct = Some(((used_cores / quota) * 100.0).clamp(0.0, 100.0) as f32);
                        }
                    }
                }
            }
        }
        *guard = Some(HostCpuState { at: Some(now), total, idle, cgroup_usage: cg_usage });
    }
    let util = match (host_pct, cg_pct) {
        (Some(a), Some(b)) => Some(a.max(b)),
        (Some(a), None) => Some(a),
        (None, Some(b)) => Some(b),
        (None, None) => None,
    };
    let host_pct_v = host_pct.unwrap_or(0.0);
    let used_cores = (host_pct_v / 100.0 * host_count).min(limit);
    (util, used_cores, limit, host_pct, count)
}

#[cfg(target_os = "linux")]
struct ProcInfo {
    pid: u32,
    ppid: u32,
    comm: String,
    uid: u32,
    state: char,
    utime: u64,
    stime: u64,
}

#[cfg(target_os = "linux")]
fn parse_proc_stat(text: &str) -> Option<(char, u32, u64, u64)> {
    let rparen = text.rfind(')')?;
    let comm_end = text[..rparen].find('(')?;
    let _comm = &text[comm_end + 1..rparen];
    let rest: Vec<&str> = text[rparen + 1..].split_whitespace().collect();
    if rest.len() < 20 { return None; }
    let state = rest[0].chars().next().unwrap_or('?');
    let ppid: u32 = rest[1].parse().ok()?;
    let utime: u64 = rest[11].parse().ok()?;
    let stime: u64 = rest[12].parse().ok()?;
    Some((state, ppid, utime, stime))
}

#[cfg(target_os = "linux")]
fn scan_processes() -> Vec<ProcInfo> {
    use std::os::unix::fs::MetadataExt;
    let mut out = Vec::new();
    let Ok(rd) = std::fs::read_dir("/proc") else { return out; };
    for entry in rd.flatten() {
        let name = entry.file_name();
        let Some(pid) = name.to_str().and_then(|s| s.parse::<u32>().ok()) else { continue; };
        let Ok(stat) = std::fs::read_to_string(format!("/proc/{pid}/stat")) else { continue; };
        let Some((state, ppid, utime, stime)) = parse_proc_stat(&stat) else { continue; };
        let Ok(comm) = std::fs::read_to_string(format!("/proc/{pid}/comm")) else { continue; };
        let Ok(meta) = std::fs::metadata(format!("/proc/{pid}")) else { continue; };
        out.push(ProcInfo { pid, ppid, comm: comm.trim().to_string(), uid: meta.uid(), state, utime, stime });
    }
    out
}

#[cfg(target_os = "linux")]
fn proc_pss_rss(pid: u32) -> (u64, u64) {
    if let Ok(text) = std::fs::read_to_string(format!("/proc/{pid}/smaps_rollup")) {
        let mut pss = None;
        let mut rss = None;
        for line in text.lines() {
            if let Some(v) = line.strip_prefix("Pss:") {
                pss = v.split_whitespace().next().and_then(|n| n.parse::<u64>().ok()).map(|kb| kb * 1024);
            } else if let Some(v) = line.strip_prefix("Rss:") {
                rss = v.split_whitespace().next().and_then(|n| n.parse::<u64>().ok()).map(|kb| kb * 1024);
            }
        }
        if pss.is_some() || rss.is_some() {
            let r = rss.unwrap_or(0);
            return (pss.unwrap_or(r), r);
        }
    }
    // Fallback: statm resident pages.
    let page = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
    let page = if page > 0 { page as u64 } else { 4096 };
    if let Ok(statm) = std::fs::read_to_string(format!("/proc/{pid}/statm")) {
        if let Some(pages) = statm.split_whitespace().nth(1).and_then(|s| s.parse::<u64>().ok()) {
            let bytes = pages * page;
            return (bytes, bytes);
        }
    }
    (0, 0)
}

#[cfg(target_os = "linux")]
fn linux_process_usage() -> (u64, u64, u32, f32) {
    let uid = unsafe { libc::getuid() };
    let me = std::process::id();
    let procs = scan_processes();
    let mut ours: std::collections::HashSet<u32> = procs.iter().filter(|p| {
        p.uid == uid && (p.pid == me || p.comm == "openbotd" || p.comm == "openbot-gui")
    }).map(|p| p.pid).collect();
    loop {
        let mut changed = false;
        for p in &procs {
            if p.uid == uid && ours.contains(&p.ppid) && ours.insert(p.pid) { changed = true; }
        }
        if !changed { break; }
    }
    let (mut pss, mut rss, mut ticks, mut count) = (0u64, 0u64, 0u64, 0u32);
    for p in procs.iter().filter(|p| ours.contains(&p.pid)) {
        if p.state == 'Z' { continue; }
        let (a, b) = proc_pss_rss(p.pid);
        pss += a; rss += b; ticks += p.utime + p.stime; count += 1;
    }
    let hz = unsafe { libc::sysconf(libc::_SC_CLK_TCK) };
    let hz = if hz > 0 { hz as f64 } else { 100.0 };
    let mut pct = 0.0f32;
    {
        let mut guard = PROC_CPU_STATE.lock().unwrap();
        if let Some(old) = *guard {
            if let Some(at) = old.at {
                let dt = at.elapsed().as_secs_f64();
                if dt > 0.05 && ticks >= old.ticks {
                    pct = (((ticks - old.ticks) as f64 / hz) / dt * 100.0) as f32;
                    pct = pct.clamp(0.0, 100.0 * count.max(1) as f32 * 2.0);
                }
            }
        }
        *guard = Some(ProcCpuState { at: Some(Instant::now()), ticks });
    }
    (pss, rss, count, pct)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_meminfo_and_proc_stat() {
        let (t, a) = parse_meminfo("MemTotal:       16000 kB\nMemFree:  1000 kB\nMemAvailable:   9000 kB\n");
        assert_eq!(t, 16000 * 1024);
        assert_eq!(a, 9000 * 1024);
        let (total, idle) = parse_proc_stat_cpu("cpu  10 2 5 80 3 0 0 0 0 0").unwrap();
        assert_eq!(total, 100);
        assert_eq!(idle, 83);
    }

    #[test]
    fn parses_cpu_max() {
        assert_eq!(parse_cpu_max("200000 100000"), Some(2.0));
        assert_eq!(parse_cpu_max("max 100000"), None);
        assert_eq!(parse_cpu_max("50000 100000"), Some(0.5));
    }

    #[test]
    fn parses_proc_stat_line() {
        let line = "1234 (openbotd) S 1 1234 1234 0 -1 4194560 100 0 0 0 25 7 0 0 20 0 4 0 100 123456 789 18446744073709551615";
        let (state, ppid, utime, stime) = parse_proc_stat(line).unwrap();
        assert_eq!(state, 'S');
        assert_eq!(ppid, 1);
        assert_eq!(utime, 25);
        assert_eq!(stime, 7);
    }

    #[test]
    fn context_only_from_real_usage_never_estimated() {
        let mut cfg = crate::Config::default();
        let agent = Agent { name: "A".into(), instructions: "Help with Rust.".into(), ..Default::default() };
        let msgs: Vec<crate::protocol::ChatMessage> = (0..20).map(|i| crate::protocol::ChatMessage {
            id: i.to_string(), agent_id: "a".into(), role: "user".into(), text: "x".repeat(400),
            ts: i, status: "done".into(), usage: None,
        }).collect();
        let mut stats = ResourceStats::default();
        apply_context(&mut stats, Some(&agent), &cfg, &msgs, None);
        assert!(!stats.context_available);
        assert_eq!(stats.context_used_tokens, None);
        assert_eq!(stats.context_limit_tokens, None);
        let u = TokenUsage {
            used_tokens: 12_345, max_tokens: Some(64_000), input_tokens: 10_000,
            cached_input_tokens: 2_000, output_tokens: 345, source: "pi".into(),
            available: true, report_status: "complete".into(), ..Default::default()
        };
        cfg.context_handoff = true;
        apply_usage(&mut stats, Some(&u));
        assert!(stats.context_available);
        assert_eq!(stats.context_used_tokens, Some(12_345));
        assert_eq!(stats.context_limit_tokens, Some(64_000));
        assert_eq!(stats.context_remaining_tokens, Some(64_000 - 12_345));
        assert!((stats.context_used_pct.unwrap() - 19.29).abs() < 0.1);
        // Unknown window reports only usage, no invented limit.
        let u2 = TokenUsage { max_tokens: None, ..u };
        apply_usage(&mut stats, Some(&u2));
        assert_eq!(stats.context_limit_tokens, None);
        assert_eq!(stats.context_used_pct, None);
        assert_eq!(stats.context_used_tokens, Some(12_345));
    }

    #[test]
    fn disk_pressure_matches_t3_thresholds() {
        assert_eq!(disk_pressure_level(100 * GIB, 500 * GIB), "none");
        assert_eq!(disk_pressure_level(4 * GIB, 100 * GIB), "severe");
        assert_eq!(disk_pressure_level(10 * GIB, 500 * GIB), "elevated");
        assert_eq!(disk_pressure_level(0, 0), "none");
    }
}
