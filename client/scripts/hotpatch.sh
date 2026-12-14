#!/usr/bin/env bash
# 小补丁热更新（Hot Patch）秒级打包与发布脚本：
# 前端界面、终端页、注入脚本的小修复无需重编三端二进制，也无需走大版本发版流程。
# 构建 + 打包 + 发布全流程仅需 ~5 秒，所有平台客户端零重启秒级热切换生效！
#
# 用法：
#   scripts/hotpatch.sh build   [--id 1.107.0-p1] [--min-core 1.107.0] [--max-core 1.107.99] \
#                               [--channel stable] [--notes-zh "..."] [--notes-en "..."] [--skip-build]
#       构建前端（npm run check:locales + npm run build）并打包成 dist/patches/looklook-patch-{id}.tar.gz 与 patch.json。
#
#   scripts/hotpatch.sh publish [同 build 参数] [-y]
#       先执行 build，再直接把 patch.json 与 tar.gz 发布到公开仓库 GitHub Release `patch-v{id}`（不触发三端 CI，~5 秒完成）。
#
#   scripts/hotpatch.sh push --server https://admin.example.com --cookie "ll_admin=..." [同 build 参数]
#       先执行 build，再直传到看看服务端管理后台（POST /api/admin/v1/patches），1 秒立即生效！
set -euo pipefail
cd "$(dirname "$0")/.."

OSS_REPO=${LOOKLOOK_OSS_REPO:-aidever/looklook-oss}
OUT_DIR="dist/patches"
YES=0

die() { echo "✗ $*" >&2; exit 1; }
say() { echo "==> $*" >&2; }
core_version() { sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1; }

confirm() {
  [[ ${YES:-0} == 1 ]] && return 0
  local a
  read -r -p "$1 [y/N] " a
  [[ $a == [yY]* ]]
}

next_patch_id() {
  local core=$1 max=0 n
  if command -v gh >/dev/null 2>&1; then
    while IFS= read -r tag; do
      if [[ $tag =~ ^patch-v${core}-p([0-9]+)$ ]]; then
        n=${BASH_REMATCH[1]}
        (( n > max )) && max=$n
      fi
    done < <(gh release list -R "$OSS_REPO" --limit 50 --json tagName -q '.[].tagName' 2>/dev/null || true)
  fi
  echo "${core}-p$((max + 1))"
}

ID=""
MIN_CORE=""
MAX_CORE=""
CHANNEL="stable"
NOTES_ZH=""
NOTES_EN=""
REQUIRED=false
SKIP_BUILD=0
SERVER=""
COOKIE=""

parse_args() {
  while [[ $# -gt 0 ]]; do
    case $1 in
      --id) ID=${2:?}; shift 2 ;;
      --min-core) MIN_CORE=${2:?}; shift 2 ;;
      --max-core) MAX_CORE=${2:?}; shift 2 ;;
      --channel) CHANNEL=${2:?}; shift 2 ;;
      --notes-zh) NOTES_ZH=${2:?}; shift 2 ;;
      --notes-en) NOTES_EN=${2:?}; shift 2 ;;
      --required) REQUIRED=true; shift ;;
      --skip-build) SKIP_BUILD=1; shift ;;
      --server) SERVER=${2:?}; shift 2 ;;
      --cookie) COOKIE=${2:?}; shift 2 ;;
      -y) YES=1; shift ;;
      *) die "不认识的参数：$1" ;;
    esac
  done
  local core
  core=$(core_version)
  [[ -n $core ]] || die "无法读取 Cargo.toml 版本号"
  [[ -n $MIN_CORE ]] || MIN_CORE="$core"
  [[ -n $ID ]] || ID=$(next_patch_id "$core")
  if [[ -z $NOTES_ZH ]]; then
    NOTES_ZH=$(git log -n 5 --no-merges --format='- %s' -- src-ui src/term-inject.js src/web-inject.js 2>/dev/null || echo "- 界面优化与问题修复")
  fi
  if [[ -z $NOTES_EN ]]; then
    NOTES_EN="- UI improvements and bug fixes"
  fi
}

