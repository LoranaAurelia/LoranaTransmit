package local.loranatransmit;

import java.net.*;
import java.io.*;
import java.util.*;

/** Runs against the loopback echo fixture using only Java and the release libraries. */
public final class LoranaTransmitTransportCheck {
    public static void main(String[] args) throws Exception {
        var endpoint = new InetSocketAddress("127.0.0.1", Integer.parseInt(args[0]));
        var login = HexFormat.of().parseHex(args[1]);
        boolean loss = args[2].equals("loss");
        String mode = loss ? "hy2" : args[2];
        String ca = System.getenv("LORANA_TEST_CA");
        var cert = ca == null ? null : java.nio.file.Path.of(ca);
        if (mode.equals("reject")) {
            for (int kind = 0; kind < 2; kind++) {
                try (var wrong = new LoranaTransmitLink(endpoint, "wrong.invalid", cert, false, 0, 0, 0)) {
                    try (var wire = wrong.open(kind)) {
                        throw new AssertionError("Accepted the wrong TLS identity");
                    } catch (Exception expected) {
                        System.out.println("Rejected wrong TLS identity on " + LoranaTransmitLink.LABEL[kind]);
                    }
                }
            }
            return;
        }
        var link = new LoranaTransmitLink(endpoint, ca == null ? "play.test" : "localhost", cert, ca == null, 16000, 32000, 256);
        try (var session = new LoranaTransmitSession(link, mode, 64, 16)) {
            session.start();
            session.onRoute(s -> System.out.println("ROUTE " + s));
            if (!mode.equals("auto") && !session.label().startsWith(mode.toUpperCase(Locale.ROOT)))
                throw new AssertionError("Requested path unavailable");
            try (var game = new Socket()) {
                game.connect(session.address());
                game.setSoTimeout(28000);
                var out = game.getOutputStream();
                out.write(session.token());
                out.write(login);
                var detail = Map.of("show_latency","false","diagnostics","true","details","true","refresh_ms","250");
                var first = session.hud(detail);
                if (session.hud(detail) != first) throw new AssertionError("HUD cache missed");
                var random = new Random(45);
                for (int i=0; i<10; i++) {
                    byte[] data = new byte[131072];
                    random.nextBytes(data);
                    out.write(data);
                    if (i == 2 && args.length > 3) {
                        System.out.println("CUT");
                        if (System.in.read() < 0) throw new EOFException();
                    }
                    if (!Arrays.equals(data, game.getInputStream().readNBytes(data.length)))
                        throw new AssertionError("Corrupt or duplicated game bytes");
                    Thread.sleep(120);
                }
                String[] lines = session.hud(detail);
                if (lines[0].contains(" ms") || !String.join(" ", lines).contains("会话补发"))
                    throw new AssertionError("HUD visibility or diagnostics");
                if (loss) {
                    String stats = Arrays.stream(lines).filter(s -> s.contains("上行丢包")).findFirst().orElseThrow();
                    System.out.println(stats);
                    if (stats.contains(" 0.00%") || stats.contains("—")) throw new AssertionError("Missing loss or retransmit");
                }
                System.out.println("PASS ordered echo " + mode + " " + session.label());
            }
        }
    }
}
