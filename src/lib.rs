//! One direction of an authenticated, resumable byte stream.
//! Each session owns two directions. The caller serializes path changes,
//! binds frames to the session, and keeps the same downstream socket alive.

use std::collections::VecDeque;
use std::io;
use std::num::NonZeroUsize;

mod access;
pub mod budget;
mod markup;
pub mod minecraft;
pub mod node;
mod paired;
pub mod quality;
mod rate;
mod report;
pub mod session;
mod traffic;
pub mod transport;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Ack {
    pub offset: u64,
    pub finished: bool,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Frame<'a> {
    Data { offset: u64, bytes: &'a [u8] },
    Finish { offset: u64 },
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

/// Retains only unacknowledged bytes. Stop reading upstream when space is zero.
pub struct Sender {
    pending: VecDeque<u8>,
    limit: NonZeroUsize,
    epoch: u64,
    ack: Ack,
    cursor: u64,
    closing: bool,
    finish_sent: bool,
}

impl Sender {
    pub fn new(limit: NonZeroUsize) -> Self {
        Self {
            pending: VecDeque::new(),
            limit,
            epoch: 0,
            ack: Ack::default(),
            cursor: 0,
            closing: false,
            finish_sent: false,
        }
    }

    pub fn space(&self) -> usize {
        if self.closing {
            return 0;
        }
        self.limit.get() - self.pending.len()
    }

    /// Accepts a prefix. The caller retains any remainder until space opens.
    pub fn enqueue(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if self.closing {
            return Err(invalid("data after local EOF"));
        }
        let count = bytes.len().min(self.space());
        let buffered = self.pending.len() + count;
        self.ack
            .offset
            .checked_add(buffered as u64)
            .ok_or_else(|| invalid("stream offset overflow"))?;
        self.pending.extend(&bytes[..count]);
        Ok(count)
    }

    pub fn finish(&mut self) {
        self.closing = true;
    }

    /// Offer each range once per path. A failed transport must resume before
    /// sending more. The borrowed bytes remain buffered until acknowledged.
    pub fn next_frame(&mut self, max_bytes: NonZeroUsize) -> Option<Frame<'_>> {
        let skip = (self.cursor - self.ack.offset) as usize;
        if skip < self.pending.len() {
            let (first, second) = self.pending.as_slices();
            let available = if skip < first.len() {
                &first[skip..]
            } else {
                &second[skip - first.len()..]
            };
            let bytes = &available[..available.len().min(max_bytes.get())];
            let offset = self.cursor;
            self.cursor += bytes.len() as u64;
            return Some(Frame::Data { offset, bytes });
        }
        if self.closing && !self.finish_sent && !self.ack.finished {
            self.finish_sent = true;
            return Some(Frame::Finish {
                offset: self.cursor,
            });
        }
        None
    }

    pub fn acknowledge(&mut self, epoch: u64, ack: Ack) -> io::Result<()> {
        if epoch < self.epoch {
            return Ok(());
        }
        if epoch != self.epoch {
            return Err(invalid("uncommitted path"));
        }
        self.apply_ack(ack)
    }

    fn apply_ack(&mut self, ack: Ack) -> io::Result<()> {
        if ack.offset < self.ack.offset || ack.offset > self.cursor {
            return Err(invalid("ack outside recoverable range"));
        }
        if self.ack.finished && !ack.finished {
            return Err(invalid("peer lost EOF"));
        }
        if ack.finished && (!self.finish_sent || ack.offset != self.cursor) {
            return Err(invalid("premature EOF acknowledgement"));
        }
        let count = (ack.offset - self.ack.offset) as usize;
        self.pending.drain(..count);
        self.ack = ack;
        Ok(())
    }

    /// Called after the peer has fenced its old path and reported its offset.
    pub fn resume(&mut self, epoch: u64, peer: Ack) -> io::Result<()> {
        if epoch <= self.epoch {
            return Err(invalid("path generation must increase"));
        }
        self.apply_ack(peer)?;
        self.epoch = epoch;
        self.cursor = peer.offset;
        self.finish_sent = peer.finished;
        Ok(())
    }

    pub fn finished(&self) -> bool {
        self.ack.finished
    }

    pub(crate) fn in_flight(&self) -> bool {
        self.cursor > self.ack.offset || (self.finish_sent && !self.ack.finished)
    }

    pub(crate) fn ready(&self) -> bool {
        self.cursor - self.ack.offset < self.pending.len() as u64
            || (self.closing && !self.finish_sent)
    }
}

#[derive(Default)]
pub struct Receiver {
    epoch: u64,
    delivered: Ack,
}

impl Receiver {
    pub fn ack(&self) -> Ack {
        self.delivered
    }

    /// Fence late frames before reporting the exact resume position.
    pub fn switch_path(&mut self, epoch: u64) -> io::Result<Ack> {
        if epoch <= self.epoch {
            return Err(invalid("path generation must increase"));
        }
        self.epoch = epoch;
        Ok(self.delivered)
    }

    /// The callbacks operate on the same downstream byte stream throughout.
    /// On WouldBlock, retain the frame and retry. A successful partial write
    /// advances the offset immediately, even if the next write fails.
    pub fn deliver(
        &mut self,
        epoch: u64,
        frame: Frame<'_>,
        mut write: impl FnMut(&[u8]) -> io::Result<usize>,
        finish: impl FnOnce() -> io::Result<()>,
    ) -> io::Result<()> {
        if epoch < self.epoch {
            return Ok(());
        }
        if epoch != self.epoch {
            return Err(invalid("uncommitted path"));
        }
        match frame {
            Frame::Finish { offset } => {
                if offset != self.delivered.offset {
                    return Err(invalid("EOF at wrong offset"));
                }
                if !self.delivered.finished {
                    finish()?;
                    self.delivered.finished = true;
                }
            }
            Frame::Data { offset, bytes } => {
                let end = offset
                    .checked_add(bytes.len() as u64)
                    .ok_or_else(|| invalid("stream offset overflow"))?;
                if offset > self.delivered.offset {
                    return Err(invalid("gap in ordered stream"));
                }
                if end <= self.delivered.offset {
                    return Ok(());
                }
                if self.delivered.finished {
                    return Err(invalid("data after peer EOF"));
                }
                let mut remaining = &bytes[(self.delivered.offset - offset) as usize..];
                while !remaining.is_empty() {
                    let written = write(remaining)?;
                    if written == 0 {
                        return Err(io::ErrorKind::WriteZero.into());
                    }
                    remaining = remaining
                        .get(written..)
                        .ok_or_else(|| invalid("writer exceeded supplied buffer"))?;
                    self.delivered.offset += written as u64;
                }
            }
        }
        Ok(())
    }
}
