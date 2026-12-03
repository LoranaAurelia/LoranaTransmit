package local.loranatransmit;

import com.google.gson.JsonParser;
import java.io.*;
import java.net.*;
import java.nio.charset.StandardCharsets;
import java.util.*;
import java.util.concurrent.*;
import java.util.regex.Pattern;
import net.minecraft.SharedConstants;
import net.minecraft.client.multiplayer.ServerData;

/** A status advertisement selects the transport. TLS independently authenticates the relay. */
public final class LoranaTransmitDiscovery {
    private static final Pattern MARKER = Pattern.compile(" \\[hyp:([0-9]{1,5})\\]\\z");
    private static final Map<ServerData, LoranaTransmitStatus> rows =
        Collections.synchronizedMap(new WeakHashMap<>());
    private record LoranaTransmitStatus(String address, InetSocketAddress endpoint, boolean supported, long time) {}

    static int latency(String version) {
        var match = MARKER.matcher(version);
        if (!match.find()) return -1;
        int ms = Integer.parseInt(match.group(1));
        return ms <= 65535 ? ms : -1;
    }

    public static int remember(ServerData row, InetSocketAddress endpoint, String version) {
        int ms = latency(version);
        rows.put(row, new LoranaTransmitStatus(row.ip, endpoint, ms >= 0, System.nanoTime()));
        return ms < 0 || ms == 65535 ? 0 : ms;
    }

    private static LoranaTransmitStatus current(ServerData row) {
        if (row == null || (row.state() != ServerData.State.SUCCESSFUL &&
                row.state() != ServerData.State.INCOMPATIBLE)) return null;
        var status = rows.get(row);
        return status != null && status.address.equals(row.ip) ? status : null;
    }

    public static boolean badge(ServerData row) {
        var status = current(row);
        if (status != null) return status.supported;
        return row != null && (row.state() == ServerData.State.SUCCESSFUL || row.state() == ServerData.State.INCOMPATIBLE)
            && row.version != null && latency(row.version.getString()) >= 0;
    }

    static boolean supported(ServerData row, String host, InetSocketAddress endpoint) {
        var status = current(row);
        if (status != null && endpoint.equals(status.endpoint) &&
                System.nanoTime() - status.time < TimeUnit.SECONDS.toNanos(60)) return status.supported;
        return query(host, endpoint);
    }

    private static void writeVarInt(OutputStream out, int n) throws IOException {
        while ((n & ~127) != 0) {
            out.write((n & 127) | 128);
            n >>>= 7;
        }
        out.write(n);
    }

    private static int length(InputStream in, int max) throws IOException {
        int value = 0;
        for (int shift = 0; shift <= 14; shift += 7) {
            int b = in.read();
            if (b < 0) throw new EOFException();
            value |= (b & 127) << shift;
            if (value > max) throw new IOException("Oversized status");
            if (b < 128) return value;
        }
        throw new IOException("Invalid status length");
    }

    // Direct Connect has no list ping. Ask only the exact endpoint selected by vanilla
    // (including SRV), with a hard deadline even when the response trickles in.
    private static boolean query(String host, InetSocketAddress endpoint) {
        try (Socket socket = new Socket()) {
            CompletableFuture.delayedExecutor(1800, TimeUnit.MILLISECONDS).execute(() -> {
                try { socket.close(); } catch (IOException ignored) {}
            });
            socket.connect(endpoint, 1100);
            var handshake = new ByteArrayOutputStream();
            handshake.write(0);
            writeVarInt(handshake, SharedConstants.getCurrentVersion().protocolVersion());
            byte[] name = host.getBytes(StandardCharsets.UTF_8);
            writeVarInt(handshake, name.length);
            handshake.write(name);
            new DataOutputStream(handshake).writeShort(endpoint.getPort());
            handshake.write(1);
            var out = new BufferedOutputStream(socket.getOutputStream());
            writeVarInt(out, handshake.size());
            handshake.writeTo(out);
            out.write(new byte[]{1, 0});
            out.flush();
            var in = new BufferedInputStream(socket.getInputStream());
            int size = length(in, 131076);
            byte[] packet = in.readNBytes(size);
            if (packet.length != size) return false;
            var body = new ByteArrayInputStream(packet);
            if (body.read() != 0 || length(body, 131068) != body.available()) return false;
            var json = JsonParser.parseString(new String(body.readAllBytes(), StandardCharsets.UTF_8)).getAsJsonObject();
            var version = json.getAsJsonObject("version");
            return version != null && version.has("name") && latency(version.get("name").getAsString()) >= 0;
        } catch (IOException | RuntimeException ignored) {
            return false;
        }
    }
}
