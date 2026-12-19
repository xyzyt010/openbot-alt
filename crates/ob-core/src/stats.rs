//! Live resource telemetry for the optional stats bar (T3 Code-style machine
//! load + context window): PSS memory of OpenBot Alt processes vs the memory
//! limit, filesystem storage used/total, estimated context tokens/window and
//! CPU used/available cores. All sampling is local and dependency-light.

use crate::protocol::{Agent, ChatMessage};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Instant;

/// Used when a model does not advertise its context window.
pub const DEFAULT_CONTEXT_LIMIT_TOKENS: u64 = 128_000;

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct ResourceStats {
    /// Sum of PSS (proportional set size) across OpenBot Alt processes.
    pub pss_bytes: u64,
    /// Sum of RSS across the same processes.
    pub rss_bytes: u64,
    pub process_count: u32,
    /// Memory limit for the "x / y" gauge: cgroup memory.max if finite, else host RAM.
    pub memory_limit_bytes: u64,
    /// "cgroup" | "host"
    pub memory_limit_source: String,
    pub memory_total_bytes: u64,
    pub memory_available_bytes: u64,
    pub memory_used_bytes: u64,
    pub storage_path: String,
    pub storage_used_bytes: u64,
    pub storage_total_bytes: u64,
    pub storage_available_bytes: u64,
    pub context_used_tokens: u64,
    pub context_limit_tokens: u64,
    /// True while context tokens are estimated from the composed prompt text.
    pub context_estimated: bool,
    pub context_messages: u32,
    pub cpu_used_cores: f32,
    pub cpu_limit_cores: f32,
    pub cpu_host_percent: f32,
    pub cpu_count: u32,
    /// CPU use of OpenBot Alt processes (100 = one full core).
    pub process_cpu_percent: f32,
    pub sampled_at: i64,
}

/// Collect a host + process snapshot. The first CPU call seeds the sampler;
/// subsequent calls report the utilization since the previous call.
pub fn collect(data_dir: &Path) -> ResourceStats {
    let mut s = ResourceStats {
        sampled_at: chrono::Utc::now().timestamp(),
        ..Default::default()
    };
    let (total, avail) = meminfo();
    s.memory_total_bytes = total;
    s.memory_available_bytes = avail;
    s.memory_used_bytes = total.saturating_sub(avail);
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
        let (used, limit, host_pct, count) = linux_cpu_usage();
        s.cpu_used_cores = used;
        s.cpu_limit_cores = limit;
        s.cpu_host_percent = host_pct;
        s.cpu_count = count;
    }
    #[cfg(not(target_os = "linux"))]
    {
        let n = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1) as u32;
        s.cpu_count = n;
        s.cpu_limit_cores = n as f32;
    }
    let probe = if data_dir.exists() { data_dir.to_path_buf() } else { std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")) };
    if let (Ok(total), Ok(free), Ok(avail)) = (fs2::total_space(&probe), fs2::free_space(&probe), fs2::available_space(&probe)) {
        s.storage_used_bytes = total.saturating_sub(free);
        s.storage_total_bytes = total;
        s.storage_available_bytes = avail;
        s.storage_path = data_dir.display().to_string();
    }
    s
}

/// Fill context estimate from the same composed prompt material the runner
/// sends: profile + rules + workspace instruction file + recent history.
pub fn apply_context(
    stats: &mut ResourceStats,
    agent: Option<&Agent>,
    cfg: &crate::config::Config,
    messages: &[ChatMessage],
    context_limit: Option<u64>,
) {
    let Some(agent) = agent else {
        stats.context_used_tokens = 0;
        stats.context_limit_tokens = 0;
        stats.context_estimated = false;
        stats.context_messages = 0;
        return;
    };
    let system = crate::runner::compose_system(agent, cfg, true);
    let recent: Vec<&ChatMessage> = {
        let start = messages.len().saturating_sub(12);
        messages[start..].iter().collect()
    };
    let mut chars = system.chars().count();
    for m in &recent {
        let text_chars = m.text.chars().count().min(2000);
        chars += text_chars + 16; // role/format overhead per message
    }
    let estimated = ((chars + 3) / 4) as u64 + (recent.len() as u64) * 2;
    stats.context_used_tokens = estimated;
    stats.context_limit_tokens = context_limit.filter(|v| *v > 0).unwrap_or(DEFAULT_CONTEXT_LIMIT_TOKENS);
    stats.context_estimated = true;
    stats.context_messages = recent.len() as u32;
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

// ---------------------------------------------------------------------------
// Linux processes + CPU sampling
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Default)]
struct CpuState {
    at: Option<Instant>,
    host_total: u64,
    host_idle: u64,
    proc_ticks: u64,
}

