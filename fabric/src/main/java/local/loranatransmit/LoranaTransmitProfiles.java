package local.loranatransmit;

import java.io.IOException;
import java.io.Reader;
import java.io.Writer;
import java.nio.file.*;
import java.util.*;
import net.minecraft.client.multiplayer.resolver.ServerAddress;

/** Global player preferences. Private TLS overrides are read separately and never edited by the GUI. */
final class LoranaTransmitProfiles {
    static final List<String> MODES = List.of("auto", "hy2", "tcp", "off");
    static final List<String> CORNERS = List.of("top_left", "top_right", "bottom_right", "bottom_left");
    static final List<String> INTERVALS = List.of("250", "500", "1000", "2000", "5000");
    static final Map<String, String> DEFAULTS = Map.ofEntries(
        Map.entry("mode", "auto"), Map.entry("show_hud", "true"), Map.entry("show_latency", "true"),
        Map.entry("corner", "top_left"), Map.entry("diagnostics", "false"), Map.entry("details", "false"),
        Map.entry("refresh_ms", "1000"), Map.entry("send_kbps", "1000"), Map.entry("receive_kbps", "8000"),
        Map.entry("burst_kib", "256"), Map.entry("window_kib", "256"), Map.entry("bulk_kib", "16")
    );

    private static Properties load(Path file) throws IOException {
        Properties result = new Properties();
        if (Files.exists(file)) {
            try (Reader input = Files.newBufferedReader(file)) { result.load(input); }
        }
        return result;
    }

    static Map<String,String> read(Path dir) throws IOException {
        Properties p = load(dir.resolve("client.properties"));
        Map<String,String> values = new HashMap<>();
        DEFAULTS.forEach((k,v) -> values.put(k, p.getProperty(k, v)));
        return validate(values);
    }

    private static Map<String,String> validate(Map<String,String> input) {
        Map<String,String> values = new HashMap<>();
        DEFAULTS.forEach((k,v) -> values.put(k, input.getOrDefault(k, v).strip()));
        if (!MODES.contains(values.get("mode"))) throw new IllegalArgumentException("请选择连接模式");
        if (!CORNERS.contains(values.get("corner"))) throw new IllegalArgumentException("请选择显示位置");
        if (!INTERVALS.contains(values.get("refresh_ms"))) throw new IllegalArgumentException("请选择刷新间隔");
        for (String key : List.of("show_hud", "show_latency", "diagnostics", "details")) {
            if (!List.of("true","false").contains(values.get(key))) throw new IllegalArgumentException("显示开关无效");
        }
        for (String key : List.of("send_kbps", "receive_kbps", "burst_kib", "window_kib", "bulk_kib")) {
            long n;
            try { n = Long.parseLong(values.get(key)); }
            catch (NumberFormatException e) { throw new IllegalArgumentException("带宽和缓存必须填写非负整数"); }
            if (n < 0 || n > 4294967295L) throw new IllegalArgumentException("数值超出范围");
            if (key.equals("window_kib") && n != 0 && (n < 32 || n > 8192))
                throw new IllegalArgumentException("恢复窗口填 0 或 32–8192 KiB");
        }
        return Map.copyOf(values);
    }

    static synchronized Map<String,String> save(Path dir, Map<String,String> input) throws IOException {
        var values = validate(input);
        Properties config = new Properties();
        config.putAll(values);
        Files.createDirectories(dir);
        Path file = dir.resolve("client.properties");
        Path temp = Files.createTempFile(dir, "client-", ".tmp");
        try {
            try (Writer output = Files.newBufferedWriter(temp)) {
                config.store(output, "LoranaTransmit client settings");
            }
            if (Files.exists(file)) Files.copy(file, dir.resolve("client.properties.bak"), StandardCopyOption.REPLACE_EXISTING);
            try {
                Files.move(temp, file, StandardCopyOption.ATOMIC_MOVE, StandardCopyOption.REPLACE_EXISTING);
            } catch (AtomicMoveNotSupportedException e) {
                Files.move(temp, file, StandardCopyOption.REPLACE_EXISTING);
            }
        } finally { Files.deleteIfExists(temp); }
        return values;
    }

    record LoranaTransmitTrust(String identity, Path cert) {}

    static LoranaTransmitTrust trust(Path dir, String host) throws IOException {
        for (Path base : List.of(dir, dir.resolveSibling("hypproxy"))) {
            Properties p = load(base.resolve("servers.properties"));
            String name = p.getProperty(host + ".name");
            String cert = p.getProperty(host + ".cert");
            if (name == null && cert == null) {
                p = load(base.resolve("test-server.properties"));
                String address = p.getProperty("address", "").strip();
                if (address.isEmpty() || !ServerAddress.isValidAddress(address) ||
                    !ServerAddress.parseString(address).getHost().equalsIgnoreCase(host)) continue;
                name = p.getProperty("name", "");
                cert = p.getProperty("cert", "-");
            }
            name = name == null ? "" : name.strip();
            cert = cert == null ? "-" : cert.strip();
            if (name.isEmpty() && (cert.isEmpty() || cert.equals("-"))) return null;
            return new LoranaTransmitTrust(name.isEmpty() ? host : name,
                cert.isEmpty() || cert.equals("-") ? null : base.resolve(cert));
        }
        return null;
    }
}
