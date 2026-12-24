//! 统一 Agent 会话驱动抽象（`AgentSessionDriver`）与能力诚实矩阵（`DriverCaps`）。
//!
//! 将 `claude_sdk` (stream-json)、`codex_app` (app-server)、`agy_acp` (ACP) 与
//! `termd_pty` (`preview_term_agent` 原生终端 TUI) 统一在同一个能力门控接口下。
//! 所有能力字段均显式声明，严禁运行时静默降级或伪造底层 CLI 不支持的能力。

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use thiserror::Error;
use tokio::sync::mpsc;

/// 底层 Agent 驱动类型。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DriverKind {
    ClaudeSdk,
    CodexApp,
    AgyAcp,
    TermdPty,
}

impl DriverKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ClaudeSdk => "claude_sdk",
            Self::CodexApp => "codex_app",
            Self::AgyAcp => "agy_acp",
            Self::TermdPty => "termd_pty",
        }
    }

    pub fn from_str_opt(s: &str) -> Option<Self> {
        match s {
            "claude_sdk" | "claude" => Some(Self::ClaudeSdk),
            "codex_app" | "codex" => Some(Self::CodexApp),
            "agy_acp" | "agy" => Some(Self::AgyAcp),
            "termd_pty" | "termd" => Some(Self::TermdPty),
            _ => None,
        }
    }
}

/// 驱动能力矩阵：所有字段均为显式布尔值，禁止默认 `true`。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct DriverCaps {
    /// 是否存在确定性的 turn 开始/结束事件与消息 ID
    pub structured_events: bool,
    /// 是否可解析结构化 tool name / args / result
    pub structured_tool_calls: bool,
    /// 是否能在工具执行前硬阻断并等待外部 UI 审批
    pub pre_tool_approval_hook: bool,
    /// 是否原生保证按 JSON Schema 输出结构化结果
    pub structured_output_schema: bool,
    /// 进程重启后能否按 session_id 幂等续传上下文
    pub session_resume: bool,
    /// 能否可靠中止当前 turn 且不遗留孤儿进程
    pub interrupt_cancel: bool,
    /// 是否允许人类在终端直接并发键入（存在输入交错风险）
    pub shared_human_pty: bool,
    /// 是否上报精确 token 用量与费用
    pub token_cost_metering: bool,
    /// looklook.service 重启（KillMode=process）后底层会话是否存活
    pub attach_survives_restart: bool,
}

impl DriverCaps {
    pub const fn for_kind(kind: DriverKind) -> Self {
        match kind {
            DriverKind::ClaudeSdk => Self {
                structured_events: true,
                structured_tool_calls: true,
                pre_tool_approval_hook: true,
                structured_output_schema: true,
                session_resume: true,
                interrupt_cancel: true,
                shared_human_pty: false,
                token_cost_metering: true,
                attach_survives_restart: false,
            },
            DriverKind::CodexApp => Self {
                structured_events: true,
                structured_tool_calls: true,
                pre_tool_approval_hook: true,
                structured_output_schema: true,
                session_resume: true,
                interrupt_cancel: true,
                shared_human_pty: false,
                token_cost_metering: true,
                attach_survives_restart: false,
            },
            DriverKind::AgyAcp => Self {
                structured_events: true,
                structured_tool_calls: true,
                pre_tool_approval_hook: false,
                structured_output_schema: false,
                session_resume: false,
                interrupt_cancel: true,
                shared_human_pty: false,
                token_cost_metering: false,
                attach_survives_restart: false,
            },
            DriverKind::TermdPty => Self {
                structured_events: false,
                structured_tool_calls: false,
                pre_tool_approval_hook: false,
                structured_output_schema: false,
                session_resume: true,
                interrupt_cancel: true,
                shared_human_pty: true,
                token_cost_metering: false,
                attach_survives_restart: true,
            },
        }
    }
}

