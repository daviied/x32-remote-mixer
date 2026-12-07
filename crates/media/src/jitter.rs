//! Jitter buffer for one audio stream: reorders by sequence number, drops late and duplicate
//! packets, and tells the decoder when to conceal a lost frame (with the next packet for
//! Opus in-band FEC when it is already here).

use std::collections::BTreeMap;

use crate::packet::seq_after;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct JbStats {
    pub received: u64,
    pub late: u64,
    pub duplicate: u64,
    pub lost: u64,
    pub dropped: u64,
    pub underruns: u64,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Pop {
    /// Not started (filling) or stopped after an underrun: play silence.
    Wait,
    Frame(Vec<u8>),
    /// The frame is missing. `fec` is the next packet, if it is here.
    Lost {
        fec: Option<Vec<u8>>,
    },
}

pub struct JitterBuffer {
    /// Target depth in frames.
    target: usize,
    slots: BTreeMap<u64, Vec<u8>>,
    /// Extended (64-bit) sequence of the next frame to play.
    next: Option<u64>,
    last_ext: Option<u64>,
    started: bool,
    misses: usize,
    pub stats: JbStats,
}

impl JitterBuffer {
    pub fn new(target_frames: usize) -> Self {
        Self {
            target: target_frames.max(1),
            slots: BTreeMap::new(),
            next: None,
            last_ext: None,
            started: false,
            misses: 0,
            stats: JbStats::default(),
        }
    }

    pub fn set_target(&mut self, frames: usize) {
        self.target = frames.max(1);
    }

    pub fn depth(&self) -> usize {
        self.slots.len()
    }

    /// 32-bit sequence -> 64-bit, near the last one seen.
    fn extend(&mut self, seq: u32) -> u64 {
        let e = match self.last_ext {
            None => seq as u64 + (1 << 32),
            Some(l) => {
                let d = seq.wrapping_sub(l as u32) as i32 as i64;
                (l as i64 + d) as u64
            }
        };
        if self.last_ext.is_none_or(|l| e > l) {
            self.last_ext = Some(e);
        }
        e
    }

    pub fn push(&mut self, seq: u32, data: Vec<u8>) {
        let e = self.extend(seq);
        if let Some(n) = self.next {
            if e < n {
                self.stats.late += 1;
                return;
            }
        }
        if self.slots.contains_key(&e) {
            self.stats.duplicate += 1;
            return;
        }
        self.stats.received += 1;
        self.slots.insert(e, data);
        // Far too deep (burst after a stall, or the sender clock runs fast): skip ahead.
        let max = self.target * 2 + 4;
        while self.slots.len() > max {
            let (&k, _) = self.slots.iter().next().unwrap();
            self.slots.remove(&k);
            self.stats.dropped += 1;
            self.next = Some(k + 1);
        }
    }

    /// Next frame for the output (call once per frame period).
    pub fn pop(&mut self) -> Pop {
        if !self.started {
            if self.slots.len() < self.target {
                return Pop::Wait;
            }
            self.started = true;
            self.misses = 0;
            let first = *self.slots.keys().next().unwrap();
            if self.next.is_none_or(|n| first > n) {
                self.next = Some(first);
            }
        }
        let n = self.next.unwrap();
        self.next = Some(n + 1);
        if let Some(d) = self.slots.remove(&n) {
            self.misses = 0;
            return Pop::Frame(d);
        }
        if self.slots.is_empty() {
            self.stats.underruns += 1;
            self.misses += 1;
            if self.misses > self.target {
                // Stream stopped or a long stall: fill up again before playing.
                self.started = false;
                return Pop::Wait;
            }
            return Pop::Lost { fec: None };
        }
        self.stats.lost += 1;
        Pop::Lost {
            fec: self.slots.get(&(n + 1)).cloned(),
        }
    }
}

/// Is `a` a newer sequence than `b` (re-export for callers).
pub fn newer(a: u32, b: u32) -> bool {
    seq_after(a, b)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(i: u8) -> Vec<u8> {
        vec![i]
    }

    #[test]
    fn fills_then_plays_in_order() {
        let mut j = JitterBuffer::new(3);
        j.push(10, d(10));
        j.push(12, d(12));
        assert_eq!(j.pop(), Pop::Wait);
        j.push(11, d(11));
        assert_eq!(j.pop(), Pop::Frame(d(10)));
        assert_eq!(j.pop(), Pop::Frame(d(11)));
        assert_eq!(j.pop(), Pop::Frame(d(12)));
    }

    #[test]
    fn loss_gives_fec_from_next_packet() {
        let mut j = JitterBuffer::new(2);
        for s in [1u32, 2, 4, 5] {
            j.push(s, d(s as u8));
        }
        assert_eq!(j.pop(), Pop::Frame(d(1)));
        assert_eq!(j.pop(), Pop::Frame(d(2)));
        assert_eq!(j.pop(), Pop::Lost { fec: Some(d(4)) });
        assert_eq!(j.pop(), Pop::Frame(d(4)));
        assert_eq!(j.stats.lost, 1);
        // 3 arrives late: dropped.
        j.push(3, d(3));
        assert_eq!(j.stats.late, 1);
    }

    #[test]
    fn duplicates_and_wrap() {
        let mut j = JitterBuffer::new(2);
        j.push(u32::MAX, d(1));
        j.push(u32::MAX, d(1));
        j.push(0, d(2));
        assert_eq!(j.stats.duplicate, 1);
        assert_eq!(j.pop(), Pop::Frame(d(1)));
        assert_eq!(j.pop(), Pop::Frame(d(2)));
    }

    #[test]
    fn underrun_refills() {
        let mut j = JitterBuffer::new(2);
        j.push(1, d(1));
        j.push(2, d(2));
        assert_eq!(j.pop(), Pop::Frame(d(1)));
        assert_eq!(j.pop(), Pop::Frame(d(2)));
        assert_eq!(j.pop(), Pop::Lost { fec: None });
        assert_eq!(j.pop(), Pop::Lost { fec: None });
        assert_eq!(j.pop(), Pop::Wait);
        // Stream restarts much later.
        j.push(100, d(100));
        assert_eq!(j.pop(), Pop::Wait);
        j.push(101, d(101));
        assert_eq!(j.pop(), Pop::Frame(d(100)));
    }

    #[test]
    fn too_deep_skips_ahead() {
        let mut j = JitterBuffer::new(1);
        for s in 0..20u32 {
            j.push(s, d(s as u8));
        }
        assert!(j.depth() <= 6);
        assert!(j.stats.dropped > 0);
        assert_eq!(j.pop(), Pop::Frame(d(14)));
    }
}
