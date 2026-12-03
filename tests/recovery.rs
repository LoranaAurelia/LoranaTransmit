use hyp_stream::{Ack, Frame, Receiver, Sender};
use std::io::{self, Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::num::NonZeroUsize;
use std::time::Duration;

fn size(n: usize) -> NonZeroUsize {
    NonZeroUsize::new(n).unwrap()
}

fn tcp_pair() -> io::Result<(TcpStream, TcpStream)> {
    let listener = TcpListener::bind(("127.0.0.1", 0))?;
    let client = TcpStream::connect(listener.local_addr()?)?;
    let (server, _) = listener.accept()?;
    for socket in [&client, &server] {
        let timeout = Some(Duration::from_secs(2));
        socket.set_read_timeout(timeout)?;
        socket.set_write_timeout(timeout)?;
    }
    Ok((client, server))
}

#[test]
fn replacement_tcp_path_resumes_on_the_same_target_connection() -> io::Result<()> {
    let (mut downstream, mut target) = tcp_pair()?;
    let mut tx = Sender::new(size(4096));
    let mut rx = Receiver::default();
    let payload: Vec<u8> = (0..=255).cycle().take(4096).collect();
    assert_eq!(tx.enqueue(&payload)?, payload.len());
    tx.finish();

    // Interrupt the first transport mid-write, before any ACK returns.
    {
        let (mut old_tx, mut old_rx) = tcp_pair()?;
        let Some(Frame::Data { offset, bytes }) = tx.next_frame(size(4096)) else {
            panic!("expected initial data");
        };
        old_tx.write_all(&bytes[..913])?;
        old_tx.shutdown(Shutdown::Write)?;
        let mut prefix = Vec::new();
        old_rx.read_to_end(&mut prefix)?;
        rx.deliver(
            0,
            data(offset, &prefix),
            |b| downstream.write(b),
            || unreachable!(),
        )?;
    }

    // The test carries the resume offset directly over the replacement socket.
    let (mut new_tx, mut new_rx) = tcp_pair()?;
    new_rx.write_all(&rx.switch_path(1)?.offset.to_be_bytes())?;
    let mut position = [0; 8];
    new_tx.read_exact(&mut position)?;
    let offset = u64::from_be_bytes(position);
    assert_eq!(offset, 913);
    tx.resume(
        1,
        Ack {
            offset,
            finished: false,
        },
    )?;
    let mut replayed = 0;
    while let Some(frame) = tx.next_frame(size(512)) {
        match frame {
            Frame::Data { offset, bytes } => {
                new_tx.write_all(bytes)?;
                let mut received = vec![0; bytes.len()];
                new_rx.read_exact(&mut received)?;
                replayed += received.len();
                rx.deliver(
                    1,
                    data(offset, &received),
                    |b| downstream.write(b),
                    || unreachable!(),
                )?;
            }
            Frame::Finish { offset } => {
                rx.deliver(
                    1,
                    Frame::Finish { offset },
                    |_| unreachable!(),
                    || downstream.shutdown(Shutdown::Write),
                )?;
            }
        }
        tx.acknowledge(1, rx.ack())?;
    }
    assert!(tx.finished());
    assert_eq!(replayed, payload.len() - 913);
    let mut actual = Vec::new();
    target.read_to_end(&mut actual)?;
    assert_eq!(actual, payload);
    Ok(())
}

fn data(offset: u64, bytes: &[u8]) -> Frame<'_> {
    Frame::Data { offset, bytes }
}

#[test]
fn every_cut_preserves_binary_stream_despite_lost_ack_and_late_frames() {
    let input: Vec<u8> = (0..=255).collect();
    for cut in 0..=input.len() {
        let mut tx = Sender::new(size(256));
        let mut rx = Receiver::default();
        let mut output = Vec::new();
        tx.enqueue(&input).unwrap();
        tx.finish();
        assert_eq!(tx.next_frame(size(256)), Some(data(0, &input)));
        rx.deliver(
            0,
            data(0, &input[..cut]),
            |b| output.write(b),
            || unreachable!(),
        )
        .unwrap();
        // Lose the ACK. The resume handshake carries the receiver's actual offset.
        tx.resume(1, rx.switch_path(1).unwrap()).unwrap();
        rx.deliver(0, data(0, &input), |_| unreachable!(), || unreachable!())
            .unwrap();
        tx.acknowledge(0, Ack::default()).unwrap();
        let mut closes = 0;
        while let Some(frame) = tx.next_frame(size(17)) {
            rx.deliver(
                1,
                frame,
                |b| output.write(b),
                || {
                    closes += 1;
                    Ok(())
                },
            )
            .unwrap();
        }
        // Lose the final ACK and switch once more.
        tx.resume(2, rx.switch_path(2).unwrap()).unwrap();
        assert!(tx.finished());
        assert!(tx.next_frame(size(1)).is_none());
        assert_eq!(closes, 1);
        assert_eq!(output, input, "cut at {cut}");
    }
}

