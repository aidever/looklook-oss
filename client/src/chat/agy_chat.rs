//! 对话模式的 Antigravity（agy，docs/AGY_UI.md）：看看通过 `agy acp`（ACP）直接驱动对话，界面是看看自己的对话界面。
//!
//! - 一台电脑上所有对话模式的 agy 终端共用一个 `agy acp --process-per-session`（[`agy_acp::AcpConn`]）；
//!   每个终端是其中一个会话（会话号记在 [`Binding`] 里），终端标签里是同一个工作目录下的普通 shell。
//! - 打开时：已经有会话的（客户端重启、agy 重启后）`session/load`，agy 把历史重放成 `session/update`，记进 `agy_log.rs`；
//!   还没有会话的只起好 `agy acp`，不建会话——用户真发出第一条消息时才 `session/new`（agy 一 `session/new` 就落一段对话，
//!   打开不说话、/new 后不说话都会留下空对话）。这之前选的模型、思考强度先记着（[`AgySt::pre`]），建好会话后再设上。
//! - 发消息 `session/prompt`，一直等到这一轮结束；在跑的时候再发的先排着，这一轮结束后接着发（ACP 不能插话）。
//! - 审批是 agy 发来的 `session/request_permission`：先过命令规则（guard.rs），“全部权限”下没命中规则的直接放行，
//!   其余挂起等界面回答。停止是 `session/cancel`，模型、思考强度是 `session/set_config_option`，
//!   权限模式是 `session/set_mode`（看看的五档对到 agy 的四档，见 [`acp_mode`]）。

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use tokio::sync::{mpsc, oneshot};

use super::agy_acp::{self, AcpConn, Incoming};
use super::agy_log;
use super::{lock, Binding, Chat, Inst, Pending, Phase, PermissionAnswer};
use crate::error::LocalError;

/// 一张图片最大多少字节
/// ACP multimodal payload limit per attachment. Keep this bounded before
/// base64 expansion so malformed or oversized media is rejected locally.
const MEDIA_LIMIT: u64 = 20 << 20;
/// 运行中最多排几条
const QUEUE_LIMIT: usize = 20;
/// 缓存的 configOptions 存在数据库的键前缀（按账号隔离，草稿页用）
fn last_config_key(profile: &str) -> String {
    format!("agy.last_config.{profile}")
}
/// 缓存的斜杠命令存在数据库的键（还没建会话时的命令菜单用）
const LAST_COMMANDS_KEY: &str = "agy.last_commands";
/// 思考强度通用档位（模型选项里没带时兜底）
/// ACP 1.5.29 exposes Extra and Max for eligible models. Keep these values in
/// the memory compatibility list so a remembered setting survives reloads.
pub(crate) const EFFORTS: &[&str] = &["low", "medium", "high", "xhigh", "max"];

/// 存“额度重置后自动继续” `{ at, guess }` 的键（at：Unix 毫秒）
pub(super) fn limit_key(id: &str) -> String {
    format!("agy.limit_resume.{id}")
}

#[derive(Default)]
pub struct Hub {
    /// 每个账号一个 `agy acp`（另外的账号带 `--gemini-dir`，登录各自独立）：账号 → (进程, 第几个进程)
    conns: tokio::sync::Mutex<HashMap<String, (Arc<AcpConn>, u64)>>,
    /// 每个账号的 `agy acp` 最近一次活跃时间（空闲超时后回收进程，避免多账号长期并行常驻）
    conn_used: Mutex<HashMap<String, Instant>>,
    /// 起过几个 `agy acp` 进程（每个进程一个编号，从 1 开始）；会话只在加载它的那个进程里有效
    generation: AtomicU64,
    /// 会话 → 终端
    sessions: Mutex<HashMap<String, String>>,
    /// agy 更新了：没有会话在跑的时候把 `agy acp` 换成新版本（下次用到时）
    pub(super) stale: std::sync::atomic::AtomicBool,
    /// 每个账号最近一次看到的 configOptions（草稿页选模型用）：账号 ID → configOptions
    last_configs: Mutex<HashMap<String, (Instant, Value)>>,
    /// 按账号去重：避免并发请求同时探测同一个未缓存账号的模型列表
    probing: tokio::sync::Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
    /// 最近一次看到的斜杠命令（还没建会话时的命令菜单用）
    last_commands: Mutex<Option<Vec<Value>>>,
    /// 还没对上终端的会话发来的上下文用量：`session/new` 一返回 agy 就报 `{used, size}`，
    /// 这时会话还没记到 `sessions` 里，先放这里，[`Chat::agy_finish_attach`] 时补上
    early_usage: Mutex<HashMap<String, (Option<u64>, Option<u64>)>>,
    /// 开着的旁聊（见 [`Chat::agy_side`]）：终端 id → (旁聊会话, 在第几个进程里)
    sides: Mutex<HashMap<String, (String, u64)>>,
    /// 旁聊会话这一轮收到的回答（会话 → 文字）
    side_text: Mutex<HashMap<String, String>>,
}

/// 空闲多久没人看时卸载 agy 会话（30 分钟，和 Claude / Codex 一致）
const IDLE_UNLOAD: Duration = Duration::from_secs(30 * 60);
/// 账号下没有活跃会话时，空闲 `agy acp` 进程保留多久后退出（15 分钟，减少多账号长期并行常驻）
const CONN_IDLE_REAP: Duration = Duration::from_secs(15 * 60);

/// agy 这边每个终端多记的状态
#[derive(Default)]
pub struct AgySt {
    /// 会话是在第几个进程里加载的（不等于当前的就要重新加载）
    pub generation: u64,
    /// 最近一次用到（加载、发消息、收到更新）：空闲卸载按它算（见 [`Chat::agy_reap`]）
    used_at: Option<Instant>,
    /// 未获确认的插话只能手动取回，避免断线时自动重复提交。
    pub failed: Vec<(String, Vec<String>)>,
    /// 运行中发的、等这一轮结束再发的：文字和图片
    pub queued: Vec<(String, Vec<String>)>,
    /// 会话的设置项（`configOptions`：模型、思考强度、模式）
    config: Value,
    /// 斜杠命令（`available_commands_update`）
    commands: Vec<Value>,
    /// 累计 token（每轮 `session/prompt` 的 `usage` 加起来）
    usage: Usage,
    pub window: Option<u64>,
    /// 这一轮开始的时间
    turn_at: Option<Instant>,
    /// 这一轮对应的 `agy acp` 进程（停止时直接发 `session/cancel`，不抢 `conns` 锁，也不怕自更新换进程后发错进程）
    turn_conn: Option<Arc<AcpConn>>,
    /// 回合序号：强行收尾后忽略迟到的旧 `session/prompt` 返回
    pub(super) turn_seq: u64,
    /// 当前回合里仍在等待答复的 `session/prompt` 数量（ACP 插话时旧请求会立刻返回 `end_turn`，新请求接管当前回合）
    active_prompts: usize,
    /// 已发过 `session/cancel` 正在等停止（再次点击或超时后强制收尾并关闭卡住的 worker）
    cancelling: bool,
    /// 这一轮是手动压缩（`/compact`）
    compacting: bool,
    /// 上一轮因为账号额度用完失败了：界面上提示换哪个账号接着（换了、或再发一轮就清掉）
    pub quota_out: Option<Value>,
    /// 额度用完时自动换过账号：换到了哪个（界面上提示一下），什么时候换的（短时间内不再自动换，免得几个账号来回换）
    pub switched: Option<Value>,
    /// 等待恢复的时间，执行另需一次性授权。
    pub limit_resume: Option<i64>,
    /// 等到的时间是猜的：报错和额度里都没说什么时候重置
    pub limit_guess: bool,
    /// 猜着等了几次还是用完（每次多等一会儿）；好好做完一轮清零
    limit_tries: u8,
    /// 防止同一个终端并发 attach / load
    attach_lock: Arc<tokio::sync::Mutex<()>>,
    /// 还没建会话时选的模型、思考强度：建好会话后再设上
    pre: PreSettings,
}

#[derive(Default, Clone, Debug)]
struct PreSettings {
    // 仅记录用户手选的设置，助理派发的临时配置不写入偏好。
    remember_model: bool,
    remember_effort: bool,
    model: Option<String>,
    effort: Option<String>,
}

#[derive(Default, Clone, Copy, Debug, PartialEq, Eq)]
struct Usage {
    input: u64,
    output: u64,
    cache_read: u64,
    cache_write: u64,
}

impl AgySt {
    pub(super) fn reported_tokens(&self) -> u64 {
        let u = self.usage;
        u.input + u.output + u.cache_read + u.cache_write
    }
}

impl Usage {
    fn is_zero(self) -> bool {
        self.input == 0 && self.output == 0 && self.cache_read == 0 && self.cache_write == 0
    }
}

/// `agy_setting` / `draft_remember` 允许的值（兼容含 `/`、`(`、`)`、`+`、空格的 ACP 模型 ID，拒绝控制字符和超长串）
pub(super) fn valid_setting_value(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 128
        && !value.chars().any(char::is_control)
        && value.chars().all(|c| c.is_ascii_alphanumeric() || "._-:/()+ ".contains(c))
}

/// agy 本地会话记录文件路径（用于客户端重启后恢复累计用量）
fn agy_brain_transcript(session: &str) -> Option<std::path::PathBuf> {
    if !agy_log::valid_session(session) {
        return None;
    }
    Some(dirs::home_dir()?.join(".gemini/antigravity-cli/brain").join(session).join(".system_generated/logs/transcript.jsonl"))
}

/// 扫描 agy `transcript.jsonl` 里的 `PLANNER_RESPONSE` 行，汇总累计 token 用量
fn transcript_usage_from(path: &std::path::Path) -> Usage {
    use std::io::{BufRead, BufReader};
    let Ok(f) = std::fs::File::open(path) else { return Usage::default() };
    let mut u = Usage::default();
    for line in BufReader::new(f).lines().map_while(Result::ok) {
        if !line.contains("PLANNER_RESPONSE") {
            continue;
        }
        let Ok(v) = serde_json::from_str::<Value>(&line) else { continue };
        if v["type"].as_str() != Some("PLANNER_RESPONSE") {
            continue;
        }
        u.input += v["input_tokens"].as_u64().unwrap_or(0);
        u.output += v["output_tokens"].as_u64().unwrap_or(0) + v["thought_tokens"].as_u64().unwrap_or(0);
        u.cache_read += v["cache_read_tokens"].as_u64().unwrap_or(0);
        u.cache_write += v["cache_write_tokens"].as_u64().unwrap_or(0);
    }
    u
}

/// 看看的权限模式 → agy 的模式（`session/set_mode`）。全部权限：agy 的 auto，审批由看看直接放行。
/// 这台电脑上 agy 的终端沙箱起不来（[`sandbox_ok`]）时不用 auto，见 [`acp_mode_for`]
pub fn acp_mode(mode: &str) -> Option<&'static str> {
    acp_mode_for(mode, sandbox_ok())
}

/// agy 的 auto 把每条命令放进它自己的终端沙箱里跑。沙箱起不来时（Docker 默认的 seccomp 挡了建命名空间，
/// agy 自己只认出 AppArmor、sysctl 关掉这几种）它照样进 auto，结果每条命令都报
/// `fork/exec …/agy: operation not permitted`，会话等于不能跑命令。
/// 这时“自动”和“全部权限”在 agy 那边改成 accept-edits：改文件照样不问，命令都来问看看，
/// 由看看按模式放行（自动：命令规则没拦的直接放；全部权限：都放，见 `agy_permission`）
pub fn acp_mode_for(mode: &str, sandbox: bool) -> Option<&'static str> {
    Some(match mode {
        "default" => "default",
        "acceptEdits" => "accept-edits",
        "plan" => "plan",
        "auto" if sandbox => "auto",
        // 全部权限（以及无沙箱时的自动模式）统一走 accept-edits，由看看按模式放行并套用硬拒绝规则，
        // 不启用 agy 自带的终端沙箱（CLAUDE.md 核心思想）
        "auto" | "bypassPermissions" => "accept-edits",
        _ => return None,
    })
}

/// agy 报回来的模式要不要盖掉看看记着的：看看的一档在 agy 那边是别的（全部权限 → accept-edits，
/// 没沙箱时自动 → accept-edits）时不盖
fn keep_mode(reported: &str, cur: Option<&str>, sandbox: bool) -> bool {
    cur.is_some_and(|c| c != reported && acp_mode_for(c, sandbox) == acp_mode_for(reported, sandbox))
}

/// agy 的终端沙箱在这台电脑上起不起得来。只有 Linux 要试：它靠非特权用户命名空间，
/// 容器（seccomp）、AppArmor、sysctl 都可能关掉；macOS 用系统自带的，Windows 上 agy 自己会退回去问。
/// 试一次记住：起一个子进程在 exec 前 unshare 用户/挂载/PID/网络命名空间，失败就是不行
pub fn sandbox_ok() -> bool {
    static OK: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *OK.get_or_init(|| {
        let ok = probe_sandbox();
        if !ok {
            tracing::info!("这台电脑建不了用户命名空间，agy 的终端沙箱用不了：自动/全部权限下命令改由看看放行");
        }
        ok
    })
}

#[cfg(target_os = "linux")]
fn probe_sandbox() -> bool {
    use std::os::unix::process::CommandExt;
    let mut cmd = std::process::Command::new("true");
    cmd.stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null());
    // SAFETY: pre_exec 里只调 unshare（async-signal-safe），不分配内存
    unsafe {
        cmd.pre_exec(|| {
            let flags = libc::CLONE_NEWUSER | libc::CLONE_NEWNS | libc::CLONE_NEWPID | libc::CLONE_NEWNET;
            if libc::unshare(flags) != 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    cmd.status().is_ok_and(|s| s.success())
}

#[cfg(not(target_os = "linux"))]
fn probe_sandbox() -> bool {
    true
}

/// agy 报的模式 → 看看的
fn looklook_mode(acp: &str) -> Option<&'static str> {
    Some(match acp {
        "default" => "default",
        "accept-edits" => "acceptEdits",
        "plan" => "plan",
        "auto" => "auto",
        _ => return None,
    })
}

pub(super) fn mode_key(id: &str) -> String {
    format!("agy.mode.{id}")
}

/// `configOptions` 里某一项的当前值
fn config_value<'a>(config: &'a Value, id: &str) -> Option<&'a str> {
    config.as_array()?.iter().find(|o| o["id"] == id)?["currentValue"].as_str()
}

fn config_options(config: &Value, id: &str) -> Vec<Value> {
    config.as_array().and_then(|a| a.iter().find(|o| o["id"] == id)).and_then(|o| o["options"].as_array().cloned()).unwrap_or_default()
}

fn collect_flat_values(items: &[Value], out: &mut Vec<Value>) {
    for o in items {
        if let Some(v) = o["value"].as_str() {
            out.push(json!(v));
        }
        if let Some(children) = o["options"].as_array() {
            collect_flat_values(children, out);
        }
    }
}

// ACP 的 thought_level 只描述当前模型。把同一会话返回的完整变体 ID 随菜单缓存，
// 后续 set_config_option 和通知通常只返回 configOptions，不跨账号/会话借用目录。
fn variants(config: &Value) -> Option<&Vec<Value>> {
    config.as_array()?.iter().find(|o| o["id"] == "model")?["_looklookVariants"].as_array()
}

fn session_config(response: &Value, previous: Option<&Value>) -> Option<Value> {
    let mut config = response.get("configOptions")?.as_array()?.clone();
    let ids = response["models"]["availableModels"].as_array().map(|items| {
        items.iter().filter_map(|m| m["modelId"].as_str().map(Value::from)).collect::<Vec<_>>()
    }).or_else(|| previous.and_then(variants).cloned());
    if let (Some(model), Some(ids)) = (config.iter_mut().find(|o| o["id"] == "model"), ids) {
        model["_looklookVariants"] = Value::Array(ids);
    }
    Some(Value::Array(config))
}

fn active_efforts(config: &Value) -> Vec<Value> {
    let mut efforts = vec![];
    collect_flat_values(&config_options(config, "thought_level"), &mut efforts);
    efforts
}

/// 模型菜单（和 Claude Code 的同一个格式）：`configOptions` 里的 `model`，思考强度是 `thought_level` 的选项。
/// 同时支持扁平选项和分组选项（ACP `SessionConfigSelectGroup`），以及本身代表一组模型的选项。
pub(super) fn model_options(config: &Value) -> Vec<Value> {
    let active = active_efforts(config);
    let ids = variants(config);
    let current = config_value(config, "model");

    let make_opt = |o: &Value, group_id: Option<&str>, group_name: Option<&str>, force_group: bool, fallback_models: Option<Vec<Value>>| -> Option<Value> {
        let v = o["value"].as_str()?;
        let explicit_group = force_group
            || o["isGroup"].as_bool() == Some(true)
            || o["is_group"].as_bool() == Some(true)
            || o["models"].as_array().is_some_and(|a| !a.is_empty());
        let g = group_id.or_else(|| o["group"].as_str());
        let gn = group_name.or_else(|| o["groupName"].as_str()).or_else(|| o["group_name"].as_str());
        let efforts = if current == Some(v) {
            active.clone()
        } else {
            // 完整匹配，避免把 orchestrator-neon 之类的模型后缀当成强度。
            EFFORTS.iter().filter(|level| {
                let id = format!("{v}-{level}");
                ids.is_some_and(|all| all.iter().any(|x| x == &id))
            }).map(|level| json!(level)).collect()
        };
        let mut item = json!({
            "value": v,
            "label": o["name"].as_str().unwrap_or(v),
            "description": o["description"].as_str().unwrap_or(""),
            "section": "main",
            "model": v,
            "efforts": efforts,
            "default_effort": Value::Null,
            "default": current == Some(v),
            "group": g,
            "group_name": gn,
        });
        if explicit_group {
            item["is_group"] = json!(true);
        }
        if let Some(ms) = o["models"].as_array().filter(|a| !a.is_empty()) {
            item["models"] = Value::Array(ms.clone());
        } else if let Some(ms) = fallback_models.filter(|a| !a.is_empty()) {
            item["models"] = Value::Array(ms);
        }
        Some(item)
    };

    let mut out = vec![];
    for entry in config_options(config, "model") {
        if let Some(children) = entry["options"].as_array() {
            let group_id = entry["group"].as_str().or_else(|| entry["id"].as_str());
            let group_name = entry["name"].as_str().or(group_id);
            let child_values: Vec<Value> = children.iter().filter_map(|c| c["value"].as_str().map(|v| json!(v))).collect();
            // 分组自身带有可选 `value` 时，把分组也作为一个可选项（标 `is_group: true`）
            if entry["value"].as_str().is_some() {
                if let Some(item) = make_opt(&entry, group_id, group_name, true, Some(child_values)) {
                    out.push(item);
                }
            }
            for child in children {
                if let Some(item) = make_opt(child, group_id, group_name, false, None) {
                    out.push(item);
                }
            }
        } else if let Some(item) = make_opt(&entry, None, None, false, None) {
            out.push(item);
        }
    }
    out
}

/// 界面的回答 → `session/request_permission` 的结果。`options` 是 agy 给的选项
pub fn decision(options: &Value, req: &PermissionAnswer) -> Result<Value, LocalError> {
    let want: &[&str] = match req.decision.as_str() {
        "allow" => &["allow_once", "allow_always"],
        "allow_session" => &["allow_always", "allow_once"],
        "deny" => &["reject_once", "reject_always"],
        _ => return Err(LocalError::invalid("decision", "invalid")),
    };
    Ok(pick(options, want))
}

/// 按种类挑一个选项（`want` 里排前面的优先）；一个都没有就当作取消
fn pick(options: &Value, want: &[&str]) -> Value {
    let opts = options.as_array().cloned().unwrap_or_default();
    for w in want {
        if let Some(id) = opts.iter().find(|o| o["kind"] == *w).and_then(|o| o["optionId"].as_str()) {
            return json!({ "outcome": { "outcome": "selected", "optionId": id } });
        }
    }
    json!({ "outcome": { "outcome": "cancelled" } })
}

/// agy 的 `ask_question` 表单（`elicitation/create` 的 `requestedSchema`）→ 界面认的 AskUserQuestion 格式。
/// 每道题是 `qN`：单选 `{type: string, oneOf: [{const, title}]}`，多选 `{type: array, items: {anyOf: [..]}}`；
/// `qN_other` 是可选的自己填。有别的字段（不是提问的表单）返回 None
fn form_questions(schema: &Value) -> Option<Value> {
    let props = schema["properties"].as_object()?;
    let mut qs = vec![];
    for (key, p) in props {
        if key.ends_with("_other") && props.contains_key(key.trim_end_matches("_other")) {
            continue;
        }
        let multi = p["type"] == "array";
        let choices = if multi { p["items"]["anyOf"].as_array().or(p["items"]["oneOf"].as_array()) } else { p["oneOf"].as_array() }?;
        let options: Vec<Value> = choices.iter().map(|c| json!({ "label": c["title"].as_str().or(c["const"].as_str()).unwrap_or(""), "value": c["const"] })).collect();
        qs.push(json!({
            "id": key,
            "question": p["title"].as_str().unwrap_or(key),
            "multiSelect": multi,
            "options": options,
            "other": props.contains_key(&format!("{key}_other")),
        }));
    }
    // 按 q1、q2…… 的数字排（q10 排在 q2 后面）
    qs.sort_by_key(|q| q["id"].as_str().and_then(|k| k.trim_start_matches(|c: char| !c.is_ascii_digit()).parse::<u64>().ok()).unwrap_or(u64::MAX));
    (!qs.is_empty()).then(|| json!({ "questions": qs }))
}

/// 界面的回答（问题原文 → 选的答案：数组，或者逗号连起来的一句）→ 表单内容：选项换回 `const`，
/// 不是选项的（自己填的）放进 `qN_other`
fn form_answers(input: &Value, answers: &Value) -> Value {
    let mut out = serde_json::Map::new();
    for q in input["questions"].as_array().into_iter().flatten() {
        let (Some(id), Some(text)) = (q["id"].as_str(), q["question"].as_str()) else { continue };
        let opts = q["options"].as_array().cloned().unwrap_or_default();
        let value_of = |label: &str| opts.iter().find(|o| o["label"] == label).map(|o| o["value"].clone());
        let picked: Vec<String> = match &answers[text] {
            Value::Array(a) => a.iter().filter_map(Value::as_str).map(String::from).collect(),
            // 整句就是一个选项（选项里自己带逗号）时不拆
            Value::String(s) if value_of(s).is_some() => vec![s.clone()],
            Value::String(s) => s.split(", ").filter(|s| !s.is_empty()).map(String::from).collect(),
            _ => vec![],
        };
        let (chosen, other): (Vec<_>, Vec<_>) = picked.iter().partition(|l| value_of(l).is_some());
        let values: Vec<Value> = chosen.iter().filter_map(|l| value_of(l)).collect();
        if q["multiSelect"] == true {
            out.insert(id.to_string(), Value::Array(values));
        } else if let Some(v) = values.into_iter().next() {
            out.insert(id.to_string(), v);
        }
        if !other.is_empty() {
            let text = other.iter().map(|s| s.as_str()).collect::<Vec<_>>().join(", ");
            if q["other"] == true {
                out.insert(format!("{id}_other"), json!(text));
            }
        }
    }
    Value::Object(out)
}

