//! 客户端 API 请求/响应结构（详细设计 §7.3）。时间字段为 RFC 3339 UTC 字符串。

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeviceInfo {
    pub install_id: String,
    pub name: String,
    pub os: String,
    pub arch: String,
    pub client_version: String,
    pub target: String,
    #[serde(default)]
    pub locale: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LoginRequest {
    pub email: String,
    pub password: String,
    /// Ed25519 公钥，base64url 无填充。
    pub public_key: String,
    pub device: DeviceInfo,
}

/// 浏览器授权登录：客户端发起（`POST /api/client/v1/device/authorize/start`，无需签名）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AuthorizeStartRequest {
    /// Ed25519 公钥，base64url 无填充。
    pub public_key: String,
    pub device: DeviceInfo,
    /// 安装密钥（`LLK-…` 个人独享 / `LLS-…` 组织共享云机）：带上且有效时自动批准。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub install_key: Option<String>,
    /// 节点隔离形态（共享云机推荐 `docker`）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub isolation_mode: Option<crate::org::NodeIsolationMode>,
    /// 节点标签（如 `gpu`、`cn-intranet`）。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub labels: Vec<String>,
    /// 网络区域标识。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub network_zone: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AuthorizeStartResponse {
    /// 展示给用户核对的短码，如 `ABCD-EFGH`。
    pub user_code: String,
    /// 在浏览器打开的授权页，如 `https://<server>/authorize?code=ABCD-EFGH`。
    pub verification_url: String,
    /// 客户端轮询用的高熵令牌（服务端只保存哈希）。
    pub poll_token: String,
    /// 建议轮询间隔（秒）。
    pub interval: i64,
    /// 有效期（秒）。
    pub expires_in: i64,
}

