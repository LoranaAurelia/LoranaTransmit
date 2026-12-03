package local.loranatransmit;

import java.io.*;
import java.net.*;
import java.net.http.*;
import java.nio.charset.StandardCharsets;
import java.nio.file.*;
import java.security.*;
import java.security.cert.CertificateFactory;
import java.security.cert.X509Certificate;
import java.time.Duration;
import java.util.*;
import java.util.concurrent.*;
import javax.net.ssl.*;
import tech.kwik.core.*;
import tech.kwik.flupke.impl.Http3ClientConnectionImpl;

/** TLS and HY2 terminate in Java. Both dial the address selected by Minecraft. */
final class LoranaTransmitLink implements AutoCloseable {
    static final int TCP = 0, HY2 = 1;
    static final String[] LABEL = {"TCP", "HY2"};
    static final ScheduledExecutorService CLOCK = Executors.newSingleThreadScheduledExecutor(
        Thread.ofPlatform().daemon().name("LoranaTransmit deadlines").factory());
    private static final String KEY = "hyp-public-v1";
    private static final byte[] SERVICE = "game.invalid:25565".getBytes(StandardCharsets.US_ASCII);
    private final InetSocketAddress endpoint;
    private final List<LoranaTransmitIdentity> identities = new ArrayList<>();
    private final ExecutorService http = Executors.newVirtualThreadPerTaskExecutor();
    private final Set<LoranaTransmitWire> wires = ConcurrentHashMap.newKeySet();
    private final long receive, send, burst;
    private final LoranaTransmitRate incoming;
    private volatile LoranaTransmitRate outgoing;
    private volatile QuicClientConnection quic;
    private volatile LoranaTransmitMetrics metrics;

    String[] diagnostics() {
        var conn = quic;
        var counters = metrics;
        if (conn == null || counters == null || !conn.isConnected()) return new String[]{"HY2 暂无连接统计"};
        return counters.lines(conn.getStats(), outgoing.rate, receive);
    }
    private volatile boolean closed;
    private volatile LoranaTransmitIdentity preferred;

    private record LoranaTransmitIdentity(String name, X509TrustManager trust, X509Certificate pin) {
        void check(X509Certificate leaf) throws GeneralSecurityException {
            leaf.checkValidity();
            if (pin != null && !pin.equals(leaf)) throw new GeneralSecurityException("Wrong paired relay certificate");
        }
    }

    // Token bucket shared by all streams in one direction. Only HY2 is paced.
    private static final class LoranaTransmitRate {
        final long rate, capacity;
        double credit;
        long last = System.nanoTime();
        LoranaTransmitRate(long rate, long burst) {
            this.rate = rate;
            capacity = burst == 0 ? Math.clamp(rate / 10, 16384L, 1048576L) : burst;
            credit = capacity;
        }
        synchronized void take(int n) throws IOException {
            if (rate == 0 || n <= 0) return;
            long now = System.nanoTime();
            credit = Math.min(capacity, credit + (now - last) * (double)rate / 1e9) - n;
            last = now;
            if (credit < 0) {
                try { TimeUnit.NANOSECONDS.sleep((long)(-credit * 1e9 / rate)); }
                catch (InterruptedException e) { throw new InterruptedIOException(); }
            }
        }
    }

    LoranaTransmitLink(InetSocketAddress endpoint, String host, Path cert, boolean paired,
                       long sendKbps, long receiveKbps, long burstKib) throws Exception {
        this.endpoint = endpoint;
        for (long value : new long[]{sendKbps, receiveKbps, burstKib})
            if (value < 0 || value > 4294967295L) throw new IOException("Invalid HY2 bandwidth budget");
        send = sendKbps * 125;
        receive = receiveKbps * 125;
        burst = burstKib * 1024;
        incoming = new LoranaTransmitRate(receive, burst);
        if (paired) {
            try (InputStream in = getClass().getResourceAsStream("/trust/relay-public.pem")) {
                if (in != null) identities.add(identity("relay.hyp.test", in, true));
            }
        }
        try (InputStream in = cert == null ? null : Files.newInputStream(cert)) {
            identities.add(identity(host, in, false));
        }
    }

