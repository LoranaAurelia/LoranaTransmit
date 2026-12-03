package local.loranatransmit;

import java.lang.reflect.Field;
import java.lang.reflect.Method;
import net.minecraft.client.Minecraft;
import net.minecraft.client.gui.Gui;
import net.minecraft.client.gui.screens.Screen;
import net.minecraft.network.chat.Component;

/** In 26.2 screen navigation moved to Gui and overlay messages moved to Gui.hud. */
final class LoranaTransmitGameUi {
    private static final Field HUD;
    private static final Method SHOW_MESSAGE;
    private static final Method SET_SCREEN;

    static {
        Field hud;
        try {
            hud = Gui.class.getField("hud");
        } catch (NoSuchFieldException legacy) {
            hud = null;
        }
        HUD = hud;
        try {
            Class<?> overlayOwner = hud == null ? Gui.class : hud.getType();
            Class<?> screenOwner = hud == null ? Minecraft.class : Gui.class;
            SHOW_MESSAGE = overlayOwner.getMethod("setOverlayMessage", Component.class, boolean.class);
            SET_SCREEN = screenOwner.getMethod("setScreen", Screen.class);
        } catch (NoSuchMethodException e) {
            throw new ExceptionInInitializerError(e);
        }
    }

    static void showConnection(Minecraft client, Component message) {
        try {
            SHOW_MESSAGE.invoke(HUD == null ? client.gui : HUD.get(client.gui), message, false);
        } catch (ReflectiveOperationException e) {
            throw new IllegalStateException("Cannot display connection status", e);
        }
    }

    static void returnTo(Minecraft client, Screen parent) {
        try {
            SET_SCREEN.invoke(HUD == null ? client : client.gui, parent);
        } catch (ReflectiveOperationException e) {
            throw new IllegalStateException("Cannot return to Mod Menu", e);
        }
    }
}
