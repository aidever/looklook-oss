//! 多路径逻辑会话协议（LL-MP v1，docs/MOBILE_TAURI2_TRANSPORT_DESIGN_2026-12-25.md §3）。
//!
//! 位于 `LL-Mux v2` 之下、物理管道（平台轻中继快道 / DirectMux / WebRTC `m2`）之上：
//! 通过 `session_id` + 单调序号 `seq` + 累计确认 `ack` + 有界重放缓冲，让物理链路切换与重建
//! 对上层 SSE、HTTP 与终端 WebSocket 完全透明。

use serde::{Deserialize, Serialize};

/// 平台轻中继快道端点（仅认证用户访问自己的在线设备，用于切换空窗 40–150ms 瞬通）。
pub const FAST_RELAY_PATH: &str = "/_ll/relay/fast";
/// 直连多路径端点（本机回环 / 局域网 TLS / 公网 HTTPS 反代，凭 DirectGrant 认证）。
pub const DIRECT_MP_PATH: &str = "/__looklook/mp";
/// WebRTC 上承载 LL-MP v1 逻辑会话的有序可靠 DataChannel 标签。
pub const MP_DC_LABEL: &str = "mp";

/// LL-MP v1 操作码（与 `direct::MUX_*` 的 1..=6 刻意错开，便于同管道版本嗅探）。
pub const MP_ATTACH: u8 = 0x10;
pub const MP_ATTACH_OK: u8 = 0x11;
pub const MP_ATTACH_REJECT: u8 = 0x12;
pub const MP_DATA: u8 = 0x13;
pub const MP_ACK: u8 = 0x14;
pub const MP_PING: u8 = 0x15;
pub const MP_PONG: u8 = 0x16;

/// 默认单会话发送重放缓冲上限（16 MiB，匹配 LL-Mux v2 8 MiB 单流窗口与并发控制面）。
pub const DEFAULT_REPLAY_BUFFER_BYTES: usize = 16 * 1024 * 1024;
/// 单帧 `MP_DATA` 最大载荷上限（4 MiB，防止恶意或畸形帧触发移动端 OOM）。
pub const MAX_MP_PAYLOAD_BYTES: usize = 4 * 1024 * 1024;

/// 逻辑会话 ID（128-bit 随机数）。
pub type SessionId = [u8; 16];

/// 物理通道类别，按优先级从低到高排序（值越大越优先，高优先级通路就绪后自动热迁移）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[repr(u8)]
pub enum PathKind {
    /// 平台轻中继快道（40–150ms 瞬通兜底，高优通路就绪后自动迁出）。
    RelayFast = 0,
    /// WebRTC DataChannel `m2`（原生 libwebrtc + Trickle ICE + ICE Restart）。
    WebRtc = 1,
    /// 直连 HTTPS WebSocket（`/__looklook/mux?v=2`）。
    DirectWss = 2,
    /// 直连 QUIC（支持 0-RTT 与原生连接迁移）。
    DirectQuic = 3,
}

impl PathKind {
    pub fn from_u8(v: u8) -> Option<Self> {
        match v {
            0 => Some(Self::RelayFast),
            1 => Some(Self::WebRtc),
            2 => Some(Self::DirectWss),
            3 => Some(Self::DirectQuic),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::RelayFast => "relay_fast",
            Self::WebRtc => "webrtc",
            Self::DirectWss => "direct_wss",
            Self::DirectQuic => "direct_quic",
        }
    }
}

/// LL-MP v1 二进制帧。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MpFrame {
    Attach {
        session_id: SessionId,
        last_rx_seq: u64,
        path_kind: PathKind,
        flags: u8,
    },
    AttachOk {
        session_id: SessionId,
        last_rx_seq: u64,
        replay_from: u64,
    },
    AttachReject {
        reason: String,
    },
    Data {
        seq: u64,
        ack: u64,
        payload: Vec<u8>,
    },
    Ack {
        ack: u64,
    },
    Ping {
        ts_ms: u64,
    },
    Pong {
        ts_ms: u64,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MpDecodeError {
    Empty,
    UnknownOp(u8),
    Truncated,
    InvalidPathKind(u8),
    InvalidUtf8,
    PayloadTooLarge(usize),
}

impl std::fmt::Display for MpDecodeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Empty => write!(f, "empty multipath frame"),
            Self::UnknownOp(op) => write!(f, "unknown multipath op: 0x{op:02x}"),
            Self::Truncated => write!(f, "truncated multipath frame"),
            Self::InvalidPathKind(k) => write!(f, "invalid path kind: {k}"),
            Self::InvalidUtf8 => write!(f, "invalid utf8 in reject reason"),
            Self::PayloadTooLarge(n) => write!(f, "multipath payload too large: {n} bytes"),
        }
    }
}

