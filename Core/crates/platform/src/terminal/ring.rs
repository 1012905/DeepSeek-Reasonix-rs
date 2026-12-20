//! The newest-bytes ring a late subscriber replays from (ring.go). Held
//! inside the session lock: one lock orders the replay against the fan-out.

/// Keeps the newest bytes a terminal wrote and counts every byte ever written.
pub(crate) struct Ring {
    buf: Vec<u8>,
    size: usize,
    total: u64,
}

impl Ring {
    pub(crate) const fn new(size: usize) -> Self {
        Self {
            buf: Vec::new(),
            size,
            total: 0,
        }
    }

    /// Appends `p` and returns the offset just past it.
    pub(crate) fn write(&mut self, p: &[u8]) {
        self.total = self.total.saturating_add(p.len() as u64);
        if p.len() >= self.size {
            self.buf.clear();
            self.buf.extend_from_slice(&p[p.len() - self.size..]);
            return;
        }
        let over = (self.buf.len() + p.len()).saturating_sub(self.size);
        if over > 0 {
            self.buf.drain(..over);
        }
        self.buf.extend_from_slice(p);
    }

    /// What was written after `offset`; a reader behind the ring's start gets
    /// what is still held.
    pub(crate) fn since(&self, offset: u64) -> Vec<u8> {
        let start = self.total - self.buf.len() as u64;
        let offset = offset.clamp(start, self.total);
        self.buf[(offset - start) as usize..].to_vec()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_the_newest_bytes_and_counts_all() {
        let mut r = Ring::new(8);
        r.write(b"abcd");
        r.write(b"efghij");
        assert_eq!(r.since(0), b"cdefghij");
        assert_eq!(r.since(10), b"");
        assert_eq!(r.since(7), b"hij");
    }

    #[test]
    fn a_write_larger_than_the_ring_keeps_its_tail() {
        let mut r = Ring::new(8);
        r.write(&[b'z'; 20]);
        assert_eq!(r.since(0).len(), 8);
        assert_eq!(r.since(16), b"zzzz");
    }

    #[test]
    fn offsets_past_the_end_clamp_to_what_is_held() {
        let mut r = Ring::new(4);
        r.write(b"ab");
        assert_eq!(r.since(99), b"");
        assert_eq!(r.since(0), b"ab");
    }
}
