
use qaqh_ringing_v3::{ShellOutputFrame, StreamAttach};
use qaqh_v3_transport::{FrameIoError, read_frame};
use tokio::io::AsyncRead;

use super::ClientError;

#[derive(Debug, Default, Clone)]
pub struct ShellStreamStats {

    pub frames: u64,

    pub bytes: u64,

    pub gaps: u64,

    pub last_offset: u64,
}

pub struct ShellOutputStream<S> {
    stream: S,
    attach: StreamAttach,
    stats: ShellStreamStats,
    expected_offset: u64,
}

impl<S> ShellOutputStream<S> {
    pub(super) fn new(stream: S, attach: StreamAttach, from_offset: u64) -> Self {
        let stats = ShellStreamStats {
            frames: 0,
            bytes: 0,
            gaps: 0,
            last_offset: attach.seq,
        };
        Self {
            stream,
            attach,
            stats,
            expected_offset: from_offset,
        }
    }

    pub fn attach(&self) -> &StreamAttach {
        &self.attach
    }

    pub fn stats(&self) -> &ShellStreamStats {
        &self.stats
    }
}

impl<S> ShellOutputStream<S>
where
    S: AsyncRead + Unpin,
{

    pub async fn next_frame(&mut self) -> Result<ShellOutputFrame, ClientError> {
        let frame: ShellOutputFrame = match read_frame(&mut self.stream).await {
            Ok(frame) => frame,
            Err(FrameIoError::Eof) => {
                return Err(ClientError::Protocol("shell 流被服务端关闭".to_string()));
            }
            Err(error) => return Err(ClientError::Frame(error)),
        };
        if frame.start_offset > self.expected_offset {

            self.stats.gaps += 1;
        }
        self.expected_offset = self.expected_offset.max(frame.end_offset);
        self.stats.frames += 1;
        self.stats.bytes += frame.bytes.len() as u64;
        self.stats.last_offset = frame.end_offset;
        Ok(frame)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bytes::Bytes;
    use qaqh_ringing_v3::{DeliveryClass, FrameMeta, StreamKind};
    use qaqh_v3_transport::write_frame;

    #[tokio::test]
    async fn reconnect_from_nonzero_offset_counts_zero_false_gaps() {
        let (client, mut server) = tokio::io::duplex(4096);
        let attach = StreamAttach {
            stream: StreamKind::ShellPty {
                shell_id: "sh-1".into(),
                from_offset: 100,
            },
            seq: 110,
            timeline_epoch: 0,
        };
        let cont = ShellOutputFrame {
            meta: FrameMeta {
                seq: 1,
                server_ts_ms: 1,
                delivery: DeliveryClass::Reliable,
            },
            start_offset: 100,
            end_offset: 110,
            bytes: Bytes::from_static(b"0123456789"),
        };
        let gapped = ShellOutputFrame {
            meta: FrameMeta {
                seq: 2,
                server_ts_ms: 2,
                delivery: DeliveryClass::Reliable,
            },
            start_offset: 120,
            end_offset: 125,
            bytes: Bytes::from_static(b"abcde"),
        };
        write_frame(&mut server, &cont).await.expect("write");
        write_frame(&mut server, &gapped).await.expect("write");
        drop(server);

        let mut stream = ShellOutputStream::new(client, attach, 100);
        let f1 = stream.next_frame().await.expect("first");
        assert_eq!(f1.start_offset, 100);
        assert_eq!(stream.stats().gaps, 0, "从 100 续读首帧 [100..110] 不得误报缺口");

        let f2 = stream.next_frame().await.expect("second");
        assert_eq!(f2.start_offset, 120);
        assert_eq!(stream.stats().gaps, 1, "真正跳段 [110..120] 必须记录缺口");
    }
}