/// `POST /api/client/v1/device/authorize/poll`：批准前返回 `AUTHORIZATION_PENDING`，批准后返回 [`LoginResponse`]。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AuthorizePollRequest {
    pub poll_token: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UserSummary {
    pub id: String,
    pub username: String,
    pub nickname: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RelayParams {
    /// 中转名（`r1`、`r2`…）：会话凭证的 `aud`。
    #[serde(default)]
    pub name: String,
    pub server_addr: String,
    pub transport: String,
    pub noise_remote_public_key: String,
    pub service_name: String,
    pub token: String,
    /// 网关令牌的 MAC 密钥（32 字节，base64url），每（设备, 中转）一把。
    #[serde(default)]
    pub gateway_mac_key: String,
}

/// `GET /api/client/v1/relays`：用户可以选的线路（中转）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RelayChoices {
    pub items: Vec<RelayChoice>,
    /// 用户自选的中转名；None = 自动。
    pub preferred: Option<String>,
    /// 当前所在的中转名（自选的中转不可用时与 `preferred` 不同）。
    pub current: Option<String>,
    /// `preferred` 是客户端按延迟自动选的（不是用户手动选的）。`preferred` 为 None 时也算自动。
    #[serde(default)]
    pub auto_picked: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RelayChoice {
    /// 中转名（`r2`…），选择时提交这个值。
    pub name: String,
    /// 中转的地址（`r2.example.com`）。
    pub address: Option<String>,
    /// 测延迟的地址：中转上 TURN 服务（coturn）的 STUN 端口，`主机:端口`。远程控制台的连接（WebRTC）
    /// 经它中继，测的就是这条路；它不通（比如 UDP 被拦）时这条线路也用不了。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stun: Option<String>,
    /// 中转所在地（按 IP 库或管理员填写，到省/州一级）；未知时为 None。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub location: Option<RelayLocation>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RelayLocation {
    /// ISO 3166-1 两位代码（可能为空字符串）
    #[serde(default)]
    pub country_code: String,
    pub country: LocalizedName,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub region: Option<LocalizedName>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct LocalizedName {
    pub en: String,
    pub zh: String,
}

/// `PUT /api/client/v1/relays/preference`：`relay` 为 None = 自动。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SetRelayPreference {
    pub relay: Option<String>,
    /// 客户端按延迟自动选的：只在用户没有手动选线路时生效，不覆盖手动选择。
    #[serde(default)]
    pub auto: bool,
}

/// 给设备改名：`PUT /api/client/v1/device/name`（签名）与网页 `PATCH /api/web/v1/devices/{id}`。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RenameDevice {
    pub name: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LoginResponse {
    pub device_id: String,
    pub key_id: String,
    pub user: UserSummary,
    pub server_time: String,
    pub membership_expires_at: String,
    pub heartbeat_interval_seconds: i64,
    pub offline_grace_seconds: i64,
    pub user_host_url: String,
    pub relay: RelayParams,
    /// 节点归属形态（默认 `exclusive`）。
    #[serde(default)]
    pub access_mode: crate::org::NodeAccessMode,
    /// 共享云机所属组织 public_id；独享机为 None。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub org_id: Option<String>,
    /// 共享云机所属组织 slug；独享机为 None。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub org_slug: Option<String>,
    /// 组织共享云机站地址（`https://org--{slug}.{root}`）；独享机为 None。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub org_host_url: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct HeartbeatRequest {
    pub client_version: String,
    pub target: String,
    #[serde(default = "default_channel")]
    pub channel: String,
    #[serde(default)]
    pub device_name: Option<String>,
    #[serde(default)]
    pub uptime_seconds: Option<i64>,
    /// 本设备当前全部终端实例 id（多设备，docs/05 §5）。平台据此维护终端路由表；None = 不更新。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub terminals: Option<Vec<String>>,
    /// 公网 HTTPS 直连地址（服务端 docs/09 §5）：有有效外部浏览器直连地址时带上；None = 没开或没有可用外部地址（平台清掉）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub direct: Option<crate::direct::DirectInfo>,
    /// 本设备当前全部可尝试的直连端点（局域网、穿透/反代、IPv6、公网 IPv4、DDNS），供浏览器与各端并发竞速。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub endpoints: Vec<crate::direct::DirectEndpoint>,
    /// 本设备本地控制台监听端口（供同机浏览器或本机环境尝试 `127.0.0.1:<local_port>` 零延迟回环直连）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub local_port: Option<u16>,
    /// 直连自检的结论（docs/08 §8）：检测过才带；旧服务端忽略。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rtc_reach: Option<RtcReach>,
    /// 本机当前激活的热更新小补丁 id（如 `1.107.0-p1`）；未应用补丁或旧客户端为 None。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub patch_id: Option<String>,
    /// 本节点当前仍在运行中的云端任务执行 id，服务端据此将超时未上报的 run 标为 `interrupted`。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub running_runs: Option<Vec<String>>,
    /// 客户端支持的协议能力集（如 `["org_v1", "docker_v1"]`）。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub capabilities: Vec<String>,
    /// 节点网络区域与隔离模式（共享云机上报）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub network_zone: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub isolation_mode: Option<crate::org::NodeIsolationMode>,
}

/// 直连自检的结论（docs/08 §5、§8）。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RtcReach {
    /// `open` / `partial` / `wrong_addr` / `proxy` / `punch` / `relay_only` / `unknown`
    pub verdict: String,
    /// 检测时间，Unix 秒
    pub at: i64,
    /// 端口可达（A）：`both` / `one` / `none` / `skipped`
    #[serde(default)]
    pub a: String,
    /// NAT 映射（B）：`eim` / `symmetric` / `proxy` / `skipped`
    #[serde(default)]
    pub b: String,
}

impl RtcReach {
    pub const VERDICTS: [&'static str; 7] = ["open", "partial", "wrong_addr", "proxy", "punch", "relay_only", "unknown"];
}

/// `PUT /api/client/v1/terminals`（签名）：终端新建/删除后立即上报本设备的全部终端 id（docs/05 §5）。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct TerminalReport {
    pub ids: Vec<String>,
}

