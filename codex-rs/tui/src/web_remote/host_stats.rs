use axum::Json;
use axum::extract::State;
use serde::Serialize;

use super::ServerContext;

pub(super) use crate::host_stats::CpuSampler;

#[derive(Default, Serialize)]
pub(super) struct HostStats {
    cpu: Option<u8>,
    memory: Option<u8>,
}

pub(super) async fn read(State(ctx): State<ServerContext>) -> Json<HostStats> {
    let sample = crate::host_stats::read_host_stats_async(&ctx.cpu).await;
    Json(HostStats {
        cpu: sample.cpu_percent,
        memory: sample.memory_percent,
    })
}