    private static LoranaTransmitIdentity identity(String host, InputStream pem, boolean pin) throws Exception {
        KeyStore roots = null;
        X509Certificate leaf = null;
        if (pem != null) {
            roots = KeyStore.getInstance(KeyStore.getDefaultType());
            roots.load(null, null);
            for (var cert : CertificateFactory.getInstance("X.509").generateCertificates(pem)) {
                leaf = (X509Certificate)cert;
                roots.setCertificateEntry("relay-" + roots.size(), leaf);
            }
            if (roots.size() == 0 || pin && roots.size() != 1) throw new IOException("Invalid relay certificate file");
        }
        var factory = TrustManagerFactory.getInstance(TrustManagerFactory.getDefaultAlgorithm());
        factory.init(roots);
        return new LoranaTransmitIdentity(host, (X509TrustManager)factory.getTrustManagers()[0], pin ? leaf : null);
    }

    final class LoranaTransmitWire implements AutoCloseable {
        final int kind;
        final DataInputStream in;
        final DataOutputStream out;
        private final Runnable closer;
        private ScheduledFuture<?> timeout;
        private boolean ended;
        LoranaTransmitWire(int kind, InputStream input, OutputStream output, Runnable closer) {
            this.kind = kind;
            this.closer = closer;
            in = new DataInputStream(new BufferedInputStream(input, 16384));
            out = new DataOutputStream(new BufferedOutputStream(output, 16384));
            wires.add(this);
        }
        synchronized void deadline(int millis) {
            if (timeout != null) timeout.cancel(false);
            if (!ended && millis > 0) timeout = CLOCK.schedule(this::close, millis, TimeUnit.MILLISECONDS);
        }
        void pace(int n, boolean upload) throws IOException {
            if (kind == HY2) (upload ? outgoing : incoming).take(n);
        }
        @Override public synchronized void close() {
            if (ended) return;
            ended = true;
            wires.remove(this);
            if (timeout != null) timeout.cancel(false);
            Thread.startVirtualThread(closer);
        }
    }

    LoranaTransmitWire open(int kind) throws Exception {
        if (closed) throw new IOException("Link closed");
        var choices = preferred == null ? identities : List.of(preferred);
        Exception last = null;
        for (var identity : choices) {
            try {
                var wire = kind == TCP ? tcp(identity) : hy2(identity);
                if (closed) { wire.close(); throw new IOException("Link closed"); }
                preferred = identity;
                return wire;
            } catch (Exception failure) { last = failure; }
        }
        throw last;
    }

    private LoranaTransmitWire tcp(LoranaTransmitIdentity id) throws Exception {
        SSLContext context = SSLContext.getInstance("TLSv1.3");
        context.init(null, new TrustManager[]{id.trust}, null);
        Socket raw = new Socket();
        try {
            raw.setTcpNoDelay(true);
            raw.setKeepAlive(true);
            raw.connect(endpoint, 2200);
            raw.setSoTimeout(3000);
            var tls = (SSLSocket)context.getSocketFactory().createSocket(raw, id.name, endpoint.getPort(), true);
            var params = tls.getSSLParameters();
            params.setEndpointIdentificationAlgorithm("HTTPS");
            params.setProtocols(new String[]{"TLSv1.3"});
            params.setApplicationProtocols(new String[]{"hyp-game/1"});
            tls.setSSLParameters(params);
            tls.startHandshake();
            id.check((X509Certificate)tls.getSession().getPeerCertificates()[0]);
            if (!"hyp-game/1".equals(tls.getApplicationProtocol())) throw new IOException("Wrong relay ALPN");
            raw.setSoTimeout(0);
            var wire = new LoranaTransmitWire(TCP, tls.getInputStream(), tls.getOutputStream(), () -> closeSocket(raw));
            wire.out.writeByte(KEY.length());
            wire.out.writeBytes(KEY);
            return wire;
        } catch (Exception e) { closeSocket(raw); throw e; }
    }

