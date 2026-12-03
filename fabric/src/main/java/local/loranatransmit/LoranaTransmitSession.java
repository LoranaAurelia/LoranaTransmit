package local.loranatransmit;

import java.io.*;
import java.net.*;
import java.security.*;
import java.util.*;
import java.util.concurrent.*;
import java.util.function.Consumer;
import static local.loranatransmit.LoranaTransmitLink.*;
import local.loranatransmit.LoranaTransmitLink.LoranaTransmitWire;

/** A single ordered game stream. Only one writer owns game bytes at any time.
 * Keep unacknowledged bytes until the relay commits their absolute offset. */
final class LoranaTransmitSession implements AutoCloseable {
    private static final SecureRandom RANDOM = new SecureRandom();
    private static final int BLOCK = 16352;
    private final LoranaTransmitLink link;
    private final int preference;
    private final long bulk;
    private final byte[] ring, id = new byte[32], token = new byte[32];
    private final ServerSocket listener;
    private final InetSocketAddress address;
    private final ExecutorService tasks = Executors.newVirtualThreadPerTaskExecutor();
    private final LoranaTransmitSample[] samples = {new LoranaTransmitSample(), new LoranaTransmitSample()};
    private volatile boolean closed;
    private volatile Socket local;
    private volatile Consumer<String> report = ignored -> {};
    private volatile String label = "";
    private long base, end, cursor, received, epoch = 1;
    private boolean eof, sentFin, ackFin, remoteFin, ackDue;
    private boolean pong, heartbeat, preparing;
    private int downstream = -1;
    private long highWater, replayed, recoveries, switches;
    private long sampledAt, sampledUp, sampledDown;
    private Map<String,String> displayed;
    private String[] cached = {};

    static String routeText(String value, boolean latency) {
        int suffix = value.indexOf(" · ");
        return latency || suffix < 0 ? value : value.substring(0, suffix);
    }

    private static String sampleText(LoranaTransmitSample sample) {
        return sample.fresh() ? Math.round(sample.rtt) + " ms ±" + Math.round(sample.jitter) : "—";
    }

    private static String delay(int ms) { return ms == 65535 ? "—" : ms + " ms"; }

    // The HUD only samples existing state. Its refresh interval never schedules probes.
    synchronized String[] hud(Map<String,String> settings) {
        long t = now();
        if (displayed == settings && t - sampledAt < Integer.parseInt(settings.get("refresh_ms"))) return cached;
        var lines = new ArrayList<String>();
        lines.add("LoranaTransmit  " + routeText(label, Boolean.parseBoolean(settings.get("show_latency"))));
        if (Boolean.parseBoolean(settings.get("diagnostics"))) {
            lines.add("入口探测  TCP " + sampleText(samples[TCP]) + "  ·  HY2 " + sampleText(samples[HY2]));
            var activeSample = samples[path.reader.kind];
            int middle = downstream == HY2 ? activeSample.metric(14) : downstream == TCP ? activeSample.metric(18) : 65535;
            lines.add("中转 → 落地 " + delay(middle) + "  ·  落地 → 目标 " + delay(activeSample.metric(22)));
            long elapsed = t - sampledAt;
            if (sampledAt != 0 && elapsed > 0) {
                lines.add(String.format(Locale.ROOT, "游戏 ↑%.1f ↓%.1f KiB/s  ·  待确认 %.1f KiB",
                    (end-sampledUp)*1000.0/elapsed/1024, (received-sampledDown)*1000.0/elapsed/1024,
                    (cursor-base)/1024.0));
            }
            if (Boolean.parseBoolean(settings.get("details"))) {
                if (path.reader.kind == TCP) lines.add("TCP 内核丢包与重传不可用，HY2 数值含备用探测");
                lines.add("切线 " + switches + "  ·  恢复 " + recoveries + "  ·  会话补发 " + replayed + " B");
                try { Collections.addAll(lines, link.diagnostics()); }
                catch (RuntimeException unavailable) { lines.add("HY2 统计暂不可用"); }
            }
        }
        sampledAt = t;
        sampledUp = end;
        sampledDown = received;
        displayed = settings;
        return cached = lines.toArray(String[]::new);
    }
    private long lastSwitch, lastBurst, bucket, bytes, retryAfter, lastProgress;
    private LoranaTransmitPath path;

