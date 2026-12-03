package local.loranatransmit;

import net.fabricmc.api.EnvType;
import net.fabricmc.loader.impl.launch.knot.Knot;

/** Times loader discovery and mixin setup only, without opening a window. */
public final class LoranaTransmitStartupCheck {
    public static void main(String[] args) throws Exception {
        long start = System.nanoTime();
        ClassLoader loader = new Knot(EnvType.CLIENT).init(new String[0]);
        long discovered = System.nanoTime();
        for (String name : new String[]{"net.minecraft.client.gui.screens.ConnectScreen$1",
                "net.minecraft.client.multiplayer.ServerStatusPinger$1",
                "net.minecraft.client.gui.screens.multiplayer.ServerSelectionList$OnlineServerEntry"}) {
            Class.forName(name, false, loader);
        }
        System.out.printf("Loader %d ms, class transforms %d ms%n",
            (discovered - start) / 1_000_000, (System.nanoTime() - discovered) / 1_000_000);
    }
}
