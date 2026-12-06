use std::path::Path;
use std::time::Duration;

use qaqh_client::v3::{V3Client, YamuxTransport};
use qaqh_protocol::{ControlRequest, ControlResponse, SystemRequest, SystemResponse};

pub type AttachedClient = V3Client<YamuxTransport>;

pub const PROBE_TIMEOUT: Duration = Duration::from_millis(300);

pub enum ProbeOutcome {
    Attached(AttachedClient),
    NoCore(String),
}

pub async fn probe(data_root: &Path, channel: &str, instance: &str) -> ProbeOutcome {
    match tokio::time::timeout(
        PROBE_TIMEOUT,
        V3Client::connect_local(data_root, None, channel, instance, false),
    )
    .await
    {
        Err(_) => ProbeOutcome::NoCore(format!(
            "no core answered within {} ms",
            PROBE_TIMEOUT.as_millis()
        )),
        Ok(Err(error)) => ProbeOutcome::NoCore(error.to_string()),
        Ok(Ok(client)) => match client
            .call(ControlRequest::System(SystemRequest::Health))
            .await
        {
            Ok(ControlResponse::System(SystemResponse::Health { uptime_ms, peers })) => {
                log::info!("[probe] attached to running core (uptime_ms={uptime_ms} peers={peers})");
                ProbeOutcome::Attached(client)
            }
            Ok(other) => ProbeOutcome::NoCore(format!("unexpected health reply: {other:?}")),
            Err(error) => ProbeOutcome::NoCore(error.to_string()),
        },
    }
}

pub async fn attach(
    data_root: &Path,
    channel: &str,
    instance: &str,
) -> Result<AttachedClient, String> {
    match probe(data_root, channel, instance).await {
        ProbeOutcome::Attached(client) => Ok(client),
        ProbeOutcome::NoCore(detail) => Err(format!(
            "no running qaqh core on {}: {detail}",
            data_root.display()
        )),
    }
}