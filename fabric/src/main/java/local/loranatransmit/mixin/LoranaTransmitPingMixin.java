package local.loranatransmit.mixin;

import java.net.InetSocketAddress;
import local.loranatransmit.LoranaTransmitDiscovery;
import net.minecraft.client.multiplayer.ServerData;
import net.minecraft.network.protocol.status.ClientboundStatusResponsePacket;
import org.spongepowered.asm.mixin.*;
import org.spongepowered.asm.mixin.injection.*;
import org.spongepowered.asm.mixin.injection.callback.CallbackInfo;

@Mixin(targets = "net.minecraft.client.multiplayer.ServerStatusPinger$1")
abstract class LoranaTransmitPingMixin {
    @Shadow @Final private ServerData val$data;
    @Shadow @Final private InetSocketAddress val$address;
    @Unique private int loranaTarget;

    @Inject(method = "handleStatusResponse", at = @At("HEAD"))
    private void loranaRead(ClientboundStatusResponsePacket packet, CallbackInfo ci) {
        String name = packet.status().version().map(v -> v.name()).orElse("");
        loranaTarget = LoranaTransmitDiscovery.remember(val$data, val$address, name);
    }

    @Inject(method = "handlePongResponse", at = @At(value = "FIELD",
        target = "Lnet/minecraft/client/multiplayer/ServerData;ping:J", opcode = 181, shift = At.Shift.AFTER))
    private void loranaAdd(CallbackInfo ci) {
        val$data.ping += loranaTarget;
    }
}
