//! Decimal kilobits per second on the reliable HY2 payload. QUIC itself
//! accounts for packet loss and congestion. Reservations are shared by streams.
use serde::Deserialize;
use std::{
    future::Future,
    io,
    pin::Pin,
    sync::{Arc, Mutex},
    task::{Context, Poll},
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncWrite, ReadBuf},
    time::{Instant, Sleep, sleep_until},
};

#[derive(Clone, Copy, Default, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct Budget {
    pub rate_guided: bool,
    pub bulk_kib: Option<u32>,
    pub window_kib: u32,
    pub send_kbps: u32,
    pub receive_kbps: u32,
    pub peer_send_kbps: u32,
    pub peer_receive_kbps: u32,
    pub burst_kib: u32,
}
fn min_limit(a: u64, b: u64) -> u64 {
    match (a, b) {
        (0, n) | (n, 0) => n,
        _ => a.min(b),
    }
}
impl Budget {
    pub fn window(self) -> usize {
        if self.window_kib == 0 {
            256 * 1024
        } else {
            self.window_kib.clamp(32, 8192) as usize * 1024
        }
    }
    pub fn inbound(self) -> Limiter {
        Limiter::new(self.receive_kbps as u64 * 125, self.burst_kib)
    }
    pub fn inbound_peer(self) -> Limiter {
        Limiter::new(self.peer_receive_kbps as u64 * 125, self.burst_kib)
    }
    pub fn advertised(self) -> u64 {
        min_limit(self.receive_kbps as u64, self.peer_receive_kbps as u64) * 125
    }
    pub fn negotiated(self, remote: u64) -> u64 {
        min_limit(
            self.send_kbps as u64 * 125,
            min_limit(self.peer_send_kbps as u64 * 125, remote),
        )
    }
    pub fn aggregate(self) -> Limiter {
        Limiter::new(self.send_kbps as u64 * 125, self.burst_kib)
    }
    pub fn peer(self, remote: u64) -> Limiter {
        Limiter::new(
            min_limit(self.peer_send_kbps as u64 * 125, remote),
            self.burst_kib,
        )
    }
}
#[derive(Clone)]
pub struct Limiter(Arc<Mutex<Option<Bucket>>>);
struct Bucket {
    rate: f64,
    burst: f64,
    credit: f64,
    last: Instant,
}
impl Bucket {
    fn new(rate: u64, burst: u32) -> Option<Self> {
        if rate == 0 {
            return None;
        }
        let burst = if burst == 0 {
            (rate as f64 * 0.1).clamp(16384., 1048576.)
        } else {
            burst as f64 * 1024.
        };
        Some(Self {
            rate: rate as f64,
            burst,
            credit: burst,
            last: Instant::now(),
        })
    }
    fn refill(&mut self, now: Instant) {
        self.credit = (self.credit
            + now.saturating_duration_since(self.last).as_secs_f64() * self.rate)
            .min(self.burst);
        self.last = self.last.max(now);
    }
}
impl Limiter {
    fn new(rate: u64, burst: u32) -> Self {
        Self(Arc::new(Mutex::new(Bucket::new(rate, burst))))
    }
    // Old and new streams share the same aggregate. Apply changes only once
    // the replacement configuration has been accepted, preserving any debt.
    pub(crate) fn configure(&self, kbps: u32, burst: u32) {
        let mut current = self.0.lock().unwrap();
        let mut next = Bucket::new(kbps as u64 * 125, burst);
        if let (Some(old), Some(new)) = (current.as_mut(), next.as_mut()) {
            if old.rate == new.rate && old.burst == new.burst {
                return;
            }
            old.refill(new.last);
            new.credit = old.credit.min(new.burst);
            new.last = old.last;
        }
        *current = next;
    }
    fn reserve(&self, n: usize, now: Instant) -> Instant {
        let mut guard = self.0.lock().unwrap();
        let Some(b) = guard.as_mut() else { return now };
        b.refill(now);
        b.credit -= n as f64;
        b.last + Duration::from_secs_f64((-b.credit / b.rate).max(0.))
    }
}
/// Apply backpressure to QUIC flow control after consuming each read.
pub struct Inbound {
    stream: quinn::RecvStream,
    total: Limiter,
    peer: Limiter,
    wait: Option<Pin<Box<Sleep>>>,
}
impl Inbound {
    pub fn new(stream: quinn::RecvStream, total: Limiter, peer: Limiter) -> Self {
        Self {
            stream,
            total,
            peer,
            wait: None,
        }
    }
}
impl AsyncRead for Inbound {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        if let Some(wait) = &mut self.wait {
            std::task::ready!(wait.as_mut().poll(cx));
            self.wait = None;
        }
        let before = buf.filled().len();
        std::task::ready!(Pin::new(&mut self.stream).poll_read(cx, buf))?;
        let n = buf.filled().len() - before;
        if n > 0 {
            let now = Instant::now();
            let deadline = self.total.reserve(n, now).max(self.peer.reserve(n, now));
            if deadline > now {
                self.wait = Some(Box::pin(sleep_until(deadline)));
            }
        }
        Poll::Ready(Ok(()))
    }
}
pub struct Paced {
    stream: quinn::SendStream,
    total: Limiter,
    peer: Limiter,
    wait: Option<Pin<Box<Sleep>>>,
    reserved: usize,
}
impl Paced {
    pub fn new(stream: quinn::SendStream, total: Limiter, peer: Limiter) -> Self {
        Self {
            stream,
            total,
            peer,
            wait: None,
            reserved: 0,
        }
    }
}
impl AsyncWrite for Paced {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        if buf.is_empty() {
            return Poll::Ready(Ok(0));
        }
        if self.reserved == 0 {
            self.reserved = buf.len().min(4096);
            let now = Instant::now();
            let deadline = self
                .total
                .reserve(self.reserved, now)
                .max(self.peer.reserve(self.reserved, now));
            if deadline > now {
                self.wait = Some(Box::pin(sleep_until(deadline)))
            }
        }
        if let Some(wait) = &mut self.wait {
            std::task::ready!(wait.as_mut().poll(cx));
            self.wait = None;
        }
        let n = self.reserved.min(buf.len());
        let written = std::task::ready!(AsyncWrite::poll_write(
            Pin::new(&mut self.stream),
            cx,
            &buf[..n]
        ))?;
        self.reserved -= written;
        Poll::Ready(Ok(written))
    }
    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.stream).poll_flush(cx)
    }
    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.stream).poll_shutdown(cx)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reload_preserves_shared_credit_and_changes_rate_for_existing_streams() {
        let total = Limiter::new(125000, 1);
        let old = total.clone();
        let now = Instant::now() + Duration::from_secs(1);
        assert_eq!(old.reserve(1024, now), now);
        total.configure(1000, 1);
        assert_eq!(total.reserve(12500, now) - now, Duration::from_millis(100));
        total.configure(2000, 1);
        assert_eq!(old.reserve(12500, now) - now, Duration::from_millis(100));
        total.configure(0, 0);
        assert_eq!(old.reserve(1000000, now), now);
    }
    #[test]
    fn shared_budget_and_burst() {
        let b = Budget {
            send_kbps: 1000,
            receive_kbps: 2000,
            peer_receive_kbps: 1500,
            burst_kib: 1,
            ..Default::default()
        };
        assert_eq!(b.advertised(), 187500);
        let total = b.aggregate();
        let peer = b.peer(62500);
        let now = Instant::now();
        assert_eq!(total.reserve(1024, now), now);
        assert_eq!(
            total.clone().reserve(12500, now) - now,
            Duration::from_millis(100)
        );
        assert_eq!(peer.reserve(7274, now) - now, Duration::from_millis(100));
    }
}
