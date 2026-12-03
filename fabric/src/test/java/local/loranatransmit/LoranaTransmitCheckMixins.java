package local.loranatransmit;

import java.nio.file.Path;
import java.util.Arrays;
import net.fabricmc.api.EnvType;
import net.fabricmc.loader.api.FabricLoader;
import net.fabricmc.loader.impl.launch.knot.Knot;

/** Transform the actual client classes without opening a game window. */
public final class LoranaTransmitCheckMixins {
    public static void main(String[] args) throws Exception {
        ClassLoader loader = new Knot(EnvType.CLIENT).init(new String[0]);
        Path expected = Path.of(System.getProperty("loranatransmit.verifyJar")).toRealPath();
        var origin = FabricLoader.getInstance().getModContainer("loranatransmit").orElseThrow().getOrigin();
        if (!origin.getPaths().getFirst().toRealPath().equals(expected)) {
            throw new AssertionError("Unexpected LoranaTransmit source " + origin.getPaths());
        }
        Class.forName("local.loranatransmit.LoranaTransmitGameUi", true, loader);
        System.out.println("Verified GUI bindings from " + expected);
        check(loader, "net.minecraft.client.gui.screens.ConnectScreen$1", "loranaConnect");
        check(loader, "net.minecraft.client.multiplayer.ServerStatusPinger$1", "loranaAdd");
        check(loader, "net.minecraft.client.gui.screens.ConnectScreen$1", "loranaPrepare");
        check(loader, "net.minecraft.client.gui.screens.multiplayer.ServerSelectionList$OnlineServerEntry", "loranaBadge");
        check(loader, "net.minecraft.client.gui.screens.multiplayer.ServerSelectionList$OnlineServerEntry", "loranaPingPosition");
        check(loader, "net.minecraft.client.gui.screens.multiplayer.ServerSelectionList$OnlineServerEntry", "loranaCountPosition");
        Class.forName("local.loranatransmit.LoranaTransmitStatusCheck", true, loader).getMethod("verify").invoke(null);
        Class.forName("local.loranatransmit.LoranaTransmitSettingsCheck", true, loader).getMethod("verify").invoke(null);
    }

    private static void check(ClassLoader loader, String name, String hook) throws Exception {
        Class<?> target = Class.forName(name, false, loader);
        if (Arrays.stream(target.getDeclaredMethods()).noneMatch(m -> m.getName().contains(hook))) {
            throw new AssertionError("Missing " + hook);
        }
        System.out.println("Verified " + hook);
    }
}