    private static long now() { return System.nanoTime() / 1_000_000; }
    private static void require(boolean condition) throws IOException {
        if (!condition) throw new IOException("Invalid LoranaTransmit stream state");
    }

    private static final class LoranaTransmitSample {
        double rtt, jitter, penalty;
        int count;
        long last;
        byte[] status;
        void observe(long ms, byte[] data) {
            if (count++ == 0) rtt = ms;
            jitter = jitter * .75 + Math.abs(rtt - ms) * .25;
            rtt = rtt * .75 + ms * .25;
            penalty *= .65;
            last = now();
            status = data;
        }
        boolean fresh() { return count > 0 && now() - last < 18000; }
        double score() { return fresh() ? rtt + 2 * jitter + penalty : Double.POSITIVE_INFINITY; }
        int metric(int offset) {
            return fresh() ? ((status[offset] & 255) << 8) | (status[offset+1] & 255) : 65535;
        }
    }

    // The two halves cross independently at an ordered fence. A failure during
    // either half uses ordinary epoch recovery, preserving both byte offsets.
    private static final class LoranaTransmitPath {
        LoranaTransmitWire reader, writer, next;
        long nonce, crossing, lastInput = now(), pingAt, measured, rtt = -1;
        boolean failed;
        LoranaTransmitPath(LoranaTransmitWire w) { reader = writer = w; }
        void stop() {
            failed = true;
            reader.close();
            writer.close();
            if (next != null) next.close();
        }
    }

    LoranaTransmitSession(LoranaTransmitLink link, String mode, int windowKiB, long bulkKiB) throws IOException {
        this.link = link;
        preference = switch (mode) { case "auto" -> -1; case "tcp" -> TCP; case "hy2" -> HY2;
            default -> throw new IOException("Unknown connection mode"); };
        if (windowKiB == 0) windowKiB = 256;
        require(windowKiB >= 32 && windowKiB <= 8192 && bulkKiB >= 0 && bulkKiB <= 4294967295L);
        ring = new byte[windowKiB * 1024];
        bulk = bulkKiB * 1024;
        RANDOM.nextBytes(token);
        listener = new ServerSocket(0, 2, InetAddress.getByName("127.0.0.1"));
        address = (InetSocketAddress)listener.getLocalSocketAddress();
    }

    InetSocketAddress address() { return address; }
    byte[] token() { return token.clone(); }
    boolean isAlive() { return !closed; }
    String label() { return label; }
    void onRoute(Consumer<String> callback) { report = callback; callback.accept(label); }

    private void probe(int kind) {
        while (!closed) {
            try (var w = link.open(kind)) {
                w.out.writeByte(3);
                while (!closed) {
                    w.deadline(3500);
                    long start = now();
                    w.out.writeByte(1);
                    w.out.flush();
                    byte[] status = new byte[24];
                    w.in.readFully(status);
                    w.deadline(0);
                    long pause;
                    synchronized (this) {
                        samples[kind].observe(Math.max(1, now() - start), status);
                        notifyAll();
                        pause = path != null && path.writer.kind == kind ? 3000 : 8000;
                    }
                    Thread.sleep(pause);
                }
            } catch (InterruptedException stop) { return; }
            catch (Exception unavailable) {
                synchronized (this) {
                    samples[kind].penalty = Math.min(1500, samples[kind].penalty + 350);
                    samples[kind].count = 0;
                    notifyAll();
                }
                try { Thread.sleep(4000); } catch (InterruptedException stop) { return; }
            }
        }
    }

    private synchronized int initial() throws InterruptedException {
        long until = now() + 480;
        boolean grace = false;
        while (!closed && now() < until && (!samples[TCP].fresh() || !samples[HY2].fresh())) {
            if (preference >= 0 && samples[preference].fresh()) return preference;
            if (!grace && preference < 0 && (samples[TCP].fresh() || samples[HY2].fresh())) {
                grace = true;
                until = Math.min(until, now() + 85);
            }
            wait(Math.max(1, until - now()));
        }
        if (preference >= 0) return preference;
        return samples[HY2].score() < samples[TCP].score() ? HY2 : TCP;
    }

