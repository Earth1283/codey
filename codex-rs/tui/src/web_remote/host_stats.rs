use axum::Json;
use axum::extract::State;
use serde::Serialize;

use super::ServerContext;

#[derive(Default, Serialize)]
pub(super) struct HostStats {
    cpu: Option<u8>,
    memory: Option<u8>,
}

pub(super) async fn read(State(ctx): State<ServerContext>) -> Json<HostStats> {
    #[cfg(target_os = "linux")]
    {
        let (cpu, memory) = tokio::join!(
            tokio::fs::read_to_string("/proc/stat"),
            tokio::fs::read_to_string("/proc/meminfo"),
        );
        Json(HostStats {
            cpu: cpu.ok().and_then(|text| ctx.cpu.sample(&text)),
            memory: memory.ok().and_then(|text| memory_used(&text)),
        })
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = ctx;
        Json(HostStats::default())
    }
}

#[cfg(target_os = "linux")]
#[derive(Default)]
pub(super) struct CpuSampler {
    previous: std::sync::Mutex<Option<(std::time::Instant, u64, u64, Option<u8>)>>,
}

#[cfg(target_os = "linux")]
impl CpuSampler {
    fn sample(&self, text: &str) -> Option<u8> {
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
        let now = std::time::Instant::now();
        let mut previous = self.previous.lock().ok()?;
        let usage = if let Some((at, prior_total, prior_idle, cached)) = *previous {
            if now.duration_since(at) < std::time::Duration::from_secs(1) {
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

#[cfg(target_os = "linux")]
fn memory_used(text: &str) -> Option<u8> {
    let read = |field: &str| -> Option<u64> {
        text.lines().find_map(|line| {
            line.strip_prefix(field)?
                .split_whitespace()
                .next()?
                .parse()
                .ok()
        })
    };
    let total = read("MemTotal:")?;
    let available = read("MemAvailable:")?;
    percentage(total.saturating_sub(available), total)
}

#[cfg(target_os = "linux")]
fn percentage(used: u64, total: u64) -> Option<u8> {
    (total > 0).then(|| ((used.min(total) as f64 / total as f64) * 100.0).round() as u8)
}
