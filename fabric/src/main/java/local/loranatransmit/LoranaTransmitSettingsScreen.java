package local.loranatransmit;

import java.io.IOException;
import java.util.*;
import net.minecraft.client.gui.GuiGraphicsExtractor;
import net.minecraft.client.gui.components.Button;
import net.minecraft.client.gui.components.EditBox;
import net.minecraft.client.gui.components.Tooltip;
import net.minecraft.client.gui.screens.Screen;
import net.minecraft.network.chat.Component;

final class LoranaTransmitSettingsScreen extends Screen {
    private static final Map<String,String> MODES = Map.of(
        "auto","自动", "hy2","HY2 优先", "tcp","TCP 优先", "off","原版");
    private static final Map<String,String> CORNERS = Map.of(
        "top_left","左上", "top_right","右上", "bottom_left","左下", "bottom_right","右下");
    private record LoranaTransmitLabel(int x, int y, String text) {}
    private final Screen parent;
    private final List<LoranaTransmitLabel> labels = new ArrayList<>();
    private final Map<String,String> values = new HashMap<>(LoranaTransmit.settings());
    private String error = "";
    private boolean advanced;
    private int left, top, panelWidth, fieldX, fieldWidth, step;

    LoranaTransmitSettingsScreen(Screen parent) {
        super(Component.literal("LoranaTransmit"));
        this.parent = parent;
    }

    private Button button(int x, int y, int size, String text, Button.OnPress action) {
        return addRenderableWidget(Button.builder(Component.literal(text), action)
            .bounds(x, y, size, 20).build());
    }

    private int row(int index) { return top + 22 + index * step; }
    private boolean enabled(String key) { return Boolean.parseBoolean(values.get(key)); }

    private void field(int index, String key, String label, String hint) {
        int y = row(index);
        labels.add(new LoranaTransmitLabel(left, y + 6, label));
        EditBox box = new EditBox(font, fieldX, y, fieldWidth, 20, Component.literal(label));
        box.setMaxLength(10);
        box.setValue(values.get(key));
        box.setTooltip(Tooltip.create(Component.literal(hint)));
        box.setResponder(value -> { values.put(key, value); error = ""; });
        addRenderableWidget(box);
    }

    private void toggle(int x, int y, int w, String key, String name, String hint, boolean available) {
        Button b = button(x, y, w, name + (enabled(key) ? "  ·  开" : "  ·  关"), ignored -> {
            values.put(key, Boolean.toString(!enabled(key)));
            rebuildWidgets();
        });
        b.active = available;
        b.setTooltip(Tooltip.create(Component.literal(hint)));
    }

    private void cycle(int x, int y, int w, String key, List<String> choices, String label) {
        String value = values.get(key);
        String shown = key.equals("corner") ? CORNERS.get(value) : value + " ms";
        button(x, y, w, label + "  ·  " + shown, ignored -> {
            values.put(key, choices.get((choices.indexOf(value) + 1) % choices.size()));
            rebuildWidgets();
        });
    }

    @Override protected void init() {
        labels.clear();
        panelWidth = Math.min(380, width - 20);
        left = (width - panelWidth) / 2;
        step = Math.clamp((height - 46) / 7, 19, 26);
        top = Math.max(1, (height - (step * 7 + 48)) / 2);
        fieldX = left + 110;
        fieldWidth = panelWidth - 110;
        int half = (panelWidth - 4) / 2, right = left + half + 4;
        if (!advanced) {
            int i = 0;
            for (String mode : LoranaTransmitProfiles.MODES) {
                int x = left + i * (panelWidth + 4) / 4;
                int end = left + (++i) * (panelWidth + 4) / 4 - 4;
                boolean selected = mode.equals(values.get("mode"));
                button(x, row(0), end-x, (selected ? "§a● §r" : "") + MODES.get(mode), ignored -> {
                    values.put("mode", mode);
                    rebuildWidgets();
                });
            }
            labels.add(new LoranaTransmitLabel(left, row(1) + 5, "下次连接生效。优先线路不可用时自动切换。"));
            boolean hud = enabled("show_hud"), diag = hud && enabled("diagnostics");
            toggle(left,row(2),half,"show_hud","游戏 HUD","显示当前实际线路。关闭后隐藏整个常驻面板。",true);
            toggle(right,row(2),half,"show_latency","总延迟","控制线路旁和进服提示中的总延迟。诊断数据单独控制。",true);
            toggle(left,row(3),half,"diagnostics","基础诊断","两条入口线路的延迟、抖动、游戏速率和待确认数据。",hud);
            toggle(right,row(3),half,"details","详细诊断","增加切线、恢复、会话补发及 HY2 上行丢包和重传估算。需开启基础诊断。",diag);
            cycle(left,row(4),half,"refresh_ms",LoranaTransmitProfiles.INTERVALS,"刷新间隔");
            Runnable editor = LoranaTransmit.editor();
            if (editor == null) {
                cycle(right,row(4),half,"corner",LoranaTransmitProfiles.CORNERS,"HUD 位置");
            } else {
                button(right,row(4),half,"保存并编辑 HUD 位置", ignored -> {
                    if (save()) editor.run();
                });
            }
            labels.add(new LoranaTransmitLabel(left, row(5) + 4, "刷新只读取本地统计，不增加网络探测。"));
        } else {
            field(0,"send_kbps","上行 kbit/s","HY2 发送预算，0 表示不限");
            field(1,"receive_kbps","下行 kbit/s","HY2 接收预算，0 表示不限");
            field(2,"burst_kib","突发额度 KiB","0 自动分配");
            field(3,"window_kib","恢复窗口 KiB","0 使用默认值，或填写 32–8192");
            field(4,"bulk_kib","地图突发 KiB","自动模式短突发偏向 HY2 的门槛，0 关闭");
            labels.add(new LoranaTransmitLabel(left, row(5) + 4, "带宽和恢复设置在下次连接时生效。"));
        }
        int y = row(7), third = (panelWidth - 12) / 3;
        button(left,y,third,advanced ? "返回" : "带宽与恢复", ignored -> {
            advanced = !advanced;
            rebuildWidgets();
        });
        button(left+third+6,y,third,"取消",ignored -> onClose());
        button(left+2*(third+6),y,panelWidth-2*(third+6),"保存",ignored -> save());
    }

    private boolean save() {
        try {
            LoranaTransmit.save(values);
            onClose();
            return true;
        } catch (IllegalArgumentException e) {
            error = e.getMessage();
        } catch (IOException e) {
            error = "无法保存，请检查配置目录权限";
        }
        return false;
    }

    @Override public void extractRenderState(GuiGraphicsExtractor graphics, int mouseX, int mouseY, float delta) {
        super.extractRenderState(graphics, mouseX, mouseY, delta);
        graphics.centeredText(font, title, width/2, top+3, 0xff91efd1);
        for (var label : labels) graphics.text(font,label.text(),label.x(),label.y(),0xffeeeeee);
        if (!error.isEmpty()) graphics.centeredText(font,error,width/2,row(6)+4,0xffff9898);
    }
    @Override public void onClose() { LoranaTransmitGameUi.returnTo(minecraft, parent); }
}
