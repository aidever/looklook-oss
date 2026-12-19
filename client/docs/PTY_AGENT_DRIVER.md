# 对标差异与重构方案

2026-12-18 · 基线 `aidever/looklook-oss@fc40565`。以下路径以该仓库根为准。改动在公开仓库，私有控制面仓库不在本次改动内。下次全量导出前需同步这些源文件，避免覆盖。

## 现有边界与失效模式

`protocol/` 由平台和客户端共享。实际 PTY IPC、终端帧和历史请求在 `client/crates/term-proto`，编码使用 bincode。网关转发 `looklook-term.v1`，DOM 和 GPU 都经 `src-term/dom/conn.js` 接入 `term-web`。每个会话持有一个 PTY、VT 内核、有限历史和多个 viewer，每个 viewer 有自己的编码器、输入确认水位、可见性和背压。关闭浏览器只脱离 viewer。Unix 通过 openpty、setsid 和 TIOCSCTTY 建立控制终端，交接用 SCM_RIGHTS，Windows 使用 ConPTY。

`instances.rs` 按启动类型、预览设置、容器、隐藏实例和 AGY 官方配置选择 native 路径。`chat/agent.rs` 连接 transcript、旧 ANSI 读屏、权限答复和 native adapter。`chat/native/grid.rs` 保留 DIM、反色、宽字、组合字符和终端模式。独立工具 `tools/agent-term-poc` 共享 adapter，后台 `hidden_tui.rs` 供额度重置和回退使用。`src-ui/pages/ChatView.jsx` 消费 phase、dialog 和能力，提交标题、标签及序号。`TerminalView.jsx` 承载终端。应用层无需从字节流猜审批或额度。

|失效场景|基线原因|处理与可验证结果|
|---|---|---|
|同步重绘出现半帧或丢失末尾|快照读操作强制 flush，EOF 两条路径却都可能漏 flush|轮询只看已提交网格，正常更新沿用 DEC 2026 结束或 100 ms 超时，EOF 合并收尾并先刷新再通知|
|撤销审批、误报空闲|有进程但抓屏失败走到 not_running，单次输入框即可触发中断推断|区分 RPC 错误和缺失，清空候选，原有静默窗后要求连续两次同阶段、同审批 ID、同 busy 的输入框，保留 live 和压缩保护|
|弹窗卡住或误确认|相同 phase 内先覆盖 dialog 再比较，标题相同就能通过旧标签，对光标缺失有猜测|保留旧值比较，重读标题、目标和移动结果，原生多重高亮禁用 Enter，工具拒绝猜审批下标|
|输入残留或丢失|控制字符混入粘贴、写入失败提前确认、刷新沿用旧编号但 WASM 从 1 起步|粘贴与按键分离，成功写入再推进水位，连接对象持有编号，新页面新编号，网络重连沿用原编号|
|退出和上下文丢失|进程探测消费退出码，强杀后只 try_wait 一次，事件订阅积压静默跳过|保留 Child 已回收状态，强杀后 wait，EOF 短暂等候状态，订阅缺口断开后由现有 watcher 重新订阅并取元数据|

## 可复核的参考

三个仓库在独立临时目录按 HTTPS 浅克隆，只借鉴机制。固定版本便于复核。

