//! 远端文件浏览的路径白名单（T-2-1 / 安全审查 P0-1）。
//!
//! v4.12 P6-2 自 `service/fs_git.rs` 收敛：V2 的 `fs.list` / `fs.read` 字符串
//! 分发面已随 `service/handlers/` 物理拆除，但**白名单本身是安全不变量**，
//! 保留为 `QaqhService` 上的两个强类型读方法，回归测试
//! `tests/remote_fs_allowlist.rs` 直连它们断言（禁删）。
//!
//! 与 V3 桥 `v3_bridge/fs.rs` 的关系：那里的路径模型是「相对会话工作区 +
//! 符号链接解析后仍在根内」，本模块是「绝对路径 + 允许根组件级比较」。两者
//! 服务于不同入口（V2 远端文件选择器 vs V3 会话工作区读写），语义不合并。

use std::io::Read;
use std::path::{Path, PathBuf};

use qaqh_workspace::permission::{
    is_self_administration_path, normalize_lexically, path_within_dir, resolve_target_path,
};
use serde::{Deserialize, Serialize};

use crate::error::{QaqhError, QaqhResult};
use crate::service::QaqhService;

/// `fs.list` 的目录条目（daemon 侧绝对路径 + 目录优先排序）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FsEntry {
    pub name: String,
    pub path: String,
    pub is_dir: bool,
    pub is_file: bool,
    pub size: u64,
    pub modified_ms: Option<u64>,
}

/// `fs.read` 的文本预览结果。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FsReadResult {
    pub path: String,
    pub size: u64,
    pub truncated: bool,
    pub content: String,
}

/// 平台中立的"绝对路径"判定。
///
/// Windows 的 `Path::is_absolute` 对 POSIX 风格的 `/etc/hostname` 返回 false，
/// 会导致同一请求在 Linux daemon 上走 FORBIDDEN、在 Windows daemon 上走
/// "非绝对路径" —— 行为分叉。daemon 是跨平台的，前导 `/` 一律按绝对路径
/// 处理，交由 allowlist 判生死（POSIX 风格路径在 Windows 的 allowed_roots
/// 里匹配不上，自然落到 FORBIDDEN）。
fn is_absolute_like(path: &str) -> bool {
    path.starts_with('/') || Path::new(path).is_absolute()
}

/// 远端文件接口的允许根（**上界**）：会话工作区根 + daemon 数据根。
///
/// `fs.list`/`fs.read` 的合法用途是浏览会话工作区（前端远端文件选择器）。
/// 数据根承载会话/配置目录，其下的 daemon 自身管理面（`config.toml`、
/// `providers.toml`、`secrets.toml`、`daemon.json`）仍由
/// [`is_self_administration_path`] 单独拦掉；会话数据不再保护。
pub(crate) fn allowed_roots(
    owners: &qaqh_session::owner::OwnerDirectory,
) -> QaqhResult<Vec<PathBuf>> {
    let (workspaces, sessions) = owners
        .db()
        .read_blocking(|conn| -> Result<_, qaqh_session::db::DbError> {
            Ok((
                qaqh_session::db::workspace::list(conn)?,
                qaqh_session::db::sessions::list_sessions(conn, false, 256)?,
            ))
        })
        .map_err(QaqhError::message)?;
    let mut roots: Vec<PathBuf> = Vec::new();
    // 数据根（会话/配置目录）。
    roots.push(qaqh_types::platform::data_dir());
    for workspace in workspaces {
        if !workspace.path.is_empty() {
            roots.push(PathBuf::from(workspace.path));
        }
    }
    // 会话工作区：业务行 cwd（覆盖未注册为 UI workspace 的会话）。旧版在非
    // Windows 上写坏的 `\` 形态 cwd 读取时归一化，避免合法工作区被漏判。
    for row in sessions {
        if let Some(cwd) = row.cwd.as_deref().filter(|c| !c.is_empty() && *c != ".") {
            roots.push(PathBuf::from(
                qaqh_session::grouping::repair_legacy_backslash_cwd(cwd),
            ));
        }
    }
    Ok(roots)
}

/// 远端文件接口的路径白名单判定（T-2-1 / 安全审查 P0-1）。
///
/// - 先按 `is_self_administration_path` 拒掉 daemon 自身管理面（与 `needs_permission`
///   共用同一名单，单一事实源）；
/// - 再把路径与每个允许根做**组件级**比较（`path_within_dir`），软链接经
///   `resolve_target_path` 解析、`..` 逃逸由 `normalize_lexically` 吃掉；
/// - 任一根命中即放行；无一命中返回 `false`（fail-closed）。
fn path_allowed(
    owners: &qaqh_session::owner::OwnerDirectory,
    path: &Path,
    scope_session: Option<&str>,
) -> QaqhResult<bool> {
    if is_self_administration_path(path) {
        return Ok(false);
    }
    let normalized = normalize_lexically(&resolve_target_path(path.to_path_buf()));
    if let Some(session_id) = scope_session {
        let Some(cwd) = crate::registry::spawn::session_cwd(owners, session_id) else {
            return Ok(false);
        };
        let scoped_root = normalize_lexically(&resolve_target_path(PathBuf::from(
            qaqh_session::grouping::repair_legacy_backslash_cwd(&cwd),
        )));
        if !path_within_dir(&normalized, &scoped_root) {
            return Ok(false);
        }
    }
    Ok(allowed_roots(owners)?.iter().any(|root| {
        let root = normalize_lexically(&resolve_target_path(root.clone()));
        path_within_dir(&normalized, &root)
    }))
}

