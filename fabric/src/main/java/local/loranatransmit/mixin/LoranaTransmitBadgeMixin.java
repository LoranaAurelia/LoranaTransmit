package local.loranatransmit.mixin;

import local.loranatransmit.LoranaTransmitDiscovery;
import net.minecraft.client.gui.GuiGraphicsExtractor;
import net.minecraft.client.multiplayer.ServerData;
import net.minecraft.network.chat.Component;
import org.spongepowered.asm.mixin.*;
import org.spongepowered.asm.mixin.injection.*;
import org.spongepowered.asm.mixin.injection.callback.CallbackInfo;
import org.spongepowered.asm.mixin.injection.invoke.arg.Args;

@Mixin(targets = "net.minecraft.client.gui.screens.multiplayer.ServerSelectionList$OnlineServerEntry")
abstract class LoranaTransmitBadgeMixin {
    @Shadow @Final private ServerData serverData;
    @Unique private int loranaX, loranaY;
    @Unique private boolean loranaVisible;
    @Unique private static final Component LORANA_HINT =
        Component.literal("LoranaTransmit · 支持增强连接，默认自动选路");

    @Inject(method = "extractContent", at = @At("HEAD"))
    private void loranaReset(GuiGraphicsExtractor g, int mouseX, int mouseY, boolean hovered,
                             float partialTick, CallbackInfo ci) {
        loranaVisible = false;
    }

    // Capture the actual ping sprite position. Its RenderPipeline parameter
    // moved packages in 26.3, so match the method by owner and name.
    @ModifyArgs(method = "extractContent", require = 1, allow = 1, at = @At(value = "INVOKE",
        target = "Lnet/minecraft/client/gui/GuiGraphicsExtractor;blitSprite", ordinal = 0))
    private void loranaPingPosition(Args args) {
        loranaVisible = LoranaTransmitDiscovery.badge(serverData);
        if (loranaVisible) {
            loranaX = (int)args.get(2) - 14;
            loranaY = (int)args.get(3) - 1;
        }
    }

    // Vanilla uses the same local for drawing the count and testing its hover
    // area. Move both together while keeping the ping and its tooltip fixed.
    @ModifyVariable(method = "extractContent", at = @At("STORE"), index = 12, require = 1, allow = 1,
        slice = @Slice(from = @At(value = "INVOKE",
            target = "Lnet/minecraft/client/gui/Font;width(Lnet/minecraft/network/chat/FormattedText;)I"),
            to = @At(value = "INVOKE", target =
            "Lnet/minecraft/client/gui/GuiGraphicsExtractor;text(Lnet/minecraft/client/gui/Font;Lnet/minecraft/network/chat/Component;III)V")))
    private int loranaCountPosition(int x) {
        return loranaVisible ? x - 14 : x;
    }

    @Inject(method = "extractContent", at = @At("RETURN"))
    private void loranaBadge(GuiGraphicsExtractor g, int mouseX, int mouseY, boolean hovered,
                             float partialTick, CallbackInfo ci) {
        if (!loranaVisible) return;
        int x = loranaX, y = loranaY;
        g.fill(x + 1, y, x + 10, y + 11, 0xff132635);
        g.fill(x, y + 1, x + 11, y + 10, 0xff132635);
        int mint = 0xff64ffcc;
        g.fill(x + 6, y + 1, x + 9, y + 2, mint);
        g.fill(x + 5, y + 2, x + 8, y + 3, mint);
        g.fill(x + 4, y + 3, x + 7, y + 4, mint);
        g.fill(x + 3, y + 4, x + 6, y + 5, mint);
        g.fill(x + 2, y + 5, x + 9, y + 6, mint);
        g.fill(x + 5, y + 6, x + 8, y + 7, mint);
        g.fill(x + 4, y + 7, x + 7, y + 8, mint);
        g.fill(x + 3, y + 8, x + 6, y + 9, mint);
        g.fill(x + 2, y + 9, x + 5, y + 10, mint);
        if (mouseX >= x && mouseX < x + 11 && mouseY >= y && mouseY < y + 11)
            g.setTooltipForNextFrame(LORANA_HINT, mouseX, mouseY);
    }
}