static CPU_STATE: Mutex<Option<CpuState>> = Mutex::new(None);

/// Parse the aggregate `cpu ...` line from /proc/stat into (total, idle).
fn parse_proc_stat_cpu(line: &str) -> Option<(u64, u64)> {
    let rest = line.strip_prefix("cpu ")?;
    let vals: Vec<u64> = rest.split_whitespace().filter_map(|v| v.parse().ok()).collect();
    if vals.len() < 4 { return None; }
    // user nice system idle iowait irq softirq steal
    let total: u64 = vals.iter().take(8).sum();
    let idle = vals[3] + vals.get(4).copied().unwrap_or(0);
    Some((total, idle))
}

fn read_proc_stat_cpu() -> Option<(u64, u64)> {
    let text = std::fs::read_to_string("/proc/stat").ok()?;
    text.lines().find_map(parse_proc_stat_cpu)
}

#[cfg(target_os = "linux")]
fn linux_cpu_usage() -> (f32, f32, f32, u32) {
    let count = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1) as u32;
    let host_count = count.max(1) as f32;
    let limit = cgroup_cpu_limit_cores().map(|q| q.min(host_count)).unwrap_or(host_count).max(0.1);
    let (total, idle) = read_proc_stat_cpu().unwrap_or((0, 0));
    let (pct, used) = {
        let mut guard = CPU_STATE.lock().unwrap();
        let prev = *guard;
        let mut host_pct = 0.0f32;
        if let Some(p) = prev {
            let dt = p.at.map(|t| t.elapsed().as_secs_f64()).unwrap_or(0.0);
            if dt > 0.05 && total > p.host_total {
                let dtotal = (total - p.host_total) as f64;
                let didle = idle.saturating_sub(p.host_idle) as f64;
                if dtotal > 0.0 {
                    host_pct = ((1.0 - didle / dtotal) * 100.0).clamp(0.0, 100.0) as f32;
                }
            }
        }
        *guard = Some(CpuState { at: Some(Instant::now()), host_total: total, host_idle: idle, ..prev.unwrap_or_default() });
        let busy_cores = (host_pct / 100.0) * host_count;
        let used = busy_cores.min(limit);
        (host_pct, used)
    };
    (used, limit, pct, count)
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
        let mut guard = CPU_STATE.lock().unwrap();
        let prev = *guard;
        if let Some(old) = prev {
            if let Some(at) = old.at {
                let dt = at.elapsed().as_secs_f64();
                if dt > 0.05 && ticks >= old.proc_ticks {
                    pct = (((ticks - old.proc_ticks) as f64 / hz) / dt * 100.0) as f32;
                    pct = pct.clamp(0.0, 100.0 * count.max(1) as f32 * 2.0);
                }
            }
        }
        *guard = Some(CpuState { proc_ticks: ticks, ..prev.unwrap_or_default() });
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
    fn context_estimate_grows_with_history() {
        let mut cfg = crate::Config::default();
        cfg.personality_instructions = "Be brief.".into();
        let agent = Agent { name: "A".into(), instructions: "Help with Rust.".into(), ..Default::default() };
        let mut stats = ResourceStats::default();
        apply_context(&mut stats, Some(&agent), &cfg, &[], Some(64_000));
        let base = stats.context_used_tokens;
        assert!(base > 0 && base < 200);
        assert_eq!(stats.context_limit_tokens, 64_000);
        let msgs: Vec<ChatMessage> = (0..20).map(|i| ChatMessage {
            id: i.to_string(), agent_id: "a".into(), role: "user".into(), text: "x".repeat(400),
            ts: i, status: "done".into(),
        }).collect();
        apply_context(&mut stats, Some(&agent), &cfg, &msgs, None);
        assert!(stats.context_used_tokens > base);
        assert_eq!(stats.context_limit_tokens, DEFAULT_CONTEXT_LIMIT_TOKENS);
        assert_eq!(stats.context_messages, 12);
    }
}