/// 工作流节点对驱动的能力需求（用于 Staging 与 Run 准入静态校验）。
#[derive(Debug, Clone, Default)]
pub struct NodeCapRequirements {
    pub is_manual_interactive: bool,
    pub require_pre_tool_approval: bool,
    pub require_structured_output: bool,
    pub has_downstream_branch: bool,
    pub allow_auto_retry: bool,
}

/// 静态准入校验：在 Staging 激活或 Run 启动前拒绝不兼容的驱动/节点组合。
pub fn validate_node_caps(kind: DriverKind, req: &NodeCapRequirements) -> Result<(), DriverError> {
    let caps = DriverCaps::for_kind(kind);

    if caps.shared_human_pty {
        if !req.is_manual_interactive {
            return Err(DriverError::CapabilityMismatch {
                driver: kind,
                reason: "termd_pty 存在人类并发输入风险，仅允许绑定 manual_interactive 节点".into(),
            });
        }
        if req.allow_auto_retry {
            return Err(DriverError::CapabilityMismatch {
                driver: kind,
                reason: "termd_pty 禁止启用自动重试（防止重复注入有副作用的 TUI 指令）".into(),
            });
        }
    }

    if req.require_pre_tool_approval && !caps.pre_tool_approval_hook {
        return Err(DriverError::CapabilityMismatch {
            driver: kind,
            reason: format!("驱动 {} 不支持 pre_tool_approval_hook 硬阻断审批", kind.as_str()),
        });
    }

    if req.require_structured_output && !caps.structured_output_schema {
        return Err(DriverError::CapabilityMismatch {
            driver: kind,
            reason: format!("驱动 {} 不支持原生 structured_output_schema", kind.as_str()),
        });
    }

    if req.has_downstream_branch && !caps.structured_events {
        return Err(DriverError::CapabilityMismatch {
            driver: kind,
            reason: format!("驱动 {} 不支持确定性 structured_events，无法驱动自动条件分支", kind.as_str()),
        });
    }

    Ok(())
}

/// 启动一次节点执行的规格。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TurnLaunchSpec {
    pub run_id: String,
    pub node_run_id: String,
    pub idempotency_key: String,
    pub workdir: PathBuf,
    pub prompt: String,
    pub read_only: bool,
    pub require_pre_tool_approval: bool,
    pub mcp_token: Option<String>,
    pub resume_session_id: Option<String>,
    pub timeout_sec: u64,
}

/// 底层会话句柄（落盘于 `workflow_node_runs.remote_run_id` 用于重启对账）。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DriverHandle {
    pub driver: DriverKind,
    pub remote_run_id: String,
    pub pid: Option<u32>,
}

/// 审批决策。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApprovalDecision {
    Approved,
    Rejected,
}

/// 探活状态（供 `reconcile_on_boot()` 判定是否可 `reattaching`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProbeState {
    Alive,
    Exited,
    Unknown,
}

/// 统一事件流。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum SessionEvent {
    Activity { text: String },
    Delta { text: String },
    ToolCall { id: String, name: String, args: Value },
    ToolResult { id: String, ok: bool, summary: String },
    ApprovalRequired { approval_id: String, tool: String, payload: Value },
    QuotaWaiting { account_from: String, account_to: Option<String>, retry_after_ms: u64 },
    Completed { output: Value, input_tokens: Option<u64>, output_tokens: Option<u64> },
    Failed { code: String, message: String },
}

/// 驱动层错误分类。
#[derive(Debug, Error)]
pub enum DriverError {
    #[error("能力不匹配 ({driver:?}): {reason}")]
    CapabilityMismatch { driver: DriverKind, reason: String },
    #[error("上游协议漂移: {0}")]
    ProtocolDrift(String),
    #[error("配额耗尽: {0}")]
    QuotaExhausted(String),
    #[error("底层进程异常退出: {0}")]
    ProcessCrashed(String),
    #[error("审批超时: {0}")]
    ApprovalTimeout(String),
    #[error("执行已取消")]
    Cancelled,
    #[error("驱动不可用: {0}")]
    Unavailable(String),
}

