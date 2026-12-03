//! Optional rate-guided congestion window. Keep BBR's estimator running so
//! persistent loss or a growing queue can immediately return to its window.
use quinn::congestion::{BbrConfig, Controller, ControllerFactory};
use quinn_proto::RttEstimator;
use std::{
    any::Any,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

#[derive(Default)]
pub struct Rate(pub AtomicU64);
impl ControllerFactory for Rate {
    fn build(self: Arc<Self>, now: Instant, mtu: u16) -> Box<dyn Controller> {
        Box::new(Guided {
            rate: self,
            base: Arc::new(BbrConfig::default()).build(now, mtu),
            start: now,
            acked: 0,
            lost: 0,
            extra: 0,
            hold: now,
        })
    }
}
struct Guided {
    rate: Arc<Rate>,
    base: Box<dyn Controller>,
    start: Instant,
    acked: u64,
    lost: u64,
    extra: u64,
    hold: Instant,
}
impl Controller for Guided {
    fn on_sent(&mut self, now: Instant, bytes: u64, n: u64) {
        self.base.on_sent(now, bytes, n)
    }
    fn on_ack(
        &mut self,
        now: Instant,
        sent: Instant,
        bytes: u64,
        limited: bool,
        rtt: &RttEstimator,
    ) {
        self.base.on_ack(now, sent, bytes, limited, rtt);
        self.acked = self.acked.saturating_add(bytes);
        let delay = rtt.get();
        if delay > rtt.min() + Duration::from_millis(35) {
            self.extra = 0;
            self.hold = now + Duration::from_secs(2);
        }
        if now.duration_since(self.start) < delay.max(Duration::from_millis(250)) {
            return;
        }
        let loss = self.lost as f64 / (self.acked as f64 + self.lost as f64).max(1.);
        let rate = self.rate.0.load(Ordering::Relaxed);
        self.extra = if now < self.hold || loss > 0.15 || rate == 0 {
            0
        } else {
            // At most 15% loss compensation and two times the measured BBR
            // window. The shared application pacer still limits useful bytes.
            let bdp = rate as f64 * delay.as_secs_f64();
            (bdp * 1.25 * (1. + loss).min(1.15)).min(8_388_608.) as u64
        };
        self.start = now;
        self.acked = 0;
        self.lost = 0;
    }
    fn on_end_acks(&mut self, now: Instant, in_flight: u64, limited: bool, largest: Option<u64>) {
        self.base.on_end_acks(now, in_flight, limited, largest)
    }
    fn on_congestion_event(&mut self, now: Instant, sent: Instant, persistent: bool, lost: u64) {
        self.base.on_congestion_event(now, sent, persistent, lost);
        self.lost = self.lost.saturating_add(lost);
        if persistent || lost == 0 {
            self.extra = 0;
            self.hold = now + Duration::from_secs(2);
        }
    }
    fn on_mtu_update(&mut self, mtu: u16) {
        self.base.on_mtu_update(mtu)
    }
    fn window(&self) -> u64 {
        let base = self.base.window();
        base.max(self.extra.min(base.saturating_mul(2)))
    }
    fn initial_window(&self) -> u64 {
        self.base.initial_window()
    }
    fn clone_box(&self) -> Box<dyn Controller> {
        Box::new(Self {
            rate: self.rate.clone(),
            base: self.base.clone_box(),
            start: self.start,
            acked: self.acked,
            lost: self.lost,
            extra: self.extra,
            hold: self.hold,
        })
    }
    fn into_any(self: Box<Self>) -> Box<dyn Any> {
        self
    }
}
