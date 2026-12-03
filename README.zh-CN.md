# LoranaTransmit 节点与线路台

两个 Rust 服务直接互联。原版玩家连中转，Fabric 26.1、26.2、26.3 玩家可额外优化第一段。节点各运行一个程序。当前每个中转配置一个落地，每个落地配置一个固定 Minecraft 目标。

```text
玩家 ── 原版 TCP 或增强双传输 ── 中转 ── HY2 / TLS 1.3 TCP ── 落地 ── Minecraft TCP ── 游戏服
                                  ↑
                         主动上报到状态站，也兼容后端查询
```

## 部署

推荐使用 [生产部署模板](README.md) 和 `deploy.py` 生成独立凭据。下面是手动部署方式。

发行目录包含节点程序、证书生成工具、示例配置和网页后端读取示例。Linux x86-64 解压后按需赋予程序执行权限。Windows x64 使用同名 exe。所有配置中的文件路径相对于节点配置文件所在目录。

1. 在落地运行 `./hyp-init exit chicago.xuetao.host`，在中转运行 `./hyp-init relay play.example.org`。换成实际证书域名。命令新建目录，在其中生成公钥证书 server.pem、私钥 server.key 和随机凭据 keys.toml。也可使用自己管理的 TLS 证书链与私钥。
2. 将 [exit.toml](examples/exit.toml) 放进落地目录。将随机 node_key 填入 [node_keys] 下对应中转的条目，另填本机 monitor_key，修改目标服地址。执行 `./hyp-exit exit/exit.toml`。
3. 将 [relay.toml](examples/relay.toml) 放进中转目录。填入中转自己的 monitor_key。把落地的 server.pem 复制为中转目录的 exit-public.pem，填写落地地址、证书名和分配给本中转的口令 [exit].key。执行 `./hyp-relay relay/relay.toml`。私钥只保存在所属节点。
4. 两端对各自监听端口开放 TCP 和 UDP。落地可限制为中转和监控后端的来源。原版玩家直接加入中转。示例端口为 31042。
5. 使用 SRV 时可设置 `_minecraft._tcp.play.example.org. IN SRV 0 0 31042 edge.example.org.`。Mod 复用游戏选定的目标 IP 和端口，证书身份单独配置。落地的 target.srv 控制目标侧查询。target.virtual_host 可为自有后端指定虚拟主机，否则保留原始握手。登录后的加密和压缩数据按字节转发。

## 鉴权和热重载

中转通过证书校验落地身份。落地在 TLS/TCP 和 HY2 两条路径上都要求节点口令。落地可在 [node_keys] 下为每个中转分配独立随机口令，长度 24–255 字节，使用无空格的可打印 ASCII。旧版 node_key 对应 default 身份。会话恢复还校验所属身份和随机会话标识。网页后端使用各节点独立的 monitor_key。公开的原版游戏列表和 Mod 游戏传输继续服务普通玩家。

中转与落地接受 TOML 或同字段的 JSON 文件，按 .json 扩展名识别。每 2 秒检查配置、证书、私钥和图标。配置解析、证书加载、落地地址解析或新端口绑定失败时保留原配置并重试。远端拨号和密钥是否匹配由实时健康检查反映。

新连接使用更新后的路由、预算和凭据。同一侧的新旧连接共享更新后的 HY2 总预算，已排队的发送按原定时刻完成。已有游戏流沿用原目标、单连接限额及已协商参数。更改端点或移除密钥会影响后续重连。轮换时保持中转身份名称稳定，同步更新落地 [node_keys] 和中转 [exit].key。长连接监控每次请求均重新检查当前授权。

## 落地访问日志

落地默认在配置文件旁写入 `loranatransmit-access.jsonl`，每行一个 JSON 对象。只记录游戏转发尝试，状态查询、健康探测和同一会话切线不会重复计数。示例配置如下，可热重载。

```json
"access_log": { "enabled": true, "max_bytes": 16777216 }
```

当前文件和上一份 `.1` 各使用一半额度，默认合计最多 16 MiB，最小配置为 4096 字节。调小后保留能放下的最近完整记录。关闭后停止写入，已有文件保留。每个落地实例使用独立配置目录。Linux 新文件权限为 0600，请限制目录访问，避免把 IP 日志放到网页公开目录。