    void start() throws Exception {
        tasks.submit(() -> probe(TCP));
        tasks.submit(() -> probe(HY2));
        int first = initial();
        Exception error = null;
        for (int kind : new int[]{first, 1-first}) {
            RANDOM.nextBytes(id);
            try {
                attach(kind, false);
                tasks.submit(this::serve);
                return;
            } catch (Exception e) {
                if (error != null) e.addSuppressed(error);
                error = e;
            }
        }
        close();
        throw new IOException("LoranaTransmit 两条线路均未能建立，请检查证书与节点连接", error);
    }

    private void attach(int kind, boolean resume) throws Exception {
        var w = link.open(kind);
        try {
            w.deadline(3500);
            synchronized (this) {
                require(!closed);
                if (resume) epoch++;
                w.out.writeByte(resume ? 2 : 1);
                w.out.write(id);
                w.out.writeLong(epoch);
                w.out.writeLong(received);
                w.out.writeBoolean(remoteFin);
            }
            w.out.flush();
            long ack = w.in.readLong();
            int fin = w.in.readUnsignedByte();
            w.deadline(0);
            synchronized (this) {
                require(!closed);
                acknowledge(ack, fin);
                cursor = base;
                sentFin = ackFin;
                if (resume) recoveries++;
                path = new LoranaTransmitPath(w);
                lastProgress = lastSwitch = now();
                ackDue = heartbeat = true;
                pong = false;
                updateLabel();
            }
        } catch (Exception e) { w.close(); throw e; }
    }

    private void acknowledge(long offset, int fin) throws IOException {
        require(offset >= base && offset <= cursor && fin <= 1 && (!ackFin || fin == 1));
        require(fin == 0 || sentFin && offset == end);
        if (offset > base) lastProgress = now();
        base = offset;
        ackFin = fin == 1;
        notifyAll();
    }

    private Socket accept() throws IOException {
        long until = now() + 8000;
        while (!closed && now() < until) {
            listener.setSoTimeout((int)Math.max(1, until - now()));
            Socket socket = listener.accept();
            try {
                socket.setSoTimeout(600);
                if (MessageDigest.isEqual(token, socket.getInputStream().readNBytes(token.length))) {
                    socket.setSoTimeout(0);
                    socket.setTcpNoDelay(true);
                    return socket;
                }
            } catch (IOException ignored) {}
            closeSocket(socket);
        }
        throw new IOException("Local game connection timed out");
    }

    private void serve() {
        try {
            local = accept();
            listener.close();
            if (closed) return;
            tasks.submit(this::upload);
            while (!closed) {
                LoranaTransmitPath p;
                synchronized (this) { p = path; }
                Future<?> reader = tasks.submit(() -> read(p));
                Future<?> writer = tasks.submit(() -> write(p));
                while (!closed) {
                    synchronized (this) {
                        if (p.failed || closed) break;
                        long t = now();
                        if (t - p.lastInput > 8500 || p.crossing != 0 && t - p.crossing > 4000 ||
                            cursor > base && t - lastProgress > 8500 ||
                            cursor > base && t - lastProgress > 2400 && t - p.lastInput > 2400 && samples[1-p.writer.kind].fresh()) { fail(p); break; }
                        if (p.pingAt == 0 && t - p.measured >= 2000) heartbeat = true;
                        int target = choose(t);
                        if (target >= 0 && !preparing && p.next == null && t >= retryAfter) {
                            preparing = true;
                            tasks.submit(() -> prepare(p, target));
                        }
                        updateLabel();
                        if (heartbeat) notifyAll();
                    }
                    Thread.sleep(150);
                }
                if (closed) return;
                // A local write must finish before advertising its delivery offset.
                reader.get(4, TimeUnit.SECONDS);
                writer.get(4, TimeUnit.SECONDS);
                long until = now() + 17000;
                int next = 1 - p.writer.kind;
                while (!closed) {
                    try { attach(next, true); break; }
                    catch (Exception e) {
                        if (now() >= until) throw e;
                        next = 1 - next;
                        Thread.sleep(150);
                    }
                }
            }
        } catch (Exception e) {
            if (!closed) System.getLogger("LoranaTransmit").log(System.Logger.Level.WARNING, "Game transport ended", e);
        } finally { close(); if (local != null) closeSocket(local); }
    }

