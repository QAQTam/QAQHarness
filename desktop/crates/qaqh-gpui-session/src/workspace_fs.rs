//! 会话工作区文件浏览器状态容器（基于 `FsRequest` / `FsResponse`，零本地 `std::fs`）。
//!
//! ## 设计约束
//! - 所有路径均为**会话授权根下的相对路径**（根目录为 `""`，统一 `/` 分隔）。
//! - 每次请求携带单调 `request_id`，允许乱序回包：陈旧 `request_id`（同路径或已切换文件）直接丢弃。
//! - 报错必经 `request_id` 回传，确保 `loading_dirs` / `file_loading` / `saving` 永远能解开。
//! - 大文件按 `FS_READ_CHUNK_BYTES`（256 KiB）分段读取；单文件软上限 4 MiB 后提示「加载下一段」。

use std::collections::{BTreeMap, BTreeSet, HashMap};

use futures::channel::mpsc::UnboundedSender;
use qaqh_gpui_wire::bridge::BridgeRequest;
use qaqh_protocol::{FsEntry, FsKind, FsRequest, FsResponse, SessionId};

/// 单次 `ReadRange` 分片大小（256 KiB）。
pub const FS_READ_CHUNK_BYTES: u32 = 256 * 1024;
/// 自动预览软上限（4 MiB，对齐 `code_panel.rs`）。
pub const FS_SOFT_PREVIEW_BYTES: usize = 4 * 1024 * 1024;
/// Markdown 自动渲染预览字节上限（512 KiB，超出默认回退纯文本防卡帧）。
pub const MD_PREVIEW_MAX_BYTES: usize = 512 * 1024;

/// 判断文件路径是否为 Markdown 文档。
pub fn is_markdown_path(path: &str) -> bool {
    let ext = path.rsplit('.').next().unwrap_or("");
    path.contains('.')
        && (ext.eq_ignore_ascii_case("md")
            || ext.eq_ignore_ascii_case("mdx")
            || ext.eq_ignore_ascii_case("markdown"))
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum FsOp {
    List { path: String },
    Stat { path: String },
    Read { path: String, offset: u64, expected_gen: u64, preview_only: bool },
    Write { path: String, expected_gen: u64 },
}

/// 当前打开的文本/预览文件状态。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OpenFileState {
    pub path: String,
    /// `true` = 仅作为 Git `?` 未追踪文件预览（不可直接切编辑保存混淆语义，也仍只读）。
    pub untracked_preview: bool,
    pub bytes: Vec<u8>,
    pub next_offset: u64,
    pub eof: bool,
    pub is_binary: bool,
    pub loading: bool,
    pub saving: bool,
    pub editing: bool,
    /// Markdown 文档是否以渲染预览态展示（否则显示带行号源码）。
    pub md_preview: bool,
    pub saved_notice: Option<String>,
    pub error: Option<String>,
}

impl OpenFileState {
    pub fn text_lossy(&self) -> std::borrow::Cow<'_, str> {
        String::from_utf8_lossy(&self.bytes)
    }

    pub fn is_truncated(&self) -> bool {
        !self.eof
    }
}

pub struct WorkspaceFsState {
    next_req_id: u64,
    file_gen: u64,
    inflight: HashMap<u64, FsOp>,
    dir_latest_req: HashMap<String, u64>,
    pub entries: BTreeMap<String, Vec<FsEntry>>,
    pub expanded: BTreeSet<String>,
    pub loading_dirs: BTreeSet<String>,
    pub dir_errors: BTreeMap<String, String>,
    pub root_loaded: bool,
    pub show_ignored: bool,
    pub open_file: Option<OpenFileState>,
    pub last_stat: Option<FsEntry>,
}

impl Default for WorkspaceFsState {
    fn default() -> Self {
        Self {
            next_req_id: 1,
            file_gen: 0,
            inflight: HashMap::new(),
            dir_latest_req: HashMap::new(),
            entries: BTreeMap::new(),
            expanded: BTreeSet::new(),
            loading_dirs: BTreeSet::new(),
            dir_errors: BTreeMap::new(),
            root_loaded: false,
            show_ignored: false,
            open_file: None,
            last_stat: None,
        }
    }
}

/// 标准化工作区相对路径：去掉前导 `./` 与 `/`，把 `\` 统一成 `/`。
pub fn normalize_rel_path(raw: &str) -> String {
    let mut s = raw.replace('\\', "/");
    while let Some(rest) = s.strip_prefix("./") {
        s = rest.to_owned();
    }
    while let Some(rest) = s.strip_prefix('/') {
        s = rest.to_owned();
    }
    while s.ends_with('/') {
        s.pop();
    }
    if s == "." {
        String::new()
    } else {
        s
    }
}

