#![forbid(unsafe_code)]
// SPDX-License-Identifier: GPL-3.0-or-later
//! SigmaOS-service-resource-limits: systemd service resource limits.
//!
//! Two backends:
//! - `systemctl show <unit> -p …` → configured limits
//!   (MemoryMax/High/SwapMax, CPUQuotaPerSecUSec, TasksMax,
//!   LimitNOFILE/NPROC/CORE/AS, IOWeight, DevicePolicy…).
//! - cgroup v2 files under /sys/fs/cgroup → live usage vs limits
//!   (memory.current vs memory.max, cpu.max quota, pids.current vs
//!   pids.max). Unit's cgroup path from `ControlGroup` property.
//!
//! Env: `SIGMAOS_SYSTEMCTL`, `SIGMAOS_CGROUP_ROOT`.

use std::io;
use std::path::PathBuf;
use std::process::Command;

fn systemctl_bin() -> String {
    std::env::var("SIGMAOS_SYSTEMCTL").unwrap_or_else(|_| "systemctl".into())
}

fn cgroup_root() -> PathBuf {
    std::env::var("SIGMAOS_CGROUP_ROOT")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("/sys/fs/cgroup"))
}

/// Parse an "infinity"/number/"N%" value → bytes or None for infinity.
pub fn parse_bytes(s: &str) -> Option<u64> {
    let t = s.trim();
    if t.is_empty() || t == "infinity" || t == "[not set]" {
        return None;
    }
    // may be "1234" or "1234M" style? systemctl gives raw bytes usually
    if let Ok(n) = t.parse::<u64>() {
        return Some(n);
    }
    // suffix units
    let (num, mult) = if let Some(x) = t.strip_suffix("G") {
        (x, 1u64 << 30)
    } else if let Some(x) = t.strip_suffix("M") {
        (x, 1u64 << 20)
    } else if let Some(x) = t.strip_suffix("K") {
        (x, 1u64 << 10)
    } else {
        (t, 1)
    };
    num.parse::<u64>().ok().map(|n| n.saturating_mul(mult))
}

/// Configured resource limits for a unit.
#[derive(Debug, Clone, Default)]
pub struct Limits {
    /// MemoryMax bytes (None = infinity).
    pub memory_max: Option<u64>,
    /// MemoryHigh bytes.
    pub memory_high: Option<u64>,
    /// MemorySwapMax bytes.
    pub memory_swap_max: Option<u64>,
    /// CPUQuota percent (100 = one core).
    pub cpu_quota_pct: Option<f64>,
    /// TasksMax.
    pub tasks_max: Option<u64>,
    /// LimitNOFILE soft/hard.
    pub limit_nofile: Option<(u64, u64)>,
    /// LimitNPROC.
    pub limit_nproc: Option<u64>,
    /// LimitCORE.
    pub limit_core: Option<u64>,
    /// LimitAS bytes.
    pub limit_as: Option<u64>,
    /// IOWeight 1-10000.
    pub io_weight: Option<u16>,
    /// cgroup path (for live usage lookup).
    pub cgroup_path: String,
}

/// Live usage snapshot vs limits.
#[derive(Debug, Clone, Default)]
pub struct Usage {
    /// memory.current bytes.
    pub memory_current: Option<u64>,
    /// memory.peak bytes.
    pub memory_peak: Option<u64>,
    /// pids.current.
    pub pids_current: Option<u64>,
    /// cpu.stat usage_usec.
    pub cpu_usage_usec: Option<u64>,
    /// cpu.max quota string ("MAX 100000" or "50000 100000").
    pub cpu_max_raw: String,
}

/// Fetch configured limits via systemctl show.
pub fn limits(unit: &str) -> io::Result<Limits> {
    let out = Command::new(systemctl_bin())
        .args([
            "show", unit, "--no-pager", "-p",
            "MemoryMax,MemoryHigh,MemorySwapMax,CPUQuotaPerSecUSec,TasksMax,LimitNOFILE,LimitNPROC,LimitCORE,LimitAS,IOWeight,ControlGroup",
        ])
        .output()?;
    if !out.status.success() {
        return Err(io::Error::other(format!("systemctl show {unit} failed")));
    }
    let mut l = Limits::default();
    for line in String::from_utf8_lossy(&out.stdout).lines() {
        let Some(eq) = line.find('=') else { continue };
        let (k, v) = (&line[..eq], &line[eq + 1..]);
        match k {
            "MemoryMax" => l.memory_max = parse_bytes(v),
            "MemoryHigh" => l.memory_high = parse_bytes(v),
            "MemorySwapMax" => l.memory_swap_max = parse_bytes(v),
            "CPUQuotaPerSecUSec" => {
                // usec per sec; 1000000 = 1 core = 100%
                if let Ok(us) = v.parse::<u64>() {
                    if us != u64::MAX {
                        l.cpu_quota_pct = Some(us as f64 / 10_000.0);
                    }
                }
            }
            "TasksMax" => l.tasks_max = v.parse().ok().filter(|_| v != "infinity"),
            "LimitNOFILE" => {
                // "soft:hard" or "524288"
                if let Some((a, b)) = v.split_once(':') {
                    l.limit_nofile = Some((a.parse().unwrap_or(0), b.parse().unwrap_or(0)));
                } else {
                    let n: u64 = v.parse().unwrap_or(0);
                    l.limit_nofile = Some((n, n));
                }
            }
            "LimitNPROC" => l.limit_nproc = v.parse().ok().filter(|_| v != "infinity"),
            "LimitCORE" => l.limit_core = parse_bytes(v),
            "LimitAS" => l.limit_as = parse_bytes(v),
            "IOWeight" => l.io_weight = v.parse().ok(),
            "ControlGroup" => l.cgroup_path = v.to_string(),
            _ => {}
        }
    }
    Ok(l)
}

