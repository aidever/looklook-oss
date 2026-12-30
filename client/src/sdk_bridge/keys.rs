//! Temporary scoped keys for the SDK ↔ API protocol bridge.
//!
//! Real cloud credentials stay on the cloud machine. Local native Claude Code / Codex CLIs
//! authenticate against Looklook Gateway using an issued temporary key (`llbr_...`) bound to
//! an agent type, optional model override, optional cloud account profile, optional TTL, and
//! optional request quota.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BridgeAgent {
    Claude,
    Codex,
}

impl BridgeAgent {
    pub fn as_str(self) -> &'static str {
        match self {
            BridgeAgent::Claude => "claude",
            BridgeAgent::Codex => "codex",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BridgeKey {
    pub id: String,
    pub token: String,
    pub agent: BridgeAgent,
    pub label: String,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub profile_id: Option<String>,
    #[serde(default)]
    pub member: Option<String>,
    #[serde(default)]
    pub max_requests: Option<u64>,
    #[serde(default)]
    pub used_requests: u64,
    #[serde(default)]
    pub expires_at: Option<i64>,
    pub created_at: i64,
    #[serde(default)]
    pub revoked: bool,
}

/// Redacted view returned by listing APIs (never leaks the secret token).
#[derive(Debug, Clone, Serialize)]
pub struct BridgeKeyView {
    pub id: String,
    pub token_preview: String,
    pub agent: BridgeAgent,
    pub label: String,
    pub model: Option<String>,
    pub profile_id: Option<String>,
    pub member: Option<String>,
    pub max_requests: Option<u64>,
    pub used_requests: u64,
    pub expires_at: Option<i64>,
    pub created_at: i64,
    pub revoked: bool,
    pub expired: bool,
}

#[derive(Debug, Clone, Deserialize)]
pub struct IssueKeyReq {
    pub agent: BridgeAgent,
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub profile_id: Option<String>,
    #[serde(default)]
    pub member: Option<String>,
    #[serde(default)]
    pub max_requests: Option<u64>,
    #[serde(default)]
    pub ttl_secs: Option<i64>,
    /// Optional preferred gateway origin (used only to format the returned launch snippet).
    #[serde(default)]
    pub origin: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AuthError {
    InvalidToken,
    WrongAgent,
    Revoked,
    Expired,
    QuotaExceeded,
}

pub struct KeyStore {
    path: PathBuf,
    keys: Mutex<Vec<BridgeKey>>,
}

fn now_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn ct_eq(a: &str, b: &str) -> bool {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

fn mask_token(token: &str) -> String {
    if token.len() <= 12 {
        return "****".to_string();
    }
    format!("{}...{}", &token[..9], &token[token.len() - 4..])
}

impl BridgeKey {
    pub fn view(&self, now: i64) -> BridgeKeyView {
        let expired = self.expires_at.is_some_and(|exp| now >= exp);
        BridgeKeyView {
            id: self.id.clone(),
            token_preview: mask_token(&self.token),
            agent: self.agent,
            label: self.label.clone(),
            model: self.model.clone(),
            profile_id: self.profile_id.clone(),
            member: self.member.clone(),
            max_requests: self.max_requests,
            used_requests: self.used_requests,
            expires_at: self.expires_at,
            created_at: self.created_at,
            revoked: self.revoked,
            expired,
        }
    }
}

impl KeyStore {
    pub fn open(home: &Path) -> Self {
        let path = home.join("run").join("sdk-bridge-keys.json");
        let keys = fs::read_to_string(&path)
            .ok()
            .and_then(|s| serde_json::from_str::<Vec<BridgeKey>>(&s).ok())
            .unwrap_or_default();
        Self {
            path,
            keys: Mutex::new(keys),
        }
    }

    fn save_locked(&self, keys: &[BridgeKey]) {
        if let Some(parent) = self.path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        let tmp = self.path.with_extension("json.tmp");
        if let Ok(bytes) = serde_json::to_vec_pretty(keys) {
            if fs::write(&tmp, &bytes).is_ok() {
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    let _ = fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600));
                }
                let _ = fs::rename(&tmp, &self.path);
            }
        }
    }

    pub fn issue(&self, req: IssueKeyReq) -> BridgeKey {
        let now = now_secs();
        let rand_id = crate::util::random_secret();
        let rand_tok = crate::util::random_secret();
        let id = format!("brk_{}", &rand_id[..12.min(rand_id.len())]);
        let token = format!("llbr_{rand_tok}");
        let label = req.label.trim().to_string();
        let key = BridgeKey {
            id,
            token,
            agent: req.agent,
            label: if label.is_empty() {
                format!("{} bridge", req.agent.as_str())
            } else {
                label
            },
            model: req.model.map(|m| m.trim().to_string()).filter(|m| !m.is_empty()),
            profile_id: req.profile_id.map(|p| p.trim().to_string()).filter(|p| !p.is_empty()),
            member: req.member.map(|m| m.trim().to_string()).filter(|m| !m.is_empty()),
            max_requests: req.max_requests.filter(|&n| n > 0),
            used_requests: 0,
            expires_at: req.ttl_secs.filter(|&s| s > 0).map(|s| now.saturating_add(s)),
            created_at: now,
            revoked: false,
        };
        let mut guard = self.keys.lock().unwrap_or_else(|e| e.into_inner());
        guard.push(key.clone());
        self.save_locked(&guard);
        key
    }

    pub fn list(&self) -> Vec<BridgeKeyView> {
        let now = now_secs();
        let guard = self.keys.lock().unwrap_or_else(|e| e.into_inner());
        guard.iter().map(|k| k.view(now)).collect()
    }

    pub fn revoke(&self, id: &str) -> bool {
        let mut guard = self.keys.lock().unwrap_or_else(|e| e.into_inner());
        let Some(k) = guard.iter_mut().find(|k| k.id == id) else {
            return false;
        };
        k.revoked = true;
        self.save_locked(&guard);
        true
    }

    /// Authenticate a request token for `agent` and increment its usage counter when `count_request` is true.
    pub fn authenticate(
        &self,
        token: &str,
        agent: BridgeAgent,
        count_request: bool,
    ) -> Result<BridgeKey, AuthError> {
        if token.is_empty() {
            return Err(AuthError::InvalidToken);
        }
        let now = now_secs();
        let mut guard = self.keys.lock().unwrap_or_else(|e| e.into_inner());
        let mut matched_idx = None;
        for (i, k) in guard.iter().enumerate() {
            if ct_eq(&k.token, token) {
                matched_idx = Some(i);
            }
        }
        let Some(idx) = matched_idx else {
            return Err(AuthError::InvalidToken);
        };
        let k = &mut guard[idx];
        if k.revoked {
            return Err(AuthError::Revoked);
        }
        if k.expires_at.is_some_and(|exp| now >= exp) {
            return Err(AuthError::Expired);
        }
        if k.agent != agent {
            return Err(AuthError::WrongAgent);
        }
        if count_request {
            if let Some(max) = k.max_requests {
                if k.used_requests >= max {
                    return Err(AuthError::QuotaExceeded);
                }
            }
            k.used_requests = k.used_requests.saturating_add(1);
            let out = k.clone();
            self.save_locked(&guard);
            return Ok(out);
        }
        Ok(k.clone())
    }
}

/// Build copy-paste local CLI launch snippets for a newly issued bridge key.
pub fn client_config_snippet(key: &BridgeKey, base_origin: &str) -> Value {
    let origin = base_origin.trim_end_matches('/');
    match key.agent {
        BridgeAgent::Claude => {
            let base_url = format!("{origin}/bridge/claude");
            json!({
                "base_url": base_url,
                "env": {
                    "ANTHROPIC_BASE_URL": format!("{origin}/bridge/claude"),
                    "ANTHROPIC_API_KEY": key.token,
                },
                "shell": format!(
                    "ANTHROPIC_BASE_URL={origin}/bridge/claude ANTHROPIC_API_KEY={} claude",
                    key.token
                )
            })
        }
        BridgeAgent::Codex => {
            let base_url = format!("{origin}/bridge/codex");
            json!({
                "base_url": base_url,
                "env": {
                    "LOOKLOOK_BRIDGE_API_KEY": key.token,
                },
                "shell": format!(
                    "LOOKLOOK_BRIDGE_API_KEY={} codex -c model_providers.looklook.name='\"looklook\"' -c model_providers.looklook.base_url='\"{origin}/bridge/codex\"' -c model_providers.looklook.env_key='\"LOOKLOOK_BRIDGE_API_KEY\"' -c model_providers.looklook.wire_api='\"responses\"' -c model_provider='\"looklook\"'",
                    key.token
                )
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn issue_auth_quota_and_revoke() {
        let dir = tempfile::tempdir().unwrap();
        let store = KeyStore::open(dir.path());
        let k = store.issue(IssueKeyReq {
            agent: BridgeAgent::Claude,
            label: "laptop".into(),
            model: Some("claude-sonnet-4-5".into()),
            profile_id: None,
            member: Some("alice".into()),
            max_requests: Some(2),
            ttl_secs: Some(3600),
            origin: None,
        });
        assert!(k.token.starts_with("llbr_"));
        assert_eq!(store.list().len(), 1);
        assert_ne!(store.list()[0].token_preview, k.token);

        assert_eq!(
            store.authenticate(&k.token, BridgeAgent::Codex, true).unwrap_err(),
            AuthError::WrongAgent
        );
        assert!(store.authenticate(&k.token, BridgeAgent::Claude, true).is_ok());
        assert!(store.authenticate(&k.token, BridgeAgent::Claude, true).is_ok());
        assert_eq!(
            store.authenticate(&k.token, BridgeAgent::Claude, true).unwrap_err(),
            AuthError::QuotaExceeded
        );

        assert!(store.revoke(&k.id));
        assert_eq!(
            store.authenticate(&k.token, BridgeAgent::Claude, false).unwrap_err(),
            AuthError::Revoked
        );

        // Reload from disk preserves revoked state & usage
        let reloaded = KeyStore::open(dir.path());
        assert_eq!(reloaded.list()[0].used_requests, 2);
        assert!(reloaded.list()[0].revoked);
    }
}