/// 默认折叠/灰显的高噪目录名（不硬隐藏，受 `show_ignored` 控制）。
pub fn is_default_ignored_name(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path);
    matches!(
        name,
        ".git" | "target" | "node_modules" | ".venv" | "__pycache__" | "dist" | ".next"
    )
}

fn sort_entries(entries: &mut [FsEntry]) {
    entries.sort_by(|a, b| {
        let a_dir = a.kind == FsKind::Directory;
        let b_dir = b.kind == FsKind::Directory;
        b_dir.cmp(&a_dir).then_with(|| a.path.cmp(&b.path))
    });
}

impl WorkspaceFsState {
    fn alloc_id(&mut self) -> u64 {
        let id = self.next_req_id;
        self.next_req_id = self.next_req_id.wrapping_add(1).max(1);
        id
    }

    pub fn owns_request(&self, request_id: u64) -> bool {
        self.inflight.contains_key(&request_id)
    }

    pub fn list_dir(
        &mut self,
        session_id: &SessionId,
        raw_path: &str,
        tx: &UnboundedSender<BridgeRequest>,
    ) -> u64 {
        let path = normalize_rel_path(raw_path);
        let id = self.alloc_id();
        self.inflight.insert(id, FsOp::List { path: path.clone() });
        self.dir_latest_req.insert(path.clone(), id);
        self.loading_dirs.insert(path.clone());
        self.dir_errors.remove(&path);
        let _ = tx.unbounded_send(BridgeRequest::Fs {
            session_id: session_id.clone(),
            request_id: id,
            request: FsRequest::List {
                session_id: session_id.clone(),
                path,
            },
        });
        id
    }

    pub fn toggle_dir(
        &mut self,
        session_id: &SessionId,
        raw_path: &str,
        tx: &UnboundedSender<BridgeRequest>,
    ) {
        let path = normalize_rel_path(raw_path);
        if path.is_empty() {
            self.list_dir(session_id, "", tx);
            return;
        }
        if !self.expanded.remove(&path) {
            self.expanded.insert(path.clone());
            if !self.entries.contains_key(&path) && !self.loading_dirs.contains(&path) {
                self.list_dir(session_id, &path, tx);
            }
        }
    }

    pub fn ensure_root_loaded(
        &mut self,
        session_id: &SessionId,
        tx: &UnboundedSender<BridgeRequest>,
    ) {
        if !self.root_loaded && !self.loading_dirs.contains("") {
            self.list_dir(session_id, "", tx);
        }
    }

    pub fn stat(
        &mut self,
        session_id: &SessionId,
        raw_path: &str,
        tx: &UnboundedSender<BridgeRequest>,
    ) -> u64 {
        let path = normalize_rel_path(raw_path);
        let id = self.alloc_id();
        self.inflight.insert(id, FsOp::Stat { path: path.clone() });
        let _ = tx.unbounded_send(BridgeRequest::Fs {
            session_id: session_id.clone(),
            request_id: id,
            request: FsRequest::Stat {
                session_id: session_id.clone(),
                path,
            },
        });
        id
    }

    pub fn open_file(
        &mut self,
        session_id: &SessionId,
        raw_path: &str,
        untracked_preview: bool,
        tx: &UnboundedSender<BridgeRequest>,
    ) -> u64 {
        let path = normalize_rel_path(raw_path);
        self.file_gen = self.file_gen.wrapping_add(1);
        let expected_gen = self.file_gen;
        self.open_file = Some(OpenFileState {
            path: path.clone(),
            untracked_preview,
            bytes: Vec::new(),
            next_offset: 0,
            eof: false,
            is_binary: false,
            loading: true,
            saving: false,
            editing: false,
            md_preview: is_markdown_path(&path),
            saved_notice: None,
            error: None,
        });
        let id = self.alloc_id();
        self.inflight.insert(
            id,
            FsOp::Read {
                path: path.clone(),
                offset: 0,
                expected_gen,
                preview_only: untracked_preview,
            },
        );
        let _ = tx.unbounded_send(BridgeRequest::Fs {
            session_id: session_id.clone(),
            request_id: id,
            request: FsRequest::ReadRange {
                session_id: session_id.clone(),
                path,
                offset: 0,
                len: FS_READ_CHUNK_BYTES,
            },
        });
        id
    }

