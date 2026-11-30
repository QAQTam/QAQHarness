
use std::path::{Path, PathBuf};

use qaqh_ringing_v3::{
    DAEMON_ENDPOINT_FILE, DaemonEndpoint, EndpointChannel, PROTOCOL_FINGERPRINT, PROTOCOL_REV,
    write_daemon_endpoint,
};

use super::state::ServerConfig;
use super::util::now_ms;

pub(crate) fn local_ipc_endpoint(
    config: &ServerConfig,
    socket_path: impl Into<String>,
) -> DaemonEndpoint {
    DaemonEndpoint {
        build_id: config.build_id.clone(),
        channel: EndpointChannel(config.channel.clone()),
        local_ipc: Some(socket_path.into()),
        iroh: None,
        protocol_rev: PROTOCOL_REV,
        protocol_fingerprint: PROTOCOL_FINGERPRINT,
        written_at_ms: now_ms(),
    }
}

pub(crate) fn publish(data_dir: &Path, endpoint: &DaemonEndpoint) -> std::io::Result<PathBuf> {
    std::fs::create_dir_all(data_dir)?;
    write_daemon_endpoint(data_dir, endpoint)
}

pub(crate) fn retire(data_dir: &Path) -> std::io::Result<()> {
    let path = data_dir.join(DAEMON_ENDPOINT_FILE);
    match std::fs::remove_file(&path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use qaqh_ringing_v3::{EndpointReject, read_daemon_endpoint};

    fn temp_dir(tag: &str) -> PathBuf {
        let path = std::env::temp_dir().join(format!(
            "qaqh-v3-endpoint-{tag}-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).expect("建临时目录");
        path
    }

    #[test]
    fn published_endpoint_round_trips_through_the_client_reader() {
        let dir = temp_dir("roundtrip");
        let config = ServerConfig {
            build_id: "build-abc".to_string(),
            channel: "dev".to_string(),
            ..ServerConfig::default()
        };
        let endpoint = local_ipc_endpoint(&config, "/run/qaqh/daemon.sock");
        publish(&dir, &endpoint).expect("发布");
        let read = read_daemon_endpoint(&dir, "dev").expect("读取并校验");
        assert_eq!(read.build_id, "build-abc");
        assert_eq!(read.protocol_rev, PROTOCOL_REV);
        assert_eq!(read.protocol_fingerprint, PROTOCOL_FINGERPRINT);
        assert_eq!(read.local_ipc.as_deref(), Some("/run/qaqh/daemon.sock"));
        assert!(read.iroh.is_none());
        retire(&dir).expect("清理");
        assert!(matches!(
            read_daemon_endpoint(&dir, "dev"),
            Err(EndpointReject::Unreadable(_))
        ));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn stale_channel_is_rejected_not_negotiated() {
        let dir = temp_dir("channel");
        let config = ServerConfig {
            channel: "preview".to_string(),
            ..ServerConfig::default()
        };
        let endpoint = local_ipc_endpoint(&config, "/run/qaqh/daemon.sock");
        publish(&dir, &endpoint).expect("发布");
        match read_daemon_endpoint(&dir, "stable") {
            Err(EndpointReject::ChannelRejected { found }) => assert_eq!(found, "preview"),
            other => panic!("必须拒绝跨渠道连接，实际 {other:?}"),
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
