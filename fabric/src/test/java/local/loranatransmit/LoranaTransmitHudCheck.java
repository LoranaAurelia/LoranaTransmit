package local.loranatransmit;

/** Exercise the actual per-frame methods against a supplied OneConfig runtime.
 * Registration alone does not resolve calls in shouldShow() or getText(). */
public final class LoranaTransmitHudCheck {
    public static void main(String[] args) throws Exception {
        var type = Class.forName("local.loranatransmit.LoranaTransmitOneConfig");
        var hud = type.getConstructor().newInstance();
        if (!(type.getMethod("register").invoke(null) instanceof Runnable)) throw new AssertionError("editor");
        type.getMethod("setX", float.class).invoke(hud, 42f);
        type.getMethod("setY", float.class).invoke(hud, 26f);
        var visible = type.getMethod("shouldShow");
        var text = type.getDeclaredMethod("getText");
        for (int i = 0; i < 20000; i++) {
            if (!Boolean.FALSE.equals(visible.invoke(hud)) || !"".equals(text.invoke(hud)))
                throw new AssertionError("Disconnected HUD outside editor must be hidden");
        }
        System.out.println("Verified 20000 OneConfig HUD visibility and text calls using " +
            type.getSuperclass().getProtectionDomain().getCodeSource().getLocation());
    }
}