    pub fn load_more(
        &mut self,
        session_id: &SessionId,
        tx: &UnboundedSender<BridgeRequest>,
    ) -> Option<u64> {
        let (path, offset) = {
            let file = self.open_file.as_mut()?;
            if file.loading || file.eof || file.is_binary {
                return None;
            }
            file.loading = true;
            file.error = None;
            (file.path.clone(), file.next_offset)
        };
        let expected_gen = self.file_gen;
        let id = self.alloc_id();
        self.inflight.insert(
            id,
            FsOp::Read {
                path: path.clone(),
                offset,
                expected_gen,
                preview_only: self
                    .open_file
                    .as_ref()
                    .is_some_and(|f| f.untracked_preview),
            },
        );
        let _ = tx.unbounded_send(BridgeRequest::Fs {
            session_id: session_id.clone(),
            request_id: id,
            request: FsRequest::ReadRange {
                session_id: session_id.clone(),
                path,
                offset,
                len: FS_READ_CHUNK_BYTES,
            },
        });
        Some(id)
    }

    pub fn save_file(
        &mut self,
        session_id: &SessionId,
        raw_path: &str,
        content: Vec<u8>,
        tx: &UnboundedSender<BridgeRequest>,
    ) -> Option<u64> {
        let path = normalize_rel_path(raw_path);
        let file = self.open_file.as_mut()?;
        if file.path != path || file.saving {
            return None;
        }
        file.saving = true;
        file.saved_notice = None;
        file.error = None;
        file.bytes = content.clone();
        let expected_gen = self.file_gen;
        let id = self.alloc_id();
        self.inflight.insert(
            id,
            FsOp::Write {
                path: path.clone(),
                expected_gen,
            },
        );
        let _ = tx.unbounded_send(BridgeRequest::Fs {
            session_id: session_id.clone(),
            request_id: id,
            request: FsRequest::Write {
                session_id: session_id.clone(),
                path,
                bytes: content.into(),
            },
        });
        Some(id)
    }

    /// 处理一条 `BridgeMsg::Fs` 回执。返回 `true` 表示本状态确实消费了该 `request_id`。
    pub fn apply_response(
        &mut self,
        request_id: u64,
        result: Result<FsResponse, String>,
    ) -> bool {
        let Some(op) = self.inflight.remove(&request_id) else {
            return false;
        };
        match op {
            FsOp::List { path } => {
                // 只采纳该目录最新一次请求的回包，避免旧回包覆盖新状态。
                if self.dir_latest_req.get(&path) != Some(&request_id) {
                    return true;
                }
                self.loading_dirs.remove(&path);
                match result {
                    Ok(FsResponse::Entries(mut entries)) => {
                        sort_entries(&mut entries);
                        self.dir_errors.remove(&path);
                        self.entries.insert(path.clone(), entries);
                        if path.is_empty() {
                            self.root_loaded = true;
                        }
                    }
                    Ok(other) => {
                        self.dir_errors
                            .insert(path, format!("列目录回执形状异常：{other:?}"));
                    }
                    Err(error) => {
                        self.dir_errors.insert(path, error);
                    }
                }
            }
            FsOp::Stat { .. } => {
                if let Ok(FsResponse::Stat(entry)) = result {
                    self.last_stat = Some(entry);
                }
            }
            FsOp::Read {
                path,
                offset,
                expected_gen,
                ..
            } => {
                if expected_gen != self.file_gen {
                    return true;
                }
                let Some(file) = self.open_file.as_mut().filter(|f| f.path == path) else {
                    return true;
                };
                file.loading = false;
                match result {
                    Ok(FsResponse::Bytes {
                        offset: got_offset,
                        bytes,
                    }) => {
                        if got_offset != offset {
                            file.error = Some(format!(
                                "读取偏移失配：期望 {offset}，收到 {got_offset}"
                            ));
                            return true;
                        }
                        if bytes.contains(&0) {
                            file.is_binary = true;
                            file.eof = true;
                            file.bytes.clear();
                            return true;
                        }
                        let chunk_len = bytes.len();
                        file.bytes.extend_from_slice(&bytes);
                        file.next_offset = got_offset.saturating_add(chunk_len as u64);
                        file.eof = chunk_len < FS_READ_CHUNK_BYTES as usize;
                    }
                    Ok(other) => {
                        file.error = Some(format!("读取回执形状异常：{other:?}"));
                    }
                    Err(error) => {
                        file.error = Some(error);
                    }
                }
            }
            FsOp::Write {
                path, expected_gen, ..
            } => {
                if expected_gen != self.file_gen {
                    return true;
                }
                let Some(file) = self.open_file.as_mut().filter(|f| f.path == path) else {
                    return true;
                };
                file.saving = false;
                match result {
                    Ok(FsResponse::Written { bytes_written }) => {
                        file.next_offset = bytes_written;
                        file.eof = true;
                        file.editing = false;
                        file.error = None;
                        file.saved_notice = Some(format!("已保存 {bytes_written} 字节"));
                    }
                    Ok(other) => {
                        file.error = Some(format!("写入回执形状异常：{other:?}"));
                    }
                    Err(error) => {
                        file.error = Some(error);
                    }
                }
            }
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sid() -> SessionId {
        SessionId::new("ses_fs_test").expect("valid sid")
    }

    fn entry(path: &str, kind: FsKind) -> FsEntry {
        FsEntry {
            path: path.to_owned(),
            kind,
            len: 0,
            modified_at_ms: 0,
        }
    }

    #[test]
    fn stale_dir_response_does_not_overwrite_newer_listing() {
        let (tx, _rx) = futures::channel::mpsc::unbounded();
        let mut fs = WorkspaceFsState::default();
        let r1 = fs.list_dir(&sid(), "src", &tx);
        let r2 = fs.list_dir(&sid(), "src", &tx);

        assert!(fs.apply_response(
            r2,
            Ok(FsResponse::Entries(vec![entry("src/new.rs", FsKind::File)]))
        ));
        assert!(!fs.loading_dirs.contains("src"));

        // 旧回包晚到：不得覆盖 src/new.rs
        assert!(fs.apply_response(
            r1,
            Ok(FsResponse::Entries(vec![entry("src/old.rs", FsKind::File)]))
        ));
        let listed = fs.entries.get("src").expect("src entries");
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].path, "src/new.rs");
    }