do_build() {
  if [[ $SKIP_BUILD == 0 ]]; then
    say "校验文案并构建前端（无需编译 Rust）"
    npm run --silent check:locales
    npm run --silent build
  fi
  [[ -f static/index.html ]] || die "缺少 static/index.html，请先运行 npm run build"

  mkdir -p "$OUT_DIR"
  local archive manifest
  archive="$OUT_DIR/looklook-patch-${ID}.tar.gz"
  manifest="$OUT_DIR/patch.json"

  python3 - "$ID" "$CHANNEL" "$MIN_CORE" "$MAX_CORE" "$NOTES_ZH" "$NOTES_EN" "$REQUIRED" "$archive" "$manifest" <<'EOF'
import datetime, hashlib, json, pathlib, sys, tarfile

pid, channel, min_core, max_core, notes_zh, notes_en, req, archive_p, manifest_p = sys.argv[1:]

# 与客户端 is_allowed_patch_path 共用清单。拒绝意外构建产物，不静默丢弃页面依赖。
rules = json.loads(pathlib.Path("src/hotpatch-paths.json").read_text(encoding="utf-8"))
def allowed(name):
    parts = name.split("/")
    if len(name.encode()) > 240 or "\\" in name or any(not p or p.startswith(".") for p in parts):
        return False
    if name in rules["files"]:
        return True
    return (len(parts) == 2 and parts[0] == "assets" and "." in parts[1]
            and parts[1].rsplit(".", 1)[1] in rules["asset_extensions"])

root = pathlib.Path("static")
files = {}
for path in root.rglob("*"):
    if not path.is_symlink() and path.is_dir():
        continue
    files[path.relative_to(root).as_posix()] = path
for script in ("term-inject.js", "web-inject.js"):
    path = pathlib.Path("src", script)
    if path.is_file():
        files["inject/" + script] = path
for name, path in files.items():
    if not allowed(name) or path.is_symlink() or not path.is_file():
        sys.exit(f"✗ 客户端不支持此补丁文件：{path}")

with tarfile.open(archive_p, "w:gz", compresslevel=6, dereference=True) as tar:
    for name, path in sorted(files.items()):
        tar.add(path, arcname=name, recursive=False)
archive = pathlib.Path(archive_p)
data = archive.read_bytes()
sha = hashlib.sha256(data).hexdigest()
files_count = len(files)
info = {
    "id": pid,
    "channel": channel,
    "min_core_version": min_core,
    "max_core_version": max_core or None,
    "published_at": datetime.datetime.now(datetime.timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ"),
    "notes_zh": notes_zh,
    "notes_en": notes_en,
    "file": archive.name,
    "sha256": sha,
    "size_bytes": len(data),
    "required": req == "true",
    "files_count": files_count,
    "source": "github",
}
pathlib.Path(manifest_p).write_text(json.dumps(info, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")
mb = len(data) / 1048576.0
print(f"✓ 热更新补丁打包完成：{pid}  ({mb:.2f} MB, {files_count} files, SHA-256 {sha[:12]}…)", file=sys.stderr)
print(f"  归档：{archive}", file=sys.stderr)
print(f"  清单：{manifest_p}", file=sys.stderr)
EOF
}

cmd_build() {
  parse_args "$@"
  do_build
}

cmd_publish() {
  parse_args "$@"
  command -v gh >/dev/null || die "需要 GitHub CLI（gh）"
  do_build
  local tag="patch-v${ID}"
  local archive="$OUT_DIR/looklook-patch-${ID}.tar.gz"
  local manifest="$OUT_DIR/patch.json"
  local body
  body=$(printf "### 小补丁热更新 %s（无需重启）\n\n%s\n\n### Hot Patch %s (Zero Restart)\n\n%s\n" "$ID" "$NOTES_ZH" "$ID" "$NOTES_EN")
  confirm "发布热更新补丁 ${ID} 到 ${OSS_REPO} (${tag})？" || die "已取消"
  if gh release view "$tag" -R "$OSS_REPO" >/dev/null 2>&1; then
    gh release upload "$tag" "$manifest" "$archive" -R "$OSS_REPO" --clobber
    gh release edit "$tag" -R "$OSS_REPO" --title "看看热更新补丁 ${ID} · Hot Patch" --notes "$body"
  else
    local extra=()
    [[ $CHANNEL == beta ]] && extra+=(--prerelease)
    gh release create "$tag" "$manifest" "$archive" -R "$OSS_REPO" \
      --title "看看热更新补丁 ${ID} · Hot Patch" \
      --notes "$body" \
      "${extra[@]}"
  fi
  echo "⚡ 热更新补丁 ${ID} 已发布：https://github.com/${OSS_REPO}/releases/tag/${tag}" >&2
  echo "  客户端将零重启自动秒级热更新，无需重编三端大版本！" >&2
}

cmd_push() {
  parse_args "$@"
  [[ -n $SERVER ]] || die "push 需要 --server https://admin.example.com"
  do_build
  local archive="$OUT_DIR/looklook-patch-${ID}.tar.gz"
  local payload
  payload=$(mktemp)
  python3 - "$ID" "$CHANNEL" "$MIN_CORE" "$MAX_CORE" "$NOTES_ZH" "$NOTES_EN" "$REQUIRED" "$archive" "$payload" <<'EOF'
import base64, json, pathlib, sys
pid, channel, min_core, max_core, notes_zh, notes_en, req, archive_p, payload_p = sys.argv[1:]
raw = pathlib.Path(archive_p).read_bytes()
body = {
    "id": pid,
    "channel": channel,
    "min_core_version": min_core,
    "max_core_version": max_core or None,
    "notes_zh": notes_zh,
    "notes_en": notes_en,
    "required": req == "true",
    "archive_base64": base64.b64encode(raw).decode("ascii"),
}
pathlib.Path(payload_p).write_text(json.dumps(body, ensure_ascii=False), encoding="utf-8")
EOF
  local url="${SERVER%/}/api/admin/v1/patches"
  local hdr=(-H "Content-Type: application/json" -H "Origin: ${SERVER%/}")
  [[ -n $COOKIE ]] && hdr+=(-H "Cookie: $COOKIE")
  say "直传热更新补丁 ${ID} → ${url}"
  curl -fsS -X POST "${hdr[@]}" --data-binary "@${payload}" "$url" >/dev/null
  rm -f "$payload"
  echo "⚡ 热更新补丁 ${ID} 已直传并立即上线（无需等待 GitHub 同步）！" >&2
}

case ${1:-} in
  build) shift; cmd_build "$@" ;;
  publish) shift; cmd_publish "$@" ;;
  push) shift; cmd_push "$@" ;;
  *) sed -n '2,18p' "$0" | sed 's/^# \{0,1\}//'; exit 2 ;;
esac
