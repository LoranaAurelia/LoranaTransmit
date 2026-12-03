package local.loranatransmit;

import java.time.Instant;
import java.util.*;
import tech.kwik.core.Statistics;
import tech.kwik.core.frame.StreamFrame;
import tech.kwik.core.log.NullLogger;
import tech.kwik.core.packet.QuicPacket;

/** Count only offsets and lengths in Kwik's local send callback. Never log payloads.
 * New stream data leaves in order. Overlap with an earlier send estimates retransmitted
 * STREAM bytes, including probe retransmissions. Bounded slots limit memory after reconnects. */
final class LoranaTransmitMetrics extends NullLogger {
    private final int[] ids = new int[64];
    private final long[] ends = new long[64];
    private long sent, repeated;
    LoranaTransmitMetrics() { Arrays.fill(ids, -1); }

    @Override public synchronized void sent(Instant time, List<QuicPacket> packets) {
        for (int i = 0; i < packets.size(); i++) count(packets.get(i));
    }
    @Override public synchronized void sent(Instant time, QuicPacket packet) { count(packet); }

    private void count(QuicPacket packet) {
        var frames = packet.getFrames();
        for (int i = 0; i < frames.size(); i++) {
            if (frames.get(i) instanceof StreamFrame stream)
                stream(stream.getStreamId(), stream.getOffset(), stream.getLength());
        }
    }

    void stream(int id, long offset, int length) {
        if (length <= 0) return;
        int slot = (id ^ (id >>> 2)) & 63;
        if (ids[slot] != id) {
            ids[slot] = id;
            ends[slot] = 0;
        }
        sent += length;
        repeated += Math.clamp(ends[slot] - offset, 0L, (long)length);
        ends[slot] = Math.max(ends[slot], offset + length);
    }

    static String percent(long part, long total) {
        return total <= 0 ? "—" : String.format(Locale.ROOT, "%.2f%%", 100.0 * part / total);
    }

    synchronized String retransmission() { return percent(repeated, sent); }

    String[] lines(Statistics s, long sendLimit, long receiveLimit) {
        return new String[]{
            "HY2 上行丢包 " + percent(s.lostPackets(), s.packetsSent()) + " (" + s.lostPackets() + "/" + s.packetsSent()
                + ")  ·  重传约 " + retransmission(),
            "QUIC RTT " + s.latestRtt() + " ms  ·  平滑 " + s.smoothedRtt() + " ms  ·  波动 " + s.rttVar() + " ms",
            "HY2 已发 " + s.bytesSent()/1024 + " KiB  ·  预算 ↑" + limit(sendLimit) + " ↓" + limit(receiveLimit)
        };
    }
    private static String limit(long bytes) { return bytes == 0 ? "不限" : bytes / 125 + " kbps"; }
}
