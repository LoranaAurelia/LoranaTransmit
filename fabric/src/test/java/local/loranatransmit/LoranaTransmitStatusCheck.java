package local.loranatransmit;

import com.google.gson.JsonParser;
import com.mojang.serialization.JsonOps;
import io.netty.buffer.ByteBuf;
import io.netty.buffer.ByteBufUtil;
import io.netty.buffer.Unpooled;
import java.util.UUID;
import net.minecraft.SharedConstants;
import net.minecraft.network.protocol.handshake.ClientIntent;
import net.minecraft.network.protocol.handshake.ClientIntentionPacket;
import net.minecraft.network.protocol.handshake.HandshakeProtocols;
import net.minecraft.network.protocol.login.LoginProtocols;
import net.minecraft.network.protocol.login.ServerboundHelloPacket;
import net.minecraft.network.protocol.status.ServerStatus;

public final class LoranaTransmitStatusCheck {
    public static void verify() throws Exception {
        SharedConstants.tryDetectVersion();
        net.minecraft.server.Bootstrap.bootStrap();
        new LoranaTransmit().onInitializeClient();
        System.out.println("Verified client entrypoint initialization");
        int protocol = SharedConstants.getCurrentVersion().protocolVersion();
        String json = """
            {"version":{"name":"LoranaTransmit [hyp:12]","protocol":%d},
             "players":{"max":100,"online":1,"sample":[
               {"id":"00000000-0000-0000-0000-000000000000","name":"LongMinecraftName · 123 ms"}]},
             "description":{"text":"","extra":[{"text":"Node","color":"#55aaff"}]},
             "hyp":{"version":1,"target_ms":12}}
            """.formatted(protocol);
        ServerStatus status = ServerStatus.CODEC.parse(JsonOps.INSTANCE, JsonParser.parseString(json)).getOrThrow();
        if (status.players().orElseThrow().sample().size() != 1) throw new AssertionError("player sample");
        System.out.println("Verified Minecraft status codec");
        LoranaTransmitDiscoveryCheck.verify(protocol);
        ByteBuf handshake = Unpooled.buffer();
        ByteBuf login = Unpooled.buffer();
        try {
            HandshakeProtocols.SERVERBOUND.codec().encode(handshake,
                new ClientIntentionPacket(protocol, "play.test", 31042, ClientIntent.LOGIN));
            LoginProtocols.SERVERBOUND.codec().encode(login, new ServerboundHelloPacket("Alice", new UUID(0, 0)));
            if (handshake.getByte(0) != 0 || login.getByte(0) != 0) {
                throw new AssertionError("Unexpected Minecraft handshake or login packet identifier");
            }
            LoranaTransmitDiscoveryCheck.live(handshake, login);
            System.out.println("Verified protocol " + protocol + " " + ByteBufUtil.hexDump(handshake)
                + " " + ByteBufUtil.hexDump(login));
        } finally {
            handshake.release();
            login.release();
        }
    }
}