impl std::error::Error for MpDecodeError {}

impl MpFrame {
    /// 直接编码 `MP_DATA` 帧，避免热路径把 `Bytes` 先 `to_vec()` 再二次拷贝。
    pub fn encode_data(seq: u64, ack: u64, payload: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(17 + payload.len());
        out.push(MP_DATA);
        out.extend_from_slice(&seq.to_be_bytes());
        out.extend_from_slice(&ack.to_be_bytes());
        out.extend_from_slice(payload);
        out
    }

    pub fn encode(&self) -> Vec<u8> {
        match self {
            Self::Attach { session_id, last_rx_seq, path_kind, flags } => {
                let mut out = Vec::with_capacity(27);
                out.push(MP_ATTACH);
                out.extend_from_slice(session_id);
                out.extend_from_slice(&last_rx_seq.to_be_bytes());
                out.push(*path_kind as u8);
                out.push(*flags);
                out
            }
            Self::AttachOk { session_id, last_rx_seq, replay_from } => {
                let mut out = Vec::with_capacity(33);
                out.push(MP_ATTACH_OK);
                out.extend_from_slice(session_id);
                out.extend_from_slice(&last_rx_seq.to_be_bytes());
                out.extend_from_slice(&replay_from.to_be_bytes());
                out
            }
            Self::AttachReject { reason } => {
                let bytes = reason.as_bytes();
                let len = bytes.len().min(u16::MAX as usize) as u16;
                let mut out = Vec::with_capacity(3 + len as usize);
                out.push(MP_ATTACH_REJECT);
                out.extend_from_slice(&len.to_be_bytes());
                out.extend_from_slice(&bytes[..len as usize]);
                out
            }
            Self::Data { seq, ack, payload } => {
                let mut out = Vec::with_capacity(17 + payload.len());
                out.push(MP_DATA);
                out.extend_from_slice(&seq.to_be_bytes());
                out.extend_from_slice(&ack.to_be_bytes());
                out.extend_from_slice(payload);
                out
            }
            Self::Ack { ack } => {
                let mut out = Vec::with_capacity(9);
                out.push(MP_ACK);
                out.extend_from_slice(&ack.to_be_bytes());
                out
            }
            Self::Ping { ts_ms } => {
                let mut out = Vec::with_capacity(9);
                out.push(MP_PING);
                out.extend_from_slice(&ts_ms.to_be_bytes());
                out
            }
            Self::Pong { ts_ms } => {
                let mut out = Vec::with_capacity(9);
                out.push(MP_PONG);
                out.extend_from_slice(&ts_ms.to_be_bytes());
                out
            }
        }
    }

