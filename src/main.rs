#![forbid(unsafe_code)]
//! SigmaOS-service-resource-limits — resource limits CLI.
//!
//! Commands:
//!   limits <unit>      configured limits via systemctl show
//!   usage <unit>       live cgroup usage vs limits
//!   pressure <unit>    memory/pids pressure fractions
//!   scan [pattern]     all units with non-default limits
//!   cpu-max <quota> <period>  show parsed cpu.max
//!
//! Env: SIGMAOS_SYSTEMCTL, SIGMAOS_CGROUP_ROOT.

use std::process::ExitCode;

use service_resource_limits::{
    human_bytes, limits, memory_pressure, parse_cpu_max, pids_pressure, scan_limits, usage,
};

fn fail(msg: impl std::fmt::Display) -> ExitCode {
    eprintln!("sigmaos-service-resource-limits: {msg}");
    ExitCode::from(1)
}

fn usage_cmd() -> ExitCode {
    eprintln!("usage: sigmaos-service-resource-limits <limits|usage|pressure|scan|cpu-max> ...");
    ExitCode::from(2)
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some(cmd) = args.first() else {
        return usage_cmd();
    };
    match cmd.as_str() {
        "limits" => {
            let Some(u) = args.get(1) else {
                return usage_cmd();
            };
            match limits(u) {
                Ok(l) => {
                    println!(
                        "memory.max:  {}",
                        l.memory_max
                            .map(human_bytes)
                            .unwrap_or_else(|| "infinity".into())
                    );
                    println!(
                        "memory.high: {}",
                        l.memory_high
                            .map(human_bytes)
                            .unwrap_or_else(|| "infinity".into())
                    );
                    println!(
                        "cpu quota:   {}",
                        l.cpu_quota_pct
                            .map(|p| format!("{p}%"))
                            .unwrap_or_else(|| "infinity".into())
                    );
                    println!(
                        "tasks.max:   {}",
                        l.tasks_max
                            .map(|n| n.to_string())
                            .unwrap_or_else(|| "infinity".into())
                    );
                    println!("nofile:      {:?}", l.limit_nofile);
                    println!("nproc:       {:?}", l.limit_nproc);
                    println!("core:        {:?}", l.limit_core);
                    println!("as:          {:?}", l.limit_as);
                    println!("io.weight:   {:?}", l.io_weight);
                    println!("cgroup:      {}", l.cgroup_path);
                    ExitCode::SUCCESS
                }
                Err(e) => fail(e),
            }
        }
        "usage" => {
            let Some(u) = args.get(1) else {
                return usage_cmd();
            };
            match usage(u) {
                Ok(x) => {
                    println!(
                        "memory.current: {}",
                        x.memory_current
                            .map(human_bytes)
                            .unwrap_or_else(|| "?".into())
                    );
                    println!(
                        "memory.peak:    {}",
                        x.memory_peak.map(human_bytes).unwrap_or_else(|| "?".into())
                    );
                    println!("pids.current:   {:?}", x.pids_current);
                    println!("cpu.max:        {}", x.cpu_max_raw);
                    println!("cpu usage:      {:?} usec", x.cpu_usage_usec);
                    ExitCode::SUCCESS
                }
                Err(e) => fail(e),
            }
        }
        "pressure" => {
            let Some(u) = args.get(1) else {
                return usage_cmd();
            };
            match (limits(u), usage(u)) {
                (Ok(l), Ok(x)) => {
                    let mp = memory_pressure(&l, &x)
                        .map(|f| format!("{:.1}%", f * 100.0))
                        .unwrap_or_else(|| "n/a".into());
                    let pp = pids_pressure(&l, &x)
                        .map(|f| format!("{:.1}%", f * 100.0))
                        .unwrap_or_else(|| "n/a".into());
                    println!("memory pressure: {mp}");
                    println!("pids pressure:   {pp}");
                    ExitCode::SUCCESS
                }
                (Err(e), _) | (_, Err(e)) => fail(e),
            }
        }
        "scan" => {
            let pat = args.get(1).map(String::as_str).unwrap_or("");
            for (u, l) in scan_limits(pat) {
                let mut feats = Vec::new();
                if let Some(m) = l.memory_max {
                    feats.push(format!("mem={}", human_bytes(m)));
                }
                if let Some(p) = l.cpu_quota_pct {
                    feats.push(format!("cpu={p}%"));
                }
                if let Some(t) = l.tasks_max {
                    feats.push(format!("tasks={t}"));
                }
                if let Some((s, h)) = l.limit_nofile {
                    feats.push(format!("nofile={s}/{h}"));
                }
                println!("{u}\t{}", feats.join(" "));
            }
            ExitCode::SUCCESS
        }
        "cpu-max" => {
            if args.len() < 3 {
                return usage_cmd();
            }
            let (q, p) = parse_cpu_max(&format!("{} {}", args[1], args[2]));
            println!("quota: {:?} period: {}", q, p);
            ExitCode::SUCCESS
        }
        _ => usage_cmd(),
    }
}
