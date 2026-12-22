//! The encoder writes fragments, then flushes once per record. Only committed
//! bytes are visible to the transport. Overflow rolls back the entire newest record.
pub(crate) struct LogQueue<const N: usize> {
    bytes: [u8; N],
    head: usize,
    ready: usize,
    staged: usize,
    overflow: bool,
}

impl<const N: usize> LogQueue<N> {
    pub const fn new() -> Self {
        Self {
            bytes: [0; N],
            head: 0,
            ready: 0,
            staged: 0,
            overflow: false,
        }
    }

    pub fn stage(&mut self, bytes: &[u8]) {
        if self.overflow || bytes.len() > N - self.ready - self.staged {
            self.overflow = true;
            return;
        }
        let pos = (self.head + self.ready + self.staged) % N;
        let first = bytes.len().min(N - pos);
        self.bytes[pos..pos + first].copy_from_slice(&bytes[..first]);
        self.bytes[..bytes.len() - first].copy_from_slice(&bytes[first..]);
        self.staged += bytes.len();
    }

    pub fn commit(&mut self) -> bool {
        let accepted = !self.overflow;
        if accepted {
            self.ready += self.staged;
        }
        self.staged = 0;
        self.overflow = false;
        accepted
    }

    pub fn front(&self) -> &[u8] {
        &self.bytes[self.head..self.head + self.ready.min(N - self.head)]
    }

    /// Stop at backpressure, keeping the unsent suffix for the next interrupt.
    /// Returns whether there is still committed data to send.
    pub fn drain(&mut self, mut try_write: impl FnMut(&[u8]) -> usize) -> bool {
        while !self.front().is_empty() {
            let n = try_write(self.front());
            if n == 0 {
                return true;
            }
            self.consume(n);
        }
        false
    }

    fn consume(&mut self, count: usize) {
        self.head = (self.head + count) % N;
        self.ready -= count;
    }
}

#[cfg(test)]
mod tests {
    use super::LogQueue;

    #[test]
    fn staged_is_invisible_until_commit() {
        let mut q = LogQueue::<8>::new();
        q.stage(b"ab");
        assert_eq!(q.front(), b"");
        assert!(q.commit());
        assert_eq!(q.front(), b"ab");
    }

    #[test]
    fn partial_consume_then_append() {
        let mut q = LogQueue::<8>::new();
        q.stage(b"ab");
        assert!(q.commit());
        q.consume(1);
        assert_eq!(q.front(), b"b");
        q.stage(b"cd");
        assert!(q.commit());
        assert_eq!(q.front(), b"bcd");
    }

    #[test]
    fn wraps_across_end() {
        let mut q = LogQueue::<4>::new();
        q.stage(b"ab");
        assert!(q.commit());
        q.consume(2);
        q.stage(b"xyz");
        assert!(q.commit());
        assert_eq!(q.front(), b"xy");
        q.consume(2);
        assert_eq!(q.front(), b"z");
    }

    #[test]
    fn multi_fragment_overflow_rolls_back_and_recovers() {
        let mut q = LogQueue::<8>::new();
        q.stage(b"123456");
        assert!(q.commit());
        q.stage(b"ab");
        q.stage(b"c");
        assert!(!q.commit());
        assert_eq!(q.front(), b"123456");
        q.stage(b"xy");
        assert!(q.commit());
        assert_eq!(q.front(), b"123456xy");
    }

    #[test]
    fn oversized_record_dropped_keeps_backlog() {
        let mut q = LogQueue::<8>::new();
        q.stage(b"ok");
        assert!(q.commit());
        q.stage(b"1234567");
        q.stage(b"!");
        assert!(!q.commit());
        assert_eq!(q.front(), b"ok");
        q.stage(b"!");
        assert!(q.commit());
        assert_eq!(q.front(), b"ok!");
    }

    #[test]
    fn drain_resumes_after_disconnect() {
        use core::cell::Cell;
        let mut q = LogQueue::<128>::new();
        let frame: [u8; 80] = core::array::from_fn(|i| i as u8);
        q.stage(&frame);
        assert!(q.commit());
        let mut out = [0u8; 84];
        let mut len = 0;
        let room = Cell::new(64);
        let mut write = |chunk: &[u8]| {
            let n = chunk.len().min(room.get());
            out[len..len + n].copy_from_slice(&chunk[..n]);
            len += n;
            room.set(room.get() - n);
            n
        };
        assert!(q.drain(&mut write)); // 64B FIFO full, suffix pending
        assert_eq!(q.front(), &frame[64..]);
        q.stage(&[0u8; 120]); // overflow rolls back, suffix intact
        assert!(!q.commit());
        assert_eq!(q.front(), &frame[64..]);
        q.stage(b"tail");
        assert!(q.commit());
        room.set(64); // reconnect
        assert!(!q.drain(&mut write));
        assert_eq!(len, 84);
        assert_eq!(&out[..64], &frame[..64]);
        assert_eq!(&out[64..80], &frame[64..]);
        assert_eq!(&out[80..84], b"tail");
    }
}