    pub fn decode(buf: &[u8]) -> Result<Self, MpDecodeError> {
        let &op = buf.first().ok_or(MpDecodeError::Empty)?;
        match op {
            MP_ATTACH => {
                if buf.len() < 27 {
                    return Err(MpDecodeError::Truncated);
                }
                let mut session_id = [0u8; 16];
                session_id.copy_from_slice(&buf[1..17]);
                let last_rx_seq = u64::from_be_bytes(buf[17..25].try_into().unwrap());
                let path_kind = PathKind::from_u8(buf[25]).ok_or(MpDecodeError::InvalidPathKind(buf[25]))?;
                let flags = buf[26];
                Ok(Self::Attach { session_id, last_rx_seq, path_kind, flags })
            }
            MP_ATTACH_OK => {
                if buf.len() < 33 {
                    return Err(MpDecodeError::Truncated);
                }
                let mut session_id = [0u8; 16];
                session_id.copy_from_slice(&buf[1..17]);
                let last_rx_seq = u64::from_be_bytes(buf[17..25].try_into().unwrap());
                let replay_from = u64::from_be_bytes(buf[25..33].try_into().unwrap());
                Ok(Self::AttachOk { session_id, last_rx_seq, replay_from })
            }
            MP_ATTACH_REJECT => {
                if buf.len() < 3 {
                    return Err(MpDecodeError::Truncated);
                }
                let len = u16::from_be_bytes(buf[1..3].try_into().unwrap()) as usize;
                if buf.len() < 3 + len {
                    return Err(MpDecodeError::Truncated);
                }
                let reason = std::str::from_utf8(&buf[3..3 + len])
                    .map_err(|_| MpDecodeError::InvalidUtf8)?
                    .to_string();
                Ok(Self::AttachReject { reason })
            }
            MP_DATA => {
                if buf.len() < 17 {
                    return Err(MpDecodeError::Truncated);
                }
                let payload_len = buf.len() - 17;
                if payload_len > MAX_MP_PAYLOAD_BYTES {
                    return Err(MpDecodeError::PayloadTooLarge(payload_len));
                }
                let seq = u64::from_be_bytes(buf[1..9].try_into().unwrap());
                let ack = u64::from_be_bytes(buf[9..17].try_into().unwrap());
                let payload = buf[17..].to_vec();
                Ok(Self::Data { seq, ack, payload })
            }
            MP_ACK => {
                if buf.len() < 9 {
                    return Err(MpDecodeError::Truncated);
                }
                let ack = u64::from_be_bytes(buf[1..9].try_into().unwrap());
                Ok(Self::Ack { ack })
            }
            MP_PING => {
                if buf.len() < 9 {
                    return Err(MpDecodeError::Truncated);
                }
                let ts_ms = u64::from_be_bytes(buf[1..9].try_into().unwrap());
                Ok(Self::Ping { ts_ms })
            }
            MP_PONG => {
                if buf.len() < 9 {
                    return Err(MpDecodeError::Truncated);
                }
                let ts_ms = u64::from_be_bytes(buf[1..9].try_into().unwrap());
                Ok(Self::Pong { ts_ms })
            }
            other => Err(MpDecodeError::UnknownOp(other)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_all_frames() {
        let sid: SessionId = [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16];
        let cases = vec![
            MpFrame::Attach { session_id: sid, last_rx_seq: 42, path_kind: PathKind::RelayFast, flags: 1 },
            MpFrame::AttachOk { session_id: sid, last_rx_seq: 99, replay_from: 43 },
            MpFrame::AttachReject { reason: "session_expired".into() },
            MpFrame::Data { seq: 100, ack: 98, payload: b"hello llmux".to_vec() },
            MpFrame::Ack { ack: 100 },
            MpFrame::Ping { ts_ms: 1735134000123 },
            MpFrame::Pong { ts_ms: 1735134000123 },
        ];
        for frame in cases {
            let enc = frame.encode();
            let dec = MpFrame::decode(&enc).expect("decode");
            assert_eq!(dec, frame);
        }
    }

    #[test]
    fn reject_malformed_frames() {
        assert_eq!(MpFrame::decode(&[]), Err(MpDecodeError::Empty));
        assert_eq!(MpFrame::decode(&[0xff]), Err(MpDecodeError::UnknownOp(0xff)));
        assert_eq!(MpFrame::decode(&[MP_ATTACH, 1, 2, 3]), Err(MpDecodeError::Truncated));
        assert_eq!(MpFrame::decode(&[MP_DATA, 0, 1]), Err(MpDecodeError::Truncated));
        let mut bad_attach = MpFrame::Attach {
            session_id: [0; 16],
            last_rx_seq: 0,
            path_kind: PathKind::WebRtc,
            flags: 0,
        }
        .encode();
        bad_attach[25] = 99;
        assert_eq!(MpFrame::decode(&bad_attach), Err(MpDecodeError::InvalidPathKind(99)));
    }

    #[test]
    fn path_kind_priority_order() {
        assert!(PathKind::DirectQuic > PathKind::DirectWss);
        assert!(PathKind::DirectWss > PathKind::WebRtc);
        assert!(PathKind::WebRtc > PathKind::RelayFast);
    }
}
