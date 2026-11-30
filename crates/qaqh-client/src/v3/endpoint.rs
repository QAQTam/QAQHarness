
use std::path::Path;

use qaqh_ringing_v3::{DaemonEndpoint, EndpointReject, read_daemon_endpoint};

#[derive(Debug, thiserror::Error)]
pub enum EndpointError {

    #[error("`daemon.endpoint` 被拒绝：{0}")]
    Rejected(#[from] EndpointReject),

    #[error("`daemon.endpoint` 指向另一个构建：文件 `{found}`，期望 `{expected}`")]
    BuildIdMismatch {

        found: String,

        expected: String,
    },
}

pub fn resolve_daemon_endpoint(
    data_dir: &Path,
    accepted_channel: &str,
    expected_build_id: Option<&str>,
) -> Result<DaemonEndpoint, EndpointError> {
    let endpoint = read_daemon_endpoint(data_dir, accepted_channel)?;
    if let Some(expected) = expected_build_id
        && endpoint.build_id != expected
    {
        return Err(EndpointError::BuildIdMismatch {
            found: endpoint.build_id,
            expected: expected.to_string(),
        });
    }
    Ok(endpoint)
}

#[cfg(test)]
mod tests {
    use super::*;
    use qaqh_ringing_v3::{
        DAEMON_ENDPOINT_FILE, EndpointChannel, PROTOCOL_FINGERPRINT, PROTOCOL_REV,
        write_daemon_endpoint,
    };

    fn temp_dir(tag: &str) -> std::path::PathBuf {
        let path = std::env::temp_dir().join(format!(
            "qaqh-v3-client-endpoint-{tag}-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).expect("建临时目录");
        path
    }

    fn endpoint(build_id: &str, channel: &str) -> DaemonEndpoint {
        DaemonEndpoint {
            build_id: build_id.to_string(),
            channel: EndpointChannel(channel.to_string()),
            local_ipc: Some("/run/qaqh/daemon.sock".to_string()),
            iroh: None,
            protocol_rev: PROTOCOL_REV,
            protocol_fingerprint: PROTOCOL_FINGERPRINT,
            written_at_ms: 1,
        }
    }

    #[test]
    fn matching_build_and_channel_resolves() {
        let dir = temp_dir("ok");
        write_daemon_endpoint(&dir, &endpoint("build-1", "dev")).expect("写");
        let resolved = resolve_daemon_endpoint(&dir, "dev", Some("build-1")).expect("解析");
        assert_eq!(resolved.build_id, "build-1");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn stale_build_id_is_refused_instead_of_guessed() {
        let dir = temp_dir("build");
        write_daemon_endpoint(&dir, &endpoint("build-old", "dev")).expect("写");
        match resolve_daemon_endpoint(&dir, "dev", Some("build-new")) {
            Err(EndpointError::BuildIdMismatch { found, expected }) => {
                assert_eq!(found, "build-old");
                assert_eq!(expected, "build-new");
            }
            other => panic!("必须拒绝另一个构建的 daemon，实际 {other:?}"),
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn unreadable_endpoint_file_reports_the_actual_path() {
        let dir = temp_dir("missing");
        match resolve_daemon_endpoint(&dir, "dev", None) {
            Err(EndpointError::Rejected(EndpointReject::Unreadable(detail))) => {
                assert!(detail.contains(DAEMON_ENDPOINT_FILE));
            }
            other => panic!("必须报不可读，实际 {other:?}"),
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn wrong_channel_is_refused() {
        let dir = temp_dir("channel");
        write_daemon_endpoint(&dir, &endpoint("build-1", "preview")).expect("写");
        assert!(matches!(
            resolve_daemon_endpoint(&dir, "stable", None),
            Err(EndpointError::Rejected(EndpointReject::ChannelRejected { .. }))
        ));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