#[test]
fn partial_write_and_half_close_keep_original_target_socket() -> io::Result<()> {
    let (mut proxy, mut target) = tcp_pair()?;
    let writer = proxy.try_clone()?;
    let mut rx = Receiver::default();
    let payload = b"\x00\xff\x81\x80\x01opaque encrypted bytes";
    let mut first = true;
    let error = rx
        .deliver(
            0,
            data(0, payload),
            |b| {
                if first {
                    first = false;
                    proxy.write_all(&b[..3])?;
                    return Ok(3);
                }
                Err(io::ErrorKind::WouldBlock.into())
            },
            || unreachable!(),
        )
        .unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::WouldBlock);
    assert_eq!(rx.switch_path(1)?.offset, 3);
    rx.deliver(
        1,
        data(1, &payload[1..]),
        |b| proxy.write(b),
        || unreachable!(),
    )?;
    let offset = payload.len() as u64;
    let failed = rx.deliver(
        1,
        Frame::Finish { offset },
        |_| unreachable!(),
        || Err(io::ErrorKind::WouldBlock.into()),
    );
    assert!(failed.is_err());
    assert!(!rx.ack().finished);
    rx.deliver(
        1,
        Frame::Finish { offset },
        |_| unreachable!(),
        || writer.shutdown(Shutdown::Write),
    )?;
    rx.deliver(
        1,
        Frame::Finish { offset },
        |_| unreachable!(),
        || unreachable!(),
    )?;
    let mut received = Vec::new();
    target.read_to_end(&mut received)?;
    assert_eq!(received, payload);
    target.write_all(b"reply")?;
    let mut reply = [0; 5];
    proxy.read_exact(&mut reply)?;
    assert_eq!(&reply, b"reply");
    Ok(())
}

#[test]
fn full_window_backpressures_and_reuses_space_across_wraps() {
    let mut tx = Sender::new(size(8));
    let mut rx = Receiver::default();
    let mut out = Vec::new();
    let input: Vec<_> = (0..=255).cycle().take(4096).collect();
    let mut accepted = 0;
    while accepted < input.len() || tx.space() < 8 {
        accepted += tx.enqueue(&input[accepted..]).unwrap();
        if accepted < input.len() {
            assert_eq!(tx.enqueue(b"x").unwrap(), 0);
        }
        let frame = tx.next_frame(size(3)).unwrap();
        rx.deliver(0, frame, |b| out.write(b), || unreachable!())
            .unwrap();
        tx.acknowledge(0, rx.ack()).unwrap();
    }
    assert_eq!(out, input);
}

#[test]
fn invalid_state_cannot_discard_bytes_or_acknowledge_unsent_data() {
    let mut tx = Sender::new(size(8));
    tx.enqueue(b"abc").unwrap();
    tx.next_frame(size(2)).unwrap();
    let ack = |offset, finished| Ack { offset, finished };
    assert!(tx.resume(1, ack(3, false)).is_err());
    assert!(tx.acknowledge(0, ack(2, true)).is_err());
    tx.acknowledge(0, ack(1, false)).unwrap();
    assert!(tx.resume(1, ack(0, false)).is_err());
    tx.resume(1, ack(1, false)).unwrap();
    assert!(tx.acknowledge(1, ack(2, false)).is_err());
    assert_eq!(tx.next_frame(size(8)), Some(data(1, b"bc")));
    tx.finish();
    assert!(tx.enqueue(b"d").is_err());
    assert_eq!(tx.next_frame(size(8)), Some(Frame::Finish { offset: 3 }));
    tx.resume(2, ack(3, false)).unwrap();
    assert_eq!(tx.next_frame(size(8)), Some(Frame::Finish { offset: 3 }));
}

#[test]
fn gaps_future_paths_and_truncation_fail_closed() {
    let mut rx = Receiver::default();
    for (epoch, frame) in [
        (1, data(0, b"x")),
        (0, data(2, b"x")),
        (0, data(u64::MAX, b"x")),
        (0, Frame::Finish { offset: 1 }),
    ] {
        assert!(
            rx.deliver(epoch, frame, |_| unreachable!(), || unreachable!())
                .is_err()
        );
    }
    assert!(
        rx.deliver(0, data(0, b"x"), |_| Ok(0), || unreachable!())
            .is_err()
    );
    assert_eq!(rx.ack(), Ack::default());
    rx.deliver(
        0,
        Frame::Finish { offset: 0 },
        |_| unreachable!(),
        || Ok(()),
    )
    .unwrap();
    assert!(
        rx.deliver(0, data(0, b"x"), |_| unreachable!(), || unreachable!())
            .is_err()
    );
}