- `unix_ms` 为落地时间戳，单位毫秒。`relay` 来自落地 `node_keys` 中通过鉴权的条目名。建议每个中转使用独立密钥，条目名填 `LoranaTransmit_位置`。改中转显示名时也要同步改此标签。
- `relay_ip` 为落地看到的中转地址。`player_ip` 为中转在会话开始时看到的 TCP 或 QUIC 对端地址，经过 NAT 或前置代理时可能是共享出口。落地信任已鉴权中转的报告。旧中转或尚未协商地址扩展时为 null。地址元数据在落地剥离，目标服继续接收原版握手。
- `result` 为 forwarded、target_unavailable 或 handshake_failed。forwarded 表示已向目标写入握手，玩家是否最终进入世界由目标服决定。日志独立线程写入，队列满或磁盘异常时会报告错误，游戏转发继续。

升级建议先落地、再中转。新版中转通过已有鉴权探测协商地址扩展，旧落地仍可转发。客户端无需升级即可记录原版玩家 IP。

## HY2 带宽预算

每个方向按发送方视角填写。中转的 listen_budget 面向玩家，exit.budget 面向落地。落地的 listen_budget 面向所有中转。单位为十进制 kbit/s，100 Mbps 填 100000。数值 0 表示该项不设固定上限。

| 参数 | 含义 |
| --- | --- |
| send_kbps | 该侧共享的 HY2 有效载荷发送预算 |
| receive_kbps | 该侧共享的接收预算，通过读取背压控制，并参与速率协商 |
| peer_send_kbps、peer_receive_kbps | 单条 QUIC 连接的发送和接收预算。节点间多个玩家通常共享一条连接 |
| burst_kib | 允许短时突发的令牌桶容量。0 自动，按速率约 100 ms，限制在 16–1024 KiB |
| bulk_kib | 自动模式的单向短突发门槛，默认 16 KiB，0 关闭突发偏好。节点填写在中转的 exit.budget，玩家填写在对应服务器的 properties 项 |
| window_kib | 每个逻辑连接、每方向保留的未确认字节上限，TCP 和 HY2 共用。0 默认 256，显式值限制在 32–8192，按需分配 |
| rate_guided | 默认 false 使用 Quinn BBR。true 启用实验性速率引导，参考协商带宽、RTT、丢包调整在途窗口。排队明显或持续拥塞时回到 BBR 窗口 |

两端交换接收预算，发送同时受本地总量、单连接限制和对端接收通告约束。示例假设节点可持续跑 100 Mbps，给应用层填 90000，留出协议头、重传和其他业务空间。上下行不对称时分别填写。两个配置区的总额独立，共用一张网卡时要一起核算。预算约束应用载荷，实际网卡流量还包含握手、重传和探测。原版及 TLS/TCP 路径使用系统拥塞控制。

玩家示例上行 1000、下行 8000、突发 256 KiB。按需发送，空闲时只有探测和保活。区块加载主要消耗下行，若确实要求双向 1 Mbps，可将两项都设为 1000。窗口过小会限制高延迟路径吞吐。100 Mbps、100 ms 对应约 1221 KiB 在途数据，单个玩家很少需要占满整条节点链路。弱机先限制 max_players，再按实测调整窗口。

传输实现采用 HY2 HTTP/3 认证、接收速率协商和可靠 TCP 流子集。仅接受内部固定游戏服务，流内承载 LoranaTransmit 自有恢复协议，两端需配套部署。速率引导为本项目实现，尚未验证与官方 Brutal 等效。节点无需 sing-box。

## 选路与恢复

中转省略 exit.prefer 启用自动，或设置 tcp、hy2。Mod 单独选择第一段。自动评分考虑近期平均 RTT、抖动、尾部峰值及失败，切换有连续样本门槛和冷却。主备控制连接通常每 5 秒和 20 秒采样，节点之间共享。单个游戏流另有小型保活。正常只在一条路径发送游戏内容。

自动模式首次连接时给并行质量探测最多 150 ms。两路表现接近时优先 HY2，争取在首次地图加载前就选好路径。手动偏好仍允许故障转移。