- [otty 443d8d8](https://github.com/otty-shell/otty/tree/443d8d8bd6006e161cc5d4c439bc22cee6b12c7b/crates) 的 `ui/terminal/src/paste.rs` 按 DECSET 2004 分帧，剥离 ESC，普通换行转 CR，重跑命令把清行、粘贴、Enter 分开。`vte/src/parser.rs` 和 `surface/src/surface.rs` 管解析与屏幕模式，`pty/src/unix.rs` 先探测、挂断、给宽限期再 kill 和 wait。`agents/core/src/config_dir.rs` 按 profile 隔离配置目录，`agents/plugins/src/account_usage.rs` 由对应 provider 读取额度。所查代码没有给出可复用的 AGY 按键协议。LookLook 保留 TUI 的 LF 与 Ctrl-J 语义，浏览器终端保留 CR。
- [cmux d83937d](https://github.com/manaflow-ai/cmux/tree/d83937d73ff0e9c7e57507fcc00d483e42b3b343/CLI) 的 `CMUXCLI+AgentHookCatalog.swift` 为 Codex 映射 SessionStart、UserPromptSubmit、Stop 和工具事件。`CMUXCLI+ClaudeHookSettings.swift` 分开 PermissionRequest、Stop 和 StopFailure。`FeedEventClassifier.swift` 单列原生授权提示。AGY 的 PreInvocation 对应提交，Stop 和 turn-completion 对应回合结束，SessionEnd 也可只是回合边界。这是 cmux 的兼容策略，不能据此认定 AGY 进程退出。[DeviceTerminalMirrorSession.swift](https://github.com/manaflow-ai/cmux/blob/d83937d73ff0e9c7e57507fcc00d483e42b3b343/Sources/Devices/DeviceTerminalMirrorSession.swift) 用网格回放建立序列起点，去掉回放已覆盖部分，缺口时重新定位。
- [tmux f6ebea9](https://github.com/tmux/tmux/tree/f6ebea9400f2e8bfb6471bebfc5f1271b01a7a05) 的 `cmd-paste-buffer.c` 同时检查请求和应用模式，`input.c` 处理 1049 与 2026，`server.c` 回收 SIGCHLD，`window.c::window_pane_destroy_ready` 检查缓冲和状态。它没有三种 CLI 的语义状态机。这里采用同样的职责分离。
- [Warp Blocks 公开文档](https://docs.warp.dev/terminal/blocks/) 将命令与输出作为可操作单元。这里只对照交互语义，不推断其内部 PTY、审批或账号实现。LookLook 的历史仍由 transcript、rollout 与 ACP 日志负责。

## 驱动与账号边界

|工具|权威数据与取消|原生界面和额度|
|---|---|---|
|Codex|[app-server](https://developers.openai.com/codex/app-server/) 的 turn、审批 request 和完成事件，按 turn 中断。hook 等待时普通输入框不能代替答复|识别 ›、编号选项和 esc to interrupt，模式走 /permissions。仅空提示框前的明确告警复用 exhausted。自动切换仍检查 quota_seq、容量、目标 profile 和 thread 绑定|
|Claude Code|[hooks](https://code.claude.com/docs/en/hooks) 的 PermissionRequest、Stop 及失败路径，另有 stream-json 控制请求。旧 PTY 以 Esc 请求停止|双横线输入框、窄屏 spinner、计划菜单和可取消额度等待。BTab 切模式。hook 和同屏审批并存时防止瞬时消失误撤。现有 guard_limit 和 sdk_switch_profile 保留|
|AGY|默认 ACP 的 session/prompt、权限 option ID、session/cancel。额度可能以成功回合末尾告警返回|横线框、Keyboard 导航提示、BTab、模型选择器排除滑条。复用 agy_profiles::quota_reply，真实轮换由 agy_quota_out 和 agy_switch_profile 处理。原生仅官方配置，ACP 语义来自仓库实现|

输入通道保留裸 Input、SendLiteral、SendKeys、Paste 的区别。方向键遵循 DECCKM，退格为 DEL，原聊天分块打字使用 Ctrl-J，清行按 Ctrl-U 与退格逐行拼接。Ctrl-C 和 Ctrl-D 通过显式按键通道交给 tty 行规程或 raw 应用。Esc、信号、EOF、回合结束互相独立。屏幕告警可供上层提示，未经 provider 核验不能触发换号、重发或代答。

## 事件与恢复契约

原 GET `/api/instances/{id}/agent-tui` 返回 state、actions。POST 仍按 expected 全状态比较，过期返回 409，按钮只来自当前状态。沿用原权限。没有修改控制面路由、二进制判别值、持久化或默认开关。

GET 追加 `?since=0` 获取首帧，随后传上一次响应的 cursor。响应增加 events 和新 cursor。先应用 output，再应用 state_changed，最后消费 approval_requested、rate_limited 或 exited。output.rows 是零基行号和替换文本对，空字符串清行。reset 为真时丢弃旧视口。状态相同的重复采样不会再次提示。首次、游标失效、会话不匹配、PID 变更、尺寸变化和主副屏切换均重置。客户端应按顺序轮询并原子保存游标与视口。缓存仅在本进程，最多 64 个基线，读取时淘汰超过 60 秒未使用的项。

这是两个观察点之间的可见文本差量，可能跳过两次采样之间出现又消失的状态。颜色、光标、历史和无损二进制帧仍走原终端协议。Hello 帧号匹配才续用编码器，未匹配走全帧。隐藏 viewer 根据 epoch 与序号补历史。断线期间的瞬时 OSC 通知不保证重放。Unix 接管进程没有原 Child，信号退出或 EOF 后短时间内拿不到状态时 exit_code 可以为 null。

## 终端驱动 + 现有对话界面（`native_tui` + `ChatView`）

开启 `preview_term_agent`（以及 `preview_claude_tui` / `preview_agy_tui`）后，底层仍以 `termd` 真实 PTY 运行各引擎原生交互式 TUI（无 `claude -p stream-json`、无 `codex app-server`、无 `agy acp`、无 `LOOKLOOK_*` hook 注入），同时**保留 `chat_ui: true` 与现有 `ChatView` 对话界面**（终端标签页照常展示真实运行中的原生 TUI）：

- **记录读取**：Claude 读 `<config_dir>/projects/<slug>/<session>.jsonl`（`Transcript`），Codex 读 `$CODEX_HOME/sessions/.../rollout-*.jsonl`（`Rollout`），Agy 通过 `agy_log::DiskReader` 增量跟读 `$AGY_DATA_DIR/brain/<uuid>/.system_generated/logs/transcript.jsonl`。
- **会话发现与重绑**：`Chat::check_screen_native` 结合 `termd.snapshot()` + `native::adapter::AgentAdapter::classify(&GridView)` 驱动 `Idle`/`Running`/`Tui`/`Detached` 状态与 `TuiDialog` 弹窗，并通过 `session_probe`（含 `/clear`、`/new` 自动重绑）与 `guess_conversation` 兜底绑定磁盘记录文件。
- **输入、中断与快捷设置**：消息提交、图片粘贴、中断（`Escape`）、弹窗选项（`dialog_choose`/`dialog_cancel`）、`/clear`/`/new`（`fresh`）、`relaunch`/`restart`、模型/模式/思考强度/快速模式切换全部经 PTY 按键通道驱动；用量查询继续复用 `usage_tui.rs`。

## 终端用量查询（`src/usage_tui.rs`）

开启对应引擎的原生 TUI 预览开关（`Settings::native_launch`）时，官方账号用量查询改走 `hidden_tui` 真实 PTY，不再拉起 `codex app-server` 的 `account/rateLimits/read` 或无头 `claude -p /usage`、`agy -p /usage`；未开启预览开关时沿用原通路，第三方 API 服务商继续走 `provider_quota.rs`。

- **防风控与节流**：全局单并发锁（同一时间最多运行 1 个后台查询 PTY）、10 分钟缓存、单账号 60 秒最小冷却（手动刷新跳过 TTL，仍走串行队列）。解析不全时保留原始屏幕文本并降级返回，绝不触发自动换号。
- **Codex**：启动时传 `-c check_for_update_on_startup=false --no-alt-screen`，跳过启动更新/信任弹窗后分步发送 `/status` + `\r`，从 `Session status` 解析 `5h limit`、`Weekly limit`（`% left` 折算为已用百分比）与重置时间；TUI 模式下 `reset_credits`/`reset_cards` 置空，隐藏一键用重置卡按钮。
- **Claude Code**：在真实 PTY 启动交互式 `claude` 并发送 `/usage` + `\r`，退出后删掉空会话 transcript；优先采信 Claude Code 回写到 `.claude.json` 的精确 `cachedUsageUtilization`，未回写时以屏幕解析兜底。
- **AGY**：先查本地凭据，已登录时在隔离 `HOME` 下启动交互式 `agy` 发送 `/usage` + `\r`，按 `Gemini` / `Claude and GPT` 分组解析 5h 与每周额度。

## 验证入口

在 client 下执行以下命令。三份 *-driver.json 为合成场景，按两字节切分 VT 流，测试中注入 OSC、清屏、同步更新、审批、取消后输入框、限流和非零退出。原有 testdata 保留真实历史抓屏。termd 生命周期测试另外运行真实 shell。

```sh
cargo test --locked -p looklook-client chat::
cargo test --locked -p termd --lib
cargo test --locked -p termd --test integration -- --test-threads=1
cargo test --locked -p agent-term-poc -p term-core -p term-proto -p term-web
npm test
npm run build
```

还需在登录环境核对不同版本和语言的弹窗、慢速流式输出、真实配额恢复与跨 profile 续接，验证 Windows ConPTY、macOS 交接和弱网下的多端竞争。两个独立 IPC 之间仍可能发生外部按键或会话替换，状态比较不能保证跨进程原子性。

### 手工复核事件

在已启用原生预览、有终端访问权和写会话权限的管理台发起请求。以下为示意，行号从 0 起算，调用方只用最新请求的结果覆盖本地状态。

1. GET `/api/instances/{id}/agent-tui?since=0`，保存返回的 cursor。首次 output 应含 reset 和全屏行。
2. 在终端键入一个字符，带上次 cursor 读取。只替换 output.rows 中列出的行，保留未提到的行。重复读取同一新 cursor，画面未变时 events 应为空。
3. 弹出审批后记下 state，先在另一端改变选项，再以旧 state 作为 expected 提交 confirm，应得到 409。重新读屏后由用户决定。若没有唯一的选中项，actions.confirm 为空。
4. 断开并重新打开同一页面。网络重连保留待确认输入，整页刷新则重新建立输入序号。令观察游标过期后再获取，检查全帧回补。另开会话传入先前游标，应收到当前会话的全帧。
5. 在未启用预览的实例复核原 app-server、stream-json 或 ACP 通路。终端事件不应改写 profile、触发自动批准或改变默认引擎。

## 本次实测记录

Linux 上按测试用例去重，共 564 项通过。范围限于下表，没有运行整个 Rust 客户端的所有测试。

|检查|结果|证据边界|
|---|---:|---|
|chat::|243 通过，15 默认忽略|含三种 CLI 网格回放、消抖、审批、配额和配置切换|
|实例、成员路由、守护进程超时|17 通过|包括并发实例隔离和权限表|
|termd 单测和集成|6 + 7 通过|其中 3 个生命周期测试另重复 15 轮；集成覆盖 FD、SCM_RIGHTS、OSC、恢复、resize、trzsz|
|agent-term-poc、term-core、term-proto、term-web|6 + 8 + 7 + 8 通过|三种场景各用真实 Unix PTY 运行脚本，逐字节核对 bracketed paste、Enter、Esc、Ctrl-D 和返回码 17|
|隔离的 Codex app-server|3 通过|从默认忽略项中单独运行，分别验证双进程账号隔离、助理配置切换和本地模拟 provider 往返。测试使用临时 HOME 和 CODEX_HOME，未请求真实模型|
|npm test|259 通过|Vite 生产构建成功，有大块体积提示，已更新终端静态资源|

单独在隔离 HOME 中启动本机命令，未登录。Codex 0.177.3 与 agy 1.6.0 进入登录界面，启用备用屏，双 Ctrl-C 后退出码为 0。Claude Code 2.1.352 在拒绝连接的代理下显示网络错误并返回 1。三者均开启括号粘贴。此处观察到的启动界面不代表已验证真实在线回合。未经实际网络、账户授权与模型调用验证的行为以回放和本地模拟结果为限。
