# LoranaTransmit

面向 Minecraft Java 版的中转、落地、Fabric 客户端和线路状态站。原版与 Mod 使用同一个游戏地址，支持 SRV。中转和落地使用 Rust，客户端使用 Java 25。

[下载发行包](https://github.com/LoranaAurelia/LoranaTransmit/releases/latest) · [通用 Mod](https://github.com/LoranaAurelia/LoranaTransmit/releases/latest/download/LoranaTransmit.jar) · [节点与客户端配置](README.zh-CN.md) · [状态站](web/README.md)

![线路台示例，图中为演示数据](docs/dashboard.png)

## 玩家

安装适配游戏的 Fabric Loader、Fabric API 和一份 LoranaTransmit.jar。支持 26.1、26.2、26.3。Mod Menu 可选。移走旧版。照常输入中转地址，列表右侧闪电表示支持增强，进服 HUD 显示实际线路。默认自动选路，也可选择 HY2 优先、TCP 优先或原版。

公共版按玩家输入的地址校验证书。使用 SRV 时，证书仍应覆盖输入的域名。自签部署可使用管理员提供的公钥配置。不要把私钥交给玩家。

## 部署第一条线路

下载 Linux x64 套件并解压。需要 Python 3.11 或更高版本生成配置。示例使用日本移动优化入口、Lumen/IIJ、芝加哥落地和 mc.hypixel.net:25565。请替换域名和带宽预算。

```sh
python3 deploy.py init deployment \
  --id jp4 --region 日本 --carrier 移动 --route Lumen/IIJ \
  --join jp.example.org:31042 --exit-address chicago.xuetao.host:31042 \
  --report-address status-direct.example.org:31043 --site hyp-magic.xuetao.host
```

命令只新建目录，每次独立生成证书及凭据。对三台机器分别复制对应子目录。不要公开整个 deployment。

| 目录 | 启动 | 需要的入口 |
| --- | --- | --- |
| exit | `./start.sh` | 31042 TCP 和 UDP，建议仅允许中转及管理来源 |
| relay | `./start.sh` | 31042 TCP 和 UDP，供玩家使用 |
| web | Node.js 24，`npm start` | 31043 TCP 直接接收上报，3080 仅本机，由 HTTPS 反代 |

**公开部署前**，在中转安装覆盖玩家域名的可信 TLS 完整证书链和对应私钥，替换 relay/server.pem 和 relay/server.key。续期时同步更新。这样公共 Mod 才能免配置验证。保留生成的自签证书时，将 private-client-option 中两份文件合并到玩家实例的 config/loranatransmit，公开证书可以分发。落地和上报端各自的证书身份与拨号地址独立，不要随意修改。

在非特权账户下运行各进程。限制私钥、节点配置、SQLite 和访问日志目录权限。先启动落地和状态站，再启动中转。确认站点出现节点、游戏能列出 MOTD、原版能加入，并在允许 UDP 的网络核对 HY2。1002 是配置上限，实际容量取决于内存、带宽、文件描述符和连接恢复窗口。请逐步增加并发。不能保证长时间断网后仍然保持会话。

## 新增其他主机

只需原落地和状态站的**公开证书**。示例创建另一条线路，不覆盖现有文件。

```sh
python3 deploy.py add deployment-hk \
  --id hk1 --region 香港 --carrier 移动,联通 --route CMI \
  --join hk.example.org:31042 --exit-address chicago.xuetao.host:31042 \
  --report-address status-direct.example.org:31043 --site hyp-magic.xuetao.host \
  --exit-public deployment/exit/server.pem --status-public deployment/web/private/server.pem
```

将 merge-into-exit.json 的新条目合并进落地 node_keys，将 merge-into-site.json 的新条目合并进站点 reporting.credentials。原有条目保留。两个服务会热重载。将新 relay 目录部署到新主机，再配置该主机的玩家证书。接入旧部署时还要用 --exit-name 和 --report-name 指定原证书身份。

## 日本模板怎么改

- [中转 JSON](examples/relay.json) 的 exit.address 是落地拨号地址，report.address 是站点上报地址，report.join 是玩家加入地址。report.id 决定节点身份和历史归属，不同机器不要共用。
- report.category 默认示例为 Hypixel，可换成其他游戏服。region、route、motd.environments、motd.summary 控制网页信息。修改地区和运营商时同步更新 MOTD 两行与悬停说明。模板生成器可以一次填好。
- 第一行显示 Lorana Transmit - Hypixel 和地区，第二行显示运营商、线路与落地 RTT。{exit} 是中转到落地，{target} 是落地到目标。原版列表延迟近似玩家到落地，Mod 有样本时再加目标段。
- 悬停人数显示选线站域名和最多 12 个本中转玩家名。原版列表不支持点击这里的链接，部分客户端在零人时不展示悬停。名字来自客户端登录握手，未经目标服身份确认。公开前确认隐私偏好。可将 show_names 设为 false 匿名，或将 sample_limit 设为 0 只留说明。show_player_latency 控制是否附加玩家到中转的延迟。
- 头像可在 motd 中设置 `"icon": "icon.png"`，相对中转配置目录，使用 64×64 PNG，最多 18000 字节。更改配置或图片后约两秒刷新列表。
- [落地 JSON](examples/exit.json) 控制目标、每个中转的独立密钥和访问日志。示例占位凭据不可直接使用。优先用生成器。
- [状态站说明](web/README.md) 包含凭证轮换、热重载、下载和可用率统计。默认使用 GitHub 公共 Mod。已有配对证书的私有部署请使用本地配对下载，或迁移到公开可信的玩家证书。

## 从源码构建

Rust 使用 `cargo build --release --locked --bins`，再给部署工具传 `--bin target/release`。客户端使用 JDK 25 和 Gradle 9.6，运行 `gradle -p fabric jar checkMixins`。状态站在 web 下直接执行 `npm start`。其他测试和协议限制见 [详细说明](README.zh-CN.md)。本项目的使用场景受到 [ZBProxy](https://github.com/layou233/ZBProxy) 启发。项目独立于 Mojang、Microsoft、Hypixel。
