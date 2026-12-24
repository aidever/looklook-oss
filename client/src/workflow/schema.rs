#![forbid(unsafe_code)]
//! 声明式工作流 Schema（`workflow.toml` / `workflow.json`）与静态准入校验。
//!
//! 硬性不变量：
//! - 仅接受 TOML 与 JSON（纯 Rust `toml` / `serde_json`，禁用 `unsafe-libyaml`）
//! - 单文件 ≤ 1 MiB，JSON/TOML 嵌套深度 ≤ 32
//! - DAG 环检测（Kahn 拓扑排序）
//! - 所有 Agent 节点在准入阶段即通过 `DriverCaps` 校验

use std::collections::{HashMap, HashSet, VecDeque};

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::chat::driver::{validate_node_caps, DriverError, DriverKind, NodeCapRequirements};
use crate::workflow::expr::{validate_cel_syntax, ExprLimits};

pub const MAX_MANIFEST_BYTES: usize = 1024 * 1024;
pub const MAX_NESTING_DEPTH: usize = 32;

#[derive(Debug, Error)]
pub enum SchemaError {
    #[error("工作流配置超过最大大小 ({0} bytes)")]
    TooLarge(usize),
    #[error("配置嵌套深度超过上限 ({0})")]
    NestingTooDeep(usize),
    #[error("TOML 解析失败: {0}")]
    Toml(#[from] toml::de::Error),
    #[error("JSON 解析失败: {0}")]
    Json(#[from] serde_json::Error),
    #[error("不支持的 schema_version: {0}")]
    UnsupportedVersion(u32),
    #[error("非法工作流定义: {0}")]
    Invalid(String),
    #[error("DAG 存在循环依赖: {0}")]
    CycleDetected(String),
    #[error(transparent)]
    Driver(#[from] DriverError),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkflowSpec {
    pub schema_version: u32,
    pub id: String,
    pub name: String,
    pub version: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub limits: WorkflowLimits,
    #[serde(default)]
    pub permissions: WorkflowPermissions,
    #[serde(default)]
    pub ui: WorkflowUiSpec,
    #[serde(default)]
    pub inputs: Vec<WorkflowInputSpec>,
    pub nodes: Vec<WorkflowNodeSpec>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkflowLimits {
    #[serde(default = "default_max_duration")]
    pub max_duration_sec: u64,
    #[serde(default = "default_max_parallel")]
    pub max_parallel_nodes: usize,
    #[serde(default = "default_max_nodes")]
    pub max_total_nodes: usize,
}

fn default_max_duration() -> u64 { 1800 }
fn default_max_parallel() -> usize { 4 }
fn default_max_nodes() -> usize { 20 }

impl Default for WorkflowLimits {
    fn default() -> Self {
        Self {
            max_duration_sec: default_max_duration(),
            max_parallel_nodes: default_max_parallel(),
            max_total_nodes: default_max_nodes(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkspaceAccess {
    ReadOnly,
    WorktreeIsolated,
    WorkspaceWrite,
}

impl Default for WorkspaceAccess {
    fn default() -> Self {
        Self::ReadOnly
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct WorkflowPermissions {
    #[serde(default)]
    pub workspace_access: WorkspaceAccess,
    #[serde(default)]
    pub allowed_mcp_groups: Vec<String>,
    #[serde(default)]
    pub allow_network_egress: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UiMode {
    Builtin,
    McpApp,
}

impl Default for UiMode {
    fn default() -> Self {
        Self::Builtin
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct WorkflowUiSpec {
    #[serde(default)]
    pub mode: UiMode,
    #[serde(default)]
    pub builtin_view: Option<String>,
    #[serde(default)]
    pub entry: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkflowInputSpec {
    pub key: String,
    pub label: String,
    #[serde(rename = "type", default = "default_string_type")]
    pub input_type: String,
    #[serde(default)]
    pub default: Option<serde_json::Value>,
    #[serde(default)]
    pub required: bool,
}

fn default_string_type() -> String { "string".into() }

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NodeKind {
    Agent,
    Gate,
    McpCall,
    HumanApproval,
    ManualInteractive,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NodeAccess {
    ReadOnly,
    WorktreeWrite,
}

impl Default for NodeAccess {
    fn default() -> Self {
        Self::ReadOnly
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkflowNodeSpec {
    pub id: String,
    pub kind: NodeKind,
    pub title: String,
    #[serde(default)]
    pub driver: Option<DriverKind>,
    #[serde(default)]
    pub access: NodeAccess,
    #[serde(default)]
    pub require_pre_tool_approval: bool,
    #[serde(default)]
    pub output_schema: Option<serde_json::Value>,
    #[serde(default)]
    pub retry_safe: bool,
    #[serde(default)]
    pub timeout_sec: Option<u64>,
    #[serde(default)]
    pub depends_on: Vec<String>,
    #[serde(default)]
    pub when: Option<String>,
    #[serde(default)]
    pub prompt: Option<String>,
    #[serde(default)]
    pub approval_prompt: Option<String>,
    #[serde(default)]
    pub mcp_tool: Option<String>,
}

fn check_json_depth(v: &serde_json::Value, depth: usize) -> Result<(), SchemaError> {
    if depth > MAX_NESTING_DEPTH {
        return Err(SchemaError::NestingTooDeep(MAX_NESTING_DEPTH));
    }
    match v {
        serde_json::Value::Array(arr) => {
            for item in arr {
                check_json_depth(item, depth + 1)?;
            }
        }
        serde_json::Value::Object(map) => {
            for val in map.values() {
                check_json_depth(val, depth + 1)?;
            }
        }
        _ => {}
    }
    Ok(())
}

fn check_toml_depth(v: &toml::Value, depth: usize) -> Result<(), SchemaError> {
    if depth > MAX_NESTING_DEPTH {
        return Err(SchemaError::NestingTooDeep(MAX_NESTING_DEPTH));
    }
    match v {
        toml::Value::Array(arr) => {
            for item in arr {
                check_toml_depth(item, depth + 1)?;
            }
        }
        toml::Value::Table(tbl) => {
            for (_, val) in tbl {
                check_toml_depth(val, depth + 1)?;
            }
        }
        _ => {}
    }
    Ok(())
}

fn pre_check_nesting_depth(raw: &str, is_toml: bool) -> Result<(), SchemaError> {
    let bytes = raw.as_bytes();
    let mut i = 0usize;
    let mut depth = 0usize;
    let mut in_str: Option<u8> = None;
    let mut triple = false;
    while i < bytes.len() {
        let b = bytes[i];
        if let Some(q) = in_str {
            if b == b'\\' && q == b'"' {
                i = (i + 2).min(bytes.len());
                continue;
            }
            if triple {
                if b == q && bytes.get(i + 1) == Some(&q) && bytes.get(i + 2) == Some(&q) {
                    in_str = None;
                    triple = false;
                    i += 3;
                    continue;
                }
            } else if b == q {
                in_str = None;
            }
            i += 1;
            continue;
        }
        if is_toml && b == b'#' {
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if b == b'"' || (is_toml && b == b'\'') {
            if is_toml && bytes.get(i + 1) == Some(&b) && bytes.get(i + 2) == Some(&b) {
                in_str = Some(b);
                triple = true;
                i += 3;
            } else {
                in_str = Some(b);
                triple = false;
                i += 1;
            }
            continue;
        }
        match b {
            b'[' | b'{' => {
                depth += 1;
                if depth > MAX_NESTING_DEPTH {
                    return Err(SchemaError::NestingTooDeep(MAX_NESTING_DEPTH));
                }
            }
            b']' | b'}' => {
                depth = depth.saturating_sub(1);
            }
            _ => {}
        }
        i += 1;
    }
    Ok(())
}

fn is_safe_ui_entry(entry: &str) -> bool {
    if entry.is_empty() || entry.len() > 256 || entry.starts_with('/') || entry.ends_with('/') {
        return false;
    }
    for seg in entry.split('/') {
        if seg.is_empty() || seg == "." || seg == ".." {
            return false;
        }
        if !seg.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-')) {
            return false;
        }
    }
    true
}

fn is_valid_mcp_tool(tool: &str) -> bool {
    !tool.is_empty()
        && tool.len() <= 128
        && tool
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.' | ':' | '/'))
}

impl WorkflowSpec {
    pub fn parse_toml(raw: &str) -> Result<Self, SchemaError> {
        if raw.len() > MAX_MANIFEST_BYTES {
            return Err(SchemaError::TooLarge(MAX_MANIFEST_BYTES));
        }
        pre_check_nesting_depth(raw, true)?;
        let tv: toml::Value = toml::from_str(raw)?;
        check_toml_depth(&tv, 0)?;
        let spec: Self = tv.try_into()?;
        spec.validate()?;
        Ok(spec)
    }

    pub fn parse_json(raw: &str) -> Result<Self, SchemaError> {
        if raw.len() > MAX_MANIFEST_BYTES {
            return Err(SchemaError::TooLarge(MAX_MANIFEST_BYTES));
        }
        pre_check_nesting_depth(raw, false)?;
        let v: serde_json::Value = serde_json::from_str(raw)?;
        check_json_depth(&v, 0)?;
        let spec: Self = serde_json::from_value(v)?;
        spec.validate()?;
        Ok(spec)
    }

    /// 完整静态校验：版本、ID 规范、节点数量上限、DAG 环检测、表达式语法、DriverCaps 准入。
    pub fn validate(&self) -> Result<(), SchemaError> {
        if self.schema_version != 1 {
            return Err(SchemaError::UnsupportedVersion(self.schema_version));
        }
        if self.id.is_empty() || !self.id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
            return Err(SchemaError::Invalid("工作流 id 仅允许 ASCII 字母、数字、'-' 与 '_'".into()));
        }
        if self.nodes.is_empty() {
            return Err(SchemaError::Invalid("工作流至少需要 1 个节点".into()));
        }
        if self.limits.max_duration_sec == 0 || self.limits.max_duration_sec > 86_400 {
            return Err(SchemaError::Invalid("limits.max_duration_sec 须在 1..=86400 范围内".into()));
        }
        if self.limits.max_parallel_nodes == 0 || self.limits.max_parallel_nodes > 32 {
            return Err(SchemaError::Invalid("limits.max_parallel_nodes 须在 1..=32 范围内".into()));
        }
        if self.limits.max_total_nodes == 0 || self.limits.max_total_nodes > 64 {
            return Err(SchemaError::Invalid("limits.max_total_nodes 须在 1..=64 范围内".into()));
        }
        if self.nodes.len() > self.limits.max_total_nodes.min(64) {
            return Err(SchemaError::Invalid(format!(
                "节点数量 ({}) 超出上限 ({})",
                self.nodes.len(),
                self.limits.max_total_nodes.min(64)
            )));
        }

        // 0. 输入参数键唯一性、类型白名单与 UI entry 路径安全校验
        let mut input_keys: HashSet<&str> = HashSet::new();
        for inp in &self.inputs {
            if inp.key.is_empty()
                || !inp.key.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
            {
                return Err(SchemaError::Invalid(format!("非法输入参数键: {}", inp.key)));
            }
            if !input_keys.insert(inp.key.as_str()) {
                return Err(SchemaError::Invalid(format!("重复输入参数键: {}", inp.key)));
            }
            if !matches!(
                inp.input_type.as_str(),
                "string" | "number" | "boolean" | "array" | "object"
            ) {
                return Err(SchemaError::Invalid(format!(
                    "输入参数 {} 的类型非法: {}（仅支持 string/number/boolean/array/object）",
                    inp.key, inp.input_type
                )));
            }
        }
        if matches!(self.ui.mode, UiMode::McpApp) {
            let entry = self.ui.entry.as_deref().unwrap_or("").trim();
            if !is_safe_ui_entry(entry) {
                return Err(SchemaError::Invalid(format!("非法 MCP App ui.entry 路径: {entry}")));
            }
        }

        // 1. 节点唯一性与依赖存在性（含重复依赖检查）
        let mut node_ids: HashSet<&str> = HashSet::new();
        let mut downstream_has_when: HashSet<&str> = HashSet::new();
        for n in &self.nodes {
            if n.id.is_empty() || !n.id.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-') {
                return Err(SchemaError::Invalid(format!("非法节点 id: {}", n.id)));
            }
            if !node_ids.insert(n.id.as_str()) {
                return Err(SchemaError::Invalid(format!("重复节点 id: {}", n.id)));
            }
        }
        for n in &self.nodes {
            let mut seen_deps: HashSet<&str> = HashSet::new();
            for dep in &n.depends_on {
                if !node_ids.contains(dep.as_str()) {
                    return Err(SchemaError::Invalid(format!("节点 {} 引用了不存在的上游 {}", n.id, dep)));
                }
                if !seen_deps.insert(dep.as_str()) {
                    return Err(SchemaError::Invalid(format!("节点 {} 存在重复依赖 {}", n.id, dep)));
                }
                if n.when.is_some() {
                    downstream_has_when.insert(dep.as_str());
                }
            }
        }

        // 2. Kahn 拓扑排序防环
        let mut indegree: HashMap<&str, usize> = self.nodes.iter().map(|n| (n.id.as_str(), n.depends_on.len())).collect();
        let mut adj: HashMap<&str, Vec<&str>> = HashMap::new();
        for n in &self.nodes {
            for dep in &n.depends_on {
                adj.entry(dep.as_str()).or_default().push(n.id.as_str());
            }
        }
        let mut q: VecDeque<&str> = indegree
            .iter()
            .filter_map(|(&id, &deg)| (deg == 0).then_some(id))
            .collect();
        let mut visited = 0usize;
        while let Some(u) = q.pop_front() {
            visited += 1;
            if let Some(nexts) = adj.get(u) {
                for &v in nexts {
                    if let Some(d) = indegree.get_mut(v) {
                        *d -= 1;
                        if *d == 0 {
                            q.push_back(v);
                        }
                    }
                }
            }
        }
        if visited != self.nodes.len() {
            return Err(SchemaError::CycleDetected(self.id.clone()));
        }

        // 3. 逐节点 DriverCaps 静态准入 + 完整表达式语法预检
        for n in &self.nodes {
            if let Some(expr) = &n.when {
                if let Err(e) = validate_cel_syntax(expr, ExprLimits::default()) {
                    return Err(SchemaError::Invalid(format!("节点 {} 的 when 表达式非法: {e}", n.id)));
                }
            }
            match n.kind {
                NodeKind::Agent | NodeKind::ManualInteractive => {
                    let driver = n.driver.ok_or_else(|| {
                        SchemaError::Invalid(format!("节点 {} 必须显式指定 driver", n.id))
                    })?;
                    let req = NodeCapRequirements {
                        is_manual_interactive: n.kind == NodeKind::ManualInteractive,
                        require_pre_tool_approval: n.require_pre_tool_approval,
                        require_structured_output: n.output_schema.is_some(),
                        has_downstream_branch: downstream_has_when.contains(n.id.as_str()),
                        allow_auto_retry: n.retry_safe,
                    };
                    validate_node_caps(driver, &req)?;
                }
                NodeKind::McpCall => {
                    let tool = n.mcp_tool.as_deref().unwrap_or("").trim();
                    if !is_valid_mcp_tool(tool) {
                        return Err(SchemaError::Invalid(format!(
                            "mcp_call 节点 {} 的 mcp_tool 非法或缺失: {tool}",
                            n.id
                        )));
                    }
                    if self.permissions.allowed_mcp_groups.is_empty()
                        || !self
                            .permissions
                            .allowed_mcp_groups
                            .iter()
                            .any(|g| tool == g || tool.starts_with(&format!("{g}.")) || tool.starts_with(&format!("{g}:")))
                    {
                        return Err(SchemaError::Invalid(format!(
                            "mcp_call 节点 {} 的工具 {tool} 不在 permissions.allowed_mcp_groups 白名单中（fail-closed）",
                            n.id
                        )));
                    }
                }
                NodeKind::Gate | NodeKind::HumanApproval => {}
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_cycle_in_dag() {
        let toml = r#"
schema_version = 1
id = "cyclic-wf"
name = "Cyclic"
version = "1.0.0"

[[nodes]]
id = "a"
kind = "agent"
title = "A"
driver = "claude_sdk"
depends_on = ["b"]

[[nodes]]
id = "b"
kind = "agent"
title = "B"
driver = "claude_sdk"
depends_on = ["a"]
"#;
        assert!(matches!(WorkflowSpec::parse_toml(toml), Err(SchemaError::CycleDetected(_))));
    }

    #[test]
    fn rejects_termd_pty_as_agent_node() {
        let toml = r#"
schema_version = 1
id = "bad-termd"
name = "Bad Termd"
version = "1.0.0"

[[nodes]]
id = "n1"
kind = "agent"
title = "Run TUI"
driver = "termd_pty"
"#;
        assert!(matches!(WorkflowSpec::parse_toml(toml), Err(SchemaError::Driver(_))));
    }

    #[test]
    fn enforces_preparse_depth_ui_entry_and_fail_closed_mcp_allowlist() {
        // R2-SEC-07：解析前拦截超深嵌套 JSON
        let deep_json = "[".repeat(40) + &"]".repeat(40);
        assert!(matches!(
            WorkflowSpec::parse_json(&deep_json),
            Err(SchemaError::NestingTooDeep(32))
        ));

        // 拒绝协议前缀或百分号编码的 ui.entry
        let bad_ui = r#"
schema_version = 1
id = "bad-ui"
name = "Bad UI"
version = "1.0.0"

[ui]
mode = "mcp_app"
entry = "javascript:alert(1)"

[[nodes]]
id = "n1"
kind = "gate"
title = "G"
"#;
        assert!(matches!(WorkflowSpec::parse_toml(bad_ui), Err(SchemaError::Invalid(_))));

        // allowed_mcp_groups 为空时 fail-closed 拒绝 mcp_call
        let bad_mcp = r#"
schema_version = 1
id = "bad-mcp"
name = "Bad MCP"
version = "1.0.0"

[[nodes]]
id = "n1"
kind = "mcp_call"
title = "Call"
mcp_tool = "shell.exec"
"#;
        assert!(matches!(WorkflowSpec::parse_toml(bad_mcp), Err(SchemaError::Invalid(_))));
    }
}