    private synchronized void fail(LoranaTransmitPath p) {
        if (!p.failed) {
            samples[p.writer.kind].penalty += 350;
            p.stop();
            notifyAll();
        }
    }

    private void traffic(int n) {
        long t = now();
        if (t - bucket > 140) { bucket = t; bytes = 0; }
        bytes += n;
        if (n > 0 && bulk > 0 && bytes >= bulk) lastBurst = t;
    }

    private int choose(long t) {
        int active = path.writer.kind, other = 1-active;
        var a = samples[active];
        var b = samples[other];
        if (!b.fresh() || eof) return -1;
        if (preference >= 0) return other == preference && t - lastSwitch > 12000 && b.penalty < 100 ? other : -1;
        if (active == TCP && lastBurst != 0 && t - lastBurst < 1800 && t - lastSwitch > 300 &&
            b.score() <= a.score() + 35 && b.penalty < 80) return HY2;
        if (t - lastSwitch < 12000 || b.count < 2) return -1;
        if (active == HY2 && lastBurst != 0 && t - lastBurst < 15000) return -1;
        return b.score() + 18 < a.score() * .85 ? other : -1;
    }

    private void prepare(LoranaTransmitPath p, int kind) {
        LoranaTransmitWire candidate = null;
        try {
            candidate = link.open(kind);
            candidate.deadline(3500);
            long nonce = RANDOM.nextLong();
            candidate.out.writeByte(4);
            candidate.out.write(id);
            candidate.out.writeLong(epoch);
            candidate.out.writeLong(nonce);
            candidate.out.flush();
            require(candidate.in.readLong() == nonce);
            candidate.deadline(0);
            synchronized (this) {
                if (closed || path != p || p.failed || p.next != null) return;
                p.next = candidate;
                p.nonce = nonce;
                p.crossing = now();
                candidate = null;
                notifyAll();
            }
        } catch (Exception ignored) {
            synchronized (this) { retryAfter = now() + 10000; }
        } finally {
            if (candidate != null) candidate.close();
            synchronized (this) { preparing = false; }
        }
    }

    private void upload() {
        try {
            byte[] buf = new byte[BLOCK];
            while (!closed) {
                int n = local.getInputStream().read(buf);
                synchronized (this) {
                    if (n < 0) { eof = true; notifyAll(); return; }
                    while (!closed && end - base + n > ring.length) wait();
                    if (closed) return;
                    int pos = (int)(end % ring.length), first = Math.min(n, ring.length-pos);
                    System.arraycopy(buf, 0, ring, pos, first);
                    System.arraycopy(buf, first, ring, 0, n-first);
                    end += n;
                    traffic(n);
                    notifyAll();
                }
            }
        } catch (Exception e) { close(); }
    }

    private void write(LoranaTransmitPath p) {
        try {
            var bytes = new ByteArrayOutputStream(BLOCK + 64);
            var out = new DataOutputStream(bytes);
            while (true) {
                LoranaTransmitWire w;
                int payload = 0;
                bytes.reset();
                synchronized (this) {
                    while (!closed && !p.failed && !(p.next != null && p.writer != p.next) &&
                           !ackDue && !pong && !heartbeat && cursor == end && !(eof && !sentFin)) wait();
                    if (closed || p.failed) return;
                    w = p.writer;
                    if (p.next != null && w != p.next) {
                        out.writeShort(9); out.writeByte(5); out.writeLong(p.nonce);
                        p.writer = p.next;
                    } else {
                        if (ackDue) {
                            out.writeShort(10); out.writeByte(2); out.writeLong(received); out.writeBoolean(remoteFin);
                            ackDue = false;
                        }
                        if (pong) { out.writeShort(2); out.writeByte(4); out.writeByte(255); pong = false; }
                        if (heartbeat && p.pingAt == 0) {
                            out.writeShort(1); out.writeByte(3); p.pingAt = now();
                        }
                        heartbeat = false;
                        if (cursor < end) {
                            payload = (int)Math.min(BLOCK, end-cursor);
                            out.writeShort(9 + payload); out.writeByte(0); out.writeLong(cursor);
                            int pos = (int)(cursor % ring.length), first = Math.min(payload, ring.length-pos);
                            out.write(ring, pos, first); out.write(ring, 0, payload-first);
                            if (cursor == base) lastProgress = now();
                            replayed += Math.clamp(highWater - cursor, 0L, (long)payload);
                            cursor += payload;
                            highWater = Math.max(highWater, cursor);
                        } else if (eof && !sentFin) {
                            out.writeShort(9); out.writeByte(1); out.writeLong(end); sentFin = true;
                        }
                    }
                }
                w.pace(payload, true);
                bytes.writeTo(w.out);
                w.out.flush();
                synchronized (this) { if (ackFin && remoteFin && !ackDue) { close(); return; } }
            }
        } catch (Exception e) { fail(p); }
    }