    static void closeSocket(Closeable socket) {
        try { socket.close(); } catch (IOException ignored) {}
    }

    private synchronized QuicClientConnection pool(LoranaTransmitIdentity id) throws Exception {
        if (closed) throw new IOException("Link closed");
        if (quic != null && quic.isConnected()) return quic;
        var counters = new LoranaTransmitMetrics();
        var builder = QuicClientConnection.newBuilder().logger(counters).host(id.name).port(endpoint.getPort())
            .proxy(endpoint.getAddress().getHostAddress()).applicationProtocol("h3")
            .customTrustManager(id.trust).connectTimeout(Duration.ofMillis(2500))
            .maxIdleTimeout(Duration.ofSeconds(45)).maxOpenPeerInitiatedUnidirectionalStreams(8)
            .maxOpenPeerInitiatedBidirectionalStreams(0).defaultStreamReceiveBufferSize(524288L);
        if (endpoint.getAddress() instanceof Inet6Address) builder.preferIPv6(); else builder.preferIPv4();
        var conn = builder.build();
        var timeout = CLOCK.schedule(() -> Thread.startVirtualThread(conn::close), 5, TimeUnit.SECONDS);
        try {
            var h3 = new Http3ClientConnectionImpl(conn, false, http);
            h3.connect();
            id.check(conn.getServerCertificateChain().getFirst());
            var request = HttpRequest.newBuilder(URI.create("https://hysteria/auth"))
                .header("hysteria-auth", KEY).header("hysteria-cc-rx", Long.toString(receive))
                .POST(HttpRequest.BodyPublishers.noBody()).build();
            var response = h3.send(request, HttpResponse.BodyHandlers.discarding());
            if (response.statusCode() != 233 || closed) throw new IOException("HY2 authentication failed");
            long remote = response.headers().firstValueAsLong("hysteria-cc-rx").orElse(0);
            long rate = remote <= 0 ? send : send == 0 ? remote : Math.min(send, remote);
            outgoing = new LoranaTransmitRate(rate, burst);
            metrics = counters;
            quic = conn;
            return conn;
        } catch (Exception e) { conn.close(); throw e; }
        finally { timeout.cancel(false); }
    }

    private LoranaTransmitWire hy2(LoranaTransmitIdentity id) throws Exception {
        var conn = pool(id);
        var stream = conn.createStream(true);
        var w = new LoranaTransmitWire(HY2, stream.getInputStream(), stream.getOutputStream(), () -> {
            try { stream.closeInput(0); } finally { stream.resetStream(0); }
        });
        w.deadline(3500);
        try {
            w.out.writeShort(0x4401);
            w.out.writeByte(SERVICE.length);
            w.out.write(SERVICE);
            w.out.writeByte(0);
            w.out.flush();
            if (w.in.readUnsignedByte() != 0) throw new IOException("HY2 stream rejected");
            for (int i = 0; i < 2; i++) {
                int first = w.in.readUnsignedByte();
                int size = first & 63;
                if (first >= 128) throw new IOException("Oversized HY2 field");
                if (first >= 64) size = size * 256 + w.in.readUnsignedByte();
                if (size > 4096) throw new IOException("Oversized HY2 field");
                w.in.skipNBytes(size);
            }
            w.deadline(0);
            return w;
        } catch (Exception e) { w.close(); throw e; }
    }

    @Override public void close() {
        closed = true;
        for (var w : wires) w.close();
        Thread.startVirtualThread(() -> {
            synchronized (this) { if (quic != null) quic.close(); }
            http.shutdownNow();
        });
    }
}
