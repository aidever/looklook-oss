<div align="center">

<img src="assets/readme/logo.svg" alt="看看 Looklook" width="88" height="88">

# 看看 Looklook

**Claude Code、Codex、Antigravity 跑在自己电脑上，手机浏览器随时看一眼、回一句。**

自研持久终端，关掉网页任务照样运行。不用公网 IP，不改路由器，手机不用装 App。

[![GitHub stars](https://img.shields.io/github/stars/aidever/looklook-oss?style=flat&logo=github&color=6366f1)](https://github.com/aidever/looklook-oss/stargazers)
[![Release](https://img.shields.io/github/v/release/aidever/looklook-oss?label=release&color=0ea5e9)](https://github.com/aidever/looklook-oss/releases/latest)
[![Downloads](https://img.shields.io/github/downloads/aidever/looklook-oss/total?color=10b981)](https://github.com/aidever/looklook-oss/releases)
[![License: AGPL-3.0](https://img.shields.io/badge/license-AGPL--3.0-blue)](LICENSE)
[![Platforms](https://img.shields.io/badge/platform-Linux%20%7C%20macOS%20%7C%20Windows-lightgrey)](#支持的平台)

[官网](https://looklook.dev) · [下载](https://looklook.dev/download) · [文档](https://looklook.dev/docs) · [路线图](https://looklook.dev/roadmap) · [版本发布](https://github.com/aidever/looklook-oss/releases)

**简体中文** · [English](README.en.md)

[![36 秒看懂看看](assets/readme/hero-zh.png)](https://looklook.dev/media/looklook-promo-zh.webm)

<sub>▶ 点击观看 36 秒演示</sub>

</div>

## 试用 Looklook Next

电脑端 1.118.0 Beta 默认打开经典版。在「设置 → 外观」选择「打开 Next」，即可在另一个窗口继续。原来的经典版窗口保持打开，Next 无法加载时也可以回去。保存后的内容共用，草稿和未保存的编辑留在各自的窗口。详见[使用和回退说明](client/next/docs/TRIAL.md)。

## 为什么做看看

让 Claude Code、Codex 或 Antigravity 跑一个大任务，人却得出门。它跑到一半停下来问你一句或等你批准一条命令，你不回，它就一直等到你回到电脑前。

看看把你笔记本、Linux 服务器或 NAS 上的所有 AI 会话、持久终端、文件、Git 与内置浏览器工作区放到一个专属地址下。手机浏览器打开，看看 AI 干到哪了，点按钮批准、回一句话或贴张截图，然后继续干别的。任务一直在你自己的电脑上跑。

## 快速开始

```bash
curl -fsSL https://looklook.dev/install.sh | sh   # Linux / macOS：安装为后台服务，校验 SHA-256
looklook login                                    # 可选：开通远程访问，用手机批准登录
```

装好就能用，不用注册：在这台电脑上打开 `http://127.0.0.1:1234`，开启局域网访问后同一 Wi‑Fi 下的手机也能打开。想出门在外也能用，再运行 `looklook login` 开通远程访问，登录后会显示你的专属地址。Windows 和 macOS 也可以到[下载页](https://looklook.dev/download)装桌面版。

## 免费版和远程版

|  | 免费版 | 远程版 |
| --- | --- | --- |
| 价格 | 免费，不用注册 | 新用户注册送一年，之后暂定 ¥9.99/月（海外 $7.77/月） |
| 自研持久终端 `looklook-termd`，关掉网页任务照样跑 | ✓ | ✓ |
| Claude Code、Codex、Antigravity、Kimi、Qwen Code 或任何命令行 | ✓ | ✓ |
| 原生对话界面、跨机任务看板、内置助理、多代理工作台 | ✓ | ✓ |
| 文件与 Office/PDF 预览、项目 Markdown 文档、Git、SSH 主机、Facet 浏览器工作区 | ✓ | ✓ |
| 多账号额度统计、Claude 翻译官、MCP 工具、资源守护与 30 天主机监控 | ✓ | ✓ |
| 飞书（卡片交互与续聊）、企业微信、钉钉、Bark、ntfy 通知 | ✓ | ✓ |
| 同一 Wi‑Fi 下用手机打开 | ✓ | ✓ |
| 在外面用手机、任何浏览器打开（专属 https 地址，全链路端到端加密） | — | ✓ |
| WebRTC 优先直连、加密中转自动切换，支持公网 HTTPS 直连 | — | ✓ |
| 最多 7 台电脑一页管理、访问码直连共享电脑、只读实时围观链接 | — | ✓ |
| 配色、字体等设置在电脑之间自动同步 | — | ✓ |

价格为暂定，开放付费时会根据服务器成本上下调整；付费通道目前还没开放。

## 功能

- **三大 AI 原生对话 + 任意命令行。** 原生提供 **Claude Code、Codex、Antigravity** 对话界面（命令卡片、Diff 审阅、按钮审批、发图、按账号统计用量与输出速度、跨会话引用与手动接力）；Kimi、Qwen Code、Gemini CLI、OpenCode、htop、vim 等在终端里照常运行，支持官方订阅、API Key、Bedrock、Vertex、国产 Coding Plan 和自建网关。
- **自研持久终端，任务不掉线。** 自研跨平台持久终端守护进程 `looklook-termd`（免配 tmux），支持 zstd 流式压缩、手机 Esc/Tab/方向键/Ctrl 按键条与 OSC 52 剪贴板；关网页、断网或零重启热更新，会话都还在。
- **内置 AI 助理与多代理编排。** 常驻助理具备混合记忆召回、定时任务与跨会话检索；多代理工作台（Workbench）支持可视化编排与实时节点抽屉，把复杂任务拆给多个 Agent 协同完成。
- **Claude 翻译官（出口 IP 语言对齐）。** 输入中文自动按当前出口 IP 所在地区转写为当地语言（默认开启防泄漏拦截）；Claude 的回复、方案、提问、待办、子代理、工具说明与思考内容自动译回中文，支持「译文 / 双语对照 / 仅原文」一键切换。
- **一页管多机 + 共享协作。** 一个账户最多同时登录 7 台电脑，同仓库自动合并为同一项目；所有会话在任务看板按「等你处理 / 正在干活 / 刚结束」分组；支持凭访问码直连共享电脑统一查看会话和文件，也能生成只读实时围观链接（`/s/chat/<token>`）。
- **文件、文档、Git、SSH 与内置浏览器工作区。** 浏览和预览文件（PDF、Word、Excel、带 Git 历史的项目 Markdown 文档），支持拖拽上传整个文件夹（带批量进度与重试）和 `rz`/`sz`/`trzsz`；内置 Git 暂存提交、加密 SSH 主机与文件传输，以及 **Facet 浏览器工作区**，可实时查看网页画面并让 AI 受控操作。
- **适合无显示器的服务器与资源守护。** 以 systemd 用户服务或 launchd 运行，支持小补丁零重启热更新；自带 30 天 SQLite 历史的主机监控（CPU / 内存 / Swap / 磁盘 / 网络）、**资源守护**分级告警与一键清理（可交助理排查），以及按设备开启的出口 IP 定时监控与 AI 网络连通性检测。
- **通知与安全网。** 飞书卡片直接允许、拒绝、回复并续聊，也支持企业微信、钉钉、Server酱 / PushPlus、Bark、ntfy（带勿扰时段、合并发与卡住提醒）；危险命令先停下来等你确认，每一轮自动存检查点，改坏了能回退。

## 和其他方案比

|  | 看看 | Claude Code Remote Control | Codex 远程 | Happy | SSH + 组网 + tmux |
| --- | --- | --- | --- | --- | --- |
| 手机要装什么 | 什么都不用，浏览器即可 | Claude App | ChatGPT App | Happy App | SSH 客户端 + 组网 App |
| 支持的 AI | 原生支持 Claude Code / Codex / Antigravity + 任意命令行 | 只有 Claude Code | 只有 Codex | Claude Code、Codex | 任何命令行 |
| 能用的登录方式 | 订阅、API Key、Bedrock、Vertex、国产 Coding Plan、多账号切换 | 只支持 claude.ai 订阅 | ChatGPT 账号 | 命令行能用的都行 | 命令行能用的都行 |
| 看到的是什么 | 原生对话 + 持久终端 + 文件/Git/浏览器工作区 | 对话 | 对话 | 对话 | 完整终端 |
| 网络配置 | 不用，WebRTC 直连优先 / 加密中转 / 可选公网直连 | 不用 | 不用 | 不用 | 每台设备都要装组网 |
| 关网页后会话还在 | 在，自研 `looklook-termd` 持久守护 | 在 | 在 | 在 | 自己配了 tmux 才在 |
| 多台电脑一页看 | 最多 7 台 + 访问码直连共享电脑 | — | — | 可以 | 一次连一台 |
| 手机上的 Esc / Ctrl / 方向键 | 有 | 不是终端 | 不是终端 | 不是终端 | 看客户端 |

## 工作原理

```
手机 / 任意浏览器 ◀══ WebRTC 端到端加密（优先 P2P 直连 / 自动中转）══▶ looklook 客户端 ──▶ looklook-termd
                                ▲                                              │
                                └── 平台：账号、信令路由、短时访问令牌          └── 可选：公网 IP 自动 HTTPS 直连
```

- 远程访问管理台和终端时，浏览器与本应用之间直接建立 WebRTC 端到端加密通道（[`src/rtc/`](client/src/rtc)），能 P2P 直连就直连，否则经加密中转转发；客户端主动对外连出，不需要开放任何入站端口。
- 拥有公网 IP 的服务器还可开启公网 HTTPS 直连（[`src/direct_tls.rs`](client/src/direct_tls.rs)），由本机自动向 Let's Encrypt 申请 IP 证书，不经中转直连本机。
- 每个远程请求都带平台签发的短时令牌，**由本应用校验**后才会到达终端或接口（[`src/gateway/`](client/src/gateway)）。持久终端守护进程 `looklook-termd` 仅通过本机 Unix Socket / Named Pipe 通信。
- 本地控制台监听 `0.0.0.0:1234`，默认只允许本机访问；局域网访问和 IP 白名单需手动开启，访问码可选（[`src/gateway/access.rs`](client/src/gateway/access.rs)）。
- 跑在 Docker 里？宿主机浏览器是经网关（如 `172.17.0.1`）访问容器的。启动时加 `--local-from 172.17.0.1`（或环境变量 `LOOKLOOK_LOCAL_FROM`，逗号分隔的 IP 或网段），就会被当作本机，MCP 令牌等仅限本机的设置也能在那里改。

## 安全，说清楚

- **全链路端到端加密：** 远程打开管理台、对话、文件与终端时，浏览器和你的电脑之间走 WebRTC 端到端加密通道（[`src/rtc/`](client/src/rtc)），中转只转发密文，看不到任何终端、对话或文件内容，也不保存业务数据。双方密钥指纹由平台签发凭证和电脑设备密钥担保，中间人无法替换。
- **数据留在本地。** 会话、项目文件、SSH 凭据（本机 ChaCha20-Poly1305 加密）都在你自己的电脑上。
- **不碰 AI 订阅令牌。** 看看在你的电脑上直接启动官方 `claude`、`codex`、`agy` 命令行，不读取、不保存、不转发你的订阅令牌，也不模拟官方客户端。
- **安装包在这个仓库里构建。** 本仓库的 `client-linux`、`client-windows`、`client-macos` 工作流分别构建各平台安装包（先发 beta，三个平台齐了由 `client-release` 转正式版），并附带 `SHA256SUMS` 发布，安装脚本和应用内更新都会校验。签名的更新清单、代码签名和 macOS 公证在路线图上；目前首次运行时 Windows SmartScreen 和 macOS Gatekeeper 会有提示。

发现漏洞？请看 [SECURITY.md](SECURITY.md)。

## 使用统计

默认开启，未登录也会统计。检查更新时，客户端向当前 HTTPS 服务端额外发送一个随机安装标识。服务端根据出口 IP 估算国家和省份，统计表只保存标识散列、大致地区和最近上报时间。管理员可查看近 30 天用户数和地区分布。统计不关联账户，不收集主机名、命令、文件或对话。

在「设置 → 关于看看 → 使用统计」关闭，或在启动前设置环境变量 `LOOKLOOK_TELEMETRY=0` 或 `DO_NOT_TRACK=1`。关闭后停止上报，超过 30 天未上报的记录在每日清理时删除。

## 哪些开源，哪些是托管服务

本仓库包含**桌面应用 / 客户端**（`client/`）和**客户端 ↔ 服务端协议**（`protocol/`）。客户端采用 AGPL-3.0-or-later，协议采用 MIT（见[许可证](#许可证)）。客户端不登录就能在本机和局域网里完整使用。远程访问经由看看的托管服务（账号、中转、专属地址），需要看看账号：新用户注册送一年，之后的价格见[免费版和远程版](#免费版和远程版)。

## 支持的平台

| 平台 | 安装包 | 说明 |
| --- | --- | --- |
| Linux x86_64 / arm64 | `.tar.gz` + `install.sh`（systemd 用户服务） | 支持无图形界面 |
| macOS（Apple 芯片） | `.dmg` 桌面版，或 `.tar.gz` + `install.sh` | 暂未公证 |
| Windows x86_64 | `-setup.exe` 桌面版，或 `.zip` | **Beta**；暂未代码签名 |

## 常见问题

**能用我的 Claude / ChatGPT 订阅或国产 Coding Plan 吗？** 能。看看不碰 AI 助手的登录，终端里能用的（订阅、API Key、Bedrock、Vertex、自建网关）通过看看照样能用。

**会不会被当成第三方工具封号？** 看看只是启动官方的 `claude`、`codex`、`agy` 命令行，和你自己在终端里敲一样；登录和令牌都由它们自己管。看看不读取、不保存、不转发你的订阅令牌，也不模拟官方客户端。多个 Claude Code 账号是用官方的 `CLAUDE_CONFIG_DIR` 分开的配置目录（[`src/claude_profiles.rs`](client/src/claude_profiles.rs)）。

**需要公网 IP 或开端口吗？** 不需要。客户端主动连到中转并尝试 WebRTC 直连，NAT、运营商大内网、家用路由器后面都能用。如果你有公网 IP，也支持开启自动 HTTPS 直连。

**手机断网了会怎样？** 电脑上什么都不影响。会话由 `looklook-termd` 持久守护，重新打开页面就回到原处。

**不用托管服务能用吗？** 1234 端口的本地控制台在本机可用，开启后局域网也能用；从外网访问要经过托管信令与中转。

## 路线图

接下来：签名更新与安装包签名公证、更多通知渠道（Slack、Telegram、邮件…）、云端 AI 助手、团队云端协作、更多中转地区。详见[完整路线图](https://looklook.dev/roadmap)。在 [Issues](https://github.com/aidever/looklook-oss/issues) 提需求或点 👍，会影响开发顺序。

## 支持一下

如果看看帮你省了几趟跑回电脑前的路，**[点个 ⭐ Star](https://github.com/aidever/looklook-oss/stargazers)** 吧，这是其他开发者发现它的主要途径。也欢迎推荐给整天跑 AI 助手的朋友。

交流反馈：QQ 群 1029871265，或在 [Issues](https://github.com/aidever/looklook-oss/issues) 提建议。

[![Star History Chart](https://api.star-history.com/svg?repos=aidever/looklook-oss&type=Date)](https://star-history.com/#aidever/looklook-oss&Date)

## 从源码构建

需要 Rust、Node.js 20+、python3 + fontTools（字体）。

```bash
cd client
npm ci && npm run build                        # Web 控制台 → static/
scripts/fetch-vendor.sh fonts linux-x86_64     # 字体与随包工具 → vendor/（校验 SHA-256）
cargo build --release                          # → target/release/looklook 与 looklook-termd
```

检查：`cargo test`、`cargo clippy --all-targets`、`npm run check:locales`。提交 PR 前请先看 [CONTRIBUTING.md](CONTRIBUTING.md)。

| 目录 | 内容 |
| --- | --- |
| `client/` | 客户端：Rust 服务、自研持久终端（`crates/termd`、`crates/term-core`、`crates/term-gpu`）与 React 控制台（`src-ui/`） |
| `protocol/` | 客户端 ↔ 服务端协议：请求签名、网关令牌、DTO、错误码 |

## 许可证

客户端（`client/`）采用 [GNU Affero General Public License v3.0 or later](LICENSE)。如果你运行修改后的版本并通过网络向他人提供服务，需要向他们提供源码（AGPL 第 13 条）。应用的设置页链接到本仓库。

协议 crate（`protocol/`）保持 [MIT](protocol/LICENSE)，因为托管服务也在用它。

1.34.0 及以前的客户端版本以 MIT 发布，仍可按 MIT 使用；所有版权持有人都同意了这次变更。

聊天视图改编自 CloudCLI UI（https://github.com/siteboon/claudecodeui）的部分代码，见 [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md)。

内置的第三方组件列在 [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md)。许可证只覆盖代码；Looklook / 看看 的名称和标志不授权给分叉使用。
