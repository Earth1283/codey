//! Shared host CPU, memory, and load-average sampler used by both the Web Remote
//! sidebar and the TUI Host Resources workflow widget.
//!
//! On Linux, reads `/proc/stat`, `/proc/meminfo` (using `MemAvailable` so reclaimable
//! page cache is excluded), and `/proc/loadavg`. On non-Linux targets, reports
//! `supported = false` without errors.

use std::collections::VecDeque;
use std::sync::Mutex;
use std::time::Duration;
use std::time::Instant;

pub(crate) const HOST_STATS_HISTORY_CAPACITY: usize = 30;

/// One point-in-time reading of host resources.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct HostStatsSample {
    pub(crate) supported: bool,
    pub(crate) cpu_percent: Option<u8>,
    pub(crate) memory_percent: Option<u8>,
    pub(crate) memory_used_bytes: Option<u64>,
    pub(crate) memory_total_bytes: Option<u64>,
    pub(crate) load_avg: Option<(f32, f32, f32)>,
    pub(crate) cpu_cores: Option<usize>,
}

/// Rolling host resource snapshot passed to the Host Resources widget.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct HostResourcesSnapshot {
    pub(crate) supported: bool,
    pub(crate) cpu_percent: Option<u8>,
    pub(crate) memory_percent: Option<u8>,
    pub(crate) memory_used_bytes: Option<u64>,
    pub(crate) memory_total_bytes: Option<u64>,
    pub(crate) load_avg: Option<(f32, f32, f32)>,
    pub(crate) cpu_cores: Option<usize>,
    pub(crate) cpu_history: Vec<u8>,
    pub(crate) memory_history: Vec<u8>,
    pub(crate) sampled_at: Option<Instant>,
}

/// Stateful rolling history tracker for host resource readings.
#[derive(Debug, Default)]
pub(crate) struct HostStatsHistory {
    latest: HostStatsSample,
    cpu_history: VecDeque<u8>,
    memory_history: VecDeque<u8>,
    sampled_at: Option<Instant>,
}

impl HostStatsHistory {
    pub(crate) fn push(&mut self, sample: HostStatsSample, now: Instant) {
        if let Some(cpu) = sample.cpu_percent {
            if self.cpu_history.len() >= HOST_STATS_HISTORY_CAPACITY {
                self.cpu_history.pop_front();
            }
            self.cpu_history.push_back(cpu);
        }
        if let Some(mem) = sample.memory_percent {
            if self.memory_history.len() >= HOST_STATS_HISTORY_CAPACITY {
                self.memory_history.pop_front();
            }
            self.memory_history.push_back(mem);
        }
        self.latest = sample;
        self.sampled_at = Some(now);
    }

    pub(crate) fn snapshot(&self) -> HostResourcesSnapshot {
        HostResourcesSnapshot {
            supported: cfg!(target_os = "linux") || self.latest.supported,
            cpu_percent: self.latest.cpu_percent,
            memory_percent: self.latest.memory_percent,
            memory_used_bytes: self.latest.memory_used_bytes,
            memory_total_bytes: self.latest.memory_total_bytes,
            load_avg: self.latest.load_avg,
            cpu_cores: self.latest.cpu_cores.or_else(detected_cpu_cores),
            cpu_history: self.cpu_history.iter().copied().collect(),
            memory_history: self.memory_history.iter().copied().collect(),
            sampled_at: self.sampled_at,
        }
    }
}

#[derive(Default)]
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub(crate) struct CpuSampler {
    previous: Mutex<Option<(Instant, u64, u64, Option<u8>)>>,
}

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
impl CpuSampler {
    pub(crate) fn sample(&self, text: &str) -> Option<u8> {
        self.sample_at(text, Instant::now())
    }

    pub(crate) fn sample_at(&self, text: &str, now: Instant) -> Option<u8> {
        let (total, idle) = parse_proc_stat_cpu(text)?;
        let mut previous = self.previous.lock().ok()?;
        let usage = if let Some((at, prior_total, prior_idle, cached)) = *previous {
            if now.duration_since(at) < Duration::from_millis(800) {
                return cached;
            }
            let elapsed = total.saturating_sub(prior_total);
            let idle_delta = idle.saturating_sub(prior_idle);
            percentage(elapsed.saturating_sub(idle_delta), elapsed).or(cached)
        } else {
            None
        };
        *previous = Some((now, total, idle, usage));
        usage
    }
}