/// Read cgroup files for a unit's cgroup path.
pub fn usage(unit: &str) -> io::Result<Usage> {
    let l = limits(unit)?;
    if l.cgroup_path.is_empty() {
        return Ok(Usage::default());
    }
    let dir = cgroup_root().join(l.cgroup_path.trim_start_matches('/'));
    let read = |name: &str| -> Option<u64> {
        std::fs::read_to_string(dir.join(name))
            .ok()?
            .trim()
            .parse()
            .ok()
    };
    let mut u = Usage {
        memory_current: read("memory.current"),
        memory_peak: read("memory.peak"),
        pids_current: read("pids.current"),
        ..Default::default()
    };
    if let Ok(s) = std::fs::read_to_string(dir.join("cpu.max")) {
        u.cpu_max_raw = s.trim().to_string();
    }
    if let Ok(s) = std::fs::read_to_string(dir.join("cpu.stat")) {
        for line in s.lines() {
            if let Some(rest) = line.strip_prefix("usage_usec ") {
                u.cpu_usage_usec = rest.trim().parse().ok();
            }
        }
    }
    Ok(u)
}

/// Memory usage as fraction of MemoryMax (0.0-1.0, None if no limit).
pub fn memory_pressure(l: &Limits, u: &Usage) -> Option<f64> {
    match (l.memory_max, u.memory_current) {
        (Some(max), Some(cur)) if max > 0 => Some(cur as f64 / max as f64),
        _ => None,
    }
}

/// Tasks usage fraction.
pub fn pids_pressure(l: &Limits, u: &Usage) -> Option<f64> {
    match (l.tasks_max, u.pids_current) {
        (Some(max), Some(cur)) if max > 0 => Some(cur as f64 / max as f64),
        _ => None,
    }
}

/// cgroup path → directory under root.
pub fn cgroup_dir(unit_cgroup: &str) -> PathBuf {
    cgroup_root().join(unit_cgroup.trim_start_matches('/'))
}

/// Parse `cpu.max`: "MAX 100000" (unlimited) or "quota period".
pub fn parse_cpu_max(s: &str) -> (Option<u64>, u64) {
    let mut it = s.split_whitespace();
    let quota = it.next().unwrap_or("MAX");
    let period = it.next().and_then(|p| p.parse().ok()).unwrap_or(100_000);
    let q = if quota.eq_ignore_ascii_case("max") {
        None
    } else {
        quota.parse().ok()
    };
    (q, period)
}

/// Human-readable bytes.
pub fn human_bytes(n: u64) -> String {
    const U: [&str; 5] = ["B", "KiB", "MiB", "GiB", "TiB"];
    let mut v = n as f64;
    let mut i = 0;
    while v >= 1024.0 && i < U.len() - 1 {
        v /= 1024.0;
        i += 1;
    }
    if i == 0 {
        format!("{n} B")
    } else {
        format!("{v:.1} {}", U[i])
    }
}

/// All units' limit summary — via list-units then per-unit limits.
/// Returns (unit, Limits) for units where at least one limit set.
pub fn scan_limits(pattern: &str) -> Vec<(String, Limits)> {
    let out = Command::new(systemctl_bin())
        .args([
            "list-units",
            "--all",
            "--no-legend",
            "--no-pager",
            "--plain",
            pattern,
        ])
        .output();
    let Ok(o) = out else { return Vec::new() };
    let mut v = Vec::new();
    for line in String::from_utf8_lossy(&o.stdout).lines() {
        let t = line.trim().trim_start_matches('●').trim_start();
        let name = t.split_whitespace().next().unwrap_or("");
        if name.is_empty() {
            continue;
        }
        if let Ok(l) = limits(name) {
            let interesting = l.memory_max.is_some()
                || l.memory_high.is_some()
                || l.cpu_quota_pct.is_some()
                || l.tasks_max.is_some()
                || l.limit_nofile.is_some()
                || l.io_weight.is_some();
            if interesting {
                v.push((name.to_string(), l));
            }
        }
    }
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_b() {
        assert_eq!(parse_bytes("infinity"), None);
        assert_eq!(parse_bytes("1073741824"), Some(1 << 30));
        assert_eq!(parse_bytes("512M"), Some(512 << 20));
        assert_eq!(parse_bytes(""), None);
    }

    #[test]
    fn cpu_max_parse() {
        assert_eq!(parse_cpu_max("MAX 100000"), (None, 100_000));
        assert_eq!(parse_cpu_max("50000 100000"), (Some(50_000), 100_000));
    }

    #[test]
    fn human() {
        assert_eq!(human_bytes(512), "512 B");
        assert_eq!(human_bytes(2048), "2.0 KiB");
        assert_eq!(human_bytes(5 << 30), "5.0 GiB");
    }

    #[test]
    fn pressure() {
        let l = Limits {
            memory_max: Some(100),
            ..Default::default()
        };
        let u = Usage {
            memory_current: Some(50),
            ..Default::default()
        };
        assert_eq!(memory_pressure(&l, &u), Some(0.5));
        let l2 = Limits::default();
        assert_eq!(memory_pressure(&l2, &u), None);
    }

    #[test]
    fn live_limits() {
        if Command::new("systemctl").arg("--version").output().is_err() {
            return;
        }
        if let Ok(l) = limits("dbus.service") {
            eprintln!(
                "dbus: mem_max={:?} tasks={:?} nofile={:?} cg={}",
                l.memory_max, l.tasks_max, l.limit_nofile, l.cgroup_path
            );
        }
        if let Ok(u) = usage("dbus.service") {
            eprintln!(
                "usage: mem={:?} pids={:?} cpu={}",
                u.memory_current, u.pids_current, u.cpu_max_raw
            );
        }
    }
}
