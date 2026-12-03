# 桃枝线路台

使用 Node.js 24，最低 22.13，依赖内置 SQLite。无需安装 npm 依赖。运行 `npm start`，浏览器访问 http://127.0.0.1:3080/ 。生产环境通过 HTTPS 反代这个地址。只代理 HTTP 服务，不要把配置目录作为静态站点公开。

## 中转主动注册

使用部署工具生成的 web 目录即可启动。手工部署可复制 nodes.push.example.json 为 nodes.json。首次无配置运行只会生成空目录配置。HYP_CONFIG 可以指定配置文件路径。路径相对于配置文件所在目录。每两秒重读配置，错误配置不会替换上一份有效设置。

- 浏览器访问公开的网页端口。中转单独连接 reporting.host 和 reporting.port，默认 31043/TCP。此端口是 TLS 1.3 长连接，ALPN 为 lt-report/1。请使用直达主机的 DNS 或 IP，常规 HTTP CDN 不能转发它。
- 站点使用 reporting.cert 和 reporting.key 作为服务端证书和私钥。中转 report.server_name 校验证书身份，report.ca 指向公开证书。使用受信任的公共证书时可以省略 ca。
- 每个中转单独生成随机口令。中转 report.key 保存原文，站点 reporting.credentials 保存 id 到口令 SHA-256 十六进制摘要的映射。只对口令本身求摘要，不带换行。部署工具会生成配对值。删除条目立即撤销该中转的上报权限，轮换时两边同步更新。
- report.join 是玩家复制的游戏地址。category、region、route 分别控制游戏分类、地区和线路。运营商标签及介绍来自中转 motd.environments 和 motd.summary。站点不接收玩家 IP、玩家列表或落地密钥。
- 中转通过验证并提交首份状态后上线，每 15 秒复用长连接上报。未变化时只发送长度和 24 字节状态，站点回复一字节确认。图标仅在注册时传输。失联自动退避重连，游戏服务独立运行。
- 超过 50 秒没有有效上报，标记失联。满 7 天从公开列表清除，保留凭证，回来即可重新注册。使用站点时钟。静态目录和后端主动查询节点不自动过期。两种模式可混用，id 不能重复。

## 展示与下载

首页可同时筛选游戏、运营商、线路状态和关键词。每分钟记录中转到落地的均值和峰值。七天阵列每格三小时，展示该区间最差状态。每 15 秒最多计一次，单路可用计入分子，确认故障计入分母，失联、未知和站点停机不当作正常样本。新站不会补造历史。可用率描述已观测的内部线路，不能证明每个运营商都能接入。主动查询模式另做一次真实 MC 列表回显。

历史和最近注册资料保存在 private/status.sqlite，重启保留。请为每个站点提供独立的可写持久目录，单进程运行。备份时使用 SQLite 在线备份或停机后连同 WAL 一起备份。

默认 `download: "github"` 跳转到仓库最新 Release 的 LoranaTransmit.jar。使用专属配对版时，将确认可公开的客户端放入 downloads/LoranaTransmit.jar 并设 `download: "local"`。网页显示该文件 SHA-256。切勿把服务端包放在此位置。

## 兼容已有主动查询和静态目录

最简写法是直接用数组管理。address 是玩家复制的地址，host 是后端实际连接的 IP 或域名，key 填该中转的 monitor_key。使用公开信任证书时可省略 ca。未填写 host 的条目只展示静态资料。

```json
[
  {
    "address": "play.example.org",
    "host": "192.0.2.10",
    "port": 31042,
    "serverName": "play.example.org",
    "ca": "private/gz-public.pem",
    "key": "替换为该中转自己的监控口令"
  }
]
```

也可用下面的对象格式配置全局选项和每条线路的补充说明。可选 listen 对象包含 host 和 port。每 2 秒检查 JSON、同目录 .env 和受信证书，增删、顺序、密钥、监控端点、采样间隔、打赏地址和监听地址都支持热更新。配置错误或新端口绑定失败时继续使用上次有效配置。修改系统环境变量或 HYP_CONFIG 路径需要重启。页面每 10 秒同步一次，点击刷新可立即读取后端快照。

```json
{
  "intervalSeconds": 15,
  "supportImage": "https://hyp-magic.xuetao.host/assets/pv-qr.jpg",
  "nodes": [{
    "id": "gz",
    "name": "LoranaTransmit_广州",
    "address": "play.example.org",
    "route": "华南入口",
    "badge": "推荐",
    "reference": "广州 180 ms",
    "summary": "配置中转之前显示的简介",
    "environments": ["移动", "联通"],
    "monitor": {
      "host": "192.0.2.10",
      "port": 31042,
      "serverName": "play.example.org",
      "gameHost": "play.example.org",
      "ca": "private/gz-public.pem",
      "keyEnv": "HYP_GZ_KEY"
    }
  }]
}
```

- address 是给玩家复制的地址，可带端口。monitor.host 是后端实际测试的 IP 或域名，IPv6 单独填写地址。端口默认 25565。若要从域名查 Minecraft SRV，在 monitor 内加 `"srv": true`。同一域名有多个节点时建议每个节点明确填写实际地址。
- serverName 对应中转证书身份，gameHost 用于原版状态握手。使用 hyp-init 生成的证书时，把中转 server.pem 放到示例指定位置。ca 相对于配置文件解析。公开信任证书可省略 ca。
- 使用 keyEnv 时在配置同目录 .env 中写入 `HYP_GZ_KEY=中转配置里的monitor_key`，也可以直接设置同名环境变量。每个中转使用独立随机值和独立变量名。后端只需要监控口令和公开证书。直接填写 key 时请限制 nodes.json 读取权限。该文件已加入 Git 忽略列表，网页服务器只公开固定静态文件和展示快照。玩家地址和节点展示文字对页面访客可见。
- monitor 设为 null 可保留静态线路。supportImage 为打赏二维码 HTTPS 地址，点击支持按钮后加载，省略即可隐藏。可用 category 指定游戏分类。
- 使用本次构建的中转程序。监控请求协商 hyp-health/1，先验证 TLS 和独立监控口令，再读取 02 状态及 04 展示资料。后端另外执行一次原版服务器列表查询和 Ping，验证中转到落地的回显。每个采样周期只由后端执行，访客刷新只读取快照。


运行 `npm test` 测试解析、过期和历史统计。完整联调从项目根目录运行 `python tests/reporting.py target/release` 和 `python tests/loopback.py target/release --web`。
