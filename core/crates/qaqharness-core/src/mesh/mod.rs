pub mod remote_tool;

use std::sync::atomic::{AtomicU64, Ordering};
use tokio::sync::watch;

pub use remote_tool::{
    OfflineRemoteTransport, RemoteToolError, RemoteToolExecutor, RemoteToolRequest,
    RemoteToolResponse, RemoteToolRouter, RemoteToolTransport,
};

/// 双后端互联配对票据（`qaqh-peer://v1?...`）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PeerTicket {
    pub node_id: String,
    pub display_name: Option<String>,
    pub pair_token: String,
    pub relay_url: Option<String>,
    pub direct_addrs: Vec<String>,
}

impl PeerTicket {
    pub const SCHEME_PREFIX: &'static str = "qaqh-peer://v1?";

    pub fn to_uri(&self) -> String {
        let mut params = Vec::new();
        params.push(format!("node_id={}", percent_encode(&self.node_id)));
        params.push(format!("token={}", percent_encode(&self.pair_token)));
        if let Some(name) = self.display_name.as_deref().filter(|s| !s.is_empty()) {
            params.push(format!("name={}", percent_encode(name)));
        }
        if let Some(relay) = self.relay_url.as_deref().filter(|s| !s.is_empty()) {
            params.push(format!("relay={}", percent_encode(relay)));
        }
        for addr in &self.direct_addrs {
            if !addr.is_empty() {
                params.push(format!("addr={}", percent_encode(addr)));
            }
        }
        format!("{}{}", Self::SCHEME_PREFIX, params.join("&"))
    }

    pub fn parse_uri(raw: &str) -> Result<Self, String> {
        let trimmed = raw.trim();
        let query = trimmed
            .strip_prefix(Self::SCHEME_PREFIX)
            .ok_or_else(|| "unsupported peer ticket scheme (expected qaqh-peer://v1?)".to_string())?;
        let mut node_id = None;
        let mut pair_token = None;
        let mut display_name = None;
        let mut relay_url = None;
        let mut direct_addrs = Vec::new();

        for part in query.split('&').filter(|p| !p.is_empty()) {
            let Some((k, v)) = part.split_once('=') else {
                continue;
            };
            let decoded = percent_decode(v)?;
            match k {
                "node_id" => node_id = Some(decoded),
                "token" => pair_token = Some(decoded),
                "name" => display_name = Some(decoded),
                "relay" => relay_url = Some(decoded),
                "addr" => {
                    if !decoded.is_empty() {
                        direct_addrs.push(decoded);
                    }
                }
                _ => {}
            }
        }

        let node_id = node_id
            .filter(|s| !s.is_empty())
            .ok_or_else(|| "peer ticket missing node_id".to_string())?;
        let pair_token = pair_token
            .filter(|s| !s.is_empty())
            .ok_or_else(|| "peer ticket missing token".to_string())?;

        Ok(Self {
            node_id,
            display_name,
            pair_token,
            relay_url,
            direct_addrs,
        })
    }
}

/// 互联节点连接状态。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MeshPeerState {
    Disconnected,
    Connecting,
    Connected { rtt_ms: Option<u32>, direct: bool },
    Reprobing,
}

/// 进程内双后端互联协调器：持有网络切换代数通道，供 Android `ConnectivityManager.NetworkCallback`
/// 触发底层 QUIC/iroh 路径重探。
pub struct MeshCoordinator {
    network_epoch: AtomicU64,
    network_tx: watch::Sender<u64>,
}

impl Default for MeshCoordinator {
    fn default() -> Self {
        Self::new()
    }
}

impl MeshCoordinator {
    pub fn new() -> Self {
        let (network_tx, _) = watch::channel(0u64);
        Self {
            network_epoch: AtomicU64::new(0),
            network_tx,
        }
    }

    /// 宿主机网络切换通知（Wi-Fi ↔ 5G / 链路属性变化），递增代数并唤醒重探任务。
    pub fn notify_network_changed(&self) -> u64 {
        let next = self.network_epoch.fetch_add(1, Ordering::SeqCst) + 1;
        let _ = self.network_tx.send(next);
        log::info!("[mesh] network change signaled (epoch={next})");
        next
    }

    pub fn current_network_epoch(&self) -> u64 {
        self.network_epoch.load(Ordering::SeqCst)
    }

    pub fn subscribe_network_changes(&self) -> watch::Receiver<u64> {
        self.network_tx.subscribe()
    }
}

fn percent_encode(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for b in input.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

fn percent_decode(input: &str) -> Result<String, String> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if i + 2 >= bytes.len() {
                return Err("malformed percent-encoding in peer ticket".to_string());
            }
            let hex = std::str::from_utf8(&bytes[i + 1..i + 3])
                .map_err(|_| "invalid utf-8 in percent-encoding".to_string())?;
            let val = u8::from_str_radix(hex, 16)
                .map_err(|_| "invalid hex in percent-encoding".to_string())?;
            out.push(val);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).map_err(|_| "peer ticket parameter is not valid utf-8".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn peer_ticket_round_trips_uri() {
        let ticket = PeerTicket {
            node_id: "node_ed25519_abc123".to_string(),
            display_name: Some("My Desktop PC".to_string()),
            pair_token: "tok_9f8e7d".to_string(),
            relay_url: Some("https://relay.example.com/v1".to_string()),
            direct_addrs: vec!["192.168.1.10:4433".to_string(), "[::1]:4433".to_string()],
        };
        let uri = ticket.to_uri();
        assert!(uri.starts_with(PeerTicket::SCHEME_PREFIX));
        let parsed = PeerTicket::parse_uri(&uri).expect("parse ticket");
        assert_eq!(parsed, ticket);
    }

    #[test]
    fn mesh_coordinator_increments_network_epoch() {
        let coord = MeshCoordinator::new();
        let mut rx = coord.subscribe_network_changes();
        assert_eq!(coord.current_network_epoch(), 0);
        assert_eq!(coord.notify_network_changed(), 1);
        assert_eq!(*rx.borrow_and_update(), 1);
        assert_eq!(coord.notify_network_changed(), 2);
        assert_eq!(*rx.borrow_and_update(), 2);
    }
}