    private void read(LoranaTransmitPath p) {
        try {
            byte[] buf = new byte[65535];
            while (true) {
                LoranaTransmitWire w;
                synchronized (this) { if (closed || p.failed) return; w = p.reader; }
                int len = w.in.readUnsignedShort();
                int tag = w.in.readUnsignedByte();
                synchronized (this) { p.lastInput = now(); }
                if (tag == 0 || tag == 1) {
                    require(len >= 9 && (tag == 0 || len == 9));
                    long offset = w.in.readLong();
                    int n = len - 9;
                    require(offset >= 0 && offset <= received && offset <= Long.MAX_VALUE - n);
                    w.in.readFully(buf, 0, n);
                    int skip = (int)Math.min(n, received-offset);
                    if (tag == 1) require(offset == received);
                    if (n > skip) {
                        require(!remoteFin);
                        w.pace(n-skip, false);
                        try { local.getOutputStream().write(buf, skip, n-skip); }
                        catch (IOException e) { close(); return; }
                    }
                    if (tag == 1 && !remoteFin) local.shutdownOutput();
                    synchronized (this) {
                        received += n-skip;
                        traffic(n-skip);
                        remoteFin |= tag == 1;
                        ackDue = true;
                        notifyAll();
                    }
                } else if (tag == 2) {
                    require(len == 10);
                    long offset = w.in.readLong();
                    int fin = w.in.readUnsignedByte();
                    synchronized (this) { acknowledge(offset, fin); }
                } else if (tag == 3) {
                    require(len == 1);
                    synchronized (this) { pong = true; notifyAll(); }
                } else if (tag == 4) {
                    require(len == 2);
                    int kind = w.in.readUnsignedByte();
                    synchronized (this) {
                        downstream = kind;
                        if (p.pingAt != 0) p.rtt = now() - p.pingAt;
                        p.pingAt = 0;
                        p.measured = now();
                    }
                } else if (tag == 5) {
                    require(len == 9);
                    long nonce = w.in.readLong();
                    synchronized (this) {
                        require(p.next != null && p.writer == p.next && nonce == p.nonce);
                        p.reader = p.next;
                        p.next = null;
                        p.crossing = 0;
                        switches++;
                        lastSwitch = now();
                        p.rtt = -1;
                        w.close();
                    }
                } else throw new IOException("Unknown stream frame");
            }
        } catch (Exception e) { fail(p); }
    }

    private void updateLabel() {
        int kind = path.reader.kind;
        String value = LABEL[kind];
        if (downstream == TCP || downstream == HY2) {
            value += " → " + LABEL[downstream];
            int middle = samples[kind].metric(downstream == HY2 ? 14 : 18);
            int target = samples[kind].metric(22);
            if (path.rtt >= 0 && middle != 65535 && target != 65535)
                value += " · " + (path.rtt + middle + target) + " ms";
        }
        if (!value.equals(label)) { label = value; report.accept(value); }
    }

    @Override public synchronized void close() {
        if (closed) return;
        closed = true;
        closeSocket(listener);
        if (local != null) closeSocket(local);
        if (path != null) path.stop();
        notifyAll();
        link.close();
        tasks.shutdownNow();
    }
}
