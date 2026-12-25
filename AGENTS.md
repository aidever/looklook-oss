# AGENTS.md — 开源发布仓库规则（禁止直接推送）

## 重要：禁止直接向 `aidever/looklook-oss` 开发、提交或推送

- 本仓库（`aidever/looklook-oss`）**仅用于开源发布导出**，不是日常开发仓库。
- **严禁直接向 `aidever/looklook-oss` 的任何分支或标签执行 `git push`**（包括试图修复误推或热修补丁）。
- 内部维护者与 AI Agent 的所有客户端和协议改动，必须在上游主开发仓库中完成并推送；发版时由上游仓库的导出脚本（`oss/export.sh`）整体生成本仓库内容，且**只有在用户明确授权发布时**才执行导出与推送。
- 如果你作为 AI Agent 在本目录被唤醒，准备修改代码或推送前：
  1. 先用 `git remote get-url --push --all origin` 检查远端地址。
  2. 一旦指向 `aidever/looklook-oss`，**立即停止在本仓库内提交或推送**，并提醒用户切换到上游主开发仓库进行开发。
- 外部开源贡献者仍可通过 Fork + Pull Request 参与贡献，详见 [CONTRIBUTING.md](CONTRIBUTING.md)。
