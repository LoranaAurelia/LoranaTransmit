package local.loranatransmit;

import com.mojang.brigadier.arguments.StringArgumentType;
import io.netty.buffer.Unpooled;
import io.netty.channel.ChannelFuture;
import io.netty.channel.ChannelOutboundHandlerAdapter;
import java.io.*;
import java.net.*;
import java.nio.file.*;
import java.util.*;
import org.slf4j.LoggerFactory;
import net.fabricmc.api.ClientModInitializer;
import net.fabricmc.fabric.api.client.command.v2.ClientCommandRegistrationCallback;
import net.fabricmc.fabric.api.client.event.lifecycle.v1.ClientLifecycleEvents;
import net.fabricmc.fabric.api.client.networking.v1.ClientPlayConnectionEvents;
import net.fabricmc.fabric.api.client.rendering.v1.hud.HudElementRegistry;
import net.fabricmc.loader.api.FabricLoader;
import net.minecraft.client.Minecraft;
import net.minecraft.client.multiplayer.ServerData;
import net.minecraft.network.Connection;
import net.minecraft.network.chat.Component;
import net.minecraft.resources.Identifier;
import net.minecraft.server.network.EventLoopGroupHolder;
import static net.fabricmc.fabric.api.client.command.v2.ClientCommands.*;

public final class LoranaTransmit implements ClientModInitializer {
    private static Path configDir() {
        return FabricLoader.getInstance().getConfigDir().resolve("loranatransmit");
    }
    private static volatile Map<String,String> settings = LoranaTransmitProfiles.DEFAULTS;
    private static volatile String temporaryMode;
    private static volatile Runnable editor;
    private static volatile LoranaTransmitActive active;
    private static final String[] EMPTY = {};
    private record LoranaTransmitActive(Connection connection, LoranaTransmitSession session) {}

    static Map<String,String> settings() { return settings; }
    static Runnable editor() { return editor; }
    static void save(Map<String,String> values) throws IOException {
        settings = LoranaTransmitProfiles.save(configDir(), values);
        temporaryMode = null;
    }

    static String[] hud() {
        var game = active;
        var config = settings;
        if (game == null || !game.session.isAlive() || !"true".equals(config.get("show_hud"))) return EMPTY;
        var handler = Minecraft.getInstance().getConnection();
        if (handler == null || handler.getConnection() != game.connection) return EMPTY;
        return game.session.hud(config);
    }

    private static void registerEditor() {
        if (!FabricLoader.getInstance().isModLoaded("oneconfig")) return;
        try {
            // Keep the optional TextHud superclass out of the normal client class-loading path.
            editor = (Runnable)Class.forName("local.loranatransmit.LoranaTransmitOneConfig")
                .getMethod("register").invoke(null);
        } catch (ReflectiveOperationException | LinkageError | RuntimeException failure) {
            LoggerFactory.getLogger("LoranaTransmit").warn("OneConfig HUD unavailable, using built-in HUD", failure);
        }
    }

