
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ShellOpenParams {
    pub cols: Option<u16>,
    pub rows: Option<u16>,
    pub cwd: Option<String>,

    pub shell: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ShellView {
    pub id: String,
    pub pid: u32,
    pub shell: String,
    pub cwd: String,
    pub cols: u16,
    pub rows: u16,
    pub alive: bool,
    pub output_offset: u64,
}

impl From<crate::shell::ShellInfo> for ShellView {
    fn from(info: crate::shell::ShellInfo) -> Self {
        Self {
            id: info.id,
            pid: info.pid,
            shell: info.shell,
            cwd: info.cwd,
            cols: info.cols,
            rows: info.rows,
            alive: info.alive,
            output_offset: info.output_offset,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ShellCloseResult {
    pub shell_id: String,
    pub reason: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ShellListResult {
    pub shells: Vec<ShellView>,
}
