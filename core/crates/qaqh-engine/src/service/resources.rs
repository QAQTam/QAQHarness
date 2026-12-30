/// Exact in-process resource counts owned by `qaqh-engine`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ServiceResourceCounts {
    pub image_cache_entries: u64,
    pub mcp_connections: Option<u64>,
}

impl super::QaqhService {
    pub fn resource_counts(&self) -> ServiceResourceCounts {
        let image_cache_entries = qaqh_tool_fs::read_image::memory_stats().entry_count as u64;
        #[cfg(feature = "mcp")]
        let mcp_connections = Some(qaqh_mcp::manager_slot().connections().len() as u64);
        #[cfg(not(feature = "mcp"))]
        let mcp_connections = None;
        ServiceResourceCounts {
            image_cache_entries,
            mcp_connections,
        }
    }
}
