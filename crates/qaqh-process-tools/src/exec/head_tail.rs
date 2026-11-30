
const HEAD_BUDGET: usize = PTY_CAPTURE_BYTE_CAP / 2;
const TAIL_BUDGET: usize = PTY_CAPTURE_BYTE_CAP - HEAD_BUDGET;

pub(crate) const PTY_CAPTURE_BYTE_CAP: usize = 1024 * 1024;

#[derive(Default)]
pub(crate) struct HeadTailBuffer {
    head: Vec<u8>,
    tail: std::collections::VecDeque<u8>,
    omitted: usize,
}

impl HeadTailBuffer {
    pub(crate) fn push_bytes(&mut self, bytes: &[u8]) {
        for &byte in bytes {
            if self.head.len() < HEAD_BUDGET {
                self.head.push(byte);
            } else if self.tail.len() < TAIL_BUDGET {
                self.tail.push_back(byte);
            } else {
                self.tail.pop_front();
                self.tail.push_back(byte);
                self.omitted += 1;
            }
        }
    }

    pub(crate) fn retained_bytes(&self) -> usize {
        self.head.len() + self.tail.len()
    }

    pub(crate) fn omitted_bytes(&self) -> usize {
        self.omitted
    }

    pub(crate) fn total_bytes(&self) -> usize {
        self.retained_bytes() + self.omitted
    }

    pub(crate) fn to_text(&self) -> String {
        let mut bytes = Vec::with_capacity(self.retained_bytes());
        bytes.extend_from_slice(&self.head);
        bytes.extend(self.tail.iter().copied());
        String::from_utf8_lossy(&bytes).into_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn small_output_is_retained_in_full() {
        let mut buffer = HeadTailBuffer::default();
        buffer.push_bytes(b"hello pty");
        assert_eq!(buffer.to_text(), "hello pty");
        assert_eq!(buffer.omitted_bytes(), 0);
        assert_eq!(buffer.total_bytes(), 9);
    }

    #[test]
    fn flood_retains_head_and_tail_and_counts_omission() {
        let mut buffer = HeadTailBuffer::default();
        let first = b"HEAD-MARKER".to_vec();
        buffer.push_bytes(&first);
        let flood = vec![b'x'; PTY_CAPTURE_BYTE_CAP * 2];
        buffer.push_bytes(&flood);
        let last = b"TAIL-MARKER".to_vec();
        buffer.push_bytes(&last);

        let text = buffer.to_text();
        assert!(text.starts_with("HEAD-MARKER"), "head 必须保留");
        assert!(text.ends_with("TAIL-MARKER"), "tail 必须保留");
        assert!(text.contains('x'), "中段样本仍在 tail");
        assert_eq!(buffer.retained_bytes(), PTY_CAPTURE_BYTE_CAP);
        assert_eq!(
            buffer.omitted_bytes(),
            first.len() + flood.len() + last.len() - PTY_CAPTURE_BYTE_CAP
        );
    }

    #[test]
    fn seam_does_not_panic_on_multibyte_boundary() {
        let mut buffer = HeadTailBuffer::default();
        buffer.push_bytes(&vec![b'a'; PTY_CAPTURE_BYTE_CAP - 1]);

        buffer.push_bytes("中".as_bytes());
        buffer.push_bytes("文".as_bytes());
        let text = buffer.to_text();
        assert!(text.contains("文"));
        assert!(text.len() >= PTY_CAPTURE_BYTE_CAP);
    }
}
