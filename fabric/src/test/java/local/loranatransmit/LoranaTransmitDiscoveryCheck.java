package local.loranatransmit;

import io.netty.buffer.ByteBuf;
import io.netty.buffer.ByteBufUtil;
import java.io.*;
import java.net.*;
import java.nio.charset.StandardCharsets;
import java.util.Arrays;
import java.util.concurrent.CompletableFuture;
import net.minecraft.client.multiplayer.ServerData;

final class LoranaTransmitDiscoveryCheck {
    private static void require(boolean ok) {
        if (!ok) throw new AssertionError("Discovery check failed");
    }

    static void verify(int protocol) throws Exception {
        var row = new ServerData("LoranaTransmit_广州", "play.test", ServerData.Type.OTHER);
        var address = new InetSocketAddress("127.0.0.1", 31042);
        row.setState(ServerData.State.SUCCESSFUL);
        require(LoranaTransmitDiscovery.remember(row, address, "Node [hyp:42]") == 42);
        require(LoranaTransmitDiscovery.supported(row, "play.test", address));
        require(LoranaTransmitDiscovery.remember(row, address, "Node [hyp:65535]") == 0);
        require(LoranaTransmitDiscovery.badge(row));
        var copied = new ServerData("Copy", "play.test", ServerData.Type.OTHER);
        copied.setState(ServerData.State.SUCCESSFUL);
        copied.version = net.minecraft.network.chat.Component.literal("Relay [hyp:35]");
        require(LoranaTransmitDiscovery.badge(copied));
        row.setState(ServerData.State.UNREACHABLE);
        require(!LoranaTransmitDiscovery.badge(row));
        row.setState(ServerData.State.SUCCESSFUL);
        row.ip = "other.test";
        require(!LoranaTransmitDiscovery.badge(row));
        row.ip = "play.test";
        for (String invalid : new String[]{"Vanilla", "LoranaTransmit_广州", "x [hyp:65536]", "x [hyp:-1]", "x [hyp:4]!"}) {
            LoranaTransmitDiscovery.remember(row, address, invalid);
            require(!LoranaTransmitDiscovery.badge(row));
        }
        for (boolean enhanced : new boolean[]{true, false}) {
            try (ServerSocket server = new ServerSocket(0, 1, InetAddress.getByName("127.0.0.1"))) {
                server.setSoTimeout(3000);
                var done = new CompletableFuture<Void>();
                Thread.startVirtualThread(() -> {
                    try (Socket s = server.accept()) {
                        s.setSoTimeout(2000);
                        var in = new DataInputStream(s.getInputStream());
                        require(in.readUnsignedByte() == 16 && in.read() == 0);
                        require(in.read() == ((protocol & 127) | 128) && in.read() == (protocol >>> 7));
                        require(in.read() == 9 && "play.test".equals(new String(in.readNBytes(9), StandardCharsets.UTF_8)));
                        require(in.readUnsignedShort() == server.getLocalPort());
                        require(in.read() == 1 && in.read() == 1 && in.read() == 0);
                        String name = enhanced ? "Node [hyp:0]" : "Vanilla";
                        byte[] json = ("{\"version\":{\"name\":\"" + name + "\"}}").getBytes(StandardCharsets.UTF_8);
                        var out = s.getOutputStream();
                        out.write(new byte[]{(byte)(json.length + 2), 0, (byte)json.length});
                        out.write(json);
                        done.complete(null);
                    } catch (Throwable e) { done.completeExceptionally(e); }
                });
                var resolved = (InetSocketAddress)server.getLocalSocketAddress();
                // Changed SRV destination must bypass the negative list cache.
                if (enhanced) require(LoranaTransmitDiscovery.supported(row, "play.test", resolved));
                else require(LoranaTransmit.prepare("play.test", null, resolved) == null);
                done.get();
            }
        }
        System.out.println("Verified badge, refresh, ordinary Direct Connect and resolved SRV port");
    }

    static void live(ByteBuf handshake, ByteBuf login) throws Exception {
        String port = System.getenv("LORANA_TEST_PORT");
        if (port == null) return;
        var endpoint = new InetSocketAddress("127.0.0.1", Integer.parseInt(port));
        var pending = LoranaTransmit.prepare("play.test", null, endpoint);
        require(pending != null);
        try (Socket socket = new Socket()) {
            socket.connect(pending.loop(), 2000);
            socket.setSoTimeout(8000);
            var out = socket.getOutputStream();
            out.write(pending.token());
            for (ByteBuf packet : new ByteBuf[]{handshake, login}) {
                out.write(packet.readableBytes());
                out.write(ByteBufUtil.getBytes(packet));
            }
            byte[] data = new byte[65536];
            new java.util.Random(1).nextBytes(data);
            out.write(data);
            require(Arrays.equals(data, socket.getInputStream().readNBytes(data.length)));
            System.out.println("Verified live automatic Java transport, authenticated relay, login and echo");
        } finally { pending.cancel(); }
    }
}
