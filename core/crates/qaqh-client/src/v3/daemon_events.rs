use futures_util::Stream;
use qaqh_protocol::{DaemonEventFrame, StreamAttach};
use qaqh_transport::{FrameBuffer, FrameIoError, read_frame_buffered};
use tokio::io::AsyncRead;

use super::ClientError;

pub struct DaemonEventsStream<S> {
    stream: S,
    attach: StreamAttach,
    rx_buf: FrameBuffer,
}

struct StreamState<S> {
    inner: DaemonEventsStream<S>,
    ended: bool,
}

impl<S> DaemonEventsStream<S> {
    pub(super) fn new(stream: S, attach: StreamAttach) -> Self {
        Self {
            stream,
            attach,
            rx_buf: FrameBuffer::new(),
        }
    }

    pub fn attach(&self) -> &StreamAttach {
        &self.attach
    }
}

impl<S> DaemonEventsStream<S>
where
    S: AsyncRead + Unpin,
{
    pub async fn next_frame(&mut self) -> Result<DaemonEventFrame, ClientError> {
        let frame: DaemonEventFrame =
            match read_frame_buffered(&mut self.stream, &mut self.rx_buf).await {
                Ok(frame) => frame,
                Err(FrameIoError::Eof) => {
                    return Err(ClientError::Protocol("全局事件流被服务端关闭".to_string()));
                }
                Err(error) => return Err(ClientError::Frame(error)),
            };
        Ok(frame)
    }

    /// 融合为 `futures` 流；服务端断流或滞后断连时给出一次错误终态。
    pub fn into_frame_stream(
        self,
    ) -> impl Stream<Item = Result<DaemonEventFrame, ClientError>> {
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