/// 白名单拒绝。类型化后调用方直接匹配变体映射 `forbidden` 码，
/// 不再嗅探 message 前缀；`Display` 仍保留 `FORBIDDEN: ` 文案。
fn forbidden(kind: &str, path: &str) -> QaqhError {
    QaqhError::Forbidden {
        message: format!("{kind} {path}: path is outside the allowed roots"),
    }
}

impl QaqhService {
    /// 目录条目（目录优先 + 名称排序），返回 daemon 侧绝对路径。
    ///
    /// 路径必须落在 [`allowed_roots`]（会话工作区根 + 数据根）内。
    pub fn list_remote_directory(
        &self,
        path: &str,
        scope_session: Option<&str>,
    ) -> QaqhResult<Vec<FsEntry>> {
        let dir = Path::new(path);
        if !is_absolute_like(path) {
            return Err(QaqhError::invalid(
                "list_remote_directory requires an absolute path",
            ));
        }
        if !path_allowed(&self.owners, dir, scope_session)? {
            return Err(forbidden("list_remote_directory", path));
        }
        let mut entries: Vec<FsEntry> = Vec::new();
        for entry in std::fs::read_dir(dir).map_err(|source| QaqhError::Io {
            op: "fs.list",
            path: path.to_string(),
            source,
        })? {
            let entry = entry.map_err(|source| QaqhError::Io {
                op: "fs.list",
                path: path.to_string(),
                source,
            })?;
            let name = entry.file_name().to_string_lossy().into_owned();
            let entry_path = entry.path();
            // 软链接/权限问题不阻塞整个目录，标记 unknown 继续。
            let Ok(meta) = entry.metadata() else {
                entries.push(FsEntry {
                    name,
                    path: entry_path.to_string_lossy().into_owned(),
                    is_dir: false,
                    is_file: false,
                    size: 0,
                    modified_ms: None,
                });
                continue;
            };
            let modified_ms = meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| d.as_millis() as u64);
            entries.push(FsEntry {
                name,
                path: entry_path.to_string_lossy().into_owned(),
                is_dir: meta.is_dir(),
                is_file: meta.is_file(),
                size: meta.len(),
                modified_ms,
            });
        }
        entries.sort_by(|a, b| {
            b.is_dir
                .cmp(&a.is_dir)
                .then_with(|| a.name.to_ascii_lowercase().cmp(&b.name.to_ascii_lowercase()))
        });
        Ok(entries)
    }

    /// 文本预览。读满 `max_bytes + 1` 以判断截断；内容按 UTF-8 lossy 返回。
    ///
    /// 路径必须落在 [`allowed_roots`]（会话工作区根 + 数据根）内。
    pub fn read_remote_file(
        &self,
        path: &str,
        max_bytes: u64,
        scope_session: Option<&str>,
    ) -> QaqhResult<FsReadResult> {
        let file_path = Path::new(path);
        if !is_absolute_like(path) {
            return Err(QaqhError::invalid(
                "read_remote_file requires an absolute path",
            ));
        }
        if !path_allowed(&self.owners, file_path, scope_session)? {
            return Err(forbidden("read_remote_file", path));
        }
        let meta = std::fs::metadata(file_path).map_err(|source| QaqhError::Io {
            op: "fs.read",
            path: path.to_string(),
            source,
        })?;
        if !meta.is_file() {
            return Err(QaqhError::invalid(format!("fs.read {path}: not a file")));
        }
        let cap = max_bytes.clamp(1, 8 * 1024 * 1024) as usize;
        let file = std::fs::File::open(file_path).map_err(|source| QaqhError::Io {
            op: "fs.read",
            path: path.to_string(),
            source,
        })?;
        let mut data = Vec::new();
        std::io::Read::take(file, (cap + 1) as u64)
            .read_to_end(&mut data)
            .map_err(|source| QaqhError::Io {
                op: "fs.read",
                path: path.to_string(),
                source,
            })?;
        let truncated = data.len() > cap;
        data.truncate(cap);
        Ok(FsReadResult {
            path: path.to_string(),
            size: meta.len(),
            truncated,
            content: String::from_utf8_lossy(&data).into_owned(),
        })
    }
}