/// 远程入口 `GET /_ll/devices`（中转直连入口与主服务网关都提供，docs/05 §6）：本用户的在用设备。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RemoteDevice {
    /// 设备 public_id，也是 `X-LL-Device` 请求头的取值。
    pub id: String,
    pub name: String,
    pub os: String,
    pub online: bool,
    /// 最近一次在线（心跳）的时间，Unix 毫秒；旧版主服务不给（0）。启动页在电脑离线时显示“最后在线 x 分钟前”。
    #[serde(default, skip_serializing_if = "is_zero")]
    pub last_seen_ms: i64,
    /// 这台设备上的终端 id（终端路由表）：WebRTC 启动页按它把 `/i/{id}…` 转给终端所在的设备（docs/06 §6.1）。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub terminals: Vec<String>,
    /// 这台设备当前有效的设备公钥（`active`，以及轮换中尚未过期的 `retiring`）。只在客户端接口
    /// （[`crate::rtc::CLIENT_DEVICES_PATH`]）里给：电脑之间互相校验签名用（客户端 docs/SSH_TRANSFER.md §4.2）。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub keys: Vec<DeviceKey>,
    /// 公网 HTTPS 直连地址（docs/09 §5）：启动页、设备列表据此显示“直接打开”。证书已过期的不给。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub direct: Option<crate::direct::DirectInfo>,
    /// 这台设备当前有效的直连端点列表（局域网、穿透、IPv6、公网 IPv4、DDNS）。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub endpoints: Vec<crate::direct::DirectEndpoint>,
    /// 这台设备的本机监听端口（供同机浏览器探测 `ws://127.0.0.1:<port>/__looklook/mux`）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub local_port: Option<u16>,
    /// 平台预签的 60 秒设备级 `/__looklook/mux` 直连票据（省一次 RTT，可直接并发探测各候选端点）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mux_token: Option<String>,
    /// 直连自检的档位（docs/08 §8，只给 `verdict`）：启动页连接详情走中转时据此说明原因。没检测过不给。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reach: Option<String>,
}

/// 一把设备公钥：`id` 是请求签名里的 `X-LL-Key`，`public_key` 是 Ed25519 公钥（base64url 无填充）。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DeviceKey {
    pub id: String,
    pub public_key: String,
}

