
use futures_util::Stream;
use qaqh_protocol::{DeliveryClass, SessionEvent, SessionEventFrame, StreamAttach};
use qaqh_transport::{FrameBuffer, FrameIoError, read_frame_buffered};
use tokio::io::AsyncRead;

use super::ClientError;

#[derive(Debug, Default, Clone)]
pub struct SessionStreamStats {

    pub frames: u64,

    pub resync_cycles: u64,

    pub last_seq: u64,

    pub delta_bytes: u64,

    pub reliable_frames: u64,

    pub ordering_violations: u64,
}

pub struct SessionEventsStream<S> {
    stream: S,
    attach: StreamAttach,
    stats: SessionStreamStats,
    rx_buf: FrameBuffer,

    pub finished_turns: u64,
}

struct StreamState<S> {
    inner: SessionEventsStream<S>,
    ended: bool,
}

impl<S> SessionEventsStream<S> {
    pub(super) fn new(stream: S, attach: StreamAttach) -> Self {
        Self {
            stream,
            attach,
            stats: SessionStreamStats::default(),
            rx_buf: FrameBuffer::new(),
            finished_turns: 0,
        }
    }

    pub fn attach(&self) -> &StreamAttach {
        &self.attach
    }

    pub fn stats(&self) -> &SessionStreamStats {
        &self.stats
    }

    fn observe(&mut self, frame: &SessionEventFrame) {
        self.stats.frames += 1;
        if frame.meta.seq < self.stats.last_seq {
            self.stats.ordering_violations += 1;
        }
        self.stats.last_seq = self.stats.last_seq.max(frame.meta.seq);
        match &frame.event {
            SessionEvent::AnswerDelta { text, .. } | SessionEvent::ReasoningDelta { text, .. } => {
                self.stats.delta_bytes += text.len() as u64;
            }
            SessionEvent::ExecOutputDelta { text, .. } => {
                self.stats.delta_bytes += text.len() as u64;
            }
            SessionEvent::TurnFinished { .. } => self.finished_turns += 1,
            SessionEvent::ResyncRequired { .. } => self.stats.resync_cycles += 1,
            _ => {}
        }
        if frame.meta.delivery == DeliveryClass::Reliable {
            self.stats.reliable_frames += 1;
        }
    }
}

impl<S> SessionEventsStream<S>
where
    S: AsyncRead + Unpin,
{

    pub async fn next_frame(&mut self) -> Result<SessionEventFrame, ClientError> {
        let frame: SessionEventFrame =
            match read_frame_buffered(&mut self.stream, &mut self.rx_buf).await {
            Ok(frame) => frame,
            Err(FrameIoError::Eof) => {
                return Err(ClientError::Protocol("会话事件流被服务端关闭".to_string()));
            }
            Err(error) => return Err(ClientError::Frame(error)),
        };
        self.observe(&frame);
        Ok(frame)
    }

    pub fn into_frame_stream(
        self,
    ) -> impl Stream<Item = Result<SessionEventFrame, ClientError>> {
        futures_util::stream::unfold(
            StreamState {
                inner: self,
                ended: false,
            },
            |mut state| async move {
                if state.ended {
                    return None;
                }
                match state.inner.next_frame().await {
                    Ok(frame) => Some((Ok(frame), state)),
                    Err(error) => {
                        state.ended = true;
                        Some((Err(error), state))
                    }
                }
            },
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures_util::StreamExt;
    use qaqh_protocol::SessionId;
    use qaqh_protocol::{FrameMeta, StreamKind};
    use qaqh_transport::write_frame;

    #[tokio::test]
    async fn frame_stream_terminates_cleanly_after_server_eof() {
        let (client, mut server) = tokio::io::duplex(4096);
        let session_id = SessionId::new("ses-stream-eof").expect("id");
        let frame = SessionEventFrame {
            meta: FrameMeta {
                seq: 1,
                server_ts_ms: 1,
                delivery: DeliveryClass::Reliable,
            },
            event: SessionEvent::CatalogChanged {
                session_id: session_id.clone(),
            },
        };
        write_frame(&mut server, &frame).await.expect("write");
        drop(server);

        let attach = StreamAttach {
            stream: StreamKind::SessionEvents {
                session_id,
                since_seq: 0,
            },
            seq: 1,
            timeline_epoch: 1,
        };
        let mut stream = std::pin::pin!(SessionEventsStream::new(client, attach).into_frame_stream());
        let first = stream.next().await.expect("第一帧必须到达").expect("ok");
        assert_eq!(first, frame);
        let second = stream.next().await.expect("流结束信号");
        assert!(second.is_err(), "服务端关闭后应给出一次错误终态");
        assert!(
            stream.next().await.is_none(),
            "终态之后必须返回 None，绝不死循环"
        );
    }
}
