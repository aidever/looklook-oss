# 在 Mac 上运行 Looklook Next

这是独立的 NSH 工程，应用 ID 为 `dev.looklook.next`。已包含生成好的图标及 Web 宿主。使用 Native Shell 0.11.0。Mac 需要安装与目标系统兼容的 Xcode、命令行工具，以及支持 Rust 2024 的稳定工具链。手机真机安装还需要自己的签名身份和描述文件。

解压后在包含 `nsh.json` 的目录运行命令。首次准备 iOS 目标时，根据 Mac 的处理器架构安装对应的 Rust 标准库。Apple 芯片模拟器使用 `aarch64-apple-ios-sim`，Intel 模拟器使用 `x86_64-apple-ios`，真机使用 `aarch64-apple-ios`。例如 Apple 芯片 Mac 可以先执行 `rustup target add aarch64-apple-ios-sim aarch64-apple-ios`。构建需要读取锁定的原生扩展依赖。

```sh
nsh check
nsh run
nsh package --target macos --sign - -o build/mac
nsh package --target ios-simulator -o build/simulator
nsh package --target ios -o build/ios
```

只想在模拟器运行开发窗口时，可以执行 `nsh run --target ios`。模拟器也需要能访问的自有 HTTPS 工作区。

最后一条打包命令生成未签名的应用。需要安装到自己的 iPhone 时，在已配置开发签名的 Mac 上运行以下命令。

```sh
nsh package --target ios --sign "$APPLE_SIGNING_IDENTITY" --profile "$APPLE_PROFILE" -o build/device
```

Mac 可以连接电脑上运行的试用入口 `http://127.0.0.1:17321`。Mac 包按 [Apple 的传输安全文档](https://developer.apple.com/documentation/bundleresources/information-property-list/nsapptransportsecurity/nsallowslocalnetworking) 只为 `127.0.0.1` 配置 HTTP 例外，由 [NSH 清单](https://nsh.dev/zh-CN/docs/packaging/#infoplist-键与-entitlements) 写入应用。iPhone 需要能访问的自有 HTTPS 管理台，且该管理台应当已经提供 `/static/next/w/` 工作区资源。需要指定提供 Next 的电脑时，连接地址可以写成 `https://管理台域名/?d=电脑编号`。不要在手机上用电脑的回环地址。原版不需要更改签名、回调协议或安装位置。

需要恢复时点击「经典版」或用原图标打开看看。两个应用会操作同一服务上的真实对象。先核对发送结果，再决定是否需要重新发送。
