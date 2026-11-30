#!/bin/sh
# 安装看看客户端（macOS，Apple 芯片）。
#
# 压缩包里 looklook/ 旁边带着签好的 Looklook.app：装的就是它（和 .dmg 装的是同一个应用），
# 登录系统后自动运行（LaunchAgent 指向应用包里的程序），然后打开管理台。
# 以前装成 ~/Applications/Looklook/looklook 这个单独的程序：和 Looklook.app 并存时，系统把它当成另一个应用——
# 程序坞里是 “exec” 图标、“完全磁盘访问权限”里多一个 looklook。现在那里只留一个转给应用包的 looklook 命令。
#
# 菜单栏图标的“开机启动”开关操作的是这里创建的同一个 LaunchAgent（Label：com.looklook.client），见 docs/FAQ.md。
# 安装包没有 Apple 公证：这里会移除下载时加上的“隔离”标记，否则系统会拦截运行。
set -eu
SRC=$(cd "$(dirname "$0")" && pwd)
CLI_DIR="$HOME/Applications/Looklook"
LABEL=com.looklook.client
PLIST="$HOME/Library/LaunchAgents/$LABEL.plist"
BUNDLE=$(ls -d "$SRC"/../*.app 2>/dev/null | head -n 1 || true)

launchctl bootout "gui/$(id -u)/$LABEL" 2>/dev/null || true
mkdir -p "$HOME/Library/LaunchAgents"

if [ -n "$BUNDLE" ] && [ -d "$BUNDLE" ]; then
  NAME=$(basename "$BUNDLE")
  # 已经装过就原地替换（不管是拖进“应用程序”的还是这里装的），否则装到“应用程序”，没有写权限时装到 ~/Applications
  if [ -d "/Applications/$NAME" ]; then DEST="/Applications/$NAME"
  elif [ -d "$HOME/Applications/$NAME" ]; then DEST="$HOME/Applications/$NAME"
  elif [ -w /Applications ]; then DEST="/Applications/$NAME"
  else DEST="$HOME/Applications/$NAME"; fi
  EXE="$DEST/Contents/MacOS/looklook"
  echo "安装到 $DEST ..."
  # 正在运行的看看（从访达打开的、旧的 ~/Applications/Looklook/looklook）先退出；终端里的任务在会话保持程序里，不受影响
  for p in "$EXE" "$CLI_DIR/looklook"; do
    pkill -f "^$p( run.*)?\$" 2>/dev/null || true
  done
  mkdir -p "$(dirname "$DEST")"
  rm -rf "$DEST.new"
  # 整个替换应用包：只换里面的文件会破坏签名，系统就认不出是同一个应用（权限要重新给）
  ditto "$BUNDLE" "$DEST.new"
  rm -rf "$DEST"
  mv "$DEST.new" "$DEST"
  xattr -dr com.apple.quarantine "$DEST" 2>/dev/null || true
  # 命令行用的 looklook：转给应用包里的程序（旧版安装脚本、Claude Code 的 hook 里存的也是这个路径）
  rm -rf "$CLI_DIR"
  mkdir -p "$CLI_DIR"
  printf '#!/bin/sh\nexec "%s" "$@"\n' "$EXE" >"$CLI_DIR/looklook"
  chmod 0755 "$CLI_DIR/looklook"
  cp "$SRC/uninstall.sh" "$CLI_DIR/uninstall.sh" 2>/dev/null || true
else
  # 没带应用包的旧安装包：照旧装成单独的程序
  APP="$CLI_DIR"
  EXE="$APP/looklook"
  echo "安装到 $APP ..."
  mkdir -p "$APP"
  rm -rf "$APP/fonts"
  rm -f "$APP/ttyd"
  cp -RL "$SRC/looklook" "$SRC/looklook-term" "$SRC/fonts" "$SRC/LICENSES" "$APP/"
  cp "$SRC/looklook-mux" "$APP/looklook-mux.new" && chmod 0755 "$APP/looklook-mux.new" && mv -f "$APP/looklook-mux.new" "$APP/looklook-mux"
  if [ -f "$SRC/looklook-termd" ]; then
    cp -L "$SRC/looklook-termd" "$APP/looklook-termd.new" && chmod 0755 "$APP/looklook-termd.new" && mv -f "$APP/looklook-termd.new" "$APP/looklook-termd"
  fi
  rm -rf "$APP/trzsz" && { cp -RL "$SRC/trzsz" "$APP/" 2>/dev/null || true; }
  cp "$SRC/uninstall.sh" "$APP/uninstall.sh" 2>/dev/null || true
  chmod 0755 "$APP/looklook" "$APP/looklook-term"
  xattr -dr com.apple.quarantine "$APP" 2>/dev/null || true
fi

cat >"$PLIST" <<PL
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key><string>$LABEL</string>
  <key>ProgramArguments</key>
  <array><string>$EXE</string><string>run</string><string>--no-browser</string></array>
  <key>RunAtLoad</key><true/>
  <key>KeepAlive</key><dict><key>SuccessfulExit</key><false/></dict>
  <key>ProcessType</key><string>Interactive</string>
  <key>StandardErrorPath</key><string>$HOME/Library/Logs/looklook.log</string>
  <key>StandardOutPath</key><string>$HOME/Library/Logs/looklook.log</string>
</dict>
</plist>
PL
launchctl bootstrap "gui/$(id -u)" "$PLIST"

# 安装密钥（LOOKLOOK_INSTALL_KEY，网站的 install.sh --key 传进来）：启动后直接登录，不用打开浏览器批准
if [ -n "${LOOKLOOK_INSTALL_KEY:-}" ]; then
  i=0
  until "$EXE" status >/dev/null 2>&1; do
    i=$((i + 1))
    [ $i -ge 30 ] && break
    sleep 1
  done
  "$EXE" login || echo "用安装密钥登录没有成功，稍后可以再运行 / Sign-in with the install key failed; run later: looklook login --key …"
else
  sleep 2
  "$EXE" open || true
fi
echo ""
echo "✓ 看看客户端已安装，并会在每次登录 Mac 后自动运行。"
echo "✓ Looklook client installed; it starts every time you log in to your Mac."
echo ""
echo "  $CLI_DIR/looklook open     打开管理台 / Open the console"
echo "  $CLI_DIR/looklook upgrade  升级到最新版本 / Upgrade to the latest version"
echo "  $CLI_DIR/looklook -h       全部命令 / All commands"
