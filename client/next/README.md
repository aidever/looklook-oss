# Looklook Next

Looklook Next 是可与经典版并行使用的 NSH 客户端。电脑端从 1.118.0 Beta 起内置 Next，默认打开经典版，在「设置 → 外观」点击「打开 Next」即可另开窗口。经典版和 Next 都连接同一台正在运行的看看。保留原应用、原数据目录和原更新渠道。拿到试用包可直接阅读[打开与回退说明](docs/TRIAL.md)。

手机试用版 1.0.10 可以从「通过网页登录」选择电脑。配合电脑端 1.118.1 Beta 的工作区使用，支持逐层返回、恢复当前连接和核对断线前的发送结果。手机应用单独安装。

- [应用结构、权限和恢复](docs/ARCHITECTURE.md)
- [功能对应关系及验收边界](docs/PARITY.md)
- [在 macOS 和 iOS 上构建](docs/APPLE.md)

## 本地运行

在 `looklook-client` 下运行。使用 Node.js 22.18+ 或 24，Native Shell 0.11.0 和支持 Rust 2024 的当前稳定工具链。`nsh check` 需要为移动端文件导出模块生成类型。第一次构建需下载锁定依赖。Linux 的 NSH 桌面窗口需要 GTK 4 与 WebKitGTK 6。仅运行解压后的桌面试用包无需安装开发工具。

```sh
npm ci
npm run next:test
npm run next:build
npm run next:trial
```

`next:trial` 会在回环地址启动静态资源和转发入口，检查本机服务并打开浏览器。已安装的看看仍然负责业务。若只检查两端资源，执行 `node next/scripts/trial.mjs --check`。需要自己打开地址时使用 `--serve`。端口和连接规则见[试用说明](docs/TRIAL.md)。

原生包的工作区也来自这个入口。先构建 Web，再选择目标。

```sh
npm run next:build -- linux
npm run next:build -- windows
npm run next:build -- macos --arch arm64
npm run next:build -- android
npm run next:build -- android --usb
npm run next:build -- ios-simulator
```

Android 需要 SDK Platform 36、Build Tools 36.0.0、JDK、NDK 和目标 ABI 的 Rust 标准库。USB 调试包另需 Python 3、可用的 Android 调试密钥及 `aapt2`、`zipalign`、`apksigner`。`--usb` 默认构建 ARM64、ARMv7 与 x86_64。可另传 `--abi=x86_64` 等单一目标。只有名为 `Looklook Next USB.apk` 的最终文件带回环例外。生产签名、商店上传和自动更新均不在这些命令内。

手机回归时，在隔离设备上输入 `qa.example.invalid?d=pc_1`，保持软键盘展开，只点一次「连接」。即使未连上，强制停止并重开应用后也应直接尝试该地址，连接设置里仍有电脑编号。再试从搜索列表一次点选结果，用系统返回逐层关闭。无头测试的 `press` 会调用按钮回调，系统键盘是否截获第一次点击需要在设备或模拟器上验证。

### 服务内置入口

如果在自己的开发环境编译同时带两份界面的 Rust 服务，先按仓库开发说明准备好经典版资源，再执行以下命令。

```sh
npm run next:build
cargo build --locked --features next-ui --bin looklook
```

该开关提供 `/next/` 和 `/static/next/`。经典版在「设置 → 外观」核对同源的内置入口，旧服务返回经典页面时不会误判为就绪。`/` 仍打开经典版。调试构建运行时需要保留生成的资源目录。使用试用包可以跳过这项构建。不要同时在同一个数据目录启动两份服务。

### 复现检查

`next:browser` 使用隔离的浏览器和模拟服务。`next:live` 只启动自己的本机测试服务和终端，临时目录内创建测试文件，结束后关闭浏览器和测试服务。若要覆盖 Office 和视频，还可在一个独立目录安装测试依赖并生成合成文件。以下是 Linux 示例，浏览器路径按本机安装位置填写。