在线期间按每名玩家、每段链路分别记录有效载荷。约 250 ms 内单向累计达到 bulk_kib 时，即使只出现一次突发，也会考虑 HY2。切换要求两路样本新鲜，HY2 最近探测成功，平均 RTT 增量至多为 35 ms 与 TCP RTT 的 25% 中的较大值，抖动增量至多 15 ms。最近一次突发后的 90 秒内优先保持健康的 HY2，链路退化时可提前退出。保护期结束后，只有 TCP 评分明显更好才主动回切。该偏好仅影响本会话。加密后按流量推断，已交付的数据无法追溯加速。

主动交接时先在新路上确认同一会话。两个方向各自在旧路最后一帧后写入交接标记，后续字节走新路。接收端读到标记才开始消费新路，继续沿用原有确认位置。准备失败时旧路继续转发。交接途中断流则进入恢复流程。建议先升级落地，再升级中转和 Mod，旧端无法确认主动交接。

TCP 开启 NODELAY，Linux 支持时设置 16 KiB 未发送队列低水位。只给代理的累计确认预留约 6 ms 合并机会，游戏数据就绪即可写入。大块和结束确认立即排队。系统 TCP 拥塞控制和接收窗口保持系统管理。

硬恢复通过身份校验和随机会话标识关联原会话，按递增代次隔离旧数据。两方向分别累计确认并保留有界缓存，恢复只补未确认范围。硬断流在约 20 秒窗口内尝试恢复。目标 TCP 断开、节点重启、两路持续不可达或游戏先超时都可能导致掉线。此时玩家需要重新登录。

## MOTD 与延迟

中转支持热更新 [motd]。支持文本组件、颜色、样式、两行文本、gradient 双端 RGB 渐变、维护模板、版本、人数和玩家样本。服务器头像使用最大 18000 字节的 64×64 PNG。把图片放在中转配置文件旁，在已有的 JSON `motd` 对象中加入 `"icon": "icon.png"`，或在 TOML 的 `[motd]` 中写 `icon = "icon.png"`。路径相对于配置文件，文件名可自定。配置和图片都支持热重载，约两秒后刷新列表即可。原版玩家也能看到头像。右侧增强闪电由 Mod 独立绘制，无需提供图片。占位符见示例。人数按已接通目标的本地活跃游戏连接统计。show_names 默认关闭，打开后展示握手中提供的名字。

- 玩家悬浮样本显示玩家到当前中转的 RTT。原版取系统 TCP 统计，增强连接取会话回显。缺样本显示问号。
- 原版列表 Ping 穿过中转到落地。游戏内原版 Tab 由目标服控制。
- Mod 列表额外加落地到目标的近期连接 RTT。版本名末尾的 [hyp:数值] 为兼容原版状态编码的标记，65535 表示未知。HUD 依据当前路径及近期分段样本估算总延迟。
- 落地约每 15 秒对固定目标做一次 TCP 可达性检查，目标服可能记录短连接。就绪只证明传输可达，游戏登录仍取决于目标服。

[motd] 下的 summary 为网页简介，environments 是可筛选的适用环境列表。markup 和 offline_markup 优先于原有 description 和 offline。标记先转为原版文本组件，再替换占位符和计算渐变。

```toml
[motd]
summary = "华南入口，晚高峰建议与香港线路对比。"
environments = ["移动", "联通", "华南"]
markup = '<gradient colors="#ff95c5,#bc9bff,#75e6da"><b>{node}</b></gradient> · {online}/{max}<br><span style="color: gold; font-style: italic">{route}</span> · 落地 {exit}'
offline_markup = '<color=#ff9977><b>{node}</b></color><br>当前状态 {state}'
```

支持 b、strong、i、em、u、s、del、strike、obfuscated、br、font、span、color 和 gradient。颜色可用 #RRGGBB 或 Minecraft 常见颜色名。渐变支持 from/to 或 colors 的 2–8 个色标，可跨嵌套格式。span 的 style 支持 color、font-weight: bold、font-style: italic、text-decoration: underline 或 line-through。用 &lt; 和 &gt; 表示文字尖括号。未知标签和无效样式会拒绝本次配置。

