//! 异步帧读写单源（`v3_server` 与 `client/v3` 共用，消除重复实现）。
//!
//! 线缆形状与超限守卫全部来自 [`qaqh_protocol`]（`u32_le(len) ++ postcard`、
//! 声明超限在分配前拒绝、一帧恰好一载荷）。
//!
//! ## 半帧截断 vs 正常 EOF
//!
//! - 连接在**两帧之间**（已读 0 字节前缀时）关闭 → [`FrameIoError::Eof`]；
//! - 连接在 **4 字节长度前缀中间**或**载荷中间**关闭 →
//!   [`FrameIoError::Frame(FrameError::TruncatedPrefix / TruncatedPayload)`]，
//!   绝不把截断伪装成正常收摊。

use qaqh_protocol::{
    FrameError, decode_frame_payload, encode_frame_into, peek_frame_len,
};
use serde::Serialize;
use serde::de::DeserializeOwned;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

/// 单流可复用帧缓冲高水位（256 KiB）：偶发大帧后自动缩回稳态容量，防止长程连接常驻峰值内存。
const FRAME_BUFFER_HIGH_WATER: usize = 256 * 1024;
/// 大帧收缩后的稳态保留容量（16 KiB）。
const FRAME_BUFFER_STEADY_CAP: usize = 16 * 1024;

/// 单流可复用帧缓冲区：稳态下实现零堆分配编码/解码，同时具备高水位自动缩容。
#[derive(Debug, Default)]
pub struct FrameBuffer {
    buf: Vec<u8>,
}

impl FrameBuffer {
    /// 构造默认预分配缓冲区（256 字节，覆盖绝大多数轻量流式增量帧）。
    pub fn new() -> Self {
        Self {
            buf: Vec::with_capacity(256),
        }
    }

    /// 按需在突增大帧后回落到稳态容量，保障长程工作低 RSS。
    #[inline]
    fn shrink_if_oversized(&mut self) {
        if self.buf.capacity() > FRAME_BUFFER_HIGH_WATER {
            self.buf.clear();
            self.buf.shrink_to(FRAME_BUFFER_STEADY_CAP);
        }
    }
}