```sh
npm test
npm run next:test
cargo test --locked --manifest-path next/shell/ext/next-export/Cargo.toml --no-default-features
cargo test --locked --features next-ui --bin looklook -- gateway::assets::tests project_snapshot_preserves_other_windows_updates
npm install --prefix next/.tmp/check playwright-core docx@9.21.0 pptxgenjs@4.0.1 exceljs@4.4.0 pdf-lib@1.17.1
export NODE_PATH="$PWD/next/.tmp/check/node_modules"
export PLAYWRIGHT_CHROMIUM_EXECUTABLE_PATH=/usr/bin/chromium
export NEXT_OFFICE_FIXTURES="$PWD/next/.tmp/fixtures"
node next/tests/fixtures.cjs "$NEXT_OFFICE_FIXTURES"
export NEXT_SHOTS="$PWD/next/.tmp/shots"
npm run next:browser
export NEXT_LOOKLOOK_BIN="$PWD/target/debug/looklook"
export NEXT_TERMD_BIN="$PWD/target/debug/looklook-termd"
NEXT_NO_PDF_VIEWER=1 npm run next:live
NEXT_EMBEDDED=1 npm run next:live
NEXT_EMBEDDED=1 NEXT_LIVE_CASES=entry npm run next:live
```

`NEXT_LOOKLOOK_BIN` 和 `NEXT_TERMD_BIN` 可指定已构建的兼容程序。第一个模式走便携入口，第二个模式要求服务编译时启用 `next-ui`。`NEXT_ENGINE=webkit` 与 `PLAYWRIGHT_WEBKIT_EXECUTABLE_PATH` 用于 WebKit。`NEXT_LIVE_CASES` 可选 `paired,device,files,editor,share,desktop,touch,tools,mobile-tools,git,create,network,cache,chat` 的组合。`network` 在 Chromium 下模拟 10 Mbps 下载与 120 ms 延迟，核对首次启动的回退入口和草稿输入。`cache` 在本机不加限速，首次打开后离开页面，再次进入时确认减少了传输字节且能恢复草稿。`NEXT_REPEAT=4` 可让这两项分别用四组独立的浏览器缓存重复测试。`git` 只在临时目录创建无远程源的仓库，检查变更、历史、上传和下载。浏览器自动化结果与手机真机、平台签名、第三方登录分别记录。

用 `NEXT_FILES_ONLY=1 npm run next:browser` 单独验证起始目录、切换设备、同名文件、下载队列与批量下载。用 `NEXT_LIVE_CASES=device,share,editor npm run next:live` 检查设备已移除时拒绝访问本机同路径文件、并行编辑、断线保留草稿、读取冲突、文件大小排序及手机连续分享。分享测试只在浏览器的系统接口处截取临时文件内容，包含保持长度不变的外部写入。不会打开真实收件人或对外发送。

单独检查弹窗受限、同屏独立窗口切换身份时，运行 `NEXT_HANDOFF_ONLY=1 npm run next:browser`。在 Playwright 的桌面 Firefox 上，可用下面两条命令对照保留与关闭经典版标签页。测试在真实终端返回后只点一次，检查输入焦点、同一进程的变量和每次命令的准确行数。可用 `PLAYWRIGHT_FIREFOX_EXECUTABLE_PATH` 指定 Playwright 对应的 Firefox。Firefox 只运行桌面用例。

```sh
NEXT_ENGINE=firefox NEXT_LIVE_CASES=desktop npm run next:live
NEXT_ENGINE=firefox NEXT_LIVE_CASES=desktop NEXT_CLOSE_CLASSIC=1 npm run next:live
```

用 `NEXT_LIVE_CASES=desktop,touch NEXT_SWITCH_CYCLES=6 npm run next:live` 连续往返六次，交替复用和重开经典版页面。每次写独立文件，逐行核对进程号、变量和输入没有重复。

用 `NEXT_LEGACY_ONLY=1 npm run next:browser` 检查缺少随手聊目录、配置读取失败、工作台空记录与复制会话时的权限和版本差异。用 `NEXT_LIVE_CASES=tools,mobile-tools npm run next:live` 对照真实网关提供的接口和电脑、手机宽度下的显示。下面的 `chat` 用例在旧服务上从全局「新会话」入口选择项目，在有随手聊目录的服务上从项目入口开始。