## Fabric 客户端

LoranaTransmit 0.7.0 使用同一个 JAR 支持 Minecraft 26.1、26.2 和 26.3，启动时自动适配进服提示和菜单导航。通用整合包的 mods 目录放置 LoranaTransmit，dependencies 下按游戏版本提供 Fabric API 和 Mod Menu。只安装当前游戏版本的依赖，每个 Mod 保留一份。下表列出已验证的组合。

| Minecraft | Fabric Loader | Fabric API | Mod Menu |
| --- | --- | --- | --- |
| 26.1 | 0.19.5 | 0.145.1+26.1 | 18.0.2 |
| 26.2 | 0.20.1 | 0.161.0+26.2 | 20.0.4 |
| 26.3 | 0.19.5 | 0.167.0+26.3 | 21.0.2 |

### 玩家只填原版地址

移走旧版 HypProxy JAR，放入 LoranaTransmit 和匹配游戏版本的 Fabric API。Mod Menu 可选。客户端只使用 Java 25。TCP、QUIC、HY2 鉴权、带宽控制和会话恢复都在游戏进程内完成。Mod 不启动外部程序，不提取可执行文件，也不按操作系统或 CPU 架构分包。节点继续运行 Rust 版本。

同一份 JAR 面向 Windows、Linux 的 x64 和 ARM64，也可用于能运行相应 Java 版 Minecraft 的 Android 启动器。运行环境需包含完整 Java 25 功能（含虚拟线程、java.net.http、TLS 1.3 和证书库），允许回环 TCP、外部 TCP 和 UDP。游戏本身的图形、本机库和 Fabric 兼容性仍由启动器提供。Android 基岩版无法加载 Fabric。Windows x64 和 Linux x64 已做无窗口联调，其他架构及 Android 尚待实机验证。

客户端通过 Kwik、Flupke 等纯 Java 库连接 HY2。保留带宽协商、双向速率预算、突发额度、恢复窗口和切线。拥塞控制由 Java QUIC 库负责。旧客户端实验选项 rate_guided 不再生效，节点侧仍可使用。依赖版本、许可证和源码地址见 JAR 内 META-INF/loranatransmit。

直接在多人游戏添加原来的域名、IP 或带端口的地址，也可以直接连接。原版负责解析，包括 Minecraft SRV。Mod 沿用实际解析出的 IP 和端口。列表刷新时，支持增强连接的服务器在延迟信号格左侧显示薄荷绿闪电，人数和悬停区域同步左移，悬停可看说明。图标表示节点声明支持，进服提示和 HUD 线路才表示增强连接已经建立。目标延迟未知时仍显示图标。

同一行、同一解析结果的状态可复用 60 秒。直接连接、缓存过期或落点改变时，客户端在连接线程发一次有时间上限的原版状态请求。普通服务器或未返回能力信息的服务器走原版。支持增强的节点默认自动选择 HY2 或 TCP。已选择增强后若鉴权或两条线路都失败，会提示连接失败。不会自动重放登录。可在 Mods → LoranaTransmit → 配置中选“原版”关闭增强。

### 部署与信任

节点显示名可设为 `LoranaTransmit_广州` 等，名称不参与能力识别。旧节点的状态标记和线路协议保持兼容。给公开节点部署受信任的 TLS 证书，证书应覆盖玩家输入的域名。使用 SRV 时也遵循这一规则。使用 IP 时证书应覆盖该 IP。中转的实际端口同时开放 TCP 和 UDP。

本地配套测试版另外内置旧测试中转的单张公开证书。只有完全匹配该证书时才使用测试身份 `relay.hyp.test` 验证，仍检查证书有效期与握手签名。该测试身份可用于不同接入地址，请只向信任该测试节点的人分发。通用公开构建省略 `-PrelayCertificate`。其他自签节点仍可通过文件手动指定信任信息，参考 [servers.properties](examples/servers.properties)。手填身份或证书会直接请求增强连接，适合禁止状态查询的私有节点。

### 全局连接设置与 HUD