/// 帧 I/O 错误。
#[derive(Debug, thiserror::Error)]
pub enum FrameIoError {
    /// 对端在帧边界正常关闭。
    #[error("对端已关闭流")]
    Eof,
    /// 帧形状非法（超限/前缀截断/载荷截断/走私/解码失败）。
    #[error("帧形状非法：{0}")]
    Frame(#[from] FrameError),
    /// 底层 I/O 失败。
    #[error("底层 I/O 失败：{0}")]
    Io(#[from] std::io::Error),
}

impl FrameIoError {
    /// 是否只是对端断联（正常收摊、I/O 断开或半帧截断）。
    pub fn is_disconnect(&self) -> bool {
        matches!(
            self,
            Self::Eof
                | Self::Io(_)
                | Self::Frame(FrameError::TruncatedPrefix { .. } | FrameError::TruncatedPayload { .. })
        )
    }
}

/// 复用来回缓冲写一帧并 flush（稳态零堆分配、零二次拷贝）。
pub async fn write_frame_buffered<W, T>(
    writer: &mut W,
    payload: &T,
    scratch: &mut FrameBuffer,
) -> Result<(), FrameIoError>
where
    W: AsyncWrite + Unpin,
    T: Serialize,
{
    encode_frame_into(payload, &mut scratch.buf)?;
    let write_res = writer.write_all(&scratch.buf).await;
    if write_res.is_ok() {
        let flush_res = writer.flush().await;
        scratch.shrink_if_oversized();
        flush_res?;
        return Ok(());
    }
    scratch.shrink_if_oversized();
    write_res?;
    Ok(())
}

/// 写一帧并 flush（不 flush 就等于没发：多路复用的对端看不到半帧）。
pub async fn write_frame<W, T>(writer: &mut W, payload: &T) -> Result<(), FrameIoError>
where
    W: AsyncWrite + Unpin,
    T: Serialize,
{
    let mut scratch = FrameBuffer::new();
    write_frame_buffered(writer, payload, &mut scratch).await
}

/// 复用缓冲区读一帧（零清零 `read_buf` 直写空闲容量，超限在分配前拒绝）。
pub async fn read_frame_buffered<R, T>(
    reader: &mut R,
    scratch: &mut FrameBuffer,
) -> Result<T, FrameIoError>
where
    R: AsyncRead + Unpin,
    T: DeserializeOwned,
{
    let mut prefix = [0u8; 4];
    let mut prefix_read = 0usize;
    while prefix_read < 4 {
        let n = reader.read(&mut prefix[prefix_read..]).await?;
        if n == 0 {
            if prefix_read == 0 {
                return Err(FrameIoError::Eof);
            }
            return Err(FrameIoError::Frame(FrameError::TruncatedPrefix {
                available: prefix_read,
            }));
        }
        prefix_read += n;
    }

    let declared = peek_frame_len(&prefix)?;
    scratch.buf.clear();
    scratch.buf.reserve(declared);

    let mut remaining = declared;
    while remaining > 0 {
        let n = reader.take(remaining as u64).read_buf(&mut scratch.buf).await?;
        if n == 0 {
            let available = scratch.buf.len();
            scratch.shrink_if_oversized();
            return Err(FrameIoError::Frame(FrameError::TruncatedPayload {
                declared,
                available,
            }));
        }
        remaining -= n;
    }

    let decoded = decode_frame_payload::<T>(&scratch.buf).map_err(Into::into);
    scratch.shrink_if_oversized();
    decoded
}

/// 读一帧（精确区分整帧边界 EOF 与半帧截断，超限在分配前拒绝）。
pub async fn read_frame<R, T>(reader: &mut R) -> Result<T, FrameIoError>
where
    R: AsyncRead + Unpin,
    T: DeserializeOwned,
{
    let mut scratch = FrameBuffer::new();
    read_frame_buffered(reader, &mut scratch).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use qaqh_protocol::{ControlCall, ControlRequest, SystemRequest};
    use tokio::io::AsyncWriteExt;

    #[tokio::test]
    async fn clean_eof_reports_eof_and_half_frames_report_truncation() {
        let (client, mut server) = tokio::io::duplex(64);
        drop(client);
        assert!(matches!(
            read_frame::<_, u32>(&mut server).await,
            Err(FrameIoError::Eof)
        ));

        let (mut client, mut server) = tokio::io::duplex(64);
        client.write_all(&[4, 0]).await.expect("half prefix");
        drop(client);
        assert!(matches!(
            read_frame::<_, u32>(&mut server).await,
            Err(FrameIoError::Frame(FrameError::TruncatedPrefix {
                available: 2
            }))
        ));

        let (mut client, mut server) = tokio::io::duplex(64);
        client.write_all(&[10, 0, 0, 0, 1, 2]).await.expect("half payload");
        drop(client);
        assert!(matches!(
            read_frame::<_, u32>(&mut server).await,
            Err(FrameIoError::Frame(FrameError::TruncatedPayload {
                declared: 10,
                available: 2
            }))
        ));
    }

    #[tokio::test]
    async fn frame_survives_duplex_roundtrip() {
        let (mut client, mut server) = tokio::io::duplex(4096);
        let frame = ControlCall {
            command_id: "cmd-test".to_string(),
            request: ControlRequest::System(SystemRequest::Health),
        };
        write_frame(&mut client, &frame).await.expect("write");
        let back: ControlCall = read_frame(&mut server).await.expect("read");
        assert_eq!(back, frame);
    }

    #[tokio::test]
    async fn gitx_remote_sync_and_auth_challenge_survive_duplex_roundtrip() {
        use qaqh_protocol::{
            ChoiceTone, GitAuthGrantChallenge, GitAuthGrantMode, GitAuthGrantScope, GitxRequest,
            GitxResponse, SessionId,
        };
        let (mut client, mut server) = tokio::io::duplex(4096);
        let req = ControlCall {
            command_id: "cmd-gitx-push".to_string(),
            request: ControlRequest::Gitx(GitxRequest::Push {
                session_id: SessionId::new("SES-01M8CJZ6RV4A70EV0V0ABFXV2V").expect("id"),
                remote: Some("origin".to_string()),
                branch: Some("main".to_string()),
                set_upstream: true,
                force_with_lease: false,
                grant: GitAuthGrantMode::AllowAndRemember {
                    scope: GitAuthGrantScope::Repo {
                        host: "github.com".to_string(),
                        slug: "owner/repo".to_string(),
                    },
                },
            }),
        };
        write_frame(&mut client, &req).await.expect("write req");
        let back_req: ControlCall = read_frame(&mut server).await.expect("read req");
        assert_eq!(back_req, req);

        let resp = GitxResponse::AuthGrantRequired(GitAuthGrantChallenge {
            provider: "GitHub".to_string(),
            host: "github.com".to_string(),
            repo_slug: Some("owner/repo".to_string()),
            login: Some("octocat".to_string()),
            action_label: "推送".to_string(),
            scopes: vec!["repo".to_string(), "workflow".to_string()],
            is_ssh_remote: false,
            denied_remembered: false,
        });
        write_frame(&mut server, &resp).await.expect("write resp");
        let back_resp: GitxResponse = read_frame(&mut client).await.expect("read resp");
        assert_eq!(back_resp, resp);

        let tones = [
            ChoiceTone::Primary,
            ChoiceTone::Tonal,
            ChoiceTone::Subtle,
            ChoiceTone::Danger,
        ];
        write_frame(&mut server, &tones).await.expect("write tones");
        let back_tones: [ChoiceTone; 4] = read_frame(&mut client).await.expect("read tones");
        assert_eq!(back_tones, tones);
    }
}
