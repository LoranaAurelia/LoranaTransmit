package local.loranatransmit;

import com.terraformersmc.modmenu.api.ModMenuApi;
import java.nio.file.Files;
import java.util.HashMap;
import net.fabricmc.loader.api.FabricLoader;

public final class LoranaTransmitSettingsCheck {
    public static void verify() throws Exception {
        boolean found = FabricLoader.getInstance().getEntrypointContainers("modmenu", ModMenuApi.class)
            .stream().filter(entry -> entry.getProvider().getMetadata().getId().equals("loranatransmit"))
            .anyMatch(entry -> entry.getEntrypoint().getModConfigScreenFactory() != null);
        if (!found) throw new AssertionError("Missing Mod Menu settings factory");
        var root = Files.createTempDirectory("lt-settings-");
        var dir = root.resolve("loranatransmit");
        var old = Files.createDirectory(root.resolve("hypproxy"));
        Files.writeString(old.resolve("servers.properties"), "old.mode=off\nold.cert=relay.pem\n");
        var trust = LoranaTransmitProfiles.trust(dir, "old");
        if (!old.resolve("relay.pem").equals(trust.cert())) throw new AssertionError("Private trust compatibility");
        var fields = new HashMap<>(LoranaTransmitProfiles.read(dir));
        if (!"auto".equals(fields.get("mode")) || !"false".equals(fields.get("diagnostics")))
            throw new AssertionError("Default discovery or diagnostics");
        fields.put("show_latency","false");
        fields.put("diagnostics","true");
        fields.put("details","true");
        fields.put("refresh_ms","250");
        for (String mode : LoranaTransmitProfiles.MODES) {
            fields.put("mode", mode);
            LoranaTransmitProfiles.save(dir, fields);
            if (!fields.equals(LoranaTransmitProfiles.read(dir))) throw new AssertionError(mode);
        }
        if (Files.exists(dir.resolve("servers.properties"))) throw new AssertionError("Unexpected server profile");
        if (!"HY2 → TCP".equals(LoranaTransmitSession.routeText("HY2 → TCP · 82 ms",false)))
            throw new AssertionError("Latency toggle");
        fields.put("refresh_ms","1");
        try {
            LoranaTransmitProfiles.save(dir,fields);
            throw new AssertionError("Accepted unbounded polling");
        } catch (IllegalArgumentException expected) {
            if (!"250".equals(LoranaTransmitProfiles.read(dir).get("refresh_ms"))) throw new AssertionError("Changed valid config");
        }
        var counters = new LoranaTransmitMetrics();
        counters.stream(0,0,100);
        counters.stream(4,0,100);
        counters.stream(0,50,100);
        counters.stream(4,75,25);
        if (!"23.08%".equals(counters.retransmission())) throw new AssertionError("Overlapping stream bytes");
        System.out.println("Verified address-free global modes, HUD settings, refresh bounds and retransmission counters");
    }
}