打开 Mods → LoranaTransmit → 配置，直接选择自动、HY2 优先、TCP 优先或原版并保存。无需录入服务器地址。模式和带宽在下次连接生效，显示设置保存后立即生效。优先线路不可用时允许切换，实测请看 HUD 上的实际线路。游戏命令 `/loranatransmit auto`、`tcp`、`hy2` 可临时调整下次连接偏好，保留 `/hyp` 简写。保存设置会清除临时偏好。

设置写入 `config/loranatransmit/client.properties`，上次配置备份为 `client.properties.bak`。升级后全局模式默认为自动，原来按主机保存的模式（包括关闭）和带宽不再生效。旧文件保留，仅兼容读取手动指定的私有证书信任信息。

- 游戏 HUD 控制常驻面板。总延迟控制线路旁及进服提示中的估算值。服务器列表的延迟和增强图标独立保留。
- 未安装 OneConfig 时可选四角。安装对应版本的 OneConfig、Fabric Language Kotlin 和 PolyCompose 后，可用“保存并编辑 HUD 位置”或 OneConfig 的 HUD 编辑器拖动、缩放 LoranaTransmit。OneConfig 保存位置，内置面板停止重复绘制。编辑器离线预览的 85 ms 是示例。
- 基础诊断显示两条入口探测的延迟和抖动、中转到落地和目标的分段延迟、游戏上下行速率和待确认数据。显示延迟为估算，缺失样本用横线表示。
- 详细诊断增加切线、断线恢复、应用层补发字节和 HY2 统计。丢包率按当前 QUIC 连接被判丢的上行包数除以发送包数计算。重传率按重复发送的 STREAM 字节占全部发送 STREAM 字节的比例估算，包含探测重发。两项随 QUIC 重连重新累计，HY2 备用时也包含探测。RTT 波动取 QUIC RTT 变化估计。纯 Java 无法跨平台读取 TCP 内核丢包和重传率。
- 两级诊断默认关闭。刷新可选 250、500、1000、2000、5000 毫秒，默认 1000。只读取本地计数和既有探测结果，不增加发包。更快刷新不会让远端样本提前到达。

### 启动器长时间等待

先检查实例里只有一份 LoranaTransmit，移走旧 HypProxy。使用 Java 25 和对应版本的 Fabric API。可在复制的实例里只保留 Fabric API，分别加、去 LoranaTransmit 做对照。Mod Menu 可选。

在实例的 `logs/latest.log` 搜索 `LoranaTransmit`。从 `Client initialization started` 到 `Client hooks registered` 是本 Mod 注册钩子的时间。到 `Minecraft CLIENT_STARTED` 还包含游戏和其他 Mod 的初始化。传输会话只在连接支持增强的服务器时启动。若仍出现 posix_spawn 错误，请核对实例的 Mod 列表并移走旧版，0.5.0 的传输层没有启动子进程的路径。

如果连游戏日志都没有，先看启动器的启动记录、Java 路径和退出码。也可临时给该实例的 Java 25 增加下面这一项 JVM 参数，复现后移除。

```text
-Xlog:startuptime=info,gc=info:file=lt-jvm-%p.log:uptime,level,tags:filecount=2,filesize=1M
```

JVM 会在启动工作目录生成带进程号的日志。找不到文件时检查工作目录、写权限和启动器是否实际拉起 Java。若有 JVM 日志但没有 Mod 初始化记录，结合启动器输出查依赖解析和游戏早期加载。分享前遮盖登录令牌、账号和个人路径。该参数仅用于定位，无法修复启动失败。

开发时可运行 `gradle -p fabric timeStartupBaseline timeStartupWithMod` 对比 Fabric 加载和相关类转换。两项都不创建游戏窗口，也不覆盖完整启动耗时。

## 网页后端

配套 npm 线路台使用 nodes.json 管理上报凭据、静态目录和旧版主动探测。详见[状态站部署](web/README.md)。

把所查询节点的 monitor_key 单独写入私有 monitor.toml。使用 Python 3.11 标准库即可验证。

```sh
python examples/monitor.py edge.example.org 31042 play.example.org relay-public.pem monitor.toml
```

实际网页后端可导入 Monitor，按节点保持连接，串行轮询并缓存结果。断线后重新创建对象，保留最后成功时间。网页和历史存储由独立后端实现。