#[async_trait::async_trait]
pub trait AgentSessionDriver: Send + Sync {
    fn kind(&self) -> DriverKind;
    fn caps(&self) -> DriverCaps {
        DriverCaps::for_kind(self.kind())
    }

    async fn start_turn(&self, spec: TurnLaunchSpec) -> Result<DriverHandle, DriverError>;

    async fn subscribe(&self, handle: &DriverHandle) -> Result<mpsc::Receiver<SessionEvent>, DriverError>;

    async fn respond_approval(
        &self,
        handle: &DriverHandle,
        approval_id: &str,
        decision: ApprovalDecision,
    ) -> Result<(), DriverError>;

    async fn probe_alive(&self, handle: &DriverHandle) -> Result<ProbeState, DriverError>;

    async fn cancel(&self, handle: &DriverHandle) -> Result<(), DriverError>;
}

/// 驱动注册表，按 `DriverKind` 路由到对应实现。
#[derive(Default)]
pub struct DriverRegistry {
    drivers: HashMap<DriverKind, Arc<dyn AgentSessionDriver>>,
}

impl DriverRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn register(&mut self, driver: Arc<dyn AgentSessionDriver>) {
        self.drivers.insert(driver.kind(), driver);
    }

    pub fn get(&self, kind: DriverKind) -> Option<Arc<dyn AgentSessionDriver>> {
        self.drivers.get(&kind).cloned()
    }

    pub fn all_caps(&self) -> Vec<(DriverKind, DriverCaps)> {
        [
            DriverKind::ClaudeSdk,
            DriverKind::CodexApp,
            DriverKind::AgyAcp,
            DriverKind::TermdPty,
        ]
        .into_iter()
        .map(|k| (k, DriverCaps::for_kind(k)))
        .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn termd_pty_rejected_for_non_manual_and_auto_retry() {
        let non_manual = NodeCapRequirements {
            is_manual_interactive: false,
            ..Default::default()
        };
        assert!(matches!(
            validate_node_caps(DriverKind::TermdPty, &non_manual),
            Err(DriverError::CapabilityMismatch { .. })
        ));

        let manual_with_retry = NodeCapRequirements {
            is_manual_interactive: true,
            allow_auto_retry: true,
            ..Default::default()
        };
        assert!(matches!(
            validate_node_caps(DriverKind::TermdPty, &manual_with_retry),
            Err(DriverError::CapabilityMismatch { .. })
        ));

        let manual_ok = NodeCapRequirements {
            is_manual_interactive: true,
            allow_auto_retry: false,
            ..Default::default()
        };
        assert!(validate_node_caps(DriverKind::TermdPty, &manual_ok).is_ok());
    }

    #[test]
    fn agy_acp_rejected_for_pre_tool_approval_and_structured_schema() {
        let pre_tool = NodeCapRequirements {
            require_pre_tool_approval: true,
            ..Default::default()
        };
        assert!(validate_node_caps(DriverKind::AgyAcp, &pre_tool).is_err());
        assert!(validate_node_caps(DriverKind::ClaudeSdk, &pre_tool).is_ok());
        assert!(validate_node_caps(DriverKind::CodexApp, &pre_tool).is_ok());

        let schema = NodeCapRequirements {
            require_structured_output: true,
            ..Default::default()
        };
        assert!(validate_node_caps(DriverKind::AgyAcp, &schema).is_err());
        assert!(validate_node_caps(DriverKind::ClaudeSdk, &schema).is_ok());
    }

    #[test]
    fn caps_restart_survival_matches_killmode_process() {
        assert!(DriverCaps::for_kind(DriverKind::TermdPty).attach_survives_restart);
        assert!(!DriverCaps::for_kind(DriverKind::ClaudeSdk).attach_survives_restart);
        assert!(!DriverCaps::for_kind(DriverKind::CodexApp).attach_survives_restart);
        assert!(!DriverCaps::for_kind(DriverKind::AgyAcp).attach_survives_restart);
    }
}
