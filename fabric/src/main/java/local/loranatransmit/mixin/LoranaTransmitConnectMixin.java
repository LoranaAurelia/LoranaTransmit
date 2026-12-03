package local.loranatransmit.mixin;

import io.netty.channel.ChannelFuture;
import java.net.InetSocketAddress;
import net.minecraft.client.multiplayer.ServerData;
import org.spongepowered.asm.mixin.injection.callback.CallbackInfo;
import local.loranatransmit.LoranaTransmit;
import net.minecraft.client.multiplayer.resolver.ServerAddress;
import net.minecraft.network.Connection;
import net.minecraft.server.network.EventLoopGroupHolder;
import org.spongepowered.asm.mixin.*;
import org.spongepowered.asm.mixin.injection.*;

@Mixin(targets = "net.minecraft.client.gui.screens.ConnectScreen$1")
abstract class LoranaTransmitConnectMixin {
    @Shadow @Final private ServerAddress val$hostAndPort;

    @Shadow @Final private ServerData val$server;
    @Unique private LoranaTransmit.LoranaTransmitPending loranaPending;

    // The connector thread stores the resolved address before taking the screen lock.
    // Keep status discovery and the transport handshake outside that lock so Cancel works.
    @ModifyVariable(method = "run", at = @At("STORE"),
        slice = @Slice(from = @At(value = "INVOKE", target = "Ljava/util/Optional;get()Ljava/lang/Object;")),
        ordinal = 0, require = 1, allow = 1)
    private InetSocketAddress loranaPrepare(InetSocketAddress resolved) throws Exception {
        loranaPending = LoranaTransmit.prepare(val$hostAndPort.getHost(), val$server, resolved);
        return resolved;
    }

    @Inject(method = "run", at = @At("RETURN"))
    private void loranaCancel(CallbackInfo ci) {
        if (loranaPending != null) loranaPending.cancel();
    }

    @Redirect(method = "run", at = @At(value = "INVOKE", target =
        "Lnet/minecraft/network/Connection;connect(Ljava/net/InetSocketAddress;Lnet/minecraft/server/network/EventLoopGroupHolder;Lnet/minecraft/network/Connection;)Lio/netty/channel/ChannelFuture;"))
    private ChannelFuture loranaConnect(InetSocketAddress resolved, EventLoopGroupHolder group, Connection connection) throws Exception {
        ChannelFuture result = LoranaTransmit.connect(loranaPending, resolved, group, connection);
        loranaPending = null;
        return result;
    }
}
