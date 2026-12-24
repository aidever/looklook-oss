#![forbid(unsafe_code)]
//! 3 个随主程序一体交付的内置自用工作台（编译期嵌入，零外部下载依赖）。

use crate::workflow::schema::WorkflowSpec;

pub const ADVERSARIAL_REVIEW_TOML: &str = r#"
schema_version = 1
id = "multi-agent-adversarial-review"
name = "多 Agent 对抗评审台"
version = "1.0.0"
description = "并行调用 Claude Code 与 Codex 对同一变更做只读审计，归并共识与冲突后由人工裁决并在隔离 worktree 应用修复"

[limits]
max_duration_sec = 1800
max_parallel_nodes = 4
max_total_nodes = 10

[permissions]
workspace_access = "worktree_isolated"
allowed_mcp_groups = ["git_read", "code_search"]
allow_network_egress = false

[ui]
mode = "builtin"
builtin_view = "adversarial_review"

[[inputs]]
key = "target_ref"
label = "评审目标分支或 Commit 范围"
type = "string"
default = "HEAD~1..HEAD"
required = true

[[nodes]]
id = "claude_audit"
kind = "agent"
title = "Claude 架构与安全审计"
driver = "claude_sdk"
access = "read_only"
retry_safe = true
timeout_sec = 300
prompt = "以安全与架构视角只读审查 {{ inputs.target_ref }} 的变更，列出高/中风险、文件行号与可执行修复方案。"

[[nodes]]
id = "codex_audit"
kind = "agent"
title = "Codex 边界与单测审计"
driver = "codex_app"
access = "read_only"
retry_safe = true
timeout_sec = 300
prompt = "以并发竞态、边界条件与测试覆盖率视角只读审查 {{ inputs.target_ref }}，列出可复现问题清单。"

[[nodes]]
id = "synthesize"
kind = "agent"
title = "共识与冲突归并器"
driver = "claude_sdk"
access = "read_only"
retry_safe = true
depends_on = ["claude_audit", "codex_audit"]
prompt = "合并 claude_audit 与 codex_audit 的结果，分离「双方共识」「单方独见」「直接冲突」，输出待人工裁决列表。请严格输出 JSON，至少包含 issue_count（整数）与 items（数组）。"

[nodes.output_schema]
type = "object"
required = ["issue_count", "items"]

[[nodes]]
id = "human_gate"
kind = "human_approval"
title = "人工裁决要应用的修复项"
depends_on = ["synthesize"]
when = "nodes.synthesize.output.issue_count > 0"
approval_prompt = "勾选确认需要在隔离 worktree 中应用的修复项"

[[nodes]]
id = "apply_fixes"
kind = "agent"
title = "隔离 Worktree 应用修复并回归测试"
driver = "claude_sdk"
access = "worktree_write"
require_pre_tool_approval = true
retry_safe = false
depends_on = ["human_gate"]
when = "nodes.human_gate.output.decision == 'approved'"
prompt = "在独立 worktree 中仅执行人工勾选的修复项，完成后运行测试与 lint 验证。"
"#;

pub const PARALLEL_WORKTREE_TOML: &str = r#"
schema_version = 1
id = "parallel-worktree-runner"
name = "并行 Worktree 流水线"
version = "1.0.0"
description = "为多个独立任务自动分配隔离 git worktree，并行实现、跑单测门禁，最终统一 Diff 审批合并"

[limits]
max_duration_sec = 2400
max_parallel_nodes = 4
max_total_nodes = 12

[permissions]
workspace_access = "worktree_isolated"
allowed_mcp_groups = ["git_read", "code_search"]
allow_network_egress = false

[ui]
mode = "builtin"
builtin_view = "parallel_worktree_runner"

[[inputs]]
key = "task_a"
label = "并行任务 A"
type = "string"
required = true

[[inputs]]
key = "task_b"
label = "并行任务 B（可选）"
type = "string"
required = false

[[nodes]]
id = "worker_a"
kind = "agent"
title = "Worktree A · 实现与自测"
driver = "claude_sdk"
access = "worktree_write"
require_pre_tool_approval = true
retry_safe = false
timeout_sec = 600
prompt = "在隔离 worktree 中完成任务：{{ inputs.task_a }}，并补充单元测试。"

[[nodes]]
id = "worker_b"
kind = "agent"
title = "Worktree B · 实现与自测"
driver = "codex_app"
access = "worktree_write"
require_pre_tool_approval = true
retry_safe = false
timeout_sec = 600
when = "size(inputs.task_b) > 0"
prompt = "在隔离 worktree 中完成任务：{{ inputs.task_b }}，并补充单元测试。"

[[nodes]]
id = "merge_gate"
kind = "human_approval"
title = "统一 Diff 审阅与合并确认"
depends_on = ["worker_a", "worker_b"]
approval_prompt = "核对各 worktree Diff 与测试结果，确认合并目标分支"
"#;

pub const SUPER_SESSION_TOML: &str = r#"
schema_version = 1
id = "super-session-workbench"
name = "跨会话超级编排台"
version = "1.0.0"
description = "主控会话协调多个只读研究/核验子任务，支持一键接管任意子节点进入完整对话或终端"

[limits]
max_duration_sec = 1800
max_parallel_nodes = 4
max_total_nodes = 10

[permissions]
workspace_access = "read_only"
allowed_mcp_groups = ["super_session", "code_search"]
allow_network_egress = false

[ui]
mode = "builtin"
builtin_view = "super_session_workbench"

[[inputs]]
key = "goal"
label = "主控目标"
type = "string"
required = true

[[nodes]]
id = "plan"
kind = "agent"
title = "主控拆解与任务派发"
driver = "claude_sdk"
access = "read_only"
retry_safe = true
prompt = "针对目标「{{ inputs.goal }}」拆解独立只读核验维度并输出汇总。"

[[nodes]]
id = "verify_codex"
kind = "agent"
title = "Codex 独立核验"
driver = "codex_app"
access = "read_only"
retry_safe = true
depends_on = ["plan"]
prompt = "基于主控拆解结果做独立反例与代码事实核验。"

[[nodes]]
id = "interactive_takeover"
kind = "manual_interactive"
title = "人工终端/对话接管确认"
driver = "termd_pty"
access = "read_only"
retry_safe = false
depends_on = ["verify_codex"]
prompt = "等待用户在界面确认最终结论或接管终端执行后续操作。"
"#;

pub fn all_builtin_raw() -> &'static [(&'static str, &'static str)] {
    &[
        ("multi-agent-adversarial-review", ADVERSARIAL_REVIEW_TOML),
        ("parallel-worktree-runner", PARALLEL_WORKTREE_TOML),
        ("super-session-workbench", SUPER_SESSION_TOML),
    ]
}

pub fn load_all_builtins() -> Result<Vec<WorkflowSpec>, crate::workflow::schema::SchemaError> {
    all_builtin_raw()
        .iter()
        .map(|(_, raw)| WorkflowSpec::parse_toml(raw))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_three_builtin_workbenches_parse_and_validate() {
        let list = load_all_builtins().expect("内置工作台必须全部通过静态 Schema 与 DriverCaps 校验");
        assert_eq!(list.len(), 3);
        assert_eq!(list[0].id, "multi-agent-adversarial-review");
        assert_eq!(list[1].id, "parallel-worktree-runner");
        assert_eq!(list[2].id, "super-session-workbench");
    }
}