健康查询复用游戏 TCP 端口，TLS 1.3 ALPN 为 hyp-health/1。握手后发送 1 字节长度和 monitor_key 的 UTF-8 字节。空闲超时 65 秒。整数均大端。

| 操作 | 响应 |
| --- | --- |
| 01 | 81 |
| 02 | 固定 24 字节，常规轮询只需此项 |
| 03 | u16 长度，随后为类型、长度各 1 字节的字段。类型 1/2/3/4 分别是偏好切换、失败探测、全部会话迁移和其中主动交接的累计数，值为 u64 |
| 04 | u32 长度和 UTF-8 JSON，含名称、简介、环境、容量、版本、渲染后 MOTD 和图标。同一连接内容未变时长度为 0，图标未变时省略 icon 并沿用上次值 |

状态帧依次为角色、状态、路径位图、保留位各 u8，本地人数和运行秒数各 u32，样本年龄秒、HY2 RTT、HY2 抖动、TCP RTT、TCP 抖动、目标 RTT 各 u16。延迟单位 ms，65535 未知。角色 1 中转、2 落地。状态 0 启动、1 就绪、2 降级可用、3 不可用、4 未知或过期。状态 3 时，若两条路径均不可用则表示中转到落地中断，否则表示目标不可达。位图最低三位分别表示 TCP 可用、HY2 可用、优先 HY2。网页应单独显示监控连接失败。

## 源码与验证

在 hyp 目录执行 `cargo build --locked --release --bins`。Fabric 使用 Gradle 9.6、JDK 25。构建时从 TerraformersMC Maven 获取 Mod Menu API，也可用 -PmodMenuJar=本地绝对路径 指向与游戏匹配的 Mod Menu JAR。单独构建 Mod 只需执行 `gradle -p fabric jar checkMixins`。Gradle 从 Maven 获取 Java 传输依赖并嵌入 JAR。通用 JAR 默认输出到 `fabric/build/public-client/26.1/libs/`。私有配对版输出到 `fabric/build/paired-client/26.1/libs/`。私有测试版可另传 `-PrelayCertificate=测试中转公开证书的绝对路径`。用 `-PminecraftVersion=26.2` 或 `-PminecraftVersion=26.3` 选择测试环境，并给 checkMixins 传入 `-PverifyJar=通用JAR的绝对路径`，可以让三个环境加载同一个发布文件。三个角色分支共享协议和测试基线。

构建节点和客户端后，执行 `python tests/java_client.py target/release` 检查发布 JAR 及全部嵌套依赖，并在回环网络验证两条线路拒绝错误证书、双向断路恢复、自动切线和字节一致性。测试需要 PATH 中可用的 Java 25。

```sh
cargo test --locked
cargo clippy --all-targets -- -D warnings
python tests/loopback.py target/release --web --bulk
python tests/tcp_workload.py target/release
python tests/loopback.py target/release --reverse --soak
```

tcp_workload.py 在中转到落地之间模拟单向 20 ms 传播、每方向 8 Mbit/s 的 TCP 链路。两组各发送 100 次 32 字节交互，间隔 50 ms。第二组每十次附带一次 96 KiB 下行突发。统计两方向 TLS 记录及字节，包含控制流量，排除 TCP/IP 头。该脚本用于同环境版本对照。

在 Linux 本地模拟器中，以 8a7eb65 为基线，三轮取中位数。固定 TCP 小包组每 100 次交互的 TLS 记录从 406 降至 306，TLS 字节从 19971 降至 17771，交互中位数从 41.22 ms 变为 42.11 ms。带区块突发组的 p99 从 91.78 ms 变为 91.21 ms。毫秒级差异受模拟器调度影响。该测试支持减少记录数和小包流量的结论，公网延迟和地图加载速度仍需按实际线路测量。

联调脚本在临时目录生成一次性证书，启动本地模拟目标、一个落地和两个中转。测试结束后进程退出。测试覆盖二进制数据、状态、带宽预算和人为断路。真实公网晚高峰效果、官方 HY2 独立互通、完整正版登录与游戏界面仍需实机验证。