/// 客户端接口（`/api/client/v1`，设备签名）：导出 SSH 主机时的邮箱验证码（客户端 docs/SSH_TRANSFER.md §4.3“远程确认”）。
/// `send` 发到账户自己的邮箱，无请求体；`verify` 收 [`EmailCodeVerify`]，对了就消费掉，回 204。
pub const CLIENT_SSH_EXPORT_CODE_PATH: &str = "/ssh-export/email-code";
pub const CLIENT_SSH_EXPORT_VERIFY_PATH: &str = "/ssh-export/email-code/verify";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EmailCodeVerify {
    pub code: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RemoteDevices {
    pub items: Vec<RemoteDevice>,
    /// 没有 `X-LL-Device` 时请求默认去的设备（“主设备”：最近在线的那台）；没有在线设备时为 None。
    pub default: Option<String>,
    /// 每个账户最多同时登录的设备数。
    pub max: i64,
    /// 浏览器建 WebRTC 连接用的 ICE 服务器：用户所在中转上的 STUN/TURN 与短期凭证（docs/06 §7.2）。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ice_servers: Vec<crate::rtc::IceServer>,
}

pub fn default_channel() -> String {
    "stable".into()
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct UpdateHint {
    pub version: String,
    pub required: bool,
    /// 当前核心版本可用的最新热更新小补丁 id（如 `1.107.0-p2`）；无可用热补丁或旧服务端为 None。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub patch_id: Option<String>,
    /// 该热更新小补丁是否标记为必须应用。
    #[serde(default, skip_serializing_if = "is_false")]
    pub patch_required: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HeartbeatResponse {
    pub allow_run: bool,
    pub reason: Option<String>,
    pub server_time: String,
    pub membership_expires_at: String,
    pub next_heartbeat_seconds: i64,
    pub offline_grace_seconds: i64,
    pub rotate_key: bool,
    pub update: Option<UpdateHint>,
    pub relay_changed: bool,
    /// 近 1 天内被吊销的子站会话短 id（会话凭证的 `sid`），客户端拒绝带这些凭证的请求。
    #[serde(default)]
    pub revoked_sids: Vec<String>,
    /// 平台上这台设备的名称：在网页上改过名时与客户端上报的不同，客户端据此同步本机设置。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device_name: Option<String>,
    /// 平台看到的这台设备的公网 IP。远程打开时浏览器的公网 IP 与它相同，
    /// 说明浏览器多半和这台电脑在同一个网络里，界面提示改走局域网（客户端 gateway/lan.rs）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub public_ip: Option<String>,
    /// 30 秒冷却期内重复心跳：服务端直接跳过、未修改任何状态（统一传输层设计 §9）。
    #[serde(default, skip_serializing_if = "is_false")]
    pub skipped: bool,
    /// 跳过心跳时建议距下一次心跳的等待秒数（`skipped == true` 时下发）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_after_s: Option<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RotateRequest {
    pub new_public_key: String,
    /// 新私钥对 `LL1-ROTATE` 规范串的签名。
    pub proof: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RotateResponse {
    pub rotation_id: String,
    pub new_key_id: String,
    pub relay_token: String,
    pub expires_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RotateConfirmRequest {
    pub rotation_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AccountSummary {
    pub id: String,
    pub username: String,
    pub nickname: String,
    pub email: String,
    pub user_host_url: String,
    pub membership_expires_at: String,
    pub server_time: String,
}

/// `/.well-known/looklook.json`
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WellKnown {
    pub api_version: u32,
    pub platform_keys: Vec<PlatformKey>,
    pub server_time: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlatformKey {
    pub kid: String,
    pub public_key: String,
}

fn is_zero(v: &i64) -> bool {
    *v == 0
}

fn is_false(v: &bool) -> bool {
    !*v
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn heartbeat_response_backward_compatible() {
        // 旧服务端不含 skipped / next_after_s，反序列化应默认 false / None
        let old = r#"{
            "allow_run": true,
            "reason": null,
            "server_time": "2026-12-09T00:00:00.000Z",
            "membership_expires_at": "2027-12-09T00:00:00.000Z",
            "next_heartbeat_seconds": 60,
            "offline_grace_seconds": 1800,
            "rotate_key": false,
            "update": null,
            "relay_changed": false
        }"#;
        let r: HeartbeatResponse = serde_json::from_str(old).unwrap();
        assert!(!r.skipped);
        assert_eq!(r.next_after_s, None);
        // skipped=false 时不输出这两个字段，保持旧响应紧凑
        let out = serde_json::to_value(&r).unwrap();
        assert!(out.get("skipped").is_none());
        assert!(out.get("next_after_s").is_none());

        // skipped=true 时输出 skipped 与 next_after_s
        let mut s = r;
        s.skipped = true;
        s.next_after_s = Some(18);
        let out = serde_json::to_value(&s).unwrap();
        assert_eq!(out["skipped"], true);
        assert_eq!(out["next_after_s"], 18);
    }

    #[test]
    fn update_hint_patch_fields_backward_compatible() {
        let old = r#"{"version":"1.108.0","required":false}"#;
        let h: UpdateHint = serde_json::from_str(old).unwrap();
        assert_eq!(h.version, "1.108.0");
        assert!(!h.required);
        assert_eq!(h.patch_id, None);
        assert!(!h.patch_required);
        let out = serde_json::to_value(&h).unwrap();
        assert!(out.get("patch_id").is_none());
        assert!(out.get("patch_required").is_none());

        let with_patch = UpdateHint {
            version: "1.107.0".into(),
            required: false,
            patch_id: Some("1.107.0-p2".into()),
            patch_required: true,
        };
        let out2 = serde_json::to_value(&with_patch).unwrap();
        assert_eq!(out2["patch_id"], "1.107.0-p2");
        assert_eq!(out2["patch_required"], true);
    }
}