团队档案柜可单独运行 `NEXT_TEAM_ONLY=1 npm run next:browser`。本机模拟组织、团队、版本接口和预览站点，实际上传、下载并比较字节。用例覆盖 Web 预览窗口隔离、手机外链确认、只读团队、旧服务兼容和请求中途切换窗口。完整的团队写入和派发需要服务端支持私密保存、版本核对和任务领取。启动试用包不会修改服务端或迁移数据。设备签名、个人站点和主站入口的区别见[应用结构](docs/ARCHITECTURE.md)。

可选的 `chat` 用例需要 Linux、已安装的 Codex CLI、`ip`、`unshare` 和上面的可执行文件变量。它验证两种宽度下从 Next 发首句，在原版继续追问，返回 Next 并刷新时两次请求各执行一次，未发送草稿仍留在原窗口。便携模式会在点击「经典版」之前停止 Next 监听和现有连接，追问完成后才重新监听。测试目录是临时的，模型接口只在回环地址返回预定文字。运行时检查网络隔离，不能使用现有账号或真实模型。普通 `next:live` 不会自动跑这个用例。

```sh
NEXT_LIVE_CASES=chat unshare -Urnmpf --mount-proc --kill-child sh -ec 'ip link set lo up && exec node next/tests/live.cjs'
```

在上述命令中再设置 `NEXT_LIVE_BRANCH=1`，检查桌面版从第一条问题复制会话。支持分支的服务应只增加一个副本，不含后续对话和草稿，返回后原输入仍在。没有分支接口的服务应保留原会话，不产生副本。两者均核对没有产生额外模型请求。

用 `NEXT_KEYBOARD_ONLY=1 npm run next:browser` 检查键盘焦点、进入专注阅读、用鼠标拖选用户原文及 Markdown 标题、返回完整导航后保留草稿。在旧服务上做 `network` 和 `cache` 测量时，会经过文件夹选择器打开同一个临时项目，点入输入框后才写入。用时包含浏览器自动操作和当前机器的负载。

用 `NEXT_DELAYED_COPY=1 npm run next:browser` 检查复制会话期间换账号、切窗口、迟到的能力检查与失败后的重试。文件保存并发检查在 `NEXT_LIVE_CASES=editor npm run next:live` 中运行，先暂存返回的目录快照，第二次写入并验证磁盘及列表后才让旧快照抵达。

用 `NEXT_MISSING_ONLY=1 npm run next:browser` 检查新会话附件保存中刷新、拒绝写入、文字存储空间不足、换工具和重新添加附件。正常刷新等当前附件写入完成，故障测试则在读取附件字节时主动中断。用 `NEXT_BOOT_ONLY=1 npm run next:browser` 在第一份脚本悬挂时打开经典版，检查阅读器加载失败时重试以及加载中取消或切换会话。

用 `NEXT_READER_TIP_ONLY=1 npm run next:browser` 在触屏模拟中打开专注阅读、输入中文、返回原会话、核对终端提示。再在返回键及抽屉遮罩下面放置计数按钮，核对关闭时零次点击，主动再点时恰好一次。Chromium 和 WebKit 要分别执行。

用 `NEXT_READER_KEYS=1 npm run next:browser` 核对被覆盖的原文不会重复命中、滚动位置、返回焦点、输入框内查找、跳转快捷键和子任务审批。用 `NEXT_BOOT_ONLY=1` 检查阅读器加载期间出现菜单的情况。手动核对时在专注阅读里拖选唯一的消息标题，用浏览器查找确认只有一个命中。再点击回复输入框，按 Ctrl+F 或 ⌘F，核对完整对话的查找栏可见且之前的输入还在。

在隔离的 Chromium `chat` 命令里设置 `NEXT_OPEN_COMPARE=4`，交替打开同一条两轮对话在经典版和 Next 里的链接。每次从独立浏览器环境开始。分别记录本机冷启动、同一标签页从空白页返回，以及模拟 10 Mbps 和 120 ms 延迟的冷启动。日志中 `OPEN` 行的 `visible` 是找到第二条回复的毫秒数，`input` 包括实际点进输入框并写入中文，`bytes` 统计本机非 API 响应传输量。测试会复查输入保留、原窗口草稿和模型请求次数。