    @Override public void onInitializeClient() {
        long start = System.nanoTime();
        var logger = LoggerFactory.getLogger("LoranaTransmit");
        logger.info("Client initialization started");
        try { settings = LoranaTransmitProfiles.read(configDir()); }
        catch (IOException | IllegalArgumentException e) { logger.warn("Invalid client settings, using defaults", e); }
        ClientLifecycleEvents.CLIENT_STARTED.register(client -> {
            registerEditor();
            logger.info("Minecraft CLIENT_STARTED, {} ms since LoranaTransmit initialization began",
                java.util.concurrent.TimeUnit.NANOSECONDS.toMillis(System.nanoTime() - start));
        });
        ClientPlayConnectionEvents.JOIN.register((handler, sender, client) -> {
            LoranaTransmitActive game = active;
            if (game != null && game.connection == handler.getConnection() && game.session.isAlive()) {
                LoranaTransmitGameUi.showConnection(client, Component.literal("LoranaTransmit 已连接 " +
                    LoranaTransmitSession.routeText(game.session.label(), Boolean.parseBoolean(settings.get("show_latency")))));
            }
        });
        HudElementRegistry.addLast(Identifier.fromNamespaceAndPath("loranatransmit", "route"), (graphics, delta) -> {
            if (editor != null) return;
            String[] lines = hud();
            if (lines.length == 0) return;
            var font = Minecraft.getInstance().font;
            String corner = settings.get("corner");
            int y = corner.startsWith("bottom") ? Math.max(2, graphics.guiHeight() - 6 - 11 * lines.length) : 6;
            boolean right = corner.endsWith("right");
            for (String line : lines) {
                int x = right ? Math.max(2, graphics.guiWidth() - 6 - font.width(line)) : 6;
                graphics.text(font, line, x, y, 0xff91efd1, true);
                y += 11;
            }
        });
        ClientCommandRegistrationCallback.EVENT.register((dispatcher, context) -> {
            var command = dispatcher.register(literal("loranatransmit").then(argument("mode", StringArgumentType.word()).executes(ctx -> {
                String mode = StringArgumentType.getString(ctx, "mode");
                LoranaTransmitActive game = active;
                if (game == null || !List.of("auto", "tcp", "hy2").contains(mode)) {
                    ctx.getSource().sendError(Component.literal("在增强连接中使用 /loranatransmit auto、tcp 或 hy2"));
                    return 0;
                }
                temporaryMode = mode;
                ctx.getSource().sendFeedback(Component.literal("下次连接优先模式 " + mode + "，本次游戏进程内有效"));
                return 1;
            })));
            dispatcher.register(literal("hyp").redirect(command));
        });
        logger.info("Client hooks registered in {} ms", java.util.concurrent.TimeUnit.NANOSECONDS.toMillis(System.nanoTime() - start));
    }

    public record LoranaTransmitPending(LoranaTransmitSession session) {
        public void cancel() { session.close(); }
        InetSocketAddress loop() { return session.address(); }
        byte[] token() { return session.token(); }
    }

    public static LoranaTransmitPending prepare(String name, ServerData row, InetSocketAddress address) throws Exception {
        String host = name.toLowerCase(Locale.ROOT);
        Map<String,String> p = settings;
        String override = temporaryMode;
        String mode = override == null ? p.get("mode") : override;
        if (mode.equals("off")) return null;
        var trust = LoranaTransmitProfiles.trust(configDir(), host);
        if (trust == null && !LoranaTransmitDiscovery.supported(row, host, address)) return null;
        var link = new LoranaTransmitLink(address, trust == null ? host : trust.identity(),
            trust == null ? null : trust.cert(), trust == null,
            Long.parseLong(p.get("send_kbps")), Long.parseLong(p.get("receive_kbps")),
            Long.parseLong(p.get("burst_kib")));
        LoranaTransmitSession session = null;
        try {
            session = new LoranaTransmitSession(link, mode,
                Integer.parseInt(p.get("window_kib")),
                Long.parseLong(p.get("bulk_kib")));
            session.start();
            return new LoranaTransmitPending(session);
        } catch (Exception failure) {
            if (session != null) session.close(); else link.close();
            LoggerFactory.getLogger("LoranaTransmit").warn("Enhanced connection failed", failure);
            throw failure;
        }
    }

    public static ChannelFuture connect(LoranaTransmitPending pending, InetSocketAddress address,
                                        EventLoopGroupHolder group, Connection connection) throws Exception {
        if (pending == null) return Connection.connect(address, group, connection);
        LoranaTransmitSession session = pending.session();
        try {
            ChannelFuture connected = Connection.connect(pending.loop(), group, connection).sync();
            var pipeline = connected.channel().pipeline();
            pipeline.addFirst("hyp-local-auth", new ChannelOutboundHandlerAdapter());
            pipeline.context("hyp-local-auth").writeAndFlush(Unpooled.wrappedBuffer(pending.token())).sync();
            pipeline.remove("hyp-local-auth");
            LoranaTransmitActive game = new LoranaTransmitActive(connection, session);
            active = game;
            connected.channel().closeFuture().addListener(ignored -> {
                if (active == game) active = null;
                session.close();
            });
            return connected;
        } catch (Exception failure) {
            session.close();
            throw failure;
        }
    }
}