    #[test]
    fn error_clears_loading_and_records_message() {
        let (tx, _rx) = futures::channel::mpsc::unbounded();
        let mut fs = WorkspaceFsState::default();
        let r_dir = fs.list_dir(&sid(), "secret", &tx);
        assert!(fs.loading_dirs.contains("secret"));
        assert!(fs.apply_response(r_dir, Err("permission denied".into())));
        assert!(!fs.loading_dirs.contains("secret"));
        assert_eq!(
            fs.dir_errors.get("secret").map(String::as_str),
            Some("permission denied")
        );

        let r_file = fs.open_file(&sid(), "a.rs", false, &tx);
        assert!(fs.open_file.as_ref().is_some_and(|f| f.loading));
        assert!(fs.apply_response(r_file, Err("not found".into())));
        let file = fs.open_file.as_ref().expect("open file");
        assert!(!file.loading);
        assert_eq!(file.error.as_deref(), Some("not found"));
    }

    #[test]
    fn switching_file_discards_previous_read_response() {
        let (tx, _rx) = futures::channel::mpsc::unbounded();
        let mut fs = WorkspaceFsState::default();
        let r1 = fs.open_file(&sid(), "first.rs", false, &tx);
        let r2 = fs.open_file(&sid(), "second.rs", false, &tx);

        fs.apply_response(
            r1,
            Ok(FsResponse::Bytes {
                offset: 0,
                bytes: b"FIRST".as_slice().into(),
            }),
        );
        let file = fs.open_file.as_ref().expect("open file");
        assert_eq!(file.path, "second.rs");
        assert!(file.loading);
        assert!(file.bytes.is_empty());

        fs.apply_response(
            r2,
            Ok(FsResponse::Bytes {
                offset: 0,
                bytes: b"SECOND".as_slice().into(),
            }),
        );
        let file = fs.open_file.as_ref().expect("open file");
        assert_eq!(file.text_lossy(), "SECOND");
        assert!(file.eof);
        assert!(!file.loading);
    }

    #[test]
    fn binary_chunk_marks_binary_and_stops_reading() {
        let (tx, _rx) = futures::channel::mpsc::unbounded();
        let mut fs = WorkspaceFsState::default();
        let r1 = fs.open_file(&sid(), "bin.dat", false, &tx);
        fs.apply_response(
            r1,
            Ok(FsResponse::Bytes {
                offset: 0,
                bytes: b"abc\0def".as_slice().into(),
            }),
        );
        let file = fs.open_file.as_ref().expect("open file");
        assert!(file.is_binary);
        assert!(file.eof);
        assert!(file.bytes.is_empty());
        assert!(fs.load_more(&sid(), &tx).is_none());
    }
}