用 `NEXT_REALM_ONLY=1 npm run next:browser` 核对远程站点的启动。测试在本机创建独立的 Service Worker，确认 NSH 的隐藏页面与后续模块按预期加载，并模拟站点错误地返回登录页时经典版仍可打开。真实远程连接还依赖站点和设备上的配套代码。

用 `NEXT_HTML_ONLY=1 npm run next:browser` 检查从远程电脑打开长网页，预览失败后重试、放大、切电脑和没有权限的情况。测试含 Web 和模拟原生宿主的手机宽度。开发服务器的 `scripts/check-html-preview.cjs` 另测原版的完整网页、跟随和源码分页。

用 `NEXT_REMOTE_ONLY=1 npm run next:browser` 检查远程浏览器和 AI 工作空间。模拟单独窗口的画面不可用，核对取消授权和重试。把第一个窗口的成功回执推迟到选中第二个窗口后，检查只加载当前窗口、释放之前的连接且没有申请整个浏览器的画面。分别用桌面与手机宽度运行。实际的窗口画面仍需 Facet 专用 Gecko 支持。

用 `NEXT_VIEWPORT_ONLY=1 npm run next:browser` 检查手机可见区域、软键盘、缩放、回到前台和审批。另用 `NEXT_APPROVAL_ONLY=1` 只检查计划、命令审批和终端弹框切换时的键盘操作。使用本机模拟响应，断言请求的次数和内容。真实计划请求编号的校验见 `delayed_plan_decision_cannot_approve_the_replacement`。

配套客户端服务为等待中的请求分配 JavaScript 能准确表示的整数。每次启动随机选择计数起点，降低重启后与旧页面重号的概率。修改意见在交给翻译器前先核对计划，结束后在确认操作的同一把锁中再核对。旧客户端没发编号时，只能从服务收到请求起核对。已绑定的计划过期时，网关把内部的 `CHAT_STALE` 转成 `INSTANCE_CHANGED`，避免提交按钮把冲突显示成已送达。

### 真实远程浏览器回切

单独核对远程表单的输入和保存。测试在仅有回环网络的 Linux 命名空间内启动临时看看、Facet 和本机测试网页，创建独立的显示和浏览器配置。点击、输入、切到经典版、回到 Next、关闭再连接画面，最后只保存一次。核对页面加载次数、实际收到的文字及可用时的浏览器运行代数。日志中含临时连接信息，不要公开测试目录。

需要为测试进程提供 `FACET_SERVER`、`FACET_BROWSER`、`FACET_CLIENT_BIN`、`SELKIES_BIN` 和 `XVFB_BIN` 五个可执行文件的路径。使用内置 Web 资源的 Selkies。网络命名空间需要有可用的独立 X11 显示编号。两个测试分别运行，避免共用远程浏览器。

```sh
NEXT_LIVE_CASES=facet unshare -Urnmpf --mount-proc --kill-child sh -ec 'ip link set lo up && exec node next/tests/live.cjs'
NEXT_LIVE_CASES=facet-touch unshare -Urnmpf --mount-proc --kill-child sh -ec 'ip link set lo up && exec node next/tests/live.cjs'
```

### 便携包

`next/scripts/portable.py` 将 Web 工作区、启动器、试用说明和对应平台的原生窗口放在一起。桌面包需要传入与目标架构一致、已核对校验值的 Node 官方解压目录。Web 通用包与 Apple 源码包不含 Node。使用 NSH 发行版随附的 Apache 许可文件。

```sh
python3 next/scripts/portable.py linux --runtime "$NODE_DIST" --nsh-license "$NSH_LICENSE" --out next/dist/Looklook-Next-Linux-x64.zip
python3 next/scripts/portable.py web --nsh-license "$NSH_LICENSE" --out next/dist/Looklook-Next-Web.zip
python3 next/scripts/portable.py apple-source --nsh-license "$NSH_LICENSE" --out next/dist/Looklook-Next-Apple-source.zip
```

构建 Windows 和 macOS 便携包时分别用 `windows`、`macos`。跨架构组装 Linux 便携包时，可用 `--linux-runner` 指定同一版本发行包中对应架构的 `runtime/linux/nsh-linux-app`，它必须与随包 Node 的架构一致。所有输出位于 `next/dist`，与经典版的 `static` 分开。发布与签名需独立授权。
