//! Detect brief lobby transfers independently of socket read boundaries.
//! Aggregate nearby reads to bound memory even during many tiny writes.
use std::collections::VecDeque;
use tokio::time::{Duration, Instant};

const WINDOW: Duration = Duration::from_millis(250);
const BUCKET: Duration = Duration::from_millis(10);

struct Sample {
    start: Instant,
    bytes: [u64; 2],
}
#[derive(Default)]
pub(crate) struct Traffic {
    samples: VecDeque<Sample>,

    last_burst: Option<Instant>,
    cooldown: Option<Instant>,
}

impl Traffic {
    pub fn record(&mut self, now: Instant, upload: bool, n: usize, threshold_kib: u32) {
        if n == 0 {
            return;
        }

        if threshold_kib == 0 || self.cooldown.is_some_and(|until| now < until) {
            return;
        }
        while self
            .samples
            .front()
            .is_some_and(|s| now.duration_since(s.start) > WINDOW)
        {
            self.samples.pop_front();
        }
        if self
            .samples
            .back()
            .is_none_or(|s| now.duration_since(s.start) >= BUCKET)
        {
            self.samples.push_back(Sample {
                start: now,
                bytes: [0; 2],
            });
        }
        let direction = usize::from(!upload);
        self.samples.back_mut().unwrap().bytes[direction] += n as u64;
        let total: u64 = self.samples.iter().map(|s| s.bytes[direction]).sum();
        if total >= u64::from(threshold_kib) * 1024 {
            self.last_burst = Some(now)
        }
    }
    pub fn triggered(&self, now: Instant) -> bool {
        self.last_burst
            .is_some_and(|at| now.duration_since(at) < Duration::from_secs(5))
    }
    pub fn hold(&self, now: Instant) -> bool {
        self.last_burst
            .is_some_and(|at| now.duration_since(at) < Duration::from_secs(90))
    }
    pub fn back_off(&mut self, now: Instant) {
        self.samples.clear();
        self.last_burst = None;
        self.cooldown = Some(now + Duration::from_secs(60));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn one_lobby_burst_is_enough_even_when_reads_are_fragmented() {
        let now = Instant::now();
        for parts in [1, 4, 32] {
            let mut t = Traffic::default();
            for i in 0..parts {
                t.record(
                    now + Duration::from_millis(i * 5),
                    false,
                    16384 / parts as usize,
                    16,
                );
            }
            assert!(t.triggered(now + Duration::from_secs(1)));
            assert!(t.hold(now + Duration::from_secs(89)));
            assert!(!t.hold(now + Duration::from_secs(91)));
        }
    }
    #[test]
    fn separate_directions_slow_traffic_and_disabled_policy_do_not_trigger() {
        let now = Instant::now();
        let mut t = Traffic::default();
        t.record(now, true, 8192, 16);
        t.record(now, false, 8192, 16);
        t.record(now + Duration::from_millis(300), false, 8192, 16);
        t.record(now + Duration::from_millis(310), false, 200000, 0);
        assert!(!t.triggered(now + Duration::from_secs(1)));
    }
    #[test]
    fn failed_hy2_does_not_immediately_attract_the_next_burst() {
        let now = Instant::now();
        let mut t = Traffic::default();
        t.back_off(now);
        t.record(now, true, 65536, 16);
        assert!(!t.triggered(now));
        let later = now + Duration::from_secs(61);
        t.record(later, true, 65536, 16);
        assert!(t.triggered(later));
    }
}