pub(crate) async fn read_host_stats_async(cpu: &CpuSampler) -> HostStatsSample {
    #[cfg(target_os = "linux")]
    {
        let (stat, meminfo, loadavg) = tokio::join!(
            tokio::fs::read_to_string("/proc/stat"),
            tokio::fs::read_to_string("/proc/meminfo"),
            tokio::fs::read_to_string("/proc/loadavg"),
        );
        let cpu_percent = stat.ok().and_then(|text| cpu.sample(&text));
        let mem = meminfo.ok().and_then(|text| parse_meminfo(&text));
        let load_avg = loadavg.ok().and_then(|text| parse_loadavg(&text));
        HostStatsSample {
            supported: true,
            cpu_percent,
            memory_percent: mem.map(|m| m.percent),
            memory_used_bytes: mem.map(|m| m.used_bytes),
            memory_total_bytes: mem.map(|m| m.total_bytes),
            load_avg,
            cpu_cores: detected_cpu_cores(),
        }
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = cpu;
        HostStatsSample {
            supported: false,
            cpu_cores: detected_cpu_cores(),
            ..Default::default()
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub(crate) struct MemoryReading {
    pub(crate) percent: u8,
    pub(crate) used_bytes: u64,
    pub(crate) total_bytes: u64,
}

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub(crate) fn parse_proc_stat_cpu(text: &str) -> Option<(u64, u64)> {
    let mut fields = text.lines().next()?.split_whitespace();
    if fields.next()? != "cpu" {
        return None;
    }
    // Guest ticks are already included in user and nice time.
    let ticks: Vec<u64> = fields
        .take(8)
        .map(str::parse)
        .collect::<Result<_, _>>()
        .ok()?;
    let idle = ticks
        .get(3)?
        .saturating_add(ticks.get(4).copied().unwrap_or(0));
    let total = ticks.into_iter().fold(0u64, u64::saturating_add);
    Some((total, idle))
}

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub(crate) fn parse_meminfo(text: &str) -> Option<MemoryReading> {
    let read_kib = |field: &str| -> Option<u64> {
        text.lines().find_map(|line| {
            line.strip_prefix(field)?
                .split_whitespace()
                .next()?
                .parse()
                .ok()
        })
    };
    let total_kib = read_kib("MemTotal:")?;
    let available_kib = read_kib("MemAvailable:")?;
    let used_kib = total_kib.saturating_sub(available_kib);
    let percent = percentage(used_kib, total_kib)?;
    Some(MemoryReading {
        percent,
        used_bytes: used_kib.saturating_mul(1024),
        total_bytes: total_kib.saturating_mul(1024),
    })
}

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub(crate) fn parse_loadavg(text: &str) -> Option<(f32, f32, f32)> {
    let mut parts = text.split_whitespace();
    let one = parts.next()?.parse::<f32>().ok()?;
    let five = parts.next()?.parse::<f32>().ok()?;
    let fifteen = parts.next()?.parse::<f32>().ok()?;
    Some((one, five, fifteen))
}

pub(crate) fn format_gib(bytes: u64) -> String {
    let gib = bytes as f64 / (1024.0 * 1024.0 * 1024.0);
    if gib >= 100.0 {
        format!("{gib:.0}G")
    } else {
        format!("{gib:.1}G")
    }
}

fn detected_cpu_cores() -> Option<usize> {
    std::thread::available_parallelism().ok().map(usize::from)
}

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn percentage(used: u64, total: u64) -> Option<u8> {
    (total > 0).then(|| ((used.min(total) as f64 / total as f64) * 100.0).round() as u8)
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;
    use std::time::Duration;
    use std::time::Instant;

    use super::*;

    #[test]
    fn parses_meminfo_excluding_reclaimable_cache() {
        let sample = "\
MemTotal:       32768000 kB
MemFree:         2000000 kB
MemAvailable:   16384000 kB
Buffers:          500000 kB
";
        let reading = parse_meminfo(sample).expect("meminfo reading");
        assert_eq!(reading.percent, 50);
        assert_eq!(reading.used_bytes, 16_384_000 * 1024);
        assert_eq!(reading.total_bytes, 32_768_000 * 1024);
    }

    #[test]
    fn parses_loadavg() {
        let avg = parse_loadavg("1.42 1.18 0.95 2/412 12345\n").expect("loadavg");
        assert_eq!(avg, (1.42, 1.18, 0.95));
    }

    #[test]
    fn cpu_sampler_computes_delta_usage() {
        let sampler = CpuSampler::default();
        let t0 = Instant::now();
        // First sample establishes baseline -> None.
        assert_eq!(
            sampler.sample_at("cpu  100 0 50 850 0 0 0 0\n", t0),
            None
        );
        // 1s later: total +1000 (1000 -> 2000), idle +750 (850 -> 1600) => 25% busy.
        let t1 = t0 + Duration::from_secs(1);
        assert_eq!(
            sampler.sample_at("cpu  300 0 100 1600 0 0 0 0\n", t1),
            Some(25)
        );
    }

    #[test]
    fn history_bounds_samples() {
        let mut history = HostStatsHistory::default();
        let now = Instant::now();
        for i in 0..(HOST_STATS_HISTORY_CAPACITY + 5) {
            history.push(
                HostStatsSample {
                    supported: true,
                    cpu_percent: Some(i as u8),
                    memory_percent: Some((i * 2) as u8),
                    ..Default::default()
                },
                now,
            );
        }
        let snap = history.snapshot();
        assert_eq!(snap.cpu_history.len(), HOST_STATS_HISTORY_CAPACITY);
        assert_eq!(snap.cpu_history.first().copied(), Some(5));
        assert_eq!(
            snap.cpu_history.last().copied(),
            Some((HOST_STATS_HISTORY_CAPACITY + 4) as u8)
        );
    }
}