/// 发给 agy 的内容：文字和 ACP multimodal blocks（base64），同时返回图片原始字节供对话界面看大图。
///
/// ACP 1.5.27+ accepts audio inline and video/PDF as embedded resources. The
/// client deliberately uses those native blocks instead of asking the model to
/// discover a local path with a tool. Images remain regular ACP image blocks.
fn prompt_content_with_images(text: &str, images: &[String]) -> Result<(Value, Vec<(&'static str, Vec<u8>)>), LocalError> {
    use base64::Engine;
    let mut parts = vec![];
    let mut raw_imgs = vec![];
    if !text.trim().is_empty() || images.is_empty() {
        parts.push(json!({ "type": "text", "text": text }));
    }
    for p in images {
        let path = std::path::Path::new(p);
        let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
        let mime = match ext.as_str() {
            "png" => "image/png",
            "jpg" | "jpeg" => "image/jpeg",
            "webp" => "image/webp",
            "gif" => "image/gif",
            "mp3" => "audio/mpeg",
            "wav" => "audio/wav",
            "ogg" => "audio/ogg",
            "opus" => "audio/opus",
            "flac" => "audio/flac",
            "m4a" => "audio/mp4",
            "aac" => "audio/aac",
            "mp4" => "video/mp4",
            "m4v" => "video/mp4",
            "webm" => "video/webm",
            "mov" => "video/quicktime",
            // ACP's supported video MIME list uses video/avi for AVI files.
            "avi" => "video/avi",
            "pdf" => "application/pdf",
            _ => return Err(LocalError::invalid("images", "unsupported")),
        };
        let size = std::fs::metadata(path).map_err(|_| LocalError::invalid("images", "not_found"))?.len();
        if size > MEDIA_LIMIT {
            return Err(LocalError::invalid("images", "too_large"));
        }
        let data = std::fs::read(path).map_err(|_| LocalError::invalid("images", "not_found"))?;
        let encoded = base64::engine::general_purpose::STANDARD.encode(&data);
        if mime.starts_with("image/") {
            parts.push(json!({ "type": "image", "mimeType": mime, "data": encoded }));
            raw_imgs.push((mime, data));
        } else if mime.starts_with("audio/") {
            // ACP v1 has a first-class audio content block and advertises it
            // through initialize.promptCapabilities.audio.
            parts.push(json!({ "type": "audio", "mimeType": mime, "data": encoded }));
        } else {
            // ACP embedded resources carry binary data in `blob`. This is the
            // native path for video and application/pdf prompt attachments.
            parts.push(json!({
                "type": "resource",
                "resource": {
                    "uri": format!("file://{}", path.display()),
                    "mimeType": mime,
                    "blob": encoded,
                }
            }));
        }
    }
    Ok((Value::Array(parts), raw_imgs))
}

/// 发给 agy 的内容：文字和图片（base64）
fn prompt_content(text: &str, images: &[String]) -> Result<Value, LocalError> {
    Ok(prompt_content_with_images(text, images)?.0)
}

impl Chat {
    pub(super) fn is_agy(&self, id: &str) -> bool {
        self.inst(id).agent.launch() == "agy"
    }

    fn agy_inst_of(&self, session: &str) -> Option<Arc<Inst>> {
        let id = lock(&self.agy.sessions).get(session).cloned()?;
        Some(self.inst(&id))
    }

    fn agy_session(inst: &Inst) -> Option<String> {
        lock(&inst.st).binding.as_ref().map(|b| b.session_id.clone())
    }

    /// 这个会话用的 agy 账号（agy_profiles.rs；新建时记下的，没记时跟默认）
    fn agy_profile(&self, id: &str) -> crate::agy_profiles::Profile {
        crate::agy_profiles::for_instance(&self.store, id)
    }

    /// 这个会话的账号现在起着的 `agy acp` 和它的编号（没起不去起）
    async fn agy_live(&self, id: &str) -> Option<(Arc<AcpConn>, u64)> {
        let profile = self.agy_profile(id).id;
        self.agy.conns.lock().await.get(&profile).filter(|(c, _)| c.alive()).cloned()
    }

    /// 这个会话的账号的 `agy acp` 编号（没起是 0）
    async fn agy_gen_of(&self, id: &str) -> u64 {
        self.agy_live(id).await.map_or(0, |(_, g)| g)
    }

    /// 连上这个会话的账号的 `agy acp`（已经起着就直接用），返回进程和它的编号
    async fn agy_conn(&self, id: &str) -> Result<(Arc<AcpConn>, u64), LocalError> {
        crate::assistant::check_profile(&self.store, &self.paths.home, id, "agy")?;
        let profile = self.agy_profile(id);
        self.agy_conn_profile(&profile).await
    }

    /// 启动一个新的 `agy acp` 进程并登记到 `conns` 里（调用方需持有 `self.agy.conns` 锁）
    async fn agy_spawn_conn(
        &self,
        profile: &crate::agy_profiles::Profile,
        conns: &mut HashMap<String, (Arc<AcpConn>, u64)>,
    ) -> Result<(Arc<AcpConn>, u64), LocalError> {
        let shell = crate::shells::login_shell();
        let program = agy_acp::program(&shell).await;
        let path = super::codex_app::launch_path(&shell, &program).await;
        let mut env = super::codex_app::user_env(&shell).await.unwrap_or_default();
        // Inject per-account AGY_CLI_AUTO_COMPACT_OVERRIDE for agy acp 1.5.32+, overriding user_env cleanly.
        let injected_compact = profile.tuning.auto_compact_value();
        if let Some(ref v) = injected_compact {
            env.retain(|(ek, _)| ek != crate::model_tuning::AGY_AUTO_COMPACT_ENV);
            env.push((crate::model_tuning::AGY_AUTO_COMPACT_ENV.to_string(), v.clone()));
        }
        let extra = crate::agy_profiles::acp_args(&self.paths.home, profile);
        let (tx, rx) = mpsc::unbounded_channel();
        let conn = AcpConn::start(&program, path.as_deref(), &env, &extra, &self.paths.home.join("run"), tx).await?;
        if injected_compact.is_some() {
            conn.mark_auto_compact_managed();
        }
        let gen = self.agy.generation.fetch_add(1, Ordering::SeqCst) + 1;
        conns.insert(profile.id.clone(), (conn.clone(), gen));
        lock(&self.agy.conn_used).insert(profile.id.clone(), Instant::now());
        if let Some(me) = self.me.upgrade() {
            tokio::spawn(me.agy_events(conn.clone(), rx, gen, profile.id.clone()));
        }
        tracing::info!(pid = ?conn.pid, profile = %profile.id, version = ?lock(&conn.version), "已起 agy acp");
        Ok((conn, gen))
    }

    /// 退役一个旧的 `agy acp` 进程：没有会话在它上面跑一轮、也没有在途 RPC（如 `session/load` / `session/new`）时立刻关掉；
    /// 否则不打断它，等所有回合和在途 RPC 都完成后再关掉，避免误杀在途请求或泄漏旧进程。
    fn agy_retire_conn(&self, old: Arc<AcpConn>, old_gen: u64) {
        if !self.agy_gen_busy(old_gen) && !old.in_flight() {
            old.kill();
            return;
        }
        let Some(me) = self.me.upgrade() else {
            old.kill();
            return;
        };
        tokio::spawn(async move {
            while old.alive() && (me.agy_gen_busy(old_gen) || old.in_flight()) {
                tokio::time::sleep(Duration::from_secs(2)).await;
            }
            if old.alive() {
                tracing::info!(pid = ?old.pid, gen = old_gen, "旧版 agy acp 上的会话已空闲，关闭旧进程");
                old.kill();
            }
        });
    }

    /// 当前 `agy acp` 进程的二进制文件已被更新替换（`fork/exec ... .old: no such file or directory`），
    /// 无法再拉起新 worker：换一个新的 `agy acp` 进程（如果并发请求已经换好了，直接复用新的）。
    async fn agy_replace_stale_conn(&self, profile: &crate::agy_profiles::Profile, broken: &Arc<AcpConn>) -> Result<(Arc<AcpConn>, u64), LocalError> {
        let mut conns = self.agy.conns.lock().await;
        let old = if let Some((c, g)) = conns.get(&profile.id).filter(|(c, _)| c.alive()) {
            if !Arc::ptr_eq(c, broken) {
                return Ok((c.clone(), *g));
            }
            Some((c.clone(), *g))
        } else {
            None
        };
        let (new_conn, new_gen) = self.agy_spawn_conn(profile, &mut conns).await?;
        if let Some((old, old_gen)) = old {
            self.agy_retire_conn(old, old_gen);
        }
        Ok((new_conn, new_gen))
    }

    /// 连上指定 agy 账号的 `agy acp`（已经起着就直接用），返回进程和它的编号
    async fn agy_conn_profile(&self, profile: &crate::agy_profiles::Profile) -> Result<(Arc<AcpConn>, u64), LocalError> {
        #[derive(Clone, Copy, PartialEq, Eq)]
        enum Replace {
            None,
            BinaryChanged,
            StaleSweep,
            TuningChanged,
        }
        let desired_compact = profile.tuning.auto_compact_value();
        let mut conns = self.agy.conns.lock().await;
        let (old_self, action) = if let Some((c, g)) = conns.get(&profile.id).filter(|(c, _)| c.alive()) {
            let binary_changed = c.binary_changed();
            let tuning_changed = c.needs_auto_compact_restart(desired_compact.as_deref());
            let stale_sweep = self.agy.stale.load(Ordering::SeqCst) && !self.agy_busy();
            if !binary_changed && !tuning_changed && !stale_sweep {
                lock(&self.agy.conn_used).insert(profile.id.clone(), Instant::now());
                return Ok((c.clone(), *g));
            }
            let act = if binary_changed {
                Replace::BinaryChanged
            } else if stale_sweep {
                Replace::StaleSweep
            } else {
                Replace::TuningChanged
            };
            (Some((c.clone(), *g)), act)
        } else {
            (None, Replace::None)
        };
        // 先起新进程，确认启动成功后再切换映射并退役旧进程，避免启动失败时误杀原本可用的连接或提前清 stale
        let (new_conn, new_gen) = self.agy_spawn_conn(profile, &mut conns).await?;
        match action {
            Replace::BinaryChanged => {
                // agy 后台自更新替换了磁盘上的二进制：旧进程再 fork/exec worker 会 ENOENT，
                // 即使有别的会话正在跑也要让新请求用上新进程（旧进程等跑完再关，不打断正在跑的回合）
                tracing::info!(profile = %profile.id, "agy 可执行文件已更新，切换到新版本的 agy acp");
                if let Some((old, old_gen)) = old_self {
                    self.agy_retire_conn(old, old_gen);
                }
                let idle_changed: Vec<String> = conns
                    .iter()
                    .filter(|(k, (oc, og))| k.as_str() != profile.id && oc.binary_changed() && !self.agy_gen_busy(*og) && !oc.in_flight())
                    .map(|(k, _)| k.clone())
                    .collect();
                for k in idle_changed {
                    if let Some((oc, _)) = conns.remove(&k) {
                        oc.kill();
                    }
                }
            }
            Replace::StaleSweep => {
                // 装了新版本、现在没有会话在跑：除了刚启动的当前账号新进程，其余旧进程全部退役
                tracing::info!("agy 更新过了，换成新版本的 agy acp");
                if let Some((old, old_gen)) = old_self {
                    self.agy_retire_conn(old, old_gen);
                }
                let others: Vec<String> = conns.keys().filter(|k| k.as_str() != profile.id).cloned().collect();
                for k in others {
                    if let Some((oc, og)) = conns.remove(&k) {
                        self.agy_retire_conn(oc, og);
                    }
                }
                self.agy.stale.store(false, Ordering::SeqCst);
            }
            Replace::TuningChanged => {
                // agy 1.5.32+ 原生按进程级 env 读取自动压缩阈值：配置变更或清空后平滑退役旧进程，不打断在跑的回合
                tracing::info!(profile = %profile.id, "agy 自动压缩阈值已变更，切换到新的 agy acp 进程");
                if let Some((old, old_gen)) = old_self {
                    self.agy_retire_conn(old, old_gen);
                }
            }
            Replace::None => {
                if conns.len() == 1 {
                    self.agy.stale.store(false, Ordering::SeqCst);
                }
            }
        }
        Ok((new_conn, new_gen))
    }

    /// 旁聊：agy 的 ACP 不认 `/btw`（会当成普通消息进主对话），也没法分叉会话，所以在同一个目录开一个计划模式（只读）的会话，
    /// 第一句带上主对话到现在说的话；之后的问题接着在这个会话里问。这个会话不进历史列表，关掉旁聊就关掉它
    pub(super) async fn agy_side(&self, id: &str, question: &str) -> Result<Value, LocalError> {
        for attempt in 0..2 {
            let (mut conn, mut gen) = self.agy_conn(id).await?;
            let kept = lock(&self.agy.sides).get(id).filter(|(_, g)| *g == gen).map(|(s, _)| s.clone());
            let (session, first) = match kept {
                Some(s) => (s, false),
                None => {
                    self.agy_side_close(id).await;
                    let row = self.store.instance(id)?.ok_or_else(LocalError::not_found)?;
                    let params = json!({ "cwd": row.workdir, "mcpServers": [] });
                    let r = match conn.call("session/new", params.clone()).await {
                        Ok(r) => r,
                        Err(e) if agy_acp::is_stale_worker_error(&e) => {
                            tracing::warn!(id, error = ?e, "agy acp 二进制已失效，切换新进程后重试旁聊 session/new");
                            let (next_conn, next_gen) = self.agy_replace_stale_conn(&self.agy_profile(id), &conn).await?;
                            conn = next_conn;
                            gen = next_gen;
                            conn.call("session/new", params).await?
                        }
                        Err(e) => return Err(e),
                    };
                    let sid = r["sessionId"].as_str().filter(|s| agy_log::valid_session(s)).ok_or_else(|| LocalError::new("AGY_REQUEST_FAILED").with("detail", "no sessionId"))?.to_string();
                    crate::history::hide(&self.store, &sid);
                    lock(&self.agy.sides).insert(id.to_string(), (sid.clone(), gen));
                    // 只读：计划模式（要审批的工具请求不是看看的终端的，会直接取消）；模型跟主对话一样
                    if let Err(e) = conn.call("session/set_mode", json!({ "sessionId": sid, "modeId": "plan" })).await {
                        tracing::warn!(id, session = sid, error = ?e, "旁聊会话没切到计划模式");
                    }
                    let model = lock(&self.inst(id).st).model.clone();
                    if let Some(m) = model {
                        let result = conn.call("session/set_config_option", json!({ "sessionId": sid, "configId": "model", "value": m })).await;
                        if result.as_ref().ok().and_then(|r| config_value(&r["configOptions"], "model")) != Some(m.as_str()) {
                            self.agy_side_close(id).await;
                            return Err(result.err().unwrap_or_else(|| LocalError::new("AGY_MODEL_UNAVAILABLE")));
                        }
                    }
                    (sid, true)
                }
            };
            let prompt = if first {
                let ctx = self.side_context(id, 60_000).await;
                format!(
                    "<side_question>\nThis is a side chat about another conversation in this project. Below is that conversation so far; answer from it and keep it focused. Do not change any files.\n\n<conversation>\n{ctx}\n</conversation>\n\n{question}\n</side_question>"
                )
            } else {
                question.to_string()
            };
            lock(&self.agy.side_text).insert(session.clone(), String::new());
            let r = tokio::time::timeout(Duration::from_secs(600), conn.call_long("session/prompt", json!({ "sessionId": session, "prompt": [{ "type": "text", "text": prompt }] }))).await;
            conn.settled().await;
            let text = lock(&self.agy.side_text).remove(&session).unwrap_or_default();
            match r {
                Ok(Ok(_)) => return Ok(json!({ "response": text, "synthetic": false })),
                Ok(Err(e)) if !first && attempt == 0 && agy_acp::is_session_not_found(&e) => {
                    tracing::warn!(id, session, "agy 旁聊 session/prompt 返回 -32002（会话已失效），自动重建旁聊并重试");
                    self.agy_side_close(id).await;
                    continue;
                }
                Ok(Err(e)) => {
                    if agy_acp::is_session_not_found(&e) {
                        tracing::warn!(id, session, "agy 旁聊 session/prompt 返回 -32002（会话已失效），关闭旁聊待下次重建");
                    }
                    self.agy_side_close(id).await;
                    return Err(e);
                }
                Err(_) => {
                    conn.notify("session/cancel", json!({ "sessionId": session }));
                    return Err(LocalError::new("AGY_REQUEST_FAILED").with("detail", "timed out"));
                }
            }
        }
        unreachable!("agy_side loop always returns within 2 attempts")
    }

    /// 终端删了：拿走它的旁聊会话（由 [`Chat::agy_forget`] 关）
    pub(super) fn agy_side_take(&self, id: &str) -> Option<String> {
        let (s, _) = lock(&self.agy.sides).remove(id)?;
        lock(&self.agy.side_text).remove(&s);
        Some(s)
    }

    /// 关掉旁聊会话
    pub(super) async fn agy_side_close(&self, id: &str) {
        let Some((session, gen)) = lock(&self.agy.sides).remove(id) else { return };
        lock(&self.agy.side_text).remove(&session);
        let conn = self.agy_live(id).await.filter(|(c, g)| *g == gen && c.alive()).map(|(c, _)| c);
        if let Some(c) = conn {
            c.notify("session/cancel", json!({ "sessionId": session }));
            let _ = c.call_timeout("session/close", json!({ "sessionId": session }), Duration::from_secs(5)).await;
        }
    }

    /// 有 agy 会话正在跑一轮（或等确认）
    fn agy_busy(&self) -> bool {
        let ids: Vec<String> = lock(&self.agy.sessions).values().cloned().collect();
        ids.iter().any(|id| matches!(lock(&self.inst(id).st).phase, Phase::Running | Phase::Approval))
    }

    /// 指定编号的 `agy acp` 进程上还有会话（含旁聊）正在跑一轮或等确认
    fn agy_gen_busy(&self, gen: u64) -> bool {
        let ids: Vec<String> = lock(&self.agy.sessions).values().cloned().collect();
        if ids.iter().any(|id| {
            let inst = self.inst(id);
            let st = lock(&inst.st);
            st.agy.generation == gen && matches!(st.phase, Phase::Running | Phase::Approval)
        }) {
            return true;
        }
        let side_sids: Vec<String> = lock(&self.agy.sides).values().filter(|(_, g)| *g == gen).map(|(s, _)| s.clone()).collect();
        if side_sids.is_empty() {
            return false;
        }
        let active = lock(&self.agy.side_text);
        side_sids.iter().any(|s| active.contains_key(s))
    }

    /// agy 装了新版本（看看更新的、agy 自己后台更新的）：空闲时换掉 `agy acp`
    pub fn agy_installed(&self) {
        tracing::info!("agy 更新好了，agy acp 空闲时换成新版本");
        self.agy.stale.store(true, Ordering::SeqCst);
    }

    /// 退出或删除某个 agy 账号时，停掉这个账号正在跑的 `agy acp` 进程并清理它的模型缓存，避免旧进程/旧缓存串号或沿用旧凭据
    pub async fn agy_drop_profile(&self, profile_id: &str) {
        lock(&self.agy.last_configs).remove(profile_id);
        lock(&self.agy.conn_used).remove(profile_id);
        let _ = self.store.remove(&last_config_key(profile_id));
        self.agy.probing.lock().await.remove(profile_id);
        let conn = self.agy.conns.lock().await.remove(profile_id);
        if let Some((c, _)) = conn {
            tracing::info!(pid = ?c.pid, profile = %profile_id, "账号已退出登录或删除，关闭 agy acp 进程");
            c.kill();
        }
    }

    /// 后台（每分钟）：空闲超过 30 分钟、没人看的 agy 会话（含共享助理线程大脑）卸载内存状态，用到时 `agy_attach` 自动 `session/load` 接上
    pub(super) async fn agy_reap(&self, inst: &Inst) {
        let sid = {
            let mut st = lock(&inst.st);
            let idle = st.agy.generation != 0
                && st.phase == Phase::Idle
                && st.agy.turn_at.is_none()
                && st.agy.queued.is_empty()
                && st.agy.failed.is_empty()
                && st.agy.used_at.is_some_and(|t| t.elapsed() >= IDLE_UNLOAD)
                && inst.viewers.load(Ordering::SeqCst) == 0;
            if !idle {
                return;
            }
            st.agy.generation = 0;
            st.binding.as_ref().map(|b| b.session_id.clone())
        };
        if let Some(sid) = sid {
            lock(&self.agy.sessions).remove(&sid);
            agy_log::drop_log(&sid);
            tracing::info!(id = %inst.id, session = %sid, "agy 对话空闲很久了，先卸载，用到时再接着");
        }
    }

    /// 后台（每分钟）：回收超过 [`CONN_IDLE_REAP`] 且无活跃/已挂载会话的 `agy acp` 进程，避免多账号长期并行常驻
    pub(super) async fn agy_reap_idle_conns(&self) {
        let active_gens: std::collections::HashSet<u64> = {
            let list: Vec<Arc<Inst>> = lock(&self.insts).values().cloned().collect();
            let mut gens = std::collections::HashSet::new();
            for inst in list {
                let st = lock(&inst.st);
                if st.agy.generation != 0 {
                    gens.insert(st.agy.generation);
                }
            }
            gens
        };
        let mut conns = self.agy.conns.lock().await;
        let used = lock(&self.agy.conn_used);
        let drop_ids: Vec<String> = conns
            .iter()
            .filter(|(pid, (c, gen))| {
                if !c.alive() {
                    return true;
                }
                if active_gens.contains(gen) || self.agy_gen_busy(*gen) {
                    return false;
                }
                used.get(*pid).is_some_and(|t| t.elapsed() >= CONN_IDLE_REAP)
            })
            .map(|(pid, _)| pid.clone())
            .collect();
        drop(used);
        for pid in drop_ids {
            if let Some((c, _)) = conns.remove(&pid) {
                lock(&self.agy.conn_used).remove(&pid);
                if c.alive() {
                    tracing::info!(pid = ?c.pid, profile = %pid, "agy acp 长时间无活跃会话，自动退出释放连接");
                    c.kill();
                }
            }
        }
    }

    /// 缓存某个账号最近一次看到的带模型选项的 configOptions（按账号隔离，草稿页用）
    fn agy_cache_config(&self, profile_id: &str, config: &Value) {
        if config_options(config, "model").is_empty() {
            return;
        }
        lock(&self.agy.last_configs).insert(profile_id.to_string(), (Instant::now(), config.clone()));
        let _ = self.store.set(&last_config_key(profile_id), config);
    }

    /// 缓存最近一次看到的斜杠命令
    fn agy_cache_commands(&self, commands: &[Value]) {
        if commands.is_empty() {
            return;
        }
        let mut last = lock(&self.agy.last_commands);
        if last.as_deref() == Some(commands) {
            return;
        }
        *last = Some(commands.to_vec());
        let _ = self.store.set(LAST_COMMANDS_KEY, &commands);
    }

    /// 取缓存的斜杠命令（内存优先，客户端重启后回退数据库）
    fn agy_cached_commands(&self) -> Vec<Value> {
        let mut last = lock(&self.agy.last_commands);
        if last.is_none() {
            *last = Some(self.store.get::<Vec<Value>>(LAST_COMMANDS_KEY).ok().flatten().unwrap_or_default());
        }
        last.clone().unwrap_or_default()
    }

    /// 取某个账号缓存的 configOptions（内存优先，客户端重启后回退数据库）
    pub(super) fn agy_cached_config(&self, profile_id: &str) -> Value {
        if let Some((_, config)) = lock(&self.agy.last_configs).get(profile_id) {
            return config.clone();
        }
        self.store.get::<Value>(&last_config_key(profile_id)).ok().flatten().unwrap_or(Value::Null)
    }

    // 磁盘快照只用于预览。只有近期从当前进程拿到的非空列表可以免探测。
    fn agy_recent_config(&self, profile_id: &str) -> Option<Value> {
        lock(&self.agy.last_configs).get(profile_id)
            .filter(|(at, _)| at.elapsed() < Duration::from_secs(300))
            .map(|(_, config)| config.clone())
    }

    pub(super) async fn agy_draft_config(&self, profile: &crate::agy_profiles::Profile) -> Value {
        if let Some(cached) = self.agy_recent_config(&profile.id) {
            return cached;
        }
        let probe_lock = {
            let mut m = self.agy.probing.lock().await;
            m.entry(profile.id.clone()).or_insert_with(|| Arc::new(tokio::sync::Mutex::new(()))).clone()
        };
        let _guard = probe_lock.lock().await;
        // 双重检查：等锁期间可能已被并发请求或新会话缓存好了
        if let Some(cached) = self.agy_recent_config(&profile.id) {
            return cached;
        }
        let home = self.paths.home.clone();
        let pid = profile.id.clone();
        let logged_in = tokio::task::spawn_blocking(move || crate::agy_profiles::is_logged_in(&home, &pid)).await.unwrap_or(false);
        if !logged_in {
            return Value::Null;
        }
        let mut conn = match tokio::time::timeout(Duration::from_secs(15), self.agy_conn_profile(profile)).await {
            Ok(Ok((c, _))) => c,
            Ok(Err(e)) => {
                tracing::debug!(profile = %profile.id, error = ?e, "探测 agy 账号模型列表时连接失败");
                return Value::Null;
            }
            Err(_) => {
                tracing::debug!(profile = %profile.id, "探测 agy 账号模型列表连接超时");
                return Value::Null;
            }
        };
        let run_dir = self.paths.home.join("run");
        let params = json!({ "cwd": run_dir, "mcpServers": [] });
        let r = match conn.call_timeout("session/new", params.clone(), Duration::from_secs(15)).await {
            Ok(r) => r,
            Err(e) if agy_acp::is_stale_worker_error(&e) => {
                tracing::warn!(profile = %profile.id, error = ?e, "agy acp 二进制已失效，切换新进程后重试探测模型列表");
                match tokio::time::timeout(Duration::from_secs(15), self.agy_replace_stale_conn(profile, &conn)).await {
                    Ok(Ok((next_conn, _))) => {
                        conn = next_conn;
                        match conn.call_timeout("session/new", params, Duration::from_secs(15)).await {
                            Ok(r) => r,
                            Err(e2) => {
                                tracing::debug!(profile = %profile.id, error = ?e2, "探测 agy 账号模型列表重试失败");
                                return Value::Null;
                            }
                        }
                    }
                    _ => return Value::Null,
                }
            }
            Err(e) => {
                tracing::debug!(profile = %profile.id, error = ?e, "探测 agy 账号模型列表失败");
                return Value::Null;
            }
        };
        let cfg = session_config(&r, None);
        if let Some(ref c) = cfg {
            self.agy_cache_config(&profile.id, c);
        }
        if let Some(sid) = r["sessionId"].as_str().filter(|s| agy_log::valid_session(s)).map(String::from) {
            tokio::spawn(async move {
                let _ = conn.call_timeout("session/close", json!({ "sessionId": sid }), Duration::from_secs(5)).await;
            });
        }
        cfg.unwrap_or(Value::Null)
    }

    /// 打开快照时的 attach：已有绑定且已加载/正在加载时不阻塞；已有绑定或 `agy acp` 还没起时放到后台，避免卡住页面快照
    pub(super) async fn agy_snapshot_attach(self: &Arc<Self>, id: &str) {
        let inst = self.inst(id);
        let gen = self.agy_gen_of(id).await;
        let (has_binding, ready, attaching) = {
            let st = lock(&inst.st);
            let b = st.binding.as_ref();
            // 还没建会话的：进程起着、准备过就算好了
            let ready = st.agy.generation == gen && gen != 0 && b.is_none_or(|b| lock(&agy_log::shared(&b.session_id)).loaded);
            let attaching = st.agy.attach_lock.try_lock().is_err();
            (b.is_some(), ready, attaching)
        };
        if ready || attaching {
            return;
        }
        if has_binding || gen == 0 {
            let (me, id, inst) = (self.clone(), id.to_string(), inst.clone());
            tokio::spawn(async move {
                if let Err(e) = me.agy_attach(&id).await {
                    Self::agy_attach_failed(&inst, &e);
                }
            });
        } else if let Err(e) = self.agy_attach(id).await {
            Self::agy_attach_failed(&inst, &e);
        }
    }

    /// 新建对话模式的 agy 会话时，在后台提前起好 `agy acp` 并准备好界面状态，避免等前端打开对话页才冷启动
    pub fn agy_warm(self: &Arc<Self>, id: &str) {
        let (me, id) = (self.clone(), id.to_string());
        tokio::spawn(async move {
            if let Err(e) = me.agy_attach(&id).await {
                Self::agy_attach_failed(&me.inst(&id), &e);
            }
        });
    }

    /// 完成会话绑定后的公共收尾：设置版本、configOptions、模式，新建会话并行应用模式与模型/思考强度（跳过已是目标值的项）
    async fn agy_finish_attach(&self, conn: &Arc<AcpConn>, inst: &Arc<Inst>, session: &str, gen: u64, r: &Value, is_new: bool, pre: Option<&PreSettings>) -> Result<(), LocalError> {
        lock(&self.agy.sessions).insert(session.to_string(), inst.id.clone());
        let early = lock(&self.agy.early_usage).remove(session);
        agy_log::shared(session).lock().unwrap_or_else(|e| e.into_inner()).loaded = true;
        // 套餐只有这里报（本地文件里没有）：记到账号上，账号页和用量面板显示
        if let Some(tier) = r["_meta"]["antigravity"]["tier"]["name"].as_str() {
            crate::agy_profiles::remember_plan(&self.store, &self.agy_profile(&inst.id).id, tier);
        }
        let conn_ver = lock(&conn.version).clone();
        let config_opt = session_config(r, None);
        let reported_acp_mode = config_opt.as_ref().and_then(|c| config_value(c, "mode")).map(String::from);
        if let Some(ref c) = config_opt {
            let profile_id = self.agy_profile(&inst.id).id;
            self.agy_cache_config(&profile_id, c);
        }
        {
            let mut st = lock(&inst.st);
            st.agy.generation = gen;
            if let Some(v) = conn_ver {
                st.version = Some(v);
            }
            if is_new {
                st.model = None;
                st.effort = None;
                st.agy.config = Value::Null;
            }
            if let Some(c) = config_opt {
                Self::agy_config(&mut st, c);
            }
            if let Some((used, size)) = early {
                st.agy.window = size.or(st.agy.window);
                st.context = used.or(st.context);
            }
            if st.phase == Phase::Detached {
                Self::set_phase(inst, &mut st, Phase::Idle, None);
            }
            st.error = None;
            Self::emit_status(inst, &st);
        }
        if !is_new {
            let _ = inst.tx.send(super::Event::Reset);
        }
        // 权限模式：看看记着的（客户端重启后接着用）；没记过时“全部权限”打开的终端用全部权限
        let want_mode = self.store.get::<String>(&mode_key(&inst.id)).ok().flatten().or_else(|| self.instances.opts(&inst.id).full_access.then(|| "bypassPermissions".to_string()));
        let need_mode = match want_mode {
            Some(m) if reported_acp_mode.as_deref().is_some() && acp_mode(&m) == reported_acp_mode.as_deref() => {
                // agy 返回的当前模式已经匹配，无需再发 session/set_mode，只同步本地展示模式
                let mut st = lock(&inst.st);
                if st.mode.as_deref() != Some(m.as_str()) {
                    st.mode = Some(m);
                    Self::emit_status(inst, &st);
                }
                None
            }
            other => other,
        };
        let mode_fut = async {
            if let Some(m) = need_mode {
                if let Err(e) = self.agy_set_mode(conn, inst, session, &m).await {
                    if is_new && m == "plan" { return Err(e); }
                    tracing::debug!(id = %inst.id, error = ?e, "agy 的权限模式没换上");
                }
            }
            Ok(())
        };
        let cfg_fut = async {
            if is_new {
                self.agy_apply_initial_config(conn, inst, session, pre).await?;
            }
            Ok(())
        };
        let (mode, config) = tokio::join!(mode_fut, cfg_fut);
        let result = mode.and(config);
        if result.is_err() {
            // 只有新建会话会初始化模型。首句尚未提交，重试时必须重新取配置。
            let profile = self.agy_profile(&inst.id).id;
            self.agy_unbind(inst).await;
            lock(&inst.st).agy.pre = pre.cloned().unwrap_or_default();
            lock(&self.agy.last_configs).remove(&profile);
            let close = conn.clone();
            let sid = session.to_owned();
            tokio::spawn(async move {
                let _ = close.call_timeout("session/close", json!({ "sessionId": sid }), Duration::from_secs(5)).await;
            });
        }
        result
    }

    async fn agy_set_config_option(&self, conn: &AcpConn, inst: &Arc<Inst>, session: &str, profile: &str, config_id: &str, value: &str) -> Result<(), LocalError> {
        let r = match conn.call("session/set_config_option", json!({ "sessionId": session, "configId": config_id, "value": value })).await {
            Ok(r) => r,
            Err(e) => {
                if agy_acp::is_session_not_found(&e) {
                    tracing::warn!(id = %inst.id, session, config_id, "agy session/set_config_option 返回 -32002（会话已失效），下次操作重新挂载");
                    let mut st = lock(&inst.st);
                    if st.binding.as_ref().map(|b| b.session_id.as_str()) == Some(session) {
                        st.agy.generation = 0;
                    }
                }
                return Err(e);
            }
        };
        let cfg = session_config(&r, Some(&lock(&inst.st).agy.config));
        if let Some(ref c) = cfg {
            self.agy_cache_config(profile, c);
            let mut st = lock(&inst.st);
            Self::agy_config(&mut st, c.clone());
            Self::emit_status(inst, &st);
        }
        if cfg.as_ref().and_then(|c| config_value(c, config_id)) != Some(value) {
            tracing::warn!(id = %inst.id, session, config_id, value, "agy 未确认设置");
            return Err(LocalError::new("AGY_MODEL_UNAVAILABLE"));
        }
        Ok(())
    }

    /// 新建会话时一次性合并并应用“建会话前选的设置（pre）”与“记住的模型/思考强度”，避免重复 RPC 与多余调用
    async fn agy_apply_initial_config(&self, conn: &AcpConn, inst: &Arc<Inst>, session: &str, pre: Option<&PreSettings>) -> Result<(), LocalError> {
        let (overridden, config, cur_model) = {
            let st = lock(&inst.st);
            (st.model_set_at.is_some(), st.agy.config.clone(), config_value(&st.agy.config, "model").map(String::from))
        };
        let pre_model = pre.and_then(|p| p.model.clone());
        let pre_effort = pre.and_then(|p| p.effort.clone());
        let (profile, mem_model, mem_effort) = if !overridden && pre_model.is_none() {
            if let Some((agent, profile, base)) = self.memory_scope_of(&inst.id) {
                let usable = super::model_memory::get(&self.store, agent, &profile, &base).and_then(|last| {
                    let options = model_options(&config);
                    // 旧 ACP 没有变体目录时保留候选值，待实际切换后核对。
                    let fallback = if variants(&config).is_none() { EFFORTS } else { &[] };
                    super::model_memory::usable(&last, &options, fallback)
                });
                let m = usable.as_ref().and_then(|u| u["model"].as_str().map(String::from));
                let e = usable.as_ref().and_then(|u| u["effort"].as_str().map(String::from));
                (profile, m, e)
            } else {
                (self.agy_profile(&inst.id).id, None, None)
            }
        } else {
            (self.agy_profile(&inst.id).id, None, None)
        };
        let want_model = pre_model.or(mem_model);
        let want_effort = pre_effort.or(mem_effort);
        if let Some(m) = want_model.as_deref().filter(|m| cur_model.as_deref() != Some(*m)) {
            self.agy_set_config_option(conn, inst, session, &profile, "model", m).await?;
        }
        // 草稿里显示的名称不能证明会话已激活模型。失败时不继续设置强度或发送。
        let confirmed = || {
            let st = lock(&inst.st);
            config_value(&st.agy.config, "model").is_some_and(|active| {
                !active.trim().is_empty() && want_model.as_deref().is_none_or(|m| active == m)
            })
        };
        if !confirmed() {
            return Err(LocalError::new("AGY_MODEL_UNAVAILABLE"));
        }
        if let Some(e) = want_effort.filter(|e| lock(&inst.st).effort.as_ref() != Some(e)) {
            // 草稿或旧偏好可以过时。切换后的实际选项才决定能否下发强度。
            if !active_efforts(&lock(&inst.st).agy.config).iter().any(|v| v == &e) {
                tracing::debug!(id = %inst.id, model = ?want_model, effort = e, "跳过当前模型未提供的思考强度");
                return Ok(());
            }
            self.agy_set_config_option(conn, inst, session, &profile, "thought_level", &e).await?;
            if !confirmed() {
                return Err(LocalError::new("AGY_MODEL_UNAVAILABLE"));
            }
        }
        Ok(())
    }

    /// 这个终端的会话在当前的 agy 进程里加载好了。还没有会话的不新建（见 [`Self::agy_session_ready`]），
    /// 只把进程起好、用缓存的设置项填好界面
    pub(super) async fn agy_attach(&self, id: &str) -> Result<Arc<AcpConn>, LocalError> {
        let inst = self.inst(id);
        let attach_lock = lock(&inst.st).agy.attach_lock.clone();
        let _guard = attach_lock.lock().await;
        let (mut conn, mut gen) = self.agy_conn(id).await?;
        let (session, loaded) = {
            let st = lock(&inst.st);
            (st.binding.as_ref().map(|b| b.session_id.clone()), st.agy.generation == gen)
        };
        if loaded {
            return Ok(conn);
        }
        let Some(s) = session else {
            self.agy_prepare(&conn, &inst, gen);
            return Ok(conn);
        };
        let row = self.store.instance(id)?.ok_or_else(LocalError::not_found)?;
        let load_params = self.agy_session_params(id, &row.workdir, Some(&s));
        // When the in-memory transcript is still present, resume avoids a
        // second full history replay. After an idle unload or client restart
        // the log is empty, so load remains the source of truth.
        let resume_cached = agy_log::shared(&s).lock().unwrap_or_else(|e| e.into_inner()).loaded;
        let restore_method = if resume_cached { "session/resume" } else { "session/load" };
        let loaded_res = {
            // 先对上终端再恢复：load 的 `session/update` 才记得进来
            lock(&self.agy.sessions).insert(s.clone(), id.to_string());
            if !resume_cached {
                agy_log::shared(&s).lock().unwrap_or_else(|e| e.into_inner()).clear();
            }
            Self::emit_status(&inst, &lock(&inst.st));
            match conn.call(restore_method, load_params.clone()).await {
                Ok(r) => Some(r),
                Err(e) if agy_acp::is_stale_worker_error(&e) => {
                    // agy 自身二进制被删/改名，不能当成会话丢失而另建新会话。
                    tracing::warn!(id, session = s, method = restore_method, error = ?e, "agy acp 二进制已失效，切换新进程后重试会话恢复");
                    let (next_conn, next_gen) = self.agy_replace_stale_conn(&self.agy_profile(id), &conn).await?;
                    conn = next_conn;
                    gen = next_gen;
                    if !resume_cached {
                        agy_log::shared(&s).lock().unwrap_or_else(|e| e.into_inner()).clear();
                    }
                    match conn.call(restore_method, load_params.clone()).await {
                        Ok(r) => Some(r),
                        Err(e2) if resume_cached && e2.code != "AGY_UNAVAILABLE" => {
                            let saved = agy_log::shared(&s).lock().unwrap_or_else(|e| e.into_inner()).clear_saving();
                            match conn.call("session/load", load_params).await {
                                Ok(r) => Some(r),
                                Err(e3) if agy_acp::is_session_not_found(&e3) => {
                                    tracing::info!(id, session = s, error = ?e3, resume_error = ?e2, "agy 会话不存在，开新的");
                                    None
                                }
                                Err(e3) => {
                                    agy_log::shared(&s).lock().unwrap_or_else(|e| e.into_inner()).restore(saved);
                                    return Err(e3);
                                }
                            }
                        }
                        Err(e2) if agy_acp::is_session_not_found(&e2) => {
                            tracing::info!(id, session = s, error = ?e2, "agy 会话不存在，开新的");
                            None
                        }
                        Err(e2) => return Err(e2),
                    }
                }
                Err(e) => {
                    // resume 失败时安全回退到 load（进程已退出则直接返回，避免无谓清空本地日志）；
                    // 只有确认会话不存在（-32002）才新建，超时或瞬态错误保留原日志与原绑定。
                    if resume_cached && e.code != "AGY_UNAVAILABLE" {
                        let saved = agy_log::shared(&s).lock().unwrap_or_else(|e| e.into_inner()).clear_saving();
                        match conn.call("session/load", load_params).await {
                            Ok(r) => Some(r),
                            Err(e2) if agy_acp::is_session_not_found(&e2) => {
                                tracing::info!(id, session = s, error = ?e2, resume_error = ?e, "agy 会话不存在，开新的");
                                None
                            }
                            Err(e2) => {
                                agy_log::shared(&s).lock().unwrap_or_else(|e| e.into_inner()).restore(saved);
                                return Err(e2);
                            }
                        }
                    } else if agy_acp::is_session_not_found(&e) {
                        tracing::info!(id, session = s, error = ?e, "agy 会话不存在，开新的");
                        None
                    } else {
                        return Err(e);
                    }
                }
            }
        };
        let (r, is_new) = match loaded_res {
            Some(r) => (r, false),
            None => {
                let new_params = self.agy_session_params(id, &row.workdir, None);
                let r = match conn.call("session/new", new_params.clone()).await {
                    Ok(r) => r,
                    Err(e) if agy_acp::is_stale_worker_error(&e) => {
                        tracing::warn!(id, error = ?e, "agy acp 二进制已失效，切换新进程后重试 session/new");
                        let (next_conn, next_gen) = self.agy_replace_stale_conn(&self.agy_profile(id), &conn).await?;
                        conn = next_conn;
                        gen = next_gen;
                        conn.call("session/new", new_params).await?
                    }
                    Err(e) => return Err(e),
                };
                let sid = r["sessionId"].as_str().filter(|s| agy_log::valid_session(s)).ok_or_else(|| LocalError::new("AGY_REQUEST_FAILED").with("detail", "no sessionId"))?.to_string();
                self.agy_bind(&inst, &sid);
                (r, true)
            }
        };
        let session = Self::agy_session(&inst).ok_or_else(LocalError::not_found)?;
        // 客户端重启加载旧会话时，如果累计用量是 0，从本地 transcript.jsonl 回填
        if !is_new && lock(&inst.st).agy.usage.is_zero() {
            let sid = session.clone();
            let recovered = tokio::task::block_in_place(|| agy_brain_transcript(&sid).map(|p| transcript_usage_from(&p))).unwrap_or_default();
            if !recovered.is_zero() {
                let mut st = lock(&inst.st);
                if st.agy.usage.is_zero() {
                    st.agy.usage = recovered;
                }
            }
        }
        self.agy_finish_attach(&conn, &inst, &session, gen, &r, is_new, None).await?;
        Ok(conn)
    }

    /// `session/new`（`session` 为 None）、`session/load` 的参数：助理的大脑、跑腿、群里提问、干活的会话多带的
    /// MCP 服务和规矩（`assistant::agy_session_extra`；规矩是 agy 自己的 `_meta.antigravity.systemPrompt.append`）
    fn agy_session_params(&self, id: &str, cwd: &str, session: Option<&str>) -> Value {
        let addr = *lock(&self.addr);
        let (mut mcp, mut rules) = crate::assistant::agy_session_extra(&self.store, &self.paths, id, addr);
        // 看看自己的 MCP 默认带上（大脑、群里提问、跑腿除外），令牌绑定会话主人（gateway/mcp.rs）
        let special = crate::assistant::is_brain(&self.store, id) || crate::assistant::is_ask(&self.store, id) || crate::assistant::is_errand(&self.store, id);
        if !special {
            mcp.extend(addr.and_then(|a| crate::gateway::mcp::agy_session_server(&self.store, id, a)));
            // 新会话首轮：注入团队共享技能索引（不改项目 git 工作树）
            if session.is_none() {
                let existing = rules.get_or_insert_with(String::new);
                if !existing.is_empty() { existing.push_str("\n\n"); }
                existing.push_str(crate::tools::HOST_TOOL_GUIDANCE);
                if let Some(skills_hint) = crate::skills::team_skills_prompt_hint(&self.paths.home) {
                    rules = Some(match rules {
                        Some(r) if !r.is_empty() => format!("{r}\n\n{skills_hint}"),
                        _ => skills_hint,
                    });
                }
            }
        }
        let mut v = json!({ "cwd": cwd, "mcpServers": mcp });
        // ACP 1.5.29 supports multi-root sessions. The desktop UI can opt in
        // through an OS-native path-list environment variable without changing
        // the persisted instance schema. Invalid and duplicate paths are
        // discarded before they reach the agent.
        let extra_dirs: Vec<String> = std::env::var_os("LOOKLOOK_AGY_ADDITIONAL_DIRS")
            .into_iter()
            .flat_map(|raw| std::env::split_paths(&raw).collect::<Vec<_>>())
            .filter(|p| p.is_dir() && p.to_string_lossy() != cwd)
            .map(|p| p.to_string_lossy().into_owned())
            .collect();
        if !extra_dirs.is_empty() {
            v["additionalDirectories"] = json!(extra_dirs);
        }
        if let Some(s) = session {
            v["sessionId"] = json!(s);
        }
        if let Some(r) = rules {
            v["_meta"] = json!({ "antigravity": { "systemPrompt": { "append": r } } });
        }
        v
    }

    /// 还没建会话：进程起好了，用缓存的设置项、命令填好界面（模型显示记住的那个），不 `session/new`
    fn agy_prepare(&self, conn: &AcpConn, inst: &Arc<Inst>, gen: u64) {
        let profile_id = self.agy_profile(&inst.id).id;
        let config = self.agy_cached_config(&profile_id);
        let commands = self.agy_cached_commands();
        let mode = self.store.get::<String>(&mode_key(&inst.id)).ok().flatten().or_else(|| self.instances.opts(&inst.id).full_access.then(|| "bypassPermissions".to_string()));
        let memory = self.memory_scope_of(&inst.id).and_then(|(agent, profile, base)| super::model_memory::get(&self.store, agent, &profile, &base));
        let mut st = lock(&inst.st);
        st.agy.generation = gen;
        st.agy.used_at = Some(Instant::now());
        if let Some(v) = lock(&conn.version).clone() {
            st.version = Some(v);
        }
        if config.is_array() {
            Self::agy_config(&mut st, config);
        }
        if st.agy.commands.is_empty() {
            st.agy.commands = commands;
        }
        if let Some(m) = mode {
            st.mode = Some(m);
        }
        // 显示的模型、思考强度：先选过的 > 记住的 > 缓存里的
        let usable = memory.and_then(|last| super::model_memory::usable(&last, &model_options(&st.agy.config), &[]));
        let pre = st.agy.pre.clone();
        if let Some(m) = pre.model.clone().or_else(|| usable.as_ref().and_then(|u| u["model"].as_str().map(String::from))) {
            if st.model.as_ref() != Some(&m) {
                st.effort = None;
            }
            st.model = Some(m);
        }
        if pre.model.is_some() {
            st.effort = pre.effort;
        } else if let Some(e) = pre.effort.or_else(|| usable.as_ref().and_then(|u| u["effort"].as_str().map(String::from))) {
            st.effort = Some(e);
        }
        if st.phase == Phase::Detached {
            Self::set_phase(inst, &mut st, Phase::Idle, None);
        }
        st.error = None;
        Self::emit_status(inst, &st);
    }

    /// 真要发消息了：加载好会话，还没有会话的这时才 `session/new`，并设上之前选的模型、思考强度
    async fn agy_session_ready(&self, id: &str) -> Result<Arc<AcpConn>, LocalError> {
        let mut conn = self.agy_attach(id).await?;
        let inst = self.inst(id);
        let attach_lock = lock(&inst.st).agy.attach_lock.clone();
        let _guard = attach_lock.lock().await;
        if Self::agy_session(&inst).is_some() {
            return Ok(conn);
        }
        let mut gen = lock(&inst.st).agy.generation;
        let row = self.store.instance(id)?.ok_or_else(LocalError::not_found)?;
        let pre = lock(&inst.st).agy.pre.clone();
        let new_params = self.agy_session_params(id, &row.workdir, None);
        let r = match conn.call("session/new", new_params.clone()).await {
            Ok(r) => r,
            Err(e) if agy_acp::is_stale_worker_error(&e) => {
                tracing::warn!(id, error = ?e, "agy acp 二进制已失效，切换新进程后重试 session/new");
                let (next_conn, next_gen) = self.agy_replace_stale_conn(&self.agy_profile(id), &conn).await?;
                conn = next_conn;
                gen = next_gen;
                conn.call("session/new", new_params).await?
            }
            Err(e) => return Err(e),
        };
        let sid = r["sessionId"].as_str().filter(|s| agy_log::valid_session(s)).ok_or_else(|| LocalError::new("AGY_REQUEST_FAILED").with("detail", "no sessionId"))?.to_string();
        tracing::info!(id, session = sid, "第一条消息，建 agy 会话");
        self.agy_bind(&inst, &sid);
        if pre.model.is_some() {
            // 先选过模型：不再恢复记住的
            let mut st = lock(&inst.st);
            st.model_set_at = Some(st.model_msg.clone());
        }
        self.agy_finish_attach(&conn, &inst, &sid, gen, &r, true, Some(&pre)).await?;
        let applied = pre.effort.filter(|e| lock(&inst.st).effort.as_ref() == Some(e));
        if let Some(m) = pre.model.filter(|_| pre.remember_model) {
            self.remember_model(id, "model", &m);
            if applied.is_none() {
                self.remember_model(id, "effort", "");
            }
        }
        if let Some(e) = applied.filter(|_| pre.remember_effort) {
            self.remember_model(id, "effort", &e);
        }
        Ok(conn)
    }

    /// /clear、/new：放下现在的会话，不马上建新的（下一条消息时才建）；原来的留在“以前的对话”里
    async fn agy_unbind(&self, inst: &Arc<Inst>) {
        let old = {
            let mut st = lock(&inst.st);
            let old = st.binding.take().map(|b| b.session_id);
            let _ = self.store.remove(&super::binding_key(&inst.id));
            if st.agy.limit_resume.is_some() {
                let _ = self.store.remove(&limit_key(&inst.id));
            }
            let attach_lock = st.agy.attach_lock.clone();
            st.agy = AgySt { attach_lock, ..Default::default() };
            st.title = None;
            st.context = None;
            st.error = None;
            st.model_set_at = None;
            Self::set_phase(inst, &mut st, Phase::Idle, None);
            old
        };
        if let Some(old) = old {
            lock(&self.agy.sessions).remove(&old);
            agy_log::drop_log(&old);
        }
        *inst.tr.lock().await = None;
    }

    /// 记下这个终端用的会话（换会话时，原来那个不再跟读）
    fn agy_bind(&self, inst: &Inst, session: &str) {
        let account = crate::agy_profiles::for_instance(&self.store, &inst.id);
        crate::usage_stats::note_conv(&self.store, session, &format!("agy:{}", account.id));
        let b = Binding { session_id: session.to_string(), transcript_path: agy_log::log_path(session) };
        let old = {
            let mut st = lock(&inst.st);
            let old = st.binding.as_ref().map(|b| b.session_id.clone()).filter(|s| s != session);
            if st.binding.as_ref() != Some(&b) {
                let _ = self.store.set(&super::binding_key(&inst.id), &b);
                // 换了一段对话：上一段在等额度重置自动继续的不等了（下面 st.agy 整个换新，数据库里记着的也删掉）
                if st.agy.limit_resume.is_some() {
                    let _ = self.store.remove(&limit_key(&inst.id));
                }
                st.binding = Some(b);
                let queued = std::mem::take(&mut st.agy.queued);
                let attach_lock = st.agy.attach_lock.clone();
                st.agy = AgySt { queued, attach_lock, ..Default::default() };
                st.title = None;
                st.context = None;
                st.error = None;
                st.model_set_at = None;
                Self::set_phase(inst, &mut st, Phase::Idle, None);
                Self::emit_status(inst, &st);
            }
            old
        };
        if let Some(old) = old {
            lock(&self.agy.sessions).remove(&old);
            agy_log::drop_log(&old);
        }
        lock(&self.agy.sessions).insert(session.to_string(), inst.id.clone());
    }

    /// 设置项变了：模型、思考强度、模式跟着变
    fn agy_config(st: &mut super::State, config: Value) {
        st.model = config_value(&config, "model").filter(|m| !m.trim().is_empty()).map(String::from);
        st.effort = config_value(&config, "thought_level").map(String::from);
        // 看看的一档在 agy 那边是别的（全部权限 → auto 等）：看看自己记着，不被 agy 报的盖掉
        if let Some(m) = config_value(&config, "mode").and_then(looklook_mode) {
            if !keep_mode(m, st.mode.as_deref(), sandbox_ok()) {
                st.mode = Some(m.to_string());
            }
        }
        st.agy.config = config;
    }

    async fn agy_set_mode(&self, conn: &AcpConn, inst: &Inst, session: &str, mode: &str) -> Result<(), LocalError> {
        let acp = acp_mode(mode).ok_or_else(|| LocalError::invalid("value", "invalid"))?;
        if let Err(e) = conn.call("session/set_mode", json!({ "sessionId": session, "modeId": acp })).await {
            if agy_acp::is_session_not_found(&e) {
                tracing::warn!(id = %inst.id, session, mode, "agy session/set_mode 返回 -32002（会话已失效），下次操作重新挂载");
                let mut st = lock(&inst.st);
                if st.binding.as_ref().map(|b| b.session_id.as_str()) == Some(session) {
                    st.agy.generation = 0;
                }
            }
            return Err(e);
        }
        let mut st = lock(&inst.st);
        st.mode = Some(mode.to_string());
        Self::emit_status(inst, &st);
        Ok(())
    }

    /// agy 发来的：内容、状态、审批；进程退出了把这个进程里的会话都标成要重新加载
    async fn agy_events(self: Arc<Self>, conn: Arc<AcpConn>, mut rx: mpsc::UnboundedReceiver<Incoming>, gen: u64, profile_id: String) {
        while let Some(m) = rx.recv().await {
            match m {
                Incoming::Update { session, update } => self.agy_update(&profile_id, &session, &update),
                Incoming::Permission { id, params } => {
                    let (me, conn) = (self.clone(), conn.clone());
                    tokio::spawn(async move { me.agy_permission(&conn, id, params).await });
                }
                Incoming::Elicit { id, params } => {
                    let (me, conn) = (self.clone(), conn.clone());
                    tokio::spawn(async move { me.agy_elicit(&conn, id, params).await });
                }
                Incoming::Mark(done) => {
                    let _ = done.send(());
                }
                Incoming::Closed => break,
            }
        }
        tracing::info!(gen, "agy acp 退出了");
        let ids: Vec<String> = lock(&self.agy.sessions).values().cloned().collect();
        for id in ids {
            let inst = self.inst(&id);
            let mut st = lock(&inst.st);
            if st.agy.generation != gen {
                continue;
            }
            Self::drop_pending(&mut st);
            st.agy.generation = 0;
            st.agy.turn_at = None;
            st.agy.turn_conn = None;
            st.agy.active_prompts = 0;
            if matches!(st.phase, Phase::Running | Phase::Approval) {
                st.error = Some("agy acp exited".into());
                Self::set_phase(&inst, &mut st, Phase::Idle, None);
            }
        }
    }

    fn agy_update(&self, profile_id: &str, session: &str, u: &Value) {
        let kind = u["sessionUpdate"].as_str().unwrap_or("");
        // 旁聊会话：只收回答，不进任何终端
        if let Some(text) = lock(&self.agy.side_text).get_mut(session) {
            if kind == "agent_message_chunk" {
                text.push_str(u["content"]["text"].as_str().unwrap_or_default());
            }
            return;
        }
        let Some(inst) = self.agy_inst_of(session) else {
            if kind == "usage_update" && agy_log::valid_session(session) {
                let mut early = lock(&self.agy.early_usage);
                if early.len() > 64 {
                    early.clear();
                }
                early.insert(session.to_string(), (u["used"].as_u64(), u["size"].as_u64()));
            }
            return;
        };
        let log = agy_log::shared(session);
        let child = {
            let mut log = lock(&log);
            log.update(u);
            u["toolCallId"].as_str()
                .and_then(|tool| log.child_ref(tool).map(|child| (tool, child.to_owned())))
        };
        if let Some((tool, child)) = child {
            agy_log::remember_child(&self.store, session, tool, &child);
        }
        let mut st = lock(&inst.st);
        st.active_at = crate::util::system_ms();
        st.agy.used_at = Some(Instant::now());
        match kind {
            "session_info_update" => {
                if let Some(t) = u["title"].as_str() {
                    st.title = Some(t.chars().take(200).collect()).filter(|t: &String| !t.is_empty());
                    Self::emit_status(&inst, &st);
                }
            }
            "usage_update" => {
                st.agy.window = u["size"].as_u64().or(st.agy.window);
                st.context = u["used"].as_u64().or(st.context);
                Self::emit_status(&inst, &st);
            }
            "current_mode_update" => {
                if let Some(m) = u["currentModeId"].as_str().and_then(looklook_mode) {
                    if !keep_mode(m, st.mode.as_deref(), sandbox_ok()) {
                        st.mode = Some(m.to_string());
                        Self::emit_status(&inst, &st);
                    }
                }
            }
            "config_option_update" => {
                if let Some(cfg) = session_config(u, Some(&st.agy.config)) {
                    Self::agy_config(&mut st, cfg.clone());
                    Self::emit_status(&inst, &st);
                    drop(st);
                    self.agy_cache_config(profile_id, &cfg);
                    return;
                }
            }
            "available_commands_update" => {
                st.agy.commands = u["availableCommands"].as_array().cloned().unwrap_or_default();
                let commands = st.agy.commands.clone();
                drop(st);
                self.agy_cache_commands(&commands);
            }
            "tool_call" | "tool_call_update" if st.phase == Phase::Running => {
                let done = matches!(u["status"].as_str(), Some("completed" | "failed"));
                let next = if done {
                    Some(None)
                } else {
                    u["name"].as_str().filter(|s| !s.is_empty()).map(|n| Some(agy_log::tool_view(n, &Value::Null).0))
                };
                if let Some(name) = next {
                    if st.tool != name {
                        st.tool = name;
                        Self::emit_status(&inst, &st);
                    }
                }
            }
            "agent_message_chunk" if st.tool.is_some() => {
                st.tool = None;
                Self::emit_status(&inst, &st);
            }
            _ => {}
        }
    }

    /// 审批：命令规则 → 全部权限自动放行 → 挂起等界面
    async fn agy_permission(&self, conn: &AcpConn, rid: Value, params: Value) {
        let options = params["options"].clone();
        let session = params["sessionId"].as_str().unwrap_or_default();
        let Some(inst) = self.agy_inst_of(session) else {
            // 不是看看的会话：不替人做决定
            conn.respond(&rid, json!({ "outcome": { "outcome": "cancelled" } }));
            return;
        };
        if self.worker_read_only(&inst.id) {
            conn.respond(&rid, pick(&options, &["reject_once", "reject_always"]));
            return;
        }
        let call = &params["toolCall"];
        let raw = call.get("rawInput").or(call.get("args")).filter(|a| a.is_object()).cloned().unwrap_or_else(|| json!({}));
        let (tool, mut input) = agy_log::tool_view(call["name"].as_str().unwrap_or(""), &raw);
        // 审批请求里没带参数时，用之前 `tool_call` 记下的
        if input.as_object().is_none_or(|o| o.is_empty()) {
            if let Some(i) = call["toolCallId"].as_str().and_then(|c| lock(&agy_log::shared(session)).input_of(c)) {
                input = i;
            }
        }
        if !input.is_object() {
            input = json!({ "input": input });
        }
        if let Some(t) = call["title"].as_str() {
            input["title"] = json!(t);
        }
        // 助理的工具（agy 叫它 `mcp_looklook_assistant_<工具>`）和助理管着的会话（大脑、跑腿、群里提问）：先过助理的闸门。
        // 放行的不用问用户，拒绝的告诉它为什么；要问的照常挂起等界面（大脑的在助理页上批）
        let assistant_tool = crate::assistant::agy_mcp_tool(call["name"].as_str().unwrap_or(""));
        if crate::assistant::is_gated(&self.store, &inst.id) {
            use crate::assistant::Verdict;
            let verdict = match &assistant_tool {
                Some(name) => {
                    let mut args = raw.clone();
                    if let Some(o) = args.as_object_mut() {
                        o.remove("toolSummary");
                    }
                    self.assistant_gate(&inst.id, name, &args)
                }
                None => self.assistant_gate(&inst.id, &tool, &input),
            };
            match verdict {
                Verdict::Allow => {
                    conn.respond(&rid, pick(&options, &["allow_once", "allow_always"]));
                    return;
                }
                Verdict::Deny(why) => {
                    conn.respond(&rid, pick(&options, &["reject_once", "reject_always"]));
                    self.agy_say_later(&inst.id, why);
                    return;
                }
                Verdict::Ask | Verdict::Pass => {}
            }
        } else if assistant_tool.is_some() && crate::assistant::is_worker(&self.store, &inst.id) {
            // 助理开的会话找助理（assistant_note）：看看自己的工具，有次数限制，不用问
            conn.respond(&rid, pick(&options, &["allow_once", "allow_always"]));
            return;
        }
        let cmd = input["command"].as_str().filter(|_| tool == "Bash").unwrap_or_default().to_string();
        // 拒绝规则：命中的直接拒绝并告诉它换做法，不问人
        if let Some(h) = Some(cmd.as_str()).filter(|c| !c.is_empty()).and_then(|c| crate::guard::check(&crate::guard::load(&self.store), c)) {
            conn.respond(&rid, pick(&options, &["reject_once", "reject_always"]));
            self.agy_say_later(&inst.id, h.deny_message());
            return;
        }
        // 全部权限：都放。没沙箱时的“自动”（agy 那边是 accept-edits，命令都来问）：命令规则没拦的命令放，
        // 和有沙箱时 agy 的 auto 一样不问；别的（工作区外改文件等）照样问
        let mode = lock(&inst.st).mode.clone();
        let auto_cmd = mode.as_deref() == Some("auto") && !cmd.is_empty() && !sandbox_ok();
        if mode.as_deref() == Some("bypassPermissions") || auto_cmd {
            conn.respond(&rid, pick(&options, &["allow_once", "allow_always"]));
            return;
        }
        let (tx, rx) = oneshot::channel();
        let pid = self.next_id.fetch_add(1, Ordering::Relaxed);
        {
            let mut st = lock(&inst.st);
            Self::drop_pending(&mut st);
            st.pending = Some(Pending { id: pid, at: Instant::now(), tool, kind: "permission", input, suggestions: options.clone(), tx: Some(tx) });
            Self::enter(&mut st, Phase::Approval);
            st.phase = Phase::Approval;
            st.reason = None;
            Self::emit_status(&inst, &st);
        }
        // 等界面回答；没答（停了、被顶掉、终端删了）就当作取消
        let out = rx.await.unwrap_or_default();
        let result = serde_json::from_str::<Value>(&out).unwrap_or_else(|_| json!({ "outcome": { "outcome": "cancelled" } }));
        conn.respond(&rid, result);
    }

    /// agy 要用户填表（`elicitation/create`）：`ask_question` 的表单换成提问卡片，别的表单按 MCP 表单显示。
    /// 提问不是审批，“全部权限”下也要等人答
    async fn agy_elicit(&self, conn: &AcpConn, rid: Value, params: Value) {
        let session = params["sessionId"].as_str().unwrap_or_default();
        let Some(inst) = self.agy_inst_of(session) else {
            conn.respond(&rid, json!({ "action": "cancel" }));
            return;
        };
        let schema = &params["requestedSchema"];
        let (tool, kind, input) = match form_questions(schema).filter(|_| params["mode"].as_str().unwrap_or("form") == "form") {
            Some(q) => ("AskUserQuestion".to_string(), "question", q),
            None => {
                let view = super::elicitation_view(params["message"].as_str().unwrap_or(""), params["mode"].as_str().unwrap_or("form"), params["url"].as_str(), schema, None, None);
                ("agy".to_string(), "elicitation", view)
            }
        };
        if kind != "question" && self.worker_read_only(&inst.id) {
            conn.respond(&rid, json!({"action":"cancel"}));
            return;
        }
        let (tx, rx) = oneshot::channel();
        let pid = self.next_id.fetch_add(1, Ordering::Relaxed);
        {
            let mut st = lock(&inst.st);
            Self::drop_pending(&mut st);
            st.pending = Some(Pending { id: pid, at: Instant::now(), tool, kind, input, suggestions: Value::Null, tx: Some(tx) });
            Self::enter(&mut st, Phase::Approval);
            st.phase = Phase::Approval;
            st.reason = None;
            Self::emit_status(&inst, &st);
        }
        // 没答（停了、被顶掉、终端删了）就当作取消
        let out = rx.await.unwrap_or_default();
        conn.respond(&rid, serde_json::from_str::<Value>(&out).unwrap_or_else(|_| json!({ "action": "cancel" })));
    }

    /// 闸门拒绝了：告诉它为什么（ACP 的拒绝带不了话）。这一轮还在跑，排到它后面发
    fn agy_say_later(&self, id: &str, msg: String) {
        let (Some(me), id) = (self.me.upgrade(), id.to_string()) else { return };
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(300)).await;
            if let Err(e) = me.agy_input(&id, &msg, &[]).await {
                tracing::debug!(error = ?e, "给 agy 的话没送到");
            }
        });
    }

    // ---------------- 界面的操作 ----------------

    /// A normal attach may silently create a new session when load fails.
    /// A continuation must instead stay on the already loaded, live worker.
    pub(super) async fn agy_continue(&self, id: &str, text: &str, key: &str) -> Result<Value, LocalError> {
        let inst = self.inst(id);
        self.checkpoint_turn(id, text, true).await;
        let (conn, generation) = self.agy_live(id).await.ok_or_else(|| LocalError::new("CHAT_NOT_RUNNING"))?;
        {
            let mut st = lock(&inst.st);
            if generation != st.agy.generation || !conn.alive() {
                return Err(LocalError::new("CHAT_BUSY"));
            }
            Self::consume_continue(&inst, &mut st, key)?;
        }
        self.agy_start_turn(conn, inst, text.to_owned(), Vec::new())?;
        Ok(json!({ "delivered": true }))
    }

    pub(super) async fn agy_input(&self, id: &str, text: &str, images: &[String]) -> Result<Value, LocalError> {
        crate::assistant::check_profile(&self.store,&self.paths.home,id,"agy")?;
        let inst = self.inst(id);
        let phase = lock(&inst.st).phase;
        let trimmed = text.trim();
        let resume_to = trimmed.strip_prefix("/resume ").map(str::trim).filter(|s| !s.is_empty());
        if trimmed == "/fork" {
            if matches!(phase, Phase::Running | Phase::Approval) {
                return Err(LocalError::new("CHAT_RUNNING"));
            }
            let conn = self.agy_attach(id).await?;
            let session = Self::agy_session(&inst).ok_or_else(LocalError::not_found)?;
            let cwd = self.store.instance(id)?.ok_or_else(LocalError::not_found)?.workdir;
            let r = conn.call("session/fork", json!({ "sessionId": session, "cwd": cwd })).await?;
            let forked = r["sessionId"].as_str().filter(|s| agy_log::valid_session(s)).ok_or_else(|| LocalError::new("AGY_REQUEST_FAILED").with("detail", "session/fork returned no sessionId"))?.to_string();
            self.agy_bind(&inst, &forked);
            lock(&inst.st).agy.generation = 0;
            self.agy_attach(id).await?;
            let _ = inst.tx.send(super::Event::Reset);
            return Ok(json!({ "delivered": true, "forked": true, "sessionId": forked }));
        }
        if resume_to.is_some() || matches!(trimmed, "/clear" | "/new") {
            if matches!(phase, Phase::Running | Phase::Approval) {
                return Err(LocalError::new("CHAT_RUNNING"));
            }
            match resume_to {
                Some(s) if agy_log::valid_session(s) => {
                    self.agy_bind(&inst, s);
                    lock(&inst.st).agy.generation = 0;
                    self.agy_attach(id).await?;
                }
                Some(_) => return Err(LocalError::invalid("resume", "invalid")),
                None => {
                    // 不马上 session/new：下一条消息时才建（不然不说话也留下一段空对话）
                    {
                        let attach_lock = lock(&inst.st).agy.attach_lock.clone();
                        let _guard = attach_lock.lock().await;
                        self.agy_unbind(&inst).await;
                    }
                    self.agy_attach(id).await?;
                }
            }
            {
                // 换了一段对话：上一段的额度用完提示、等着自动继续的都不算了
                let mut st = lock(&inst.st);
                st.agy.quota_out = None;
                self.agy_limit_set(&inst, &mut st, None);
            }
            let _ = inst.tx.send(super::Event::Reset);
            return Ok(json!({ "delivered": true, "fresh": resume_to.is_none() }));
        }
        let images = images.to_vec();
        // 先检查图片，出错时界面把输入框里的字放回来
        tokio::task::block_in_place(|| prompt_content(text, &images))?;
        if matches!(phase, Phase::Running | Phase::Approval) {
            // ACP 1.5.29 supports steering a running turn by sending another
            // session/prompt. Keep the old queue as a last-resort fallback if
            // the connection disappeared between the phase check and here.
            let (content, stored) = tokio::task::block_in_place(|| prompt_content_with_images(text, &images))?;
            enum BusyAction {
                Steered {
                    conn: Arc<AcpConn>,
                    session: String,
                    turn_seq: u64,
                    reply: tokio::sync::oneshot::Receiver<Result<Value, Value>>,
                    me: Arc<super::Chat>,
                },
                Queued,
                IdleNow,
            }
            let action = {
                let mut st = lock(&inst.st);
                if !matches!(st.phase, Phase::Running | Phase::Approval) {
                    BusyAction::IdleNow
                } else if let (Some(session), Some(conn)) = (
                    st.binding.as_ref().map(|b| b.session_id.clone()),
                    st.agy.turn_conn.clone().filter(|c| c.alive()),
                ) {
                    let Some(me) = self.me.upgrade() else {
                        return Err(LocalError::new("CHAT_UNAVAILABLE"));
                    };
                    let (_, reply) = conn.send_request("session/prompt", json!({ "sessionId": session, "prompt": content }))?;
                    st.agy.active_prompts = st.agy.active_prompts.saturating_add(1);
                    st.agy.used_at = Some(Instant::now());
                    st.agy.compacting = false;
                    let turn_seq = st.agy.turn_seq;
                    inst.prompts.send_modify(|n| *n += 1);
                    BusyAction::Steered { conn, session, turn_seq, reply, me }
                } else {
                    if st.agy.queued.len() >= QUEUE_LIMIT {
                        return Err(LocalError::new("CHAT_BUSY"));
                    }
                    st.agy.queued.push((text.to_string(), images.clone()));
                    Self::emit_status(&inst, &st);
                    BusyAction::Queued
                }
            };
            match action {
                BusyAction::Steered { conn, session, turn_seq, reply, me } => {
                    let log = agy_log::shared(&session);
                    let at = lock(&log).steered_with_images(text, stored.len() as u32, stored);
                    let text = text.to_owned();
                    tokio::spawn(async move {
                        let r = AcpConn::map_response(reply.await);
                        me.agy_turn_done(&conn, &inst, &session, turn_seq, Some((at, text, images)), r).await;
                    });
                    return Ok(json!({ "delivered": null, "steered": true }));
                }
                BusyAction::Queued => {
                    return Ok(json!({ "delivered": true, "queued": true }));
                }
                BusyAction::IdleNow => {}
            }
        }
        let (conn, ()) = tokio::join!(self.agy_session_ready(id), self.checkpoint_turn(id, text, true));
        let conn = conn?;
        self.agy_start_turn(conn, inst, text.to_string(), images)?;
        Ok(json!({ "delivered": true }))
    }

    /// 发出一轮：在后台等 `session/prompt` 返回，结束后发排着的下一条
    fn agy_start_turn(&self, conn: Arc<AcpConn>, inst: Arc<Inst>, text: String, images: Vec<String>) -> Result<(), LocalError> {
        crate::assistant::check_profile(&self.store, &self.paths.home, &inst.id, "agy")?;
        let session = Self::agy_session(&inst).ok_or_else(LocalError::not_found)?;
        let account = crate::agy_profiles::for_instance(&self.store, &inst.id);
        crate::usage_stats::note_conv(&self.store, &session, &format!("agy:{}", account.id));
        let (mut content, imgs) = tokio::task::block_in_place(|| prompt_content_with_images(&text, &images))?;
        // 助理的大脑：记下用户原话（派活时附上；看看送进去的事件不算），每一轮带上环境、约定、在干的活——
        // 另起一段放在后面（ACP 没有 Claude Code 的 additionalContext），记录里认出来不显示（`agy_log::is_context`）
        if crate::assistant::is_brain(&self.store, &inst.id) {
            crate::assistant::words(&self.store, Some(&inst.id)).note_said(&text);
            // 斜杠命令（/compact）原样发：多一段 agy 就不当命令了
            if let Some(a) = content.as_array_mut().filter(|_| !text.trim_start().starts_with('/')) {
                a.push(json!({ "type": "text", "text": self.assistant_context(&inst.id) }));
            }
        }
        if let Some(doc_ctx) = self.doc_turn_context(&inst.id) {
            if let Some(a) = content.as_array_mut().filter(|_| !text.trim_start().starts_with('/')) {
                a.push(json!({ "type": "text", "text": doc_ctx }));
            }
        }
        let log = agy_log::shared(&session);
        {
            let mut l = lock(&log);
            l.turn_start();
            l.user_with_images(&text, imgs.len() as u32, imgs);
        }
        let Some(me) = self.me.upgrade() else { return Err(LocalError::new("CHAT_UNAVAILABLE")) };
        let turn_seq = {
            let mut st = lock(&inst.st);
            st.agy.used_at = Some(Instant::now());
            st.error = None;
            st.agy.quota_out = None;
            // 在等额度重置自动继续：发了这一轮就不用等了（又用完的话这一轮结束时重新等）
            self.agy_limit_set(&inst, &mut st, None);
            // 自动换账号后发的那句 continue 之外，用户再发一轮就不用再提示“已换账号”了
            if text != "continue" {
                st.agy.switched = None;
            }
            st.agy.turn_at = Some(Instant::now());
            st.agy.turn_conn = Some(conn.clone());
            st.agy.turn_seq = st.agy.turn_seq.wrapping_add(1);
            st.agy.active_prompts = 1;
            let turn_seq = st.agy.turn_seq;
            st.agy.cancelling = false;
            st.agy.compacting = text.trim() == "/compact";
            inst.prompts.send_modify(|n| *n += 1);
            Self::set_phase(&inst, &mut st, Phase::Running, None);
            turn_seq
        };
        tokio::spawn(async move {
            if inst.brain.load(Ordering::Relaxed) { me.poll(&inst).await; }
            let start = crate::util::system_ms();
            let r = conn.call_long("session/prompt", json!({ "sessionId": session, "prompt": content })).await;
            if r.is_ok() {
                crate::usage_stats::note_turn(&me.store, "agy", &session, start, crate::util::system_ms());
            }
            me.agy_turn_done(&conn, &inst, &session, turn_seq, None, r).await;
        });
        Ok(())
    }

    async fn agy_turn_done(
        &self,
        conn: &Arc<AcpConn>,
        inst: &Arc<Inst>,
        session: &str,
        turn_seq: u64,
        steered: Option<(usize, String, Vec<String>)>,
        r: Result<Value, LocalError>,
    ) {
        // 这一轮结束前换了会话或已被强行停止收尾：结果不算到现在的会话上
        if Self::agy_session(inst).as_deref() != Some(session) || lock(&inst.st).agy.turn_seq != turn_seq {
            return;
        }
        // 这一轮最后几段回复（额度用完的 ⚠ 那句就在这里）先记进来再收尾
        conn.settled().await;
        let log = agy_log::shared(session);
        // 模型设置里的自动压缩点：agy 1.5.32+ 的 agy acp 已原生按 AGY_CLI_AUTO_COMPACT_OVERRIDE 处理；
        // 老版本（1.5.29–1.5.31）或运行中刚改了阈值且尚未重启进程时，由看看到点替用户发 /compact。
        let tuning = self.agy_profile(&inst.id).tuning;
        let current_override = tuning.auto_compact_value();
        let native_compact = conn.handles_auto_compact(current_override.as_deref());
        // 这一轮因为账号额度用完停了：报错原文（里面多半写着多久后重置）
        let mut quota: Option<String> = None;
        let (next, compact_now) = {
            let mut st = lock(&inst.st);
            if st.binding.as_ref().map(|b| b.session_id.as_str()) != Some(session) || st.agy.turn_seq != turn_seq {
                return;
            }
            if let Ok(v) = &r {
                let u = &v["usage"];
                let add = |k: &str| u[k].as_u64().unwrap_or(0);
                st.agy.usage.input += add("inputTokens");
                st.agy.usage.output += add("outputTokens") + add("thoughtTokens");
                st.agy.usage.cache_read += add("cachedReadTokens");
                st.agy.usage.cache_write += add("cachedWriteTokens");
            }
            st.agy.active_prompts = st.agy.active_prompts.saturating_sub(1);
            if st.agy.active_prompts > 0 {
                // 同一回合里还有别的 session/prompt 在跑：
                // - 旧请求被插话接管而提前返回 end_turn：不要提前收尾或切回 idle
                // - 插话请求被拒绝：记成失败并放入 failed 供取回，原轮次继续
                if let (Some((at, text, images)), Err(e)) = (steered, &r) {
                    tracing::warn!(error = ?e, "agy steering prompt failed");
                    let detail = e.params.get("detail").and_then(Value::as_str).unwrap_or(&e.code);
                    lock(&log).steering_failed(at, &text, detail);
                    st.agy.failed.push((text, images));
                    st.error = Some(detail.chars().take(500).collect());
                    Self::emit_status(inst, &st);
                }
                return;
            }
            if let Err(e) = &r {
                if agy_acp::is_session_not_found(e) {
                    tracing::warn!(id = %inst.id, session, "agy session/prompt 返回 -32002（会话已失效），下次发送自动重新加载");
                    st.agy.generation = 0;
                }
            }
            st.stop.confirmed = Self::requested_stop(inst, &st) && st.agy.cancelling && conn.alive()
                && matches!(&r, Ok(v) if v["stopReason"] == "cancelled");
            st.agy.cancelling = false;
            st.agy.turn_conn = None;
            st.agy.used_at = Some(Instant::now());
            let ms = st.agy.turn_at.take().map(|t| t.elapsed().as_millis() as u64);
            match &r {
                Ok(v) => {
                    let stop = v["stopReason"].as_str();
                    if stop == Some("cancelled") {
                        st.end_hint = Some(super::board::Outcome::Interrupted);
                    } else {
                        // agy 把额度用完当成最后一段回复（`⚠ Individual quota reached… Resets in 58m39s.`）发来，这一轮照常结束
                        quota = lock(&log).turn_tail_text().and_then(crate::agy_profiles::quota_reply).map(String::from);
                    }
                    lock(&log).turn_end(stop, None, ms);
                    // 手动压缩做完：agy 不再报压缩后的上下文（下一轮才报），先当不知道，别还显示压缩前的
                    if st.agy.compacting && stop == Some("end_turn") {
                        lock(&log).compacted();
                        st.context = None;
                    }
                }
                Err(e) => {
                    let why = e.params.get("detail").and_then(Value::as_str).map(String::from).unwrap_or_else(|| e.code.to_string());
                    let steered_rejected = steered.as_ref().is_some_and(|(at, text, _)| lock(&log).is_tail_user(*at, text));
                    if steered_rejected {
                        let (at, text, images) = steered.unwrap();
                        tracing::warn!(error = ?e, "agy steering prompt failed");
                        lock(&log).steering_failed(at, &text, &why);
                        st.agy.failed.push((text, images));
                        st.error = Some(why.chars().take(500).collect());
                        lock(&log).turn_end(None, None, ms);
                    } else {
                        st.error = Some(why.chars().take(500).collect());
                        lock(&log).turn_end(None, Some(&why), ms);
                        if crate::agy_profiles::quota_error(&why) {
                            quota = Some(why);
                        }
                    }
                }
            }
            let was_compact = std::mem::take(&mut st.agy.compacting);
            Self::drop_pending(&mut st);
            st.last_reply = lock(&log).last_reply();
            let cancelled = matches!(&r, Ok(v) if v["stopReason"].as_str() == Some("cancelled"));
            let ok = conn.alive() && !cancelled && r.is_ok() && quota.is_none();
            if ok {
                st.agy.limit_tries = 0;
            }
            // 到了压缩点（且 agy acp 未原生接管当前阈值）：先压缩，排着的等压缩完再发
            let compact_now = ok && !was_compact && !native_compact && tuning.compact_at(st.agy.window).zip(st.context).is_some_and(|(at, used)| used >= at);
            // 进程没了、被停止、额度用完：排着的留着（可在界面上取回或编辑；额度用完的等接着的那一轮做完再发），正常完成才接着发下一条
            let next = if ok && !compact_now && !st.agy.queued.is_empty() { Some(st.agy.queued.remove(0)) } else { None };
            if next.is_none() && !compact_now {
                Self::set_phase(inst, &mut st, Phase::Idle, None);
            }
            Self::emit_status(inst, &st);
            (next, compact_now)
        };
        if inst.brain.load(Ordering::Relaxed) { self.poll(inst).await; }
        if let Some(why) = quota {
            self.agy_quota_out(inst, &why);
            return;
        }
        if compact_now {
            tracing::info!(id = %inst.id, "agy 上下文到了模型设置里的压缩点，自动压缩");
            if let Err(e) = self.agy_start_turn(conn.clone(), inst.clone(), "/compact".into(), vec![]) {
                let mut st = lock(&inst.st);
                st.error = Some(e.code.to_string());
                Self::set_phase(inst, &mut st, Phase::Idle, None);
            }
            return;
        }
        if let Some((text, images)) = next {
            self.checkpoint_turn(&inst.id, &text, false).await;
            if let Err(e) = self.agy_start_turn(conn.clone(), inst.clone(), text, images) {
                let mut st = lock(&inst.st);
                st.error = Some(e.code.to_string());
                Self::set_phase(inst, &mut st, Phase::Idle, None);
            }
        }
    }

    /// 只记录本账号的等待，不探测其他账号。
    fn agy_quota_out(&self, inst: &Arc<Inst>, why: &str) {
        use crate::agy_profiles as ap;
        let from = self.agy_profile(&inst.id);
        self.invalidate_usage("agy", &from.id);
        let now = crate::util::system_ms();
        let reset = ap::reset_after_secs(why).map(|s| now.saturating_add((s as i64).saturating_mul(1000)));
        let mut st = lock(&inst.st);
        st.agy.quota_out = Some(json!({"from":{"id":from.id,"name":from.name},"auto":false}));
        self.agy_limit_arm(inst, &mut st, reset, now);
        Self::emit_status(inst, &st);
    }

    /// 额度用完、报错里没说什么时候重置：现问一次这个账号的额度（`agy -p /usage`，不花额度），等用完的那组重置；问不到就猜
    #[cfg(test)]
    async fn agy_limit_wait(self: Arc<Self>, inst: Arc<Inst>, profile: String, gemini: bool) {
        let buckets = crate::agy_profiles::quota_now(&self.paths.home, &profile).await;
        let now = crate::util::system_ms();
        let reset = buckets.as_deref().and_then(|b| crate::agy_profiles::reset_of(b, gemini)).filter(|&t| t > now);
        let mut st = lock(&inst.st);
        // 问额度的这会儿已经有人接手了（发了消息、换了账号、开了新对话），或者已经在等了
        if !matches!(st.phase, Phase::Idle | Phase::Detached) || st.agy.quota_out.is_none() || st.agy.limit_resume.is_some() {
            return;
        }
        self.agy_limit_arm(&inst, &mut st, reset, now);
    }

    /// 记下等到什么时候自动继续：知道什么时候重置（`reset`，Unix 毫秒）就到点再多等一会儿，不知道就猜（10、20、40 分钟，之后每小时）。
    /// 接连用完（到点继续了还是用完）时至少等猜的那么久：说的重置时间不准时，别隔一分钟就发一次 continue
    fn agy_limit_arm(&self, inst: &Inst, st: &mut super::State, reset: Option<i64>, now: i64) {
        use super::claude_chat::{LIMIT_RETRY_MS, LIMIT_SLACK_MS};
        let n = st.agy.limit_tries as usize;
        st.agy.limit_tries = st.agy.limit_tries.saturating_add(1);
        let guess = LIMIT_RETRY_MS[n.min(LIMIT_RETRY_MS.len() - 1)];
        let at = match reset {
            Some(t) if n == 0 => t.max(now) + LIMIT_SLACK_MS,
            Some(t) => (t.max(now) + LIMIT_SLACK_MS).max(now + guess),
            None => now + guess,
        };
        st.agy.limit_guess = reset.is_none();
        tracing::info!(id = %inst.id, at, guess = reset.is_none(), "agy 额度用完了，等重置后自动继续");
        self.agy_limit_set(inst, st, Some(at));
    }

    /// 记下（存进数据库，客户端重启后接着等）或取消“额度重置后自动继续”
    fn agy_limit_set(&self, inst: &Inst, st: &mut super::State, at: Option<i64>) {
        if st.agy.limit_resume == at {
            return;
        }
        st.agy.limit_resume = at;
        if at.is_some() { self.prepare_recovery(inst, st); } else { self.clear_recovery(inst,st); }
        if at.is_none() {
            st.agy.limit_guess = false;
        }
        let key = limit_key(&inst.id);
        let _ = match at {
            Some(t) => self.store.set(&key, &json!({ "at": t, "guess": st.agy.limit_guess })),
            None => self.store.remove(&key),
        };
        Self::emit_status(inst, st);
    }

    /// 客户端启动时：重启前在等额度重置的会话默认继续自动等待
    pub(super) fn agy_limit_restore(&self) {
        for r in self.store.instances().unwrap_or_default() {
            let key = limit_key(&r.id);
            let Ok(Some(v)) = self.store.get::<Value>(&key) else { continue };
            let Some(at) = v["at"].as_i64().filter(|_| self.instances.agy_acp_mode(&r)) else {
                let _ = self.store.remove(&key);
                continue;
            };
            let from = self.agy_profile(&r.id);
            let inst = self.inst(&r.id);
            let mut st = lock(&inst.st);
            st.agy.limit_resume = Some(at);
            st.agy.limit_guess = v["guess"].as_bool().unwrap_or(false);
            st.agy.quota_out.get_or_insert_with(|| json!({ "from": { "id": from.id, "name": from.name }, "to": null, "auto": false }));
            self.restore_recovery(&inst, &mut st);
        }
    }

    /// 新建会话时带的第一句话、要接着的以前的对话（agy 的对话号就是 ACP 的会话号）
    pub async fn agy_first(&self, id: &str, prompt: Option<String>, resume: Option<crate::instances::Resume>) {
        let r: Result<(), LocalError> = async {
            if let Some(r) = resume.filter(|r| agy_log::valid_session(&r.id)) {
                self.agy_bind(&self.inst(id), &r.id);
            }
            self.agy_attach(id).await?;
            if let Some(p) = prompt {
                self.record_input(id, &p);
                self.agy_input(id, &p, &[]).await?;
            }
            Ok(())
        }
        .await;
        if let Err(e) = r {
            tracing::warn!(id, error = ?e, "agy 对话没能开始");
            Self::agy_attach_failed(&self.inst(id), &e);
        }
    }

    /// 界面上的停止：在等额度重置自动继续时是“不自动继续”，否则停下这一轮
    pub(super) async fn agy_interrupt(&self, id: &str) -> Result<(), LocalError> {
        let inst = self.inst(id);
        {
            let mut st = lock(&inst.st);
            if st.agy.limit_resume.is_some() && !matches!(st.phase, Phase::Running | Phase::Approval) {
                self.agy_limit_set(&inst, &mut st, None);
                return Ok(());
            }
        }
        self.agy_cancel_turn(id).await
    }

    /// 停下这一轮（agy 那边结束后 `session/prompt` 返回 `cancelled`），排着的消息留着供取回。
    /// 在等额度重置自动继续的不动（会话停掉、强制重启、客户端退出后照样到点继续）。
    /// 不抢 `self.agy.conns` 锁，直接向该回合绑定的 `turn_conn` 发 `session/cancel`；
    /// 若 agy worker 卡住（再次点击停止或超过 4 秒未返回），立即收尾并后台 `session/close` 结束卡住的 worker。
    pub(super) async fn agy_cancel_turn(&self, id: &str) -> Result<(), LocalError> {
        self.agy_cancel_scoped(&self.inst(id), None).await
    }

    pub(super) async fn agy_cancel_scoped(&self, inst: &Arc<Inst>, key: Option<&str>) -> Result<(), LocalError> {
        let id = inst.id.as_str();
        let (session, turn_conn, turn_seq, already_cancelling) = {
            let mut st = lock(&inst.st);
            if let Some(key) = key {
                // ACP cancel is session-wide, unlike Codex turn/interrupt.
                // Validate seq and enqueue on the original connection under the
                // same lock that advances turn_seq. Never look up a replacement.
                if Self::stop_target(inst, &st).as_deref() != Some(key) || st.agy.cancelling {
                    return Err(LocalError::new("CHAT_BUSY"));
                }
                let conn = st.agy.turn_conn.as_ref().filter(|c| c.alive()).ok_or_else(|| LocalError::new("CHAT_NOT_RUNNING"))?;
                let session = &st.binding.as_ref().ok_or_else(LocalError::not_found)?.session_id;
                conn.notify("session/cancel", json!({ "sessionId": session }));
            }
            if !matches!(st.phase, Phase::Running | Phase::Approval) {
                return Ok(());
            }
            Self::drop_pending(&mut st);
            Self::stop_tool(&inst, &mut st);
            let already = st.agy.cancelling;
            st.agy.cancelling = true;
            (
                st.binding.as_ref().map(|b| b.session_id.clone()),
                st.agy.turn_conn.clone().filter(|c| key.is_some() || c.alive()),
                st.agy.turn_seq,
                already,
            )
        };
        let Some(session) = session else { return Ok(()) };
        let conn = match turn_conn {
            Some(c) => Some(c),
            None => self.agy_live(id).await.map(|(c, _)| c),
        };
        let Some(conn) = conn else {
            Self::agy_force_idle(&inst, &session, turn_seq);
            return Ok(());
        };
        if key.is_none() {
            conn.notify("session/cancel", json!({ "sessionId": session }));
        }
        if already_cancelling {
            // 用户再次点击停止：立刻收尾并在后台关掉卡住的 worker，下次发消息自动重连该会话
            Self::agy_force_idle(&inst, &session, turn_seq);
            tokio::spawn(async move {
                let _ = conn.call_timeout("session/close", json!({ "sessionId": session }), Duration::from_secs(3)).await;
            });
            return Ok(());
        }
        // 兜底：若 agy 4 秒内仍未响应 session/cancel，自动收尾并后台关掉卡住的 worker，不让界面无限卡在“正在停止”
        let inst_fb = inst.clone();
        let conn_fb = conn.clone();
        let sess_fb = session.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs(4)).await;
            let stuck = {
                let st = lock(&inst_fb.st);
                st.agy.turn_seq == turn_seq && st.agy.cancelling && matches!(st.phase, Phase::Running | Phase::Approval)
            };
            if stuck {
                tracing::warn!(id = %inst_fb.id, session = %sess_fb, "agy 4 秒内未响应 session/cancel，自动强制停止并关闭 worker");
                Self::agy_force_idle(&inst_fb, &sess_fb, turn_seq);
                let _ = conn_fb.call_timeout("session/close", json!({ "sessionId": sess_fb }), Duration::from_secs(3)).await;
            }
        });
        Ok(())
    }

    fn agy_force_idle(inst: &Arc<Inst>, session: &str, turn_seq: u64) {
        let ms = {
            let mut st = lock(&inst.st);
            if st.agy.turn_seq != turn_seq || !matches!(st.phase, Phase::Running | Phase::Approval) {
                return;
            }
            st.agy.turn_seq = st.agy.turn_seq.wrapping_add(1);
            st.agy.active_prompts = 0;
            st.agy.cancelling = false;
            st.agy.turn_conn = None;
            st.agy.used_at = Some(Instant::now());
            st.agy.compacting = false;
            // 标记 generation = 0，保证下一轮发消息前会重新 session/load
            st.agy.generation = 0;
            st.end_hint = Some(super::board::Outcome::Interrupted);
            let ms = st.agy.turn_at.take().map(|t| t.elapsed().as_millis() as u64);
            Self::drop_pending(&mut st);
            Self::set_phase(inst, &mut st, Phase::Idle, None);
            ms
        };
        lock(&agy_log::shared(session)).turn_end(Some("cancelled"), None, ms);
    }

    /// 取回排在这一轮之后的第 `n` 条（界面放回输入框）
    pub fn agy_later_take(&self, id: &str, n: usize) -> Result<Value, LocalError> {
        let inst = self.inst(id);
        let mut st = lock(&inst.st);
        let queued = st.agy.queued.len();
        let (text, images) = if n < queued {
            st.agy.queued.remove(n)
        } else if n - queued < st.agy.failed.len() {
            st.agy.failed.remove(n - queued)
        } else {
            return Err(LocalError::not_found());
        };
        Self::emit_status(&inst, &st);
        Ok(json!({ "text": text, "images": images }))
    }

    /// 编辑重发（[`Chat::edit`]）：`None` 改的是第一句话，开一段新对话（原来那段留在历史里）；
    /// `Some(key)` 在后台的 agy 终端界面里回退到这条消息之前（[`agy_rewind`]），再在 `agy acp` 里重新加载。调用前这一轮已经停下
    pub(super) async fn agy_edit(&self, id: &str, point: Option<String>) -> Result<(), LocalError> {
        let Some(key) = point else {
            self.agy_input(id, "/new", &[]).await?;
            return Ok(());
        };
        let inst = self.inst(id);
        let session = Self::agy_session(&inst).ok_or_else(|| LocalError::new("CHAT_EDIT_STALE"))?;
        let (target, later_same, before) = lock(&agy_log::shared(&session)).rewind_target(&key).ok_or_else(|| LocalError::new("CHAT_EDIT_STALE"))?;
        let row = self.store.instance(id)?.ok_or_else(LocalError::not_found)?;
        let profile = self.agy_profile(id);
        let shell = crate::shells::login_shell();
        let program = agy_acp::program(&shell).await;
        let mut env = super::codex_app::user_env(&shell).await.unwrap_or_default();
        if let Some(p) = super::codex_app::launch_path(&shell, &program).await {
            env.retain(|(k, _)| k != "PATH");
            env.push(("PATH".into(), p.to_string_lossy().into_owned()));
        }
        match crate::agy_profiles::terminal_home(&self.paths.home, &profile.id) {
            Ok(Some(h)) => {
                env.retain(|(k, _)| k != "HOME" && k != "USERPROFILE");
                env.push(("HOME".into(), h.display().to_string()));
                env.push(("USERPROFILE".into(), h.display().to_string()));
            }
            Ok(None) => {}
            Err(e) => return Err(LocalError::new("AGY_REWIND_FAILED").with("detail", e.to_string())),
        }
        // 后台终端要打开这段对话：先在 `agy acp` 里关掉，之后重新加载
        if let Some((conn, _)) = self.agy_live(id).await {
            if let Err(e) = conn.call_timeout("session/close", json!({ "sessionId": session }), Duration::from_secs(5)).await {
                tracing::debug!(id, error = ?e, "回退前 agy 会话没关上");
            }
        }
        lock(&inst.st).agy.generation = 0;
        let job = super::agy_rewind::Job {
            cmd: program.display().to_string(),
            args: vec!["--conversation".into(), session.clone()],
            cwd: std::path::PathBuf::from(&row.workdir),
            env,
            target,
            later_same,
        };
        let res = super::agy_rewind::run(job).await;
        // 成没成都重新加载：界面显示 agy 里实际的样子
        self.agy_attach(id).await?;
        let _ = inst.tx.send(super::Event::Reset);
        if let Err(why) = res {
            tracing::info!(id, why, "agy 回退没做成");
            return Err(LocalError::new(match why {
                "logged_out" => "AGY_REWIND_LOGGED_OUT",
                "not_found" => "AGY_REWIND_NOT_FOUND",
                _ => "AGY_REWIND_FAILED",
            })
            .with("detail", why));
        }
        // 核对：重放的消息可能还在路上，等一会儿；应该正好剩下它前面那几条用户消息
        let log = agy_log::shared(&session);
        let until = Instant::now() + Duration::from_secs(5);
        loop {
            let n = lock(&log).user_count();
            if n == before {
                break;
            }
            if Instant::now() > until {
                tracing::warn!(id, n, before, "agy 回退后条数对不上");
                return Err(LocalError::new("AGY_REWIND_FAILED").with("detail", "mismatch"));
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
        Ok(())
    }

    /// 强制重启：标记 stale，重新加载当前会话
    pub(super) async fn agy_restart(&self, id: &str) -> Result<(), LocalError> {
        let _ = self.agy_cancel_turn(id).await;
        self.agy.stale.store(true, Ordering::SeqCst);
        let inst = self.inst(id);
        {
            let mut st = lock(&inst.st);
            Self::drop_pending(&mut st);
            st.agy.generation = 0;
            st.error = None;
            if matches!(st.phase, Phase::Running | Phase::Approval) {
                Self::set_phase(&inst, &mut st, Phase::Idle, None);
            }
            if st.binding.is_none() {
                return Ok(());
            }
        }
        self.agy_attach(id).await.map(|_| ())
    }

    /// 换账号接着同一段对话：记下新账号，在那个账号的 `agy acp` 里重新加载（对话记录各账号共用，见 agy_profiles.rs 的 SHARED）。
    /// `go_on`：起来后发 continue
    pub(super) async fn agy_switch_profile(&self, id: &str, profile: &str, go_on: bool) -> Result<(), LocalError> {
        crate::agy_profiles::get(&self.store, profile).ok_or_else(|| LocalError::invalid("agy_profile", "not_found"))?;
        if self.instances.container(id).is_some() {
            return Err(LocalError::new("CHAT_UNAVAILABLE"));
        }
        let _ = self.agy_cancel_turn(id).await;
        let old = self.agy_live(id).await;
        crate::agy_profiles::pin(&self.store, id, Some(profile))?;
        let inst = self.inst(id);
        // 旧账号进程里的这段对话关掉（换回同一个账号时不关）
        if let (Some((old, _)), Some(s)) = (old, Self::agy_session(&inst)) {
            if self.agy_live(id).await.is_none_or(|(c, _)| !Arc::ptr_eq(&c, &old)) {
                if let Err(e) = old.call_timeout("session/close", json!({ "sessionId": s }), Duration::from_secs(5)).await {
                    tracing::debug!(error = ?e, "换账号时旧进程里的 agy 会话没关上");
                }
            }
        }
        let has_binding = {
            let mut st = lock(&inst.st);
            Self::drop_pending(&mut st);
            st.agy.generation = 0;
            st.error = None;
            st.agy.quota_out = None;
            st.agy.switched = None;
            // 换了账号就不用等原来那个的额度重置了
            st.agy.limit_tries = 0;
            self.agy_limit_set(&inst, &mut st, None);
            if matches!(st.phase, Phase::Running | Phase::Approval) {
                Self::set_phase(&inst, &mut st, Phase::Idle, None);
            }
            st.binding.is_some()
        };
        if !has_binding {
            return Ok(());
        }
        self.agy_attach(id).await?;
        let _ = inst.tx.send(super::Event::Reset);
        if go_on {
            self.agy_input(id, "continue", &[]).await?;
        }
        Ok(())
    }

    /// 审批的回答
    pub(super) fn agy_answer(&self, inst: &Arc<Inst>, req: &PermissionAnswer) -> Result<(), LocalError> {
        let mut st = lock(&inst.st);
        let Some(p) = st.pending.as_mut().filter(|p| p.id == req.id) else { return Err(LocalError::new("CHAT_STALE")) };
        // 提问（`elicitation/create` 来的）：答复是表单内容
        let result = if p.kind == "question" {
            match req.decision.as_str() {
                "answer" => json!({ "action": "accept", "content": form_answers(&p.input, req.answers.as_ref().filter(|a| a.is_object()).ok_or_else(|| LocalError::invalid("answers", "required"))?) }),
                "deny" => json!({ "action": "decline" }),
                _ => return Err(LocalError::invalid("decision", "invalid")),
            }
        } else {
            decision(&p.suggestions, req)?
        };
        p.resolve(result.to_string());
        Self::settle(inst, &mut st, Phase::Running);
        Ok(())
    }

    /// 模型、思考强度、权限模式
    pub(super) async fn agy_setting(&self, id: &str, kind: &str, value: &str, remember: bool) -> Result<(), LocalError> {
        let inst = self.inst(id);
        if !valid_setting_value(value) {
            return Err(LocalError::invalid("value", "invalid"));
        }
        for attempt in 0..2 {
            let conn = self.agy_attach(id).await?;
            let Some(session) = Self::agy_session(&inst) else { return self.agy_pre_setting(&inst, kind, value, remember) };
            match kind {
                "mode" => {
                    if inst.brain.load(Ordering::Relaxed) {
                        return Err(LocalError::new("CHAT_MODE_UNAVAILABLE"));
                    }
                    match self.agy_set_mode(&conn, &inst, &session, value).await {
                        Ok(()) => {
                            let _ = self.store.set(&mode_key(id), &value.to_string());
                            return Ok(());
                        }
                        Err(e) if attempt == 0 && agy_acp::is_session_not_found(&e) => continue,
                        Err(e) => return Err(e),
                    }
                }
                "model" | "effort" => {
                    let config_id = if kind == "model" { "model" } else { "thought_level" };
                    let profile_id = self.agy_profile(id).id;
                    match self.agy_set_config_option(&conn, &inst, &session, &profile_id, config_id, value).await {
                        Ok(_) => {
                            if kind == "model" {
                                let mut st = lock(&inst.st);
                                st.model_set_at = Some(st.model_msg.clone());
                                Self::emit_status(&inst, &st);
                            }
                            if remember {
                                self.remember_model(id, kind, value);
                            }
                            return Ok(());
                        }
                        Err(e) if attempt == 0 && agy_acp::is_session_not_found(&e) => continue,
                        Err(e) => return Err(e),
                    }
                }
                _ => return Err(LocalError::invalid("kind", "invalid")),
            }
        }
        unreachable!("agy_setting loop always returns within 2 attempts")
    }

    /// 还没建会话时改设置：记着，建会话时再设上（模式本来就记在数据库里，建会话时会设）
    fn agy_pre_setting(&self, inst: &Arc<Inst>, kind: &str, value: &str, remember: bool) -> Result<(), LocalError> {
        match kind {
            "mode" => {
                if inst.brain.load(Ordering::Relaxed) {
                    return Err(LocalError::new("CHAT_MODE_UNAVAILABLE"));
                }
                acp_mode(value).ok_or_else(|| LocalError::invalid("value", "invalid"))?;
                let _ = self.store.set(&mode_key(&inst.id), &value.to_string());
                let mut st = lock(&inst.st);
                st.mode = Some(value.to_string());
                Self::emit_status(inst, &st);
            }
            "model" | "effort" => {
                let mut st = lock(&inst.st);
                if kind == "model" {
                    if st.agy.pre.model.as_deref() != Some(value) {
                        st.agy.pre.effort = None;
                        st.agy.pre.remember_effort = false;
                        st.effort = None;
                    }
                    st.agy.pre.remember_model = remember;
                    st.agy.pre.model = Some(value.to_string());
                    st.model = Some(value.to_string());
                } else {
                    st.agy.pre.remember_effort = remember;
                    st.agy.pre.effort = Some(value.to_string());
                    st.effort = Some(value.to_string());
                }
                Self::emit_status(inst, &st);
            }
            _ => return Err(LocalError::invalid("kind", "invalid")),
        }
        Ok(())
    }

    pub(super) async fn agy_models(&self, id: &str) -> Result<Value, LocalError> {
        self.agy_attach(id).await?;
        let inst = self.inst(id);
        // 尚未发出首句时可以重新探测。探测会话只提供菜单，不能确认真实会话的模型。
        if Self::agy_session(&inst).is_none() {
            let config = self.agy_draft_config(&self.agy_profile(id)).await;
            if config.is_array() {
                let mut st = lock(&inst.st);
                if st.binding.is_none() {
                    st.agy.config = config;
                }
            }
        }
        let st = lock(&inst.st);
        Ok(json!({ "options": model_options(&st.agy.config), "provider": null, "model": st.model, "actual_model": null, "effort": st.effort }))
    }

    /// ACP 原生会话列表。历史页仍然可以使用本地摘要数据库，这个 helper
    /// 给需要读取 agy 实际会话状态的调用方使用。
    pub(super) async fn agy_session_list(&self, id: &str) -> Result<Value, LocalError> {
        let conn = self.agy_attach(id).await?;
        conn.call("session/list", json!({})).await
    }

    pub async fn agy_swarm_board(&self, id: &str, channel: Option<String>) -> Result<Value, LocalError> {
        self.require(id)?;
        if !self.is_agy(id) {
            return Err(LocalError::not_found());
        }
        let Some(session) = Self::agy_session(&self.inst(id)) else {
            return Ok(json!({}));
        };
        let brain = crate::agy_profiles::account_dir(&self.paths.home, &self.agy_profile(id).id).join("antigravity-cli/brain");
        let data = tokio::task::spawn_blocking(move || super::agy_board::snapshot(&brain, &session, channel.as_deref()))
            .await.map_err(|e| LocalError::from(anyhow::anyhow!(e)))??;
        Ok(data)
    }

    /// 斜杠命令菜单：agy 报的命令和技能
    pub(super) async fn agy_commands(&self, id: &str) -> Result<Value, LocalError> {
        self.agy_attach(id).await?;
        let inst = self.inst(id);
        let st = lock(&inst.st);
        let items: Vec<Value> = st
            .agy
            .commands
            .iter()
            .filter_map(|c| Some(json!({ "name": format!("/{}", c["name"].as_str()?), "description": c["description"], "hint": c["input"]["hint"] })))
            .collect();
        Ok(json!({ "items": items }))
    }

    /// 用量栏：累计 token、上下文占用、运行版本与已安装版本
    pub(super) fn agy_usage(&self, id: &str) -> Value {
        let inst = self.inst(id);
        let st = lock(&inst.st);
        let u = st.agy.usage;
        let totals = json!({ "input": u.input + u.cache_write, "cache_read": u.cache_read, "output": u.output });
        // 被动读取时不启动 agy。
        let profile = self.agy_profile(id);

        let limits = super::quota::pick_newer_limits(
            self.cached_provider("agy", &profile.id),
            crate::agy_profiles::cached_quota(&profile.id).unwrap_or(Value::Null),
        );
        if super::quota::has_limit_data(&limits) {
            self.persist_chat_limits("agy", &profile.id, &limits);
        }
        let limits = if super::quota::has_limit_data(&limits) {
            limits
        } else {
            self.cached_chat_limits("agy", &profile.id).unwrap_or(limits)
        };
        let email = profile.email.clone().or_else(|| crate::agy_profiles::local_email(&self.paths.home, &profile.id));
        let account = json!({ "id": profile.id, "name": profile.name, "kind": "official", "email": email, "plan": profile.plan });
        // 自动压缩点：优先账号模型设置；未设时若活进程（agy 1.5.32+）继承了合法 shell 环境变量，也一并展示
        let compact = profile
            .tuning
            .compact_at(st.agy.window)
            .map(|at| json!({ "enabled": true, "at": at, "source": "agy" }))
            .or_else(|| {
                let conns = self.agy.conns.try_lock().ok()?;
                let (conn, _) = conns.get(&profile.id).filter(|(c, _)| c.alive())?;
                if !conn.supports_native_auto_compact() {
                    return None;
                }
                let raw = conn.auto_compact_override()?;
                let env_tuning = crate::model_tuning::parse_agy_compact(raw)?.clean().ok()?;
                let at = env_tuning.compact_at(st.agy.window)?;
                Some(json!({ "enabled": true, "at": at, "source": "env" }))
            });
        json!({
            "agent": "agy",
            "profile_id": profile.id,
            "model": st.model,
            "context": st.context,
            "window": st.agy.window,
            "compact": compact,
            "totals": totals,
            "limits": limits,
            "account": account,
            "version": st.version,
            "installed": crate::agent_update::installed_version("agy"),
        })
    }

    /// `/status`：这段 agy 对话的会话信息、配置和用量
    pub(super) async fn agy_status(&self, id: &str) -> Result<Value, LocalError> {
        let _ = self.agy_attach(id).await;
        let inst = self.inst(id);
        let (session, model, effort, mode, usage, context, window, version, phase) = {
            let st = lock(&inst.st);
            (
                st.binding.as_ref().map(|b| b.session_id.clone()),
                st.model.clone(),
                st.effort.clone(),
                st.mode.clone(),
                st.agy.usage,
                st.context,
                st.agy.window,
                st.version.clone(),
                st.phase,
            )
        };
        let dir = self.store.instance(id).ok().flatten().map(|r| r.workdir);
        let installed = crate::agent_update::installed_version("agy");
        let row = |label: &str, value: Option<String>| value.filter(|v| !v.is_empty()).map(|v| json!({ "label": label, "value": v }));
        let session_rows: Vec<Value> = [
            row("Version", version.or(installed)),
            row("Session", session),
            row("Directory", dir),
            row("Status", Some(format!("{phase:?}").to_ascii_lowercase())),
        ]
        .into_iter()
        .flatten()
        .collect();
        let config_rows: Vec<Value> = [row("Model", model), row("Thought level", effort), row("Permissions", mode)].into_iter().flatten().collect();
        let total_tokens = usage.input + usage.output + usage.cache_read + usage.cache_write;
        let usage_rows: Vec<Value> = [
            row("Context used", context.map(|c| c.to_string())),
            row("Context window", window.map(|w| w.to_string())),
            row("Input tokens", (usage.input + usage.cache_write > 0).then(|| (usage.input + usage.cache_write).to_string())),
            row("Cache read", (usage.cache_read > 0).then(|| usage.cache_read.to_string())),
            row("Output tokens", (usage.output > 0).then(|| usage.output.to_string())),
            row("Total tokens", (total_tokens > 0).then(|| total_tokens.to_string())),
        ]
        .into_iter()
        .flatten()
        .collect();
        Ok(json!({ "sections": [
            { "title": "Session", "rows": session_rows },
            { "title": "Config", "rows": config_rows },
            { "title": "Usage", "rows": usage_rows },
        ] }))
    }

    /// 资源看板：各账号的 `agy acp` 进程号和一共加载着几段对话
    pub async fn agy_usage_roots(&self) -> (Vec<u32>, usize) {
        let pids = self.agy.conns.lock().await.values().filter(|(c, _)| c.alive()).filter_map(|(c, _)| c.pid).collect();
        (pids, lock(&self.agy.sessions).len())
    }

    /// 有人看着的时候：agy 进程没了（崩了）就重新起、重新加载
    pub(super) async fn agy_keep(&self, id: &str) {
        let inst = self.inst(id);
        let gen = self.agy_gen_of(id).await;
        if lock(&inst.st).agy.generation == gen && gen != 0 {
            return;
        }
        if let Err(e) = self.agy_attach(id).await {
            Self::agy_attach_failed(&inst, &e);
        }
    }

    pub(super) fn agy_attach_failed(inst: &Inst, e: &LocalError) {
        let mut st = lock(&inst.st);
        st.error = e.params.get("detail").and_then(Value::as_str).map(|d| d.chars().take(500).collect()).or(Some(e.code.to_string()));
        let reason = if e.code == "AGY_NOT_FOUND" { "agy_not_found" } else { "agy_unavailable" };
        Self::set_phase(inst, &mut st, Phase::Detached, Some(reason));
    }

    /// 终端删了：关掉 agy 里的会话 worker（会话本身留在 agy 里，历史里还能找回来）
    pub(super) async fn agy_forget(&self, session: Option<String>) {
        let Some(s) = session else { return };
        lock(&self.agy.sessions).remove(&s);
        agy_log::drop_log(&s);
        // 终端已经删了、不知道是哪个账号的进程：每个起着的都关一下（不是它的会回错，不管）
        let conns: Vec<Arc<AcpConn>> = self.agy.conns.lock().await.values().filter(|(c, _)| c.alive()).map(|(c, _)| c.clone()).collect();
        for c in conns {
            c.notify("session/cancel", json!({ "sessionId": s }));
            if let Err(e) = c.call("session/close", json!({ "sessionId": s })).await {
                tracing::debug!(error = ?e, "agy 会话没关上");
            }
        }
    }

    /// 给 agy 对话改名：agy 的 ACP 没有改名（`/rename` 发过去会当成一句话交给模型），照它终端里 `/rename` 的做法写
    /// `antigravity-cli/annotations/<对话号>.pbtxt`（这个会话的账号目录里；agy 每一轮读它、推 `session_info_update`），
    /// 再改 `conversation_summaries.db` 里的标题（以前的对话、会话列表马上就是新名字）
    pub(super) fn agy_rename(&self, id: &str, session: &str, name: &str) -> Result<(), LocalError> {
        if !agy_log::valid_session(session) {
            return Err(LocalError::invalid("session", "invalid"));
        }
        let cli = crate::agy_profiles::account_dir(&self.paths.home, &self.agy_profile(id).id).join("antigravity-cli");
        tokio::task::block_in_place(|| agy_write_title(&cli, session, name)).map_err(|e| {
            tracing::warn!(id, error = %e, "agy 对话的新名字没写进去");
            LocalError::new("CHAT_RENAME_FAILED").with("detail", e.to_string())
        })
    }
}

/// 写 agy 的对话标题（见 [`Chat::agy_rename`]）：annotations 里别的字段留着，只换 `title`；数据库里还没这条对话（新开还没说话）不算错
fn agy_write_title(cli: &std::path::Path, session: &str, name: &str) -> std::io::Result<()> {
    let dir = cli.join("annotations");
    std::fs::create_dir_all(&dir)?;
    let path = dir.join(format!("{session}.pbtxt"));
    let quoted: String = name.chars().flat_map(|c| match c {
        '"' => vec!['\\', '"'],
        '\\' => vec!['\\', '\\'],
        '\n' => vec!['\\', 'n'],
        c => vec![c],
    }).collect();
    let old = std::fs::read_to_string(&path).unwrap_or_default();
    let mut text = format!("title:\"{quoted}\"");
    for l in old.lines().filter(|l| !l.trim().is_empty() && !l.trim_start().starts_with("title:")) {
        text.push('\n');
        text.push_str(l);
    }
    let tmp = dir.join(format!(".{session}.pbtxt.tmp"));
    std::fs::write(&tmp, text)?;
    std::fs::rename(&tmp, &path)?;
    let db = cli.join("conversation_summaries.db");
    if db.exists() {
        let conn = rusqlite::Connection::open_with_flags(&db, rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX).map_err(std::io::Error::other)?;
        let _ = conn.busy_timeout(Duration::from_secs(3));
        conn.execute("UPDATE conversation_summaries SET title = ?1 WHERE conversation_id = ?2", rusqlite::params![name, session]).map_err(std::io::Error::other)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 改名写 annotations（别的字段留着、引号转义）和对话列表的数据库
    #[test]
    fn write_title_annotation_and_db() {
        let dir = tempfile::tempdir().unwrap();
        let cli = dir.path();
        let sid = "a97772d2-054a-4a1c-a514-cd7f340ed845";
        std::fs::create_dir_all(cli.join("annotations")).unwrap();
        std::fs::write(cli.join("annotations").join(format!("{sid}.pbtxt")), "title:\"Old\"\nstarred:true").unwrap();
        let db = rusqlite::Connection::open(cli.join("conversation_summaries.db")).unwrap();
        db.execute_batch("CREATE TABLE conversation_summaries (conversation_id text, title text NOT NULL DEFAULT '', PRIMARY KEY (conversation_id))").unwrap();
        db.execute("INSERT INTO conversation_summaries VALUES (?1, 'Old')", [sid]).unwrap();
        agy_write_title(cli, sid, "新名字 \"引号\" a\\b").unwrap();
        let ann = std::fs::read_to_string(cli.join("annotations").join(format!("{sid}.pbtxt"))).unwrap();
        assert_eq!(ann, "title:\"新名字 \\\"引号\\\" a\\\\b\"\nstarred:true");
        let t: String = db.query_row("SELECT title FROM conversation_summaries WHERE conversation_id = ?1", [sid], |r| r.get(0)).unwrap();
        assert_eq!(t, "新名字 \"引号\" a\\b");
        // 还没在数据库里的对话（新开、没说话）：只写 annotations
        agy_write_title(cli, "00000000-0000-0000-0000-000000000001", "x").unwrap();
        assert_eq!(std::fs::read_to_string(cli.join("annotations/00000000-0000-0000-0000-000000000001.pbtxt")).unwrap(), "title:\"x\"");
    }

    /// agy 1.5.20 真发来的 `ask_question` 表单
    #[test]
    fn ask_question_form() {
        let schema = json!({ "type": "object", "properties": {
            "q1": { "type": "string", "title": "What is your favorite color?", "oneOf": [{ "const": "1", "title": "(Recommended) Red" }, { "const": "2", "title": "Blue" }] },
            "q1_other": { "type": "string", "title": "Other", "description": "Optional free-form answer to: What is your favorite color?" },
            "q2": { "type": "array", "title": "Which fruits do you like?", "items": { "anyOf": [{ "const": "1", "title": "Apple" }, { "const": "2", "title": "Pear, ripe" }] } },
            "q2_other": { "type": "string", "title": "Other" },
        } });
        let v = form_questions(&schema).unwrap();
        let qs = v["questions"].as_array().unwrap();
        assert_eq!(qs.len(), 2);
        assert_eq!((qs[0]["question"].as_str(), qs[0]["multiSelect"].as_bool(), qs[0]["other"].as_bool()), (Some("What is your favorite color?"), Some(false), Some(true)));
        assert_eq!(qs[0]["options"][0]["label"], "(Recommended) Red");
        assert_eq!(qs[1]["multiSelect"], true);
        // 界面发数组（agy）
        let a = form_answers(&v, &json!({ "What is your favorite color?": ["Blue"], "Which fruits do you like?": ["Pear, ripe", "Mango"] }));
        assert_eq!(a, json!({ "q1": "2", "q2": ["2"], "q2_other": "Mango" }));
        // 看板上快捷回答发一句话；只填了自己的答案
        let a = form_answers(&v, &json!({ "What is your favorite color?": "Green", "Which fruits do you like?": "Pear, ripe" }));
        assert_eq!(a, json!({ "q1_other": "Green", "q2": ["2"] }));
        // 不是提问的表单
        assert!(form_questions(&json!({ "properties": { "name": { "type": "string" } } })).is_none());
    }

    fn ans(d: &str) -> PermissionAnswer {
        PermissionAnswer { id: 1, decision: d.into(), message: None, answers: None }
    }

    /// 真的 agy 走一遍（要装好并登录 agy）：`cargo test --bin looklook agy_end_to_end -- --ignored --nocapture`
    /// 新建会话、发消息拿到回复、审批（允许）后命令真的跑了、停止、重新加载后历史还在
    #[tokio::test(flavor = "multi_thread")]
    #[ignore]
    async fn agy_end_to_end() {
        use crate::instances::Instances;
        use crate::paths::Paths;
        use crate::store::Store;
        use std::time::Duration;
        let home = tempfile::tempdir().unwrap();
        let work = tempfile::tempdir().unwrap();
        let dir = work.path().canonicalize().unwrap();
        let paths = Paths::discover(Some(home.path().to_path_buf())).unwrap();
        let store = Arc::new(Store::memory().unwrap());
        let instances = Instances::new(store.clone(), paths.clone());
        let input = crate::instances::Input { name: Some("agy".into()), workdir: Some(dir.display().to_string()), launch: Some("agy".into()), ..Default::default() };
        let id = instances.create(input).await.unwrap().row.id;
        assert!(instances.opts(&id).chat_ui, "agy 默认是对话模式");
        let chat = Chat::new(store.clone(), paths.clone(), instances.clone());
        let snap = chat.snapshot(&id).await.unwrap();
        assert_eq!(snap["status"]["phase"], "idle", "{snap}");
        let wait_idle = |chat: Arc<Chat>, id: String| async move {
            for _ in 0..600 {
                let s = chat.snapshot(&id).await.unwrap();
                if s["status"]["phase"] == "idle" {
                    return s;
                }
                if s["status"]["pending"].is_object() {
                    return s;
                }
                tokio::time::sleep(Duration::from_millis(500)).await;
            }
            panic!("一直没停下来");
        };
        chat.input(&id, "Reply with exactly the word PONG and nothing else. Do not use any tools.", &[]).await.unwrap();
        tokio::time::sleep(Duration::from_millis(300)).await;
        let s = wait_idle(chat.clone(), id.clone()).await;
        let text = s["items"].to_string();
        assert!(text.contains("PONG"), "{text}");
        assert!(s["items"][0]["k"] == "user", "{}", s["items"]);
        println!("model={} context={}", s["status"]["model"], s["status"]["context"]);
        let models = chat.models(&id).await.unwrap();
        assert!(models["options"].as_array().unwrap().len() > 1, "{models}");
        // 审批：默认模式下跑命令要问
        chat.setting(&id, "mode", "default").await.unwrap();
        chat.input(&id, "Use your shell command tool to run exactly: echo agy-e2e > marker.txt   Then reply DONE.", &[]).await.unwrap();
        tokio::time::sleep(Duration::from_millis(300)).await;
        let mut answered = 0;
        loop {
            let s = wait_idle(chat.clone(), id.clone()).await;
            let p = &s["status"]["pending"];
            if p.is_object() {
                println!("pending: {p}");
                let pid = p["id"].as_u64().unwrap();
                chat.answer(&id, &PermissionAnswer { id: pid, decision: "allow".into(), message: None, answers: None }).unwrap();
                answered += 1;
                tokio::time::sleep(Duration::from_millis(500)).await;
                continue;
            }
            break;
        }
        assert!(answered >= 1, "默认模式下应该问过");
        assert_eq!(std::fs::read_to_string(dir.join("marker.txt")).unwrap().trim(), "agy-e2e");
        // 停止
        chat.input(&id, "Count from 1 to 400, one number per line. No tools.", &[]).await.unwrap();
        tokio::time::sleep(Duration::from_secs(4)).await;
        chat.interrupt(&id).await.unwrap();
        let s = wait_idle(chat.clone(), id.clone()).await;
        assert!(s["items"].as_array().unwrap().iter().any(|i| i["k"] == "interrupt"), "{}", s["items"]);
        // 进程重启后重新加载：历史重放回来
        let before = s["total"].as_u64().unwrap();
        chat.agy_live(&id).await.unwrap().0.kill();
        tokio::time::sleep(Duration::from_secs(1)).await;
        chat.relaunch(&id).await.unwrap();
        tokio::time::sleep(Duration::from_secs(2)).await;
        let s = chat.snapshot(&id).await.unwrap();
        let text = s["items"].to_string();
        assert!(text.contains("PONG") && text.contains("DONE"), "{text}");
        println!("条目 {before} → 重新加载后 {}", s["total"]);
        let session = Chat::agy_session(&chat.inst(&id)).unwrap();
        let conn = chat.agy_live(&id).await.unwrap().0;
        conn.call("session/close", json!({ "sessionId": session })).await.unwrap();
    }

    /// 假的 agy：打开、选设置、看模型/命令、/new 都不建会话，真发消息时才 `session/new`，之前选的模型/强度这时设上
    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread")]
    async fn agy_session_created_on_first_send() {
        use crate::instances::Instances;
        use crate::paths::Paths;
        use crate::store::Store;
        use std::os::unix::fs::PermissionsExt;
        let home = tempfile::tempdir().unwrap();
        let work = tempfile::tempdir().unwrap();
        let fake_dir = tempfile::tempdir().unwrap();
        let fake = fake_dir.path().join("agy");
        let calls = fake_dir.path().join("calls");
        std::fs::write(
            &fake,
            format!(
                r#"#!/usr/bin/env python3
import json, sys
n = 0
cfg = [{{"id": "model", "currentValue": "m-a", "options": [{{"value": "m-a", "name": "A"}}, {{"value": "m-b", "name": "B"}}]}},
       {{"id": "thought_level", "currentValue": "low", "options": [{{"value": "low"}}, {{"value": "high"}}]}}]
def out(v):
    sys.stdout.write(json.dumps(v) + "\n"); sys.stdout.flush()
for line in sys.stdin:
    m = json.loads(line)
    meth, mid, p = m.get("method"), m.get("id"), m.get("params") or {{}}
    if meth is None:
        continue
    with open({calls:?}, "a") as f:
        f.write(json.dumps({{"method": meth, "params": p}}) + "\n")
    if meth == "session/cancel":
        out({{"jsonrpc":"2.0", "id":held, "result":{{"stopReason":"cancelled"}}}})
        continue
    if mid is None:
        continue
    if meth == "initialize":
        out({{"jsonrpc": "2.0", "id": mid, "result": {{"protocolVersion": 1, "agentInfo": {{"version": "9.9.9"}}}}}})
    elif meth == "session/new":
        n += 1
        sid = "abcdef0%d-0000" % n
        # A missing active model must not inherit the draft selection.
        cfg[0]["currentValue"] = ""
        out({{"jsonrpc": "2.0", "method": "session/update", "params": {{"sessionId": sid, "update": {{"sessionUpdate": "available_commands_update", "availableCommands": [{{"name": "compact", "description": "c"}}]}}}}}})
        out({{"jsonrpc": "2.0", "id": mid, "result": {{"sessionId": sid, "configOptions": cfg}}}})
    elif meth == "session/set_config_option":
        if p["value"] == "gone":
            out({{"jsonrpc": "2.0", "id": mid, "error": {{"code": -32602, "message": "Unknown model ID: gone"}}}})
            continue
        if p["value"] == "gemini-pro-orchestrator-neon":
            cfg = cfg[:1]
        for c in cfg:
            if c["id"] == p["configId"] and p["value"] != "ignored":
                c["currentValue"] = p["value"]
        out({{"jsonrpc": "2.0", "id": mid, "result": {{"configOptions": cfg}}}})
    elif meth == "session/prompt":
        if p["prompt"][0].get("text") in ("hold", "pause-me"):
            held = mid
            continue
        if p["prompt"][0].get("text") == "rejected":
            out({{"jsonrpc":"2.0", "id":mid, "error":{{"code":-32603, "message":"steer failed"}}}})
            out({{"jsonrpc":"2.0", "id":held, "result":{{"stopReason":"end_turn"}}}})
            continue
        out({{"jsonrpc": "2.0", "method": "session/update", "params": {{"sessionId": p["sessionId"], "update": {{"sessionUpdate": "agent_message_chunk", "content": {{"type": "text", "text": "PONG"}}}}}}}})
        out({{"jsonrpc": "2.0", "id": mid, "result": {{"stopReason": "end_turn"}}}})
    else:
        out({{"jsonrpc": "2.0", "id": mid, "result": {{}}}})
"#
            ),
        )
        .unwrap();
        std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
        let paths = Paths::discover(Some(home.path().to_path_buf())).unwrap();
        let store = Arc::new(Store::memory().unwrap());
        let instances = Instances::new(store.clone(), paths.clone());
        let input = crate::instances::Input { name: Some("agy-lazy".into()), workdir: Some(work.path().display().to_string()), launch: Some("agy".into()), ..Default::default() };
        let id = instances.create(input).await.unwrap().row.id;
        let chat = Chat::new(store.clone(), paths.clone(), instances.clone());
        // 上一段对话留下的缓存（草稿页、命令菜单用）
        let profile_id = chat.agy_profile(&id).id;
        chat.agy_cache_config(&profile_id, &json!([{ "id": "model", "currentValue": "m-a", "options": [{ "value": "m-a" }, { "value": "m-b" }] }]));
        chat.agy_cache_commands(&[json!({ "name": "compact" })]);
        // 把假的 agy 接上
        let (tx, rx) = mpsc::unbounded_channel();
        let conn = AcpConn::start(&fake, None, &[], &[], fake_dir.path(), tx).await.unwrap();
        let gen = chat.agy.generation.fetch_add(1, Ordering::SeqCst) + 1;
        chat.agy.conns.lock().await.insert(profile_id.clone(), (conn.clone(), gen));
        tokio::spawn(chat.clone().agy_events(conn.clone(), rx, gen, profile_id));
        let news = || std::fs::read_to_string(&calls).unwrap_or_default().lines().filter(|l| l.contains("\"session/new\"")).count();

        let snap = chat.snapshot(&id).await.unwrap();
        assert_eq!(snap["status"]["phase"], "idle", "{snap}");
        chat.setting(&id, "model", "m-b").await.unwrap();
        chat.setting(&id, "effort", "high").await.unwrap();
        chat.setting(&id, "mode", "plan").await.unwrap();
        let models = chat.models(&id).await.unwrap();
        assert_eq!(models["model"], "m-b", "{models}");
        assert_eq!(models["options"].as_array().unwrap().len(), 2, "{models}");
        let cmds = chat.commands(&id).await.unwrap();
        assert!(cmds.to_string().contains("/compact"), "{cmds}");
        let fresh_res = chat.input(&id, "/new", &[]).await.unwrap();
        assert_eq!(fresh_res["fresh"], true, "{fresh_res}");
        chat.snapshot(&id).await.unwrap();
        assert_eq!(news(), 0, "没发消息不该建会话");
        assert!(Chat::agy_session(&chat.inst(&id)).is_none());

        // /new 放下了之前选的；重新选
        chat.setting(&id, "model", "m-b").await.unwrap();
        chat.setting(&id, "effort", "high").await.unwrap();
        // 老窗口已收到空草稿。让另一窗口的 GET 在首个 watch tick 之前读走首轮。
        let inst = chat.inst(&id);
        inst.watching.store(true, Ordering::SeqCst);
        let (mut events, viewer) = chat.subscribe(&id).unwrap();
        assert_eq!(chat.snapshot(&id).await.unwrap()["total"], 0);
        while let Ok(event) = events.try_recv() {
            assert!(matches!(event, super::super::Event::Status(_)), "空草稿不应触发补发");
        }
        chat.input(&id, "hi", &[]).await.unwrap();
        for _ in 0..100 {
            if lock(&inst.st).phase == Phase::Idle {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert_eq!(news(), 1);
        let session = Chat::agy_session(&chat.inst(&id)).unwrap();
        let log = std::fs::read_to_string(&calls).unwrap();
        assert!(log.contains("\"configId\": \"model\", \"value\": \"m-b\""), "{log}");
        assert!(log.contains("\"modeId\": \"plan\""), "{log}");
        let prompt_at = log.find("session/prompt").unwrap();
        assert!(log.find("\"value\": \"m-b\"").unwrap() < prompt_at, "模型要在第一轮前设上：{log}");
        let s = chat.snapshot(&id).await.unwrap();
        assert!(s["items"].to_string().contains("PONG"), "{s}");
        assert_eq!(s["status"]["model"], "m-b");
        assert!(log.find("thought_level").is_some_and(|pos| pos < prompt_at), "{log}");
        chat.poll(&inst).await;
        // 模拟 gateway 收到 Reset 后重新读取有上限的快照，不能递归触发 Reset。
        assert_eq!(chat.snapshot(&id).await.unwrap()["items"], s["items"]);
        let mut resets = 0;
        while let Ok(event) = events.try_recv() {
            if matches!(event, super::super::Event::Reset) { resets += 1; }
        }
        assert_eq!(resets, 1, "首轮不能只给抢先读到的窗口，也不能反复要求刷新");
        drop(viewer);
        inst.watching.store(false, Ordering::SeqCst);

        // 真实输入和取消路径：只在收到对应 cancelled 以后给出一次继续机会。
        assert!(s["status"]["stopped_turn"].is_null());
        chat.input(&id, "pause-me", &[]).await.unwrap();
        tokio::time::timeout(Duration::from_secs(5), async {
            while !std::fs::read_to_string(&calls).unwrap().contains("\"pause-me\"") {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        }).await.unwrap();
        let running = chat.snapshot(&id).await.unwrap();
        let key = running["status"]["stop_turn"].as_str().unwrap();
        assert!(chat.interrupt_turn(&id, Some("old-key")).await.is_err());
        assert!(chat.submit_with_id(&id, "continue", &[], false, false, None, Some(key)).await.is_err());
        chat.interrupt_turn(&id, Some(key)).await.unwrap();
        let wait_idle = || async {
            tokio::time::timeout(Duration::from_secs(5), async {
                while lock(&inst.st).phase != Phase::Idle {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            }).await.unwrap();
        };
        wait_idle().await;
        let stopped = chat.snapshot(&id).await.unwrap();
        assert_eq!(stopped["status"]["stopped_turn"], key);
        assert!(chat.submit_with_id(&id, "/new", &[], false, false, None, Some(key)).await.is_err());
        assert!(chat.submit_with_id(&id, "continue", &[], false, false, None, Some("other")).await.is_err());
        // A preflight rejection did not touch ACP: retrying the exact receipt
        // after the other window relinquishes the lock must send it once.
        let blocker = inst.continue_gate.read().await;
        let busy = chat.submit_with_id(&id, "continue", &[], false, false, None, Some(key)).await.unwrap_err();
        assert_eq!(busy.code, "CHAT_BUSY");
        drop(blocker);
        assert_eq!(chat.snapshot(&id).await.unwrap()["status"]["stopped_turn"], key);
        for _ in 0..2 {
            let r = chat.submit_with_id(&id, "continue", &[], false, false, None, Some(key)).await.unwrap();
            assert_eq!(r["delivered"], true);
        }
        wait_idle().await;
        assert!(chat.snapshot(&id).await.unwrap()["status"]["stopped_turn"].is_null());
        // Even if the HTTP response/receipt is lost, never send it again.
        lock(&inst.st).dedup = Default::default();
        assert!(chat.submit_with_id(&id, "continue", &[], false, false, None, Some(key)).await.is_err());
        assert_eq!(Chat::agy_session(&inst).as_ref(), Some(&session));
        let wire = std::fs::read_to_string(&calls).unwrap();
        for needle in ["\"pause-me\"", "\"session/cancel\"", "\"continue\""] {
            assert_eq!(wire.matches(needle).count(), 1, "{wire}");
        }

        // 插话被拒绝后必须能取回，不自动重发到下一轮。
        chat.input(&id, "hold", &[]).await.unwrap();
        // A second window woke after this same session started a new prompt.
        // Simulate its late engine dispatch (past the outer arm_stop check).
        assert!(chat.agy_cancel_scoped(&inst, Some(key)).await.is_err());
        assert!(!lock(&inst.st).agy.cancelling);
        assert_eq!(std::fs::read_to_string(&calls).unwrap().matches("\"session/cancel\"").count(), 1);
        for _ in 0..100 {
            if std::fs::read_to_string(&calls).unwrap().contains("\"hold\"") {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(std::fs::read_to_string(&calls).unwrap().contains("\"hold\""));
        let pdf = work.path().join("manual.pdf");
        std::fs::write(&pdf, b"pdf").unwrap();
        let files = [pdf.display().to_string()];
        let res = chat.input(&id, "rejected", &files).await.unwrap();
        assert_eq!(res["steered"], true);
        for _ in 0..100 {
            let s = chat.snapshot(&id).await.unwrap();
            if s["status"]["later"][0]["failed"] == true && s["status"]["phase"] == "idle" {
                break;
            }
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
        assert_eq!(chat.snapshot(&id).await.unwrap()["status"]["later"][0]["failed"], true);
        assert_eq!(chat.later_take(&id, 0).unwrap(), json!({"text":"rejected", "images":files}));

        // 再发不再建；/new 之后不说话也不建
        chat.input(&id, "again", &[]).await.unwrap();
        tokio::time::sleep(Duration::from_millis(300)).await;
        let fresh_res = chat.input(&id, "/new", &[]).await.unwrap();
        assert_eq!(fresh_res["fresh"], true, "{fresh_res}");
        assert_eq!(news(), 1);
        assert!(Chat::agy_session(&chat.inst(&id)).is_none());
        assert_eq!(chat.snapshot(&id).await.unwrap()["total"], 0, "/new 后不该还显示旧对话");
        // /resume 回到刚才那段
        chat.input(&id, &format!("/resume {session}"), &[]).await.unwrap();
        assert_eq!(Chat::agy_session(&chat.inst(&id)).as_deref(), Some(session.as_str()));
        assert_eq!(news(), 1);

        chat.input(&id, "/new", &[]).await.unwrap();
        chat.setting(&id, "model", "gone").await.unwrap();
        chat.setting(&id, "effort", "high").await.unwrap();
        let before = std::fs::read_to_string(&calls).unwrap().len();
        assert!(chat.input(&id, "retry me", &[]).await.is_err());
        let log = std::fs::read_to_string(&calls).unwrap();
        let failed = &log[before..];
        assert!(failed.contains("gone"), "{failed}");
        let (agent, profile, base) = chat.memory_scope_of(&id).unwrap();
        let last = super::super::model_memory::get(&store, agent, &profile, &base).unwrap();
        assert_eq!(last.model.as_deref(), Some("m-b"));
        assert!(!failed.contains("thought_level") && !failed.contains("session/prompt"), "{failed}");
        assert!(Chat::agy_session(&chat.inst(&id)).is_none());
        chat.setting(&id, "model", "gemini-pro-orchestrator-neon").await.unwrap();
        assert!(lock(&inst.st).agy.pre.effort.is_none());
        // 旧客户端仍可能补发新模型没有的强度。重试必须能发出原消息。
        chat.setting(&id, "effort", "high").await.unwrap();
        chat.input(&id, "retry me", &[]).await.unwrap();
        assert_eq!(news(), 3);
        for _ in 0..100 {
            if lock(&inst.st).phase == Phase::Idle {
                break;
            }
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
        let retry = std::fs::read_to_string(&calls).unwrap();
        assert_eq!(retry[before..].matches("session/prompt").count(), 1, "{retry}");
        assert!(!retry[before..].contains("thought_level"), "{retry}");
        let last = super::super::model_memory::get(&store, agent, &profile, &base).unwrap();
        assert_eq!(last.model.as_deref(), Some("gemini-pro-orchestrator-neon"));
        assert_eq!(last.effort, None);
        assert!(chat.setting(&id, "model", "ignored").await.is_err());
        assert_eq!(super::super::model_memory::get(&store, agent, &profile, &base).unwrap().model, last.model);
        conn.kill();
    }

    #[test]
    fn permission_answers() {
        let opts = json!([{ "optionId": "allow", "kind": "allow_once" }, { "optionId": "always", "kind": "allow_always" }, { "optionId": "deny", "kind": "reject_once" }]);
        assert_eq!(decision(&opts, &ans("allow")).unwrap()["outcome"]["optionId"], "allow");
        assert_eq!(decision(&opts, &ans("allow_session")).unwrap()["outcome"]["optionId"], "always");
        assert_eq!(decision(&opts, &ans("deny")).unwrap()["outcome"]["optionId"], "deny");
        assert!(decision(&opts, &ans("answer")).is_err());
        // agy 1.5 只给 allow / deny：本会话都允许退回允许一次
        let two = json!([{ "optionId": "allow", "kind": "allow_once" }, { "optionId": "deny", "kind": "reject_once" }]);
        assert_eq!(decision(&two, &ans("allow_session")).unwrap()["outcome"]["optionId"], "allow");
        assert_eq!(decision(&json!([]), &ans("allow")).unwrap()["outcome"]["outcome"], "cancelled");
    }

    #[test]
    fn modes_map_both_ways() {
        for m in ["default", "acceptEdits", "plan", "auto"] {
            assert_eq!(looklook_mode(acp_mode_for(m, true).unwrap()), Some(m));
        }
        assert_eq!(acp_mode_for("bypassPermissions", true), Some("accept-edits"));
        assert_eq!(acp_mode_for("auto", false), Some("accept-edits"));
        assert_eq!(acp_mode_for("bypassPermissions", false), Some("accept-edits"));
        assert_eq!(acp_mode_for("default", false), Some("default"));
        // agy 报回来的不盖掉看看记着的那一档
        assert!(keep_mode("acceptEdits", Some("bypassPermissions"), true));
        assert!(keep_mode("acceptEdits", Some("auto"), false));
        assert!(keep_mode("acceptEdits", Some("bypassPermissions"), false));
        assert!(!keep_mode("acceptEdits", Some("auto"), true));
        assert!(!keep_mode("default", Some("auto"), false));
        assert!(!keep_mode("auto", None, true));
        assert_eq!(acp_mode("dontAsk"), None);
    }

    #[test]
    fn acp_efforts_follow_each_model_and_live_updates() {
        let mut reply = json!({
            "models": {"availableModels": [
                {"modelId":"neon-high"}, {"modelId":"neon-xhigh"}, {"modelId":"carbon-high"}, {"modelId":"carbon-low"},
                {"modelId":"gemini-pro-orchestrator"}, {"modelId":"gemini-pro-orchestrator-neon"}
            ]},
            "configOptions": [
                {"id":"model","currentValue":"neon","options":[
                    {"value":"neon"}, {"value":"carbon"}, {"value":"gemini-pro-orchestrator"}, {"value":"gemini-pro-orchestrator-neon"}, {"value":"new"}
                ]},
                {"id":"thought_level","options":[{"value":"high"},{"value":"xhigh"}]}
            ]
        });
        let config = session_config(&reply, None).unwrap();
        let opts = model_options(&config);
        assert_eq!(opts.len(), 5);
        assert_eq!(opts[0]["efforts"], json!(["high","xhigh"]));
        assert_eq!(opts[1]["efforts"], json!(["low","high"]));
        assert!(opts[2..].iter().all(|o| o["efforts"] == json!([])));
        reply.as_object_mut().unwrap().remove("models");
        reply["configOptions"][0]["currentValue"] = json!("gemini-pro-orchestrator");
        reply["configOptions"].as_array_mut().unwrap().pop();
        let switched = session_config(&reply, Some(&config)).unwrap();
        let opts = model_options(&switched);
        assert_eq!(opts[0]["efforts"], json!(["high","xhigh"]));
        assert_eq!(opts[2]["efforts"], json!([]));
        // Google 后续开放强度时，当前会话的配置直接生效。
        reply["configOptions"].as_array_mut().unwrap().push(json!({"id":"thought_level","options":[{"value":"medium"}]}));
        assert_eq!(model_options(&session_config(&reply, Some(&switched)).unwrap())[2]["efforts"], json!(["medium"]));
    }

    #[test]
    fn config_to_models() {
        let config = json!([
            { "id": "model", "currentValue": "gemini-4-neon", "options": [{ "value": "gemini-4-neon", "name": "Gemini 4 Neon" }, { "value": "claude-opus-5-5", "name": "Claude Opus 5.5" }] },
            { "id": "thought_level", "currentValue": "high", "options": [{ "value": "low" }, { "value": "high" }] },
            { "id": "mode", "currentValue": "plan", "options": [] }
        ]);
        let m = model_options(&config);
        assert_eq!(m.len(), 2);
        assert_eq!((m[0]["value"].as_str(), m[0]["default"].as_bool()), (Some("gemini-4-neon"), Some(true)));
        assert_eq!(m[0]["efforts"], json!(["low", "high"]));
        assert_eq!(m[1]["efforts"], json!([]));
        let mut st = super::super::State::default();
        Chat::agy_config(&mut st, config.clone());
        assert_eq!((st.model.as_deref(), st.effort.as_deref(), st.mode.as_deref()), (Some("gemini-4-neon"), Some("high"), Some("plan")));
        // 全部权限在 agy 那边是 accept-edits（不开它的沙箱）：agy 报 accept-edits 不盖掉
        st.mode = Some("bypassPermissions".into());
        let edits = json!([{ "id": "mode", "currentValue": "accept-edits" }]);
        Chat::agy_config(&mut st, edits);
        assert_eq!(st.mode.as_deref(), Some("bypassPermissions"));
        // 报的是别的档（有人在 agy 里改了）就跟着改
        Chat::agy_config(&mut st, json!([{ "id": "mode", "currentValue": "default" }]));
        assert_eq!(st.mode.as_deref(), Some("default"));
    }

    #[test]
    fn prompt_with_text_and_images() {
        let dir = tempfile::tempdir().unwrap();
        let png = dir.path().join("a.png");
        std::fs::write(&png, b"\x89PNG").unwrap();
        let (c, imgs) = prompt_content_with_images("look", &[png.display().to_string()]).unwrap();
        assert_eq!(c[0], json!({ "type": "text", "text": "look" }));
        assert_eq!((c[1]["type"].as_str(), c[1]["mimeType"].as_str()), (Some("image"), Some("image/png")));
        assert_eq!(imgs, vec![("image/png", b"\x89PNG".to_vec())]);
        assert!(prompt_content("x", &[dir.path().join("a.bmp").display().to_string()]).is_err());
        assert_eq!(prompt_content("", &[]).unwrap(), json!([{ "type": "text", "text": "" }]));
    }

    #[test]
    fn prompt_with_audio_video_and_pdf_uses_acp_media_blocks() {
        let dir = tempfile::tempdir().unwrap();
        let audio = dir.path().join("voice.mp3");
        let video = dir.path().join("demo.mp4");
        let pdf = dir.path().join("spec.pdf");
        std::fs::write(&audio, b"audio").unwrap();
        std::fs::write(&video, b"video").unwrap();
        std::fs::write(&pdf, b"pdf").unwrap();
        let paths = [audio.display().to_string(), video.display().to_string(), pdf.display().to_string()];
        let (c, imgs) = prompt_content_with_images("review", &paths).unwrap();
        assert_eq!(imgs.len(), 0);
        assert_eq!(c[0], json!({ "type": "text", "text": "review" }));
        assert_eq!(c[1]["type"], "audio");
        assert_eq!(c[1]["mimeType"], "audio/mpeg");
        assert_eq!(c[2]["type"], "resource");
        assert_eq!(c[2]["resource"]["mimeType"], "video/mp4");
        assert_eq!(c[3]["resource"]["mimeType"], "application/pdf");
        assert!(c[2]["resource"]["blob"].as_str().is_some());
    }

    #[test]
    fn grouped_model_options_and_validation() {
        let config = json!([
            {
                "id": "model",
                "currentValue": "auto-group",
                "options": [
                    {
                        "value": "auto-group",
                        "name": "Auto (Best)",
                        "description": "Picks best model",
                        "isGroup": true,
                        "models": ["gemini-4-neon", "claude-opus-5-5"]
                    },
                    {
                        "group": "google",
                        "name": "Google Gemini",
                        "value": "google/auto",
                        "description": "Any Gemini model",
                        "options": [
                            { "value": "gemini-4-neon", "name": "Gemini 4 Neon", "description": "Fast" },
                            { "value": "gemini-4-pro (preview)", "name": "Gemini 4 Pro" }
                        ]
                    },
                    {
                        "group": "anthropic",
                        "name": "Anthropic Claude",
                        "options": [
                            { "value": "claude-opus-5-5", "name": "Claude Opus 5.5" }
                        ]
                    }
                ]
            },
            {
                "id": "thought_level",
                "currentValue": "high",
                "options": [
                    { "group": "std", "name": "Standard", "options": [{ "value": "low" }, { "value": "high" }] }
                ]
            }
        ]);
        let opts = model_options(&config);
        assert_eq!(opts.len(), 5);
        // 单独的 group 选项
        assert_eq!(opts[0]["value"], "auto-group");
        assert_eq!(opts[0]["is_group"], true);
        assert_eq!(opts[0]["default"], true);
        assert_eq!(opts[0]["models"], json!(["gemini-4-neon", "claude-opus-5-5"]));
        assert_eq!(opts[0]["efforts"], json!(["low", "high"]));
        // 带可选 value 的分组自身
        assert_eq!(opts[1]["value"], "google/auto");
        assert_eq!(opts[1]["is_group"], true);
        assert_eq!(opts[1]["group"], "google");
        assert_eq!(opts[1]["group_name"], "Google Gemini");
        assert_eq!(opts[1]["models"], json!(["gemini-4-neon", "gemini-4-pro (preview)"]));
        // 分组下的子选项
        assert_eq!(opts[2]["value"], "gemini-4-neon");
        assert_eq!(opts[2]["group"], "google");
        assert_eq!(opts[2]["group_name"], "Google Gemini");
        assert!(opts[2].get("is_group").is_none());
        assert_eq!(opts[3]["value"], "gemini-4-pro (preview)");
        // 不带 value 的纯分组只展开子选项
        assert_eq!(opts[4]["value"], "claude-opus-5-5");
        assert_eq!(opts[4]["group"], "anthropic");
        assert_eq!(opts[4]["group_name"], "Anthropic Claude");

        // 放宽后的值校验
        assert!(valid_setting_value("google/gemini-4 (preview)+v2"));
        assert!(valid_setting_value("claude-opus-5-5"));
        assert!(!valid_setting_value(""));
        assert!(!valid_setting_value("bad\nmodel"));
        assert!(!valid_setting_value(&"a".repeat(129)));
    }

    #[test]
    fn recovers_usage_from_brain_transcript() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("transcript.jsonl");
        let lines = [
            json!({ "type": "USER_MESSAGE", "text": "hi" }).to_string(),
            json!({ "type": "PLANNER_RESPONSE", "input_tokens": 1200, "cache_read_tokens": 300, "output_tokens": 450 }).to_string(),
            "not json".to_string(),
            json!({ "type": "PLANNER_RESPONSE", "input_tokens": 800, "cache_read_tokens": 500, "output_tokens": 150, "thought_tokens": 50 }).to_string(),
        ];
        std::fs::write(&file, lines.join("\n")).unwrap();
        let u = transcript_usage_from(&file);
        assert_eq!(u, Usage { input: 2000, output: 650, cache_read: 800, cache_write: 0 });
        assert!(transcript_usage_from(&dir.path().join("missing.jsonl")).is_zero());
    }

    #[tokio::test]
    async fn agy_later_take_and_usage_version_and_cache() {
        use crate::instances::Instances;
        use crate::paths::Paths;
        use crate::store::Store;
        let home = tempfile::tempdir().unwrap();
        let work = tempfile::tempdir().unwrap();
        let paths = Paths::discover(Some(home.path().to_path_buf())).unwrap();
        let store = Arc::new(Store::memory().unwrap());
        let instances = Instances::new(store.clone(), paths.clone());
        let input = crate::instances::Input { name: Some("agy-u".into()), workdir: Some(work.path().display().to_string()), launch: Some("agy".into()), ..Default::default() };
        let id = instances.create(input).await.unwrap().row.id;
        let chat = Chat::new(store.clone(), paths.clone(), instances.clone());

        // 排队取回 & status_of 暴露在 later
        {
            let inst = chat.inst(&id);
            let mut st = lock(&inst.st);
            st.version = Some("1.9.0".into());
            st.agy.usage = Usage { input: 100, output: 50, cache_read: 20, cache_write: 10 };
            st.agy.queued.push(("first".into(), vec!["/tmp/a.png".into()]));
            st.agy.queued.push(("second".into(), vec![]));
            let status = Chat::status_of(&inst, &st);
            assert_eq!(status["caps"]["live_settings"], true);
            assert_eq!(status["caps"]["user_images"], true);
            assert_eq!(status["later"], json!([{ "text": "first", "images": 1 }, { "text": "second", "images": 0 }]));
        }
        {
            let inst = chat.inst(&id);
            let mut st = lock(&inst.st);
            st.agy.failed.push(("retry".into(), vec!["/tmp/test.pdf".into()]));
            assert_eq!(Chat::status_of(&inst, &st)["later"][2]["failed"], true);
        }
        assert_eq!(chat.later_take(&id, 2).unwrap(), json!({"text":"retry", "images":["/tmp/test.pdf"]}));
        let taken = chat.later_take(&id, 0).unwrap();
        assert_eq!(taken, json!({ "text": "first", "images": ["/tmp/a.png"] }));
        assert!(chat.later_take(&id, 5).is_err());

        // usage 返回 version 和 installed 字段
        let u = chat.agy_usage(&id);
        assert_eq!(u["version"], "1.9.0");
        assert!(u.get("installed").is_some());
        assert_eq!(u["totals"], json!({ "input": 110, "cache_read": 20, "output": 50 }));

        // 缓存 configOptions 供 draft_models / draft_remember 使用（按账号隔离，互不串号）
        let cfg_official = json!([{ "id": "model", "currentValue": "gemini-4-neon", "options": [{ "value": "gemini-4-neon", "name": "Gemini 4" }, { "value": "claude-opus-5-5", "name": "Opus" }] }]);
        let cfg_alt = json!([{ "id": "model", "currentValue": "gemini-3-flash", "options": [{ "value": "gemini-3-flash", "name": "Flash" }] }]);
        let alt = crate::agy_profiles::add(&store, &paths.home, Some("Alt")).unwrap();
        chat.agy_cache_config(crate::agy_profiles::OFFICIAL, &cfg_official);
        chat.agy_cache_config(&alt.id, &cfg_alt);
        assert_eq!(chat.agy_cached_config(crate::agy_profiles::OFFICIAL), cfg_official);
        assert_eq!(chat.agy_cached_config(&alt.id), cfg_alt);
        assert!(chat.agy_cached_config("nonexistent").is_null());
        // 过期快照只可预览，不能阻止重新探测
        lock(&chat.agy.last_configs).get_mut(&alt.id).unwrap().0 = Instant::now() - Duration::from_secs(301);
        assert!(chat.agy_recent_config(&alt.id).is_none());
        assert_eq!(chat.agy_cached_config(&alt.id), cfg_alt);
        // 清理账号缓存只影响被删账号
        chat.agy_drop_profile(&alt.id).await;
        assert!(chat.agy_cached_config(&alt.id).is_null());
        assert_eq!(chat.agy_cached_config(crate::agy_profiles::OFFICIAL), cfg_official);
        // 未登录的新账号草稿页不会误用主账号缓存，也不会错误拉起进程
        let unlogged = crate::agy_profiles::add(&store, &paths.home, Some("Unlogged")).unwrap();
        assert!(chat.agy_draft_config(&unlogged).await.is_null());
        let official = crate::agy_profiles::get(&store, crate::agy_profiles::OFFICIAL).unwrap();
        assert_eq!(chat.agy_draft_config(&official).await, cfg_official);
        chat.draft_remember("agy", "", Some("claude-opus-5-5"), Some("high")).unwrap();
        let (agent, profile, base) = chat.memory_scope_of(&id).unwrap();
        assert_eq!((agent, profile.as_str()), ("agy", crate::agy_profiles::OFFICIAL));
        let mem = super::super::model_memory::get(&store, agent, &profile, &base).unwrap();
        assert_eq!((mem.model.as_deref(), mem.effort.as_deref()), (Some("claude-opus-5-5"), Some("high")));
    }

    /// 假的 `agy acp`：第一轮停一秒后回 agy 1.5.18 额度用完的那句（当成回复、这一轮照常结束），之后每轮回 Done.；收到的请求记在旁边的 requests
    #[cfg(unix)]
    const FAKE_AGY: &str = r#"#!/bin/sh
dir=$(dirname "$0")
sid=0a9e1c0d-0000-4000-8000-000000000001
n=0
while IFS= read -r line; do
  printf '%s\n' "$line" >> "$dir/requests"
  id=$(printf '%s' "$line" | sed -n 's/^{"jsonrpc":"2.0","id":\([0-9]*\),"method":"\([^"]*\)".*/\1/p')
  m=$(printf '%s' "$line" | sed -n 's/^{"jsonrpc":"2.0","id":\([0-9]*\),"method":"\([^"]*\)".*/\2/p')
  [ -n "$id" ] || continue
  case "$m" in
  initialize) printf '%s\n' '{"jsonrpc":"2.0","id":'"$id"',"result":{"protocolVersion":1,"agentInfo":{"name":"agy","version":"9.9.9"}}}' ;;
  session/new) printf '%s\n' '{"jsonrpc":"2.0","id":'"$id"',"result":{"sessionId":"'"$sid"'","configOptions":[{"id":"model","currentValue":"fake"}]}}' ;;
  session/prompt)
    n=$((n + 1))
    if [ "$n" = 1 ]; then
      sleep 1
      text='\n⚠ Individual quota reached. Please upgrade your subscription to increase your limits. Resets in 58m39s.\n'
    else
      text='Done.'
    fi
    printf '%s\n' '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"'"$sid"'","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"'"$text"'"}}}}'
    printf '%s\n' '{"jsonrpc":"2.0","id":'"$id"',"result":{"stopReason":"end_turn","usage":{"inputTokens":1,"outputTokens":1}}}' ;;
  *) printf '%s\n' '{"jsonrpc":"2.0","id":'"$id"',"result":{}}' ;;
  esac
done
"#;

    /// agy 额度用完（不是报错，是这一轮最后一段回复）：排着的留着，按说的重置时间等，记进数据库；到点发 continue，做完再发排着的
    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread")]
    async fn quota_reply_requires_explicit_recovery() {
        use crate::instances::Instances;
        use crate::paths::Paths;
        use crate::store::Store;
        use std::os::unix::fs::PermissionsExt;
        let home = tempfile::tempdir().unwrap();
        let work = tempfile::tempdir().unwrap();
        let fake_dir = tempfile::tempdir().unwrap();
        let fake = fake_dir.path().join("agy");
        std::fs::write(&fake, FAKE_AGY).unwrap();
        std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
        let paths = Paths::discover(Some(home.path().to_path_buf())).unwrap();
        let store = Arc::new(Store::memory().unwrap());
        let instances = Instances::new(store.clone(), paths.clone());
        let input = crate::instances::Input { name: Some("agy-q".into()), workdir: Some(work.path().display().to_string()), launch: Some("agy".into()), ..Default::default() };
        let id = instances.create(input).await.unwrap().row.id;
        let chat = Chat::new(store.clone(), paths.clone(), instances.clone());
        // 这个会话的账号用假的 agy acp
        let (tx, rx) = mpsc::unbounded_channel();
        let conn = AcpConn::start(&fake, None, &[], &[], fake_dir.path(), tx).await.unwrap();
        let gen = chat.agy.generation.fetch_add(1, Ordering::SeqCst) + 1;
        let profile_id = chat.agy_profile(&id).id;
        chat.agy.conns.lock().await.insert(profile_id.clone(), (conn.clone(), gen));
        tokio::spawn(chat.clone().agy_events(conn.clone(), rx, gen, profile_id));
        let prompts = || {
            let text = std::fs::read_to_string(fake_dir.path().join("requests")).unwrap_or_default();
            text.lines().filter_map(|l| serde_json::from_str::<Value>(l).ok()).filter(|v| v["method"] == "session/prompt").map(|v| v["params"]["prompt"][0]["text"].as_str().unwrap_or("").to_string()).collect::<Vec<_>>()
        };
        let status = |chat: &Arc<Chat>| {
            let inst = chat.inst(&id);
            let st = lock(&inst.st);
            Chat::status_of(&inst, &st)
        };

        chat.input(&id, "fix the bug", &[]).await.unwrap();
        // ACP 1.5.29 steers a running turn immediately. This quota test is
        // specifically about preserving a queued message while the quota
        // response is processed, so seed the fallback queue directly.
        {
            let inst = chat.inst(&id);
            let mut st = lock(&inst.st);
            st.agy.queued.push(("then add tests".into(), vec![]));
            Chat::emit_status(&inst, &st);
        }
        let before = crate::util::system_ms();
        let mut s = status(&chat);
        for _ in 0..100 {
            if s["phase"] == "idle" && !s["limit"].is_null() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
            s = status(&chat);
        }
        let after = crate::util::system_ms();
        assert_eq!(s["phase"], "idle", "{s}");
        let at = s["limit"]["resume_at"].as_i64().unwrap_or_else(|| panic!("额度用完后应该在等重置：{s}"));
        let wait_ms = (58 * 60 + 39) * 1000 + super::super::claude_chat::LIMIT_SLACK_MS;
        assert!(at >= before - 2000 + wait_ms && at <= after + wait_ms, "按报错里说的 58m39s 再多等一分钟：{at} vs {before}..{after}");
        assert_eq!(s["limit"]["guess"], false);
        assert_eq!(s["agy_quota"]["from"]["id"], chat.agy_profile(&id).id, "{s}");
        assert_eq!(s["later"], json!([{ "text": "then add tests", "images": 0 }]), "额度用完时排着的不发");
        assert_eq!(prompts(), ["fix the bug"]);
        assert_eq!(store.get::<Value>(&limit_key(&id)).unwrap(), Some(json!({ "at": at, "guess": false })), "记进数据库，重启后接着等");
        assert_eq!(chat.brief(&id).unwrap()["board"], "working", "会话列表上算在干活（等着自动继续）");
        assert_eq!(chat.brief(&id).unwrap()["limit"]["authorized"], true);
        assert!(chat.brief(&id).unwrap()["limit"]["operation"].as_str().is_some());
        // 没到点：不发
        chat.recovery_tick(&chat.inst(&id));
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert_eq!(prompts(), ["fix the bug"]);
        // 取消 = 不自动继续
        chat.agy_interrupt(&id).await.unwrap();
        assert!(chat.brief(&id).unwrap()["limit"].is_null());
        assert_eq!(store.get::<Value>(&limit_key(&id)).unwrap(), None);
        conn.kill();
    }

    /// 报错里没说什么时候重置：看账号的额度，再不知道就猜（接连用完每次多等一些）；停止 = 不自动继续；客户端重启后接着等
    #[tokio::test(flavor = "multi_thread")]
    async fn quota_wait_without_reset_time() {
        use super::super::claude_chat::{LIMIT_RETRY_MS, LIMIT_SLACK_MS};
        use crate::instances::Instances;
        use crate::paths::Paths;
        use crate::store::Store;
        let home = tempfile::tempdir().unwrap();
        let work = tempfile::tempdir().unwrap();
        let paths = Paths::discover(Some(home.path().to_path_buf())).unwrap();
        let store = Arc::new(Store::memory().unwrap());
        let instances = Instances::new(store.clone(), paths.clone());
        let input = crate::instances::Input { name: Some("agy-w".into()), workdir: Some(work.path().display().to_string()), launch: Some("agy".into()), ..Default::default() };
        let id = instances.create(input).await.unwrap().row.id;
        let chat = Chat::new(store.clone(), paths.clone(), instances.clone());
        let inst = chat.inst(&id);
        let out = |st: &mut super::super::State| {
            st.phase = Phase::Idle;
            st.agy.quota_out = Some(json!({ "from": { "id": "p" }, "to": null, "auto": false }));
        };
        // 额度里 Gemini 的 5 小时窗口用完了：等它重置
        let reset = crate::util::system_ms() + 2 * 3600 * 1000;
        let iso = time::OffsetDateTime::from_unix_timestamp(reset / 1000).unwrap().format(&time::format_description::well_known::Rfc3339).unwrap();
        crate::agy_profiles::quota_put_for_test("limit-wait-a", vec![json!({ "group": "Gemini", "window": "5h", "remaining": 0.0, "resets_at": iso }), json!({ "group": "Gemini", "window": "weekly", "remaining": 50.0, "resets_at": "2099-01-01T00:00:00Z" })]);
        out(&mut lock(&inst.st));
        chat.clone().agy_limit_wait(inst.clone(), "limit-wait-a".into(), true).await;
        assert_eq!(lock(&inst.st).agy.limit_resume, Some(reset / 1000 * 1000 + LIMIT_SLACK_MS));
        assert!(!lock(&inst.st).agy.limit_guess);
        // 停止 = 不自动继续
        chat.agy_interrupt(&id).await.unwrap();
        assert_eq!(lock(&inst.st).agy.limit_resume, None);
        assert_eq!(store.get::<Value>(&limit_key(&id)).unwrap(), None);

        // 额度也查不到：猜 10 分钟；接连用完时就算说了很快重置也至少等下一档
        lock(&inst.st).agy.limit_tries = 0;
        let now = crate::util::system_ms();
        chat.clone().agy_limit_wait(inst.clone(), "limit-wait-none".into(), true).await;
        let (at, guess) = {
            let st = lock(&inst.st);
            (st.agy.limit_resume.unwrap(), st.agy.limit_guess)
        };
        assert!(guess && at >= now + LIMIT_RETRY_MS[0] && at <= crate::util::system_ms() + LIMIT_RETRY_MS[0], "{at} vs {now}");
        {
            let mut st = lock(&inst.st);
            chat.agy_limit_set(&inst, &mut st, None);
            let now = crate::util::system_ms();
            chat.agy_limit_arm(&inst, &mut st, Some(now + 5_000), now);
            assert_eq!(st.agy.limit_resume, Some(now + LIMIT_RETRY_MS[1]), "接连第二次用完");
            assert!(!st.agy.limit_guess);
        }
        // 已经有人接手了（发了消息、开了新对话）：查完额度不再等
        chat.agy_limit_set(&inst, &mut lock(&inst.st), None);
        lock(&inst.st).agy.quota_out = None;
        chat.clone().agy_limit_wait(inst.clone(), "limit-wait-a".into(), true).await;
        assert_eq!(lock(&inst.st).agy.limit_resume, None);

        // 客户端重启：数据库里记着的接着等，卡片上显示用完的是哪个账号（会话用 termd：哪台机器上都算持久终端、对话模式）
        let opts = |o: crate::instances::Opts| store.set(&format!("instance_opts.{id}"), &o).unwrap();
        opts(crate::instances::Opts { termd: true, ..instances.opts(&id) });
        assert!(instances.agy_acp_mode(&store.instance(&id).unwrap().unwrap()));
        let at = crate::util::system_ms() + 600_000;
        store.set(&limit_key(&id), &json!({ "at": at, "guess": true })).unwrap();
        let chat2 = Chat::new(store.clone(), paths.clone(), instances.clone());
        chat2.agy_limit_restore();
        {
            let inst2 = chat2.inst(&id);
            let st = lock(&inst2.st);
            assert_eq!((st.agy.limit_resume, st.agy.limit_guess), (Some(at), true));
            assert_eq!(st.agy.quota_out.as_ref().unwrap()["from"]["id"], chat2.agy_profile(&id).id);
            let s = Chat::status_of(&inst2, &st);
            assert_eq!(s["limit"]["resume_at"], at);
            assert_eq!(s["limit"]["guess"], true);
        }
        // 删掉会话：记着的也删
        chat2.forget(&id);
        assert_eq!(store.get::<Value>(&limit_key(&id)).unwrap(), None);
        // 改成终端里的 agy 了（不是对话模式）：不接着等，记着的删掉
        opts(crate::instances::Opts { chat_ui: false, ..instances.opts(&id) });
        store.set(&limit_key(&id), &json!({ "at": at, "guess": true })).unwrap();
        let chat3 = Chat::new(store.clone(), paths.clone(), instances.clone());
        chat3.agy_limit_restore();
        assert_eq!(lock(&chat3.inst(&id).st).agy.limit_resume, None);
        assert_eq!(store.get::<Value>(&limit_key(&id)).unwrap(), None);
    }

    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread")]
    async fn agy_retire_conn_waits_for_busy_generation() {
        use std::os::unix::fs::PermissionsExt;
        use crate::instances::Instances;
        use crate::paths::Paths;
        use crate::store::Store;

        let home = tempfile::tempdir().unwrap();
        let work = tempfile::tempdir().unwrap();
        let paths = Paths::discover(Some(home.path().to_path_buf())).unwrap();
        let store = Arc::new(Store::memory().unwrap());
        let instances = Instances::new(store.clone(), paths.clone());
        let input = crate::instances::Input {
            name: Some("agy".into()),
            workdir: Some(work.path().display().to_string()),
            launch: Some("agy".into()),
            ..Default::default()
        };
        let id = instances.create(input).await.unwrap().row.id;
        let chat = Chat::new(store.clone(), paths.clone(), instances.clone());

        let fake_dir = tempfile::tempdir().unwrap();
        let fake = fake_dir.path().join("agy");
        std::fs::write(
            &fake,
            "#!/bin/sh\nread line\necho '{\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{\"protocolVersion\":1,\"agentInfo\":{\"name\":\"x\",\"version\":\"1.5.29\"}}}'\nsleep 30\n",
        )
        .unwrap();
        std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();

        // 空闲的旧进程应立刻被关掉
        let (tx1, _rx1) = mpsc::unbounded_channel();
        let idle_conn = AcpConn::start(&fake, None, &[], &[], fake_dir.path(), tx1).await.unwrap();
        assert!(idle_conn.alive());
        chat.agy_retire_conn(idle_conn.clone(), 1);
        assert!(!idle_conn.alive(), "空闲的旧 agy acp 应立刻关闭");

        // 有会话正在跑的旧进程不能立刻杀掉，等会话空闲后才关闭
        let (tx2, _rx2) = mpsc::unbounded_channel();
        let busy_conn = AcpConn::start(&fake, None, &[], &[], fake_dir.path(), tx2).await.unwrap();
        let inst = chat.inst(&id);
        let sid = "11111111-1111-1111-1111-111111111111";
        lock(&chat.agy.sessions).insert(sid.to_string(), id.clone());
        {
            let mut st = lock(&inst.st);
            st.agy.generation = 2;
            st.phase = Phase::Running;
        }
        assert!(chat.agy_gen_busy(2));
        chat.agy_retire_conn(busy_conn.clone(), 2);
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(busy_conn.alive(), "还有会话在跑时不能强杀旧 agy acp");

        // 会话结束后，后台清理任务应关闭旧进程
        lock(&inst.st).phase = Phase::Idle;
        for _ in 0..40 {
            if !busy_conn.alive() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        assert!(!busy_conn.alive(), "旧 agy acp 上的会话空闲后应自动关闭");
    }

    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread")]
    async fn agy_steering_handover_keeps_turn_running_until_steered_finishes() {
        use std::os::unix::fs::PermissionsExt;
        use crate::instances::Instances;
        use crate::paths::Paths;
        use crate::store::Store;

        let home = tempfile::tempdir().unwrap();
        let work = tempfile::tempdir().unwrap();
        let fake_dir = tempfile::tempdir().unwrap();
        let fake = fake_dir.path().join("agy");
        let calls = fake_dir.path().join("calls.jsonl");
        let gate = fake_dir.path().join("release_steer");
        std::fs::write(
            &fake,
            format!(
                r#"#!/usr/bin/env python3
import json, os, sys, threading, time
calls = {calls:?}
gate = {gate:?}
sid = "22222222-2222-2222-2222-222222222222"
held = None
def out(v):
    sys.stdout.write(json.dumps(v) + "\n")
    sys.stdout.flush()
for line in sys.stdin:
    m = json.loads(line)
    with open(calls, "a") as f:
        f.write(line)
    meth = m.get("method")
    mid = m.get("id")
    p = m.get("params") or {{}}
    if meth == "initialize":
        out({{"jsonrpc": "2.0", "id": mid, "result": {{"protocolVersion": 1, "agentInfo": {{"name": "agy", "version": "1.5.32"}}}}}})
    elif meth == "session/new":
        out({{"jsonrpc": "2.0", "id": mid, "result": {{"sessionId": sid, "configOptions": [{{"id": "model", "currentValue": "fake"}}]}}}})
    elif meth == "session/prompt":
        txt = p["prompt"][0].get("text", "")
        if txt == "first":
            held = mid
            # 不一定先吐字，模拟“发完一句立马接一句”
            continue
        if txt == "steer":
            # ACP 1.5.29+ 收到插话后会立刻结束旧请求，由新请求接管当前轮次
            out({{"jsonrpc": "2.0", "id": held, "result": {{"stopReason": "end_turn"}}}})
            def finish_steer(req_id, session_id):
                while not os.path.exists(gate):
                    time.sleep(0.02)
                out({{"jsonrpc": "2.0", "method": "session/update", "params": {{"sessionId": session_id, "update": {{"sessionUpdate": "agent_message_chunk", "content": {{"type": "text", "text": "STEERED_OK"}}}}}}}})
                out({{"jsonrpc": "2.0", "id": req_id, "result": {{"stopReason": "end_turn", "usage": {{"inputTokens": 120, "outputTokens": 45}}}}}})
            threading.Thread(target=finish_steer, args=(mid, p["sessionId"]), daemon=True).start()
            continue
        out({{"jsonrpc": "2.0", "id": mid, "result": {{"stopReason": "end_turn"}}}})
    else:
        out({{"jsonrpc": "2.0", "id": mid, "result": {{}}}})
"#
            ),
        )
        .unwrap();
        std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();

        let paths = Paths::discover(Some(home.path().to_path_buf())).unwrap();
        let store = Arc::new(Store::memory().unwrap());
        let instances = Instances::new(store.clone(), paths.clone());
        let input = crate::instances::Input {
            name: Some("agy-steer".into()),
            workdir: Some(work.path().display().to_string()),
            launch: Some("agy".into()),
            ..Default::default()
        };
        let id = instances.create(input).await.unwrap().row.id;
        let chat = Chat::new(store.clone(), paths.clone(), instances.clone());
        let profile_id = chat.agy_profile(&id).id;
        let (tx, rx) = mpsc::unbounded_channel();
        let conn = AcpConn::start(&fake, None, &[], &[], fake_dir.path(), tx).await.unwrap();
        let gen = chat.agy.generation.fetch_add(1, Ordering::SeqCst) + 1;
        chat.agy.conns.lock().await.insert(profile_id.clone(), (conn.clone(), gen));
        tokio::spawn(chat.clone().agy_events(conn.clone(), rx, gen, profile_id));

        chat.input(&id, "first", &[]).await.unwrap();
        tokio::time::timeout(Duration::from_secs(5), async {
            while !std::fs::read_to_string(&calls).unwrap_or_default().contains("\"first\"") {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        }).await.unwrap();

        let res = chat.input(&id, "steer", &[]).await.unwrap();
        assert_eq!(res["steered"], true);

        // 等待旧 session/prompt 返回 end_turn 并经过 settled()，确认不会提前变 idle 或写入“用时”条目
        tokio::time::sleep(Duration::from_millis(200)).await;
        let mid_snap = chat.snapshot(&id).await.unwrap();
        assert_eq!(mid_snap["status"]["phase"], "running", "旧请求被插话接管返回 end_turn 后不能提前变 idle: {mid_snap}");
        let mid_items = mid_snap["items"].as_array().unwrap();
        assert!(!mid_items.iter().any(|it| it["k"] == "turn"), "插话还在跑时不能提前出现用时条目: {mid_snap}");
        let steer_item = mid_items.iter().find(|it| it["k"] == "user" && it["text"] == "steer").unwrap();
        assert_eq!(steer_item["mid"], true, "运行中插话应标为 mid: {mid_snap}");

        // 放行插话请求，确认完成后切回 idle、写出最终回复和唯一一条 turn，并累计 usage
        std::fs::write(&gate, b"go").unwrap();
        let inst = chat.inst(&id);
        tokio::time::timeout(Duration::from_secs(5), async {
            while lock(&inst.st).phase != Phase::Idle {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        }).await.unwrap();
        let done_snap = chat.snapshot(&id).await.unwrap();
        let done_items = done_snap["items"].as_array().unwrap();
        assert!(done_items.iter().any(|it| it["k"] == "assistant" && it.to_string().contains("STEERED_OK")), "{done_snap}");
        assert_eq!(done_items.iter().filter(|it| it["k"] == "turn").count(), 1, "整轮应只有一条用时记录: {done_snap}");
        let usage = chat.agy_usage(&id);
        assert_eq!(usage["totals"]["input"], 120, "{usage}");
        assert_eq!(usage["totals"]["output"], 45, "{usage}");
    }
}
