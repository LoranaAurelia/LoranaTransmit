package local.loranatransmit;

import org.polyfrost.oneconfig.api.hud.v1.Hud;
import org.polyfrost.oneconfig.api.hud.v1.HudManager;
import org.polyfrost.oneconfig.api.hud.v1.TextHud;

/** Optional OneConfig v1 provider. OneConfig owns placement, scale and profile persistence. */
public final class LoranaTransmitOneConfig extends TextHud {
    public LoranaTransmitOneConfig() {
        super("loranatransmit_route", "LoranaTransmit", Hud.Category.getINFO(), "", "");
    }

    public static Runnable register() {
        Runnable open = HudManager.INSTANCE::openEditor;
        HudManager.register(new LoranaTransmitOneConfig());
        return open;
    }

    @Override public boolean showByDefault() { return true; }
    @Override public boolean multipleInstancesAllowed() { return false; }
    @Override public boolean deletable() { return false; }
    @Override public long updateFrequency() { return 100_000_000L; } // OneConfig uses nanoseconds.
    // isEditorOpen is shared by OneConfig 1.9.5 and 1.10.x. The newer
    // isPreviewing(Hud) helper fails at linkage time on every frame in 1.9.5.
    private static boolean preview() { return HudManager.INSTANCE.isEditorOpen(); }

    @Override public boolean shouldShow() { return preview() || LoranaTransmit.hud().length != 0; }

    @Override protected String getText() {
        String[] lines = LoranaTransmit.hud();
        if (lines.length != 0) return String.join("\n", lines);
        if (!preview()) return "";
        return "LoranaTransmit  HY2 → TCP" +
            ("true".equals(LoranaTransmit.settings().get("show_latency")) ? " · 85 ms" : "");
    }
}
