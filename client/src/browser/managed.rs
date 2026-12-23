//! Managed standalone Facet startup lane for LookLook + Facet Browser Workspaces.
//!
//! Enforces strict separation between:
//!   (a) Read-only preflight (zero durable writes)
//!   (b) Irreversible enrollment boundary (first possible durable write at Witness;
//!       requires verified independent authority + held original exclusive lease +
//!       independently verified writer freeze + open stop/admission barrier BEFORE dispatch)
//!   (c) One-shot standalone `facet-server --workspaces` startup decision (never retried)
//!   (d) Ongoing bidirectional revocation (synchronous IoGate cutoff + WS watch signal
//!       for both input & output)
//!
//! DevBan is never supported and legacy `browser_binding.json` is never read/modified/deleted.
//! Idle overhead is strictly zero background threads or processes.

use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use base64::Engine as _;
use ed25519_dalek::{Signature, Signer, SigningKey, Verifier, VerifyingKey};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::sync::watch;

pub const DEFAULT_MANAGED_SCOPE: &str = "standalone-workspaces";
const MAX_ID_LEN: usize = 64;
const WITNESS_LEDGER_VERSION: u32 = 1;
const DEFAULT_LEASE_TTL_MS: u64 = 15 * 60 * 1000;

/// Strict identifier validation (prevents path traversal and ambiguous filenames).
pub fn validate_identifier(raw: &str, label: &str) -> Result<String, String> {
    if raw.is_empty() || raw.len() > MAX_ID_LEN {
        return Err(format!("INVALID_{label}: length must be 1..={MAX_ID_LEN}"));
    }
    if !raw
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    {
        return Err(format!(
            "INVALID_{label}: only ASCII [A-Za-z0-9_-] allowed"
        ));
    }
    Ok(raw.to_string())
}

pub fn validate_workspace_key(raw: &str) -> Result<String, String> {
    validate_identifier(raw, "WORKSPACE_KEY")
}

pub fn validate_enrollment_id(raw: &str) -> Result<String, String> {
    validate_identifier(raw, "ENROLLMENT_ID")
}

/// Extract safe `host:port` endpoint from a `facet://TOKEN@HOST:PORT?...` link.
/// Never returns credentials, query tokens, or port `0`.
pub fn parse_endpoint_from_link(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    let rest = trimmed
        .strip_prefix("facet://")
        .ok_or_else(|| "INVALID_FACET_LINK: missing facet:// scheme".to_string())?;
    let without_frag = rest.split_once('#').map(|(a, _)| a).unwrap_or(rest);
    let without_query = without_frag
        .split_once('?')
        .map(|(a, _)| a)
        .unwrap_or(without_frag);
    let authority = without_query
        .split_once('/')
        .map(|(a, _)| a)
        .unwrap_or(without_query);
    let host_port = authority
        .rsplit_once('@')
        .map(|(_, hp)| hp)
        .unwrap_or(authority);
    if host_port.is_empty() {
        return Err("INVALID_FACET_LINK: missing host:port".into());
    }
    let (host, port_str) = if let Some(bracketed) = host_port.strip_prefix('[') {
        let (h, tail) = bracketed
            .split_once("]:")
            .ok_or_else(|| "INVALID_FACET_LINK: invalid IPv6 host:port".to_string())?;
        if h.is_empty() {
            return Err("INVALID_FACET_LINK: empty IPv6 host".into());
        }
        (format!("[{h}]"), tail)
    } else {
        let (h, tail) = host_port
            .rsplit_once(':')
            .ok_or_else(|| "INVALID_FACET_LINK: missing port".to_string())?;
        (h.to_string(), tail)
    };
    if host.is_empty() {
        return Err("INVALID_FACET_LINK: empty host".into());
    }
    let port: u16 = port_str
        .parse()
        .map_err(|_| "INVALID_FACET_LINK: invalid port".to_string())?;
    if port == 0 {
        return Err("INVALID_FACET_LINK: port must be non-zero".into());
    }
    Ok(format!("{host}:{port}"))
}

/// Write a private file atomically with `0o600` (Unix) / owner-only ACL (Windows),
/// `sync_all()` on the temp file, atomic rename/persist, and parent directory fsync on Unix.
pub fn write_private_atomic_synced(path: &Path, data: &[u8]) -> std::io::Result<()> {
    let parent = path.parent().ok_or_else(|| {
        std::io::Error::new(std::io::ErrorKind::InvalidInput, "path has no parent dir")
    })?;
    std::fs::create_dir_all(parent)?;
    crate::util::restrict_dir_private(parent)?;

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let prefix = path
            .file_name()
            .and_then(|n| n.to_str())
            .map(|n| format!(".{n}."))
            .unwrap_or_else(|| ".tmp.".to_string());
        let mut tmp = tempfile::Builder::new()
            .prefix(&prefix)
            .suffix(".tmp")
            .tempfile_in(parent)?;
        tmp.as_file()
            .set_permissions(std::fs::Permissions::from_mode(0o600))?;
        tmp.write_all(data)?;
        tmp.as_file().sync_all()?;
        tmp.persist(path).map_err(|e| e.error)?;
        if let Ok(dir_f) = File::open(parent) {
            dir_f.sync_all()?;
        }
        Ok(())
    }

    #[cfg(windows)]
    {
        crate::util::write_private(path, data)
    }

    #[cfg(not(any(unix, windows)))]
    {
        crate::util::write_private(path, data)
    }
}

/// Append a JSON line to `<managed_root>/audit.jsonl` with private permissions and `sync_all()`.
pub fn append_audit(managed_root: &Path, event: Value) -> Result<(), String> {
    std::fs::create_dir_all(managed_root)
        .map_err(|e| format!("AUDIT_DIR_CREATE_FAILED: {e}"))?;
    crate::util::restrict_dir_private(managed_root)
        .map_err(|e| format!("AUDIT_DIR_PERM_FAILED: {e}"))?;
    let path = managed_root.join("audit.jsonl");
    let mut line = serde_json::to_vec(&event).map_err(|e| format!("AUDIT_ENCODE_FAILED: {e}"))?;
    line.push(b'\n');

    let mut opts = std::fs::OpenOptions::new();
    opts.create(true).append(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut f = opts
        .open(&path)
        .map_err(|e| format!("AUDIT_OPEN_FAILED: {e}"))?;
    f.write_all(&line)
        .map_err(|e| format!("AUDIT_WRITE_FAILED: {e}"))?;
    f.sync_all()
        .map_err(|e| format!("AUDIT_SYNC_FAILED: {e}"))?;
    Ok(())
}

pub fn managed_root(home: &Path) -> PathBuf {
    home.join("facet").join("managed")
}

pub fn tombstone_path_for(home: &Path, workspace_key: &str) -> PathBuf {
    managed_root(home)
        .join("tombstones")
        .join(format!("{workspace_key}.tombstone"))
}

pub fn audit_log_path_for(home: &Path) -> PathBuf {
    managed_root(home).join("audit.jsonl")
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuthorityProof {
    pub issuer: String,
    pub subject: String,
    pub scope: String,
    pub nonce: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LeaseProof {
    pub lease_id: String,
    pub fencing_token: u64,
    pub expires_at_ms: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FreezeProof {
    pub freeze_token: String,
    pub freeze_epoch: u64,
    pub bound_fencing_token: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EnrollmentRequest {
    pub workspace_key: String,
    pub attempt_gen: u64,
    pub req_id: String,
    pub authority: AuthorityProof,
    pub lease: LeaseProof,
    pub freeze: FreezeProof,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EnrollmentReceipt {
    pub attempt_gen: u64,
    pub req_id: String,
    pub enrollment_id: String,
    pub fencing_token: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WitnessProbe {
    Absent,
    Existing(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WitnessEnrollOutcome {
    Committed(EnrollmentReceipt),
    RejectedNoWrite(String),
    Unknown(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ReconcileTruth {
    ConfirmedAbsent,
    CleanedUpExternal(String),
}

impl ReconcileTruth {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::ConfirmedAbsent => "confirmed_absent",
            Self::CleanedUpExternal(_) => "cleaned_up_external",
        }
    }

    pub fn note(&self) -> Option<&str> {
        match self {
            Self::ConfirmedAbsent => None,
            Self::CleanedUpExternal(s) => Some(s.as_str()),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RefusalReason {
    MissingAuthority(String),
    StopBarrierTripped,
    ResultUnknownLatched(String),
    AdmissionDenied(String),
    LeaseUnavailable(String),
    WriterFreezeUnverified(String),
    PriorEnrollmentExists(String),
    WitnessProbeUnavailable(String),
}

impl RefusalReason {
    pub fn code(&self) -> &'static str {
        match self {
            Self::MissingAuthority(_) => "MISSING_AUTHORITY",
            Self::StopBarrierTripped => "STOP_BARRIER_TRIPPED",
            Self::ResultUnknownLatched(_) => "RESULT_UNKNOWN",
            Self::AdmissionDenied(_) => "ADMISSION_DENIED",
            Self::LeaseUnavailable(_) => "LEASE_UNAVAILABLE",
            Self::WriterFreezeUnverified(_) => "WRITER_FREEZE_UNVERIFIED",
            Self::PriorEnrollmentExists(_) => "PRIOR_ENROLLMENT_EXISTS",
            Self::WitnessProbeUnavailable(_) => "WITNESS_PROBE_FAILED",
        }
    }

    pub fn detail(&self) -> Option<&str> {
        match self {
            Self::MissingAuthority(s)
            | Self::ResultUnknownLatched(s)
            | Self::AdmissionDenied(s)
            | Self::LeaseUnavailable(s)
            | Self::WriterFreezeUnverified(s)
            | Self::PriorEnrollmentExists(s)
            | Self::WitnessProbeUnavailable(s) => Some(s.as_str()),
            Self::StopBarrierTripped => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RevokeReason {
    ExplicitRevoke,
    LeaseLost,
    AuthorityRevoked,
    StopBarrier,
}

impl RevokeReason {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::ExplicitRevoke => "explicit_revoke",
            Self::LeaseLost => "lease_lost",
            Self::AuthorityRevoked => "authority_revoked",
            Self::StopBarrier => "stop_barrier",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LaneState {
    Idle,
    PreflightChecking { attempt_gen: u64 },
    PreflightReady { attempt_gen: u64, fencing_token: u64 },
    PreflightRefused { attempt_gen: u64, reason: RefusalReason },
    EnrollmentDispatching { attempt_gen: u64, req_id: String, fencing_token: u64 },
    EnrollmentRejected { attempt_gen: u64, reason: String },
    Enrolled { attempt_gen: u64, receipt: EnrollmentReceipt },
    ResultUnknown { attempt_gen: u64, cause: String },
    StartingService { attempt_gen: u64, receipt: EnrollmentReceipt },
    StartupFailed { attempt_gen: u64, error: String },
    Running { attempt_gen: u64, receipt: EnrollmentReceipt, endpoint: String },
    Revoking { attempt_gen: u64, reason: RevokeReason },
    Revoked { attempt_gen: u64, reason: RevokeReason },
}

impl LaneState {
    pub fn name(&self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::PreflightChecking { .. } => "preflight_checking",
            Self::PreflightReady { .. } => "preflight_ready",
            Self::PreflightRefused { .. } => "preflight_refused",
            Self::EnrollmentDispatching { .. } => "enrollment_dispatching",
            Self::EnrollmentRejected { .. } => "enrollment_rejected",
            Self::Enrolled { .. } => "enrolled",
            Self::ResultUnknown { .. } => "result_unknown",
            Self::StartingService { .. } => "starting_service",
            Self::StartupFailed { .. } => "startup_failed",
            Self::Running { .. } => "running",
            Self::Revoking { .. } => "revoking",
            Self::Revoked { .. } => "revoked",
        }
    }

    /// Sanitized JSON representation (never exposes private keys, tickets, or `facet://` links).
    pub fn to_sanitized_json(&self) -> Value {
        match self {
            Self::Idle => json!({ "state": "idle", "attempt_gen": 0 }),
            Self::PreflightChecking { attempt_gen } => json!({
                "state": "preflight_checking",
                "attempt_gen": attempt_gen,
            }),
            Self::PreflightReady { attempt_gen, fencing_token } => json!({
                "state": "preflight_ready",
                "attempt_gen": attempt_gen,
                "fencing_token": fencing_token,
            }),
            Self::PreflightRefused { attempt_gen, reason } => json!({
                "state": "preflight_refused",
                "attempt_gen": attempt_gen,
                "reason_code": reason.code(),
                "reason": reason.detail(),
            }),
            Self::EnrollmentDispatching { attempt_gen, req_id, fencing_token } => json!({
                "state": "enrollment_dispatching",
                "attempt_gen": attempt_gen,
                "req_id": req_id,
                "fencing_token": fencing_token,
            }),
            Self::EnrollmentRejected { attempt_gen, reason } => json!({
                "state": "enrollment_rejected",
                "attempt_gen": attempt_gen,
                "reason": reason,
            }),
            Self::Enrolled { attempt_gen, receipt } => json!({
                "state": "enrolled",
                "attempt_gen": attempt_gen,
                "enrollment_id": receipt.enrollment_id,
                "fencing_token": receipt.fencing_token,
            }),
            Self::ResultUnknown { attempt_gen, cause } => json!({
                "state": "result_unknown",
                "attempt_gen": attempt_gen,
                "cause": cause,
            }),
            Self::StartingService { attempt_gen, receipt } => json!({
                "state": "starting_service",
                "attempt_gen": attempt_gen,
                "enrollment_id": receipt.enrollment_id,
                "fencing_token": receipt.fencing_token,
            }),
            Self::StartupFailed { attempt_gen, error } => json!({
                "state": "startup_failed",
                "attempt_gen": attempt_gen,
                "error": error,
            }),
            Self::Running { attempt_gen, receipt, endpoint } => json!({
                "state": "running",
                "attempt_gen": attempt_gen,
                "enrollment_id": receipt.enrollment_id,
                "fencing_token": receipt.fencing_token,
                "endpoint": endpoint,
            }),
            Self::Revoking { attempt_gen, reason } => json!({
                "state": "revoking",
                "attempt_gen": attempt_gen,
                "reason": reason.as_str(),
            }),
            Self::Revoked { attempt_gen, reason } => json!({
                "state": "revoked",
                "attempt_gen": attempt_gen,
                "reason": reason.as_str(),
            }),
        }
    }
}

/// Shared synchronous I/O cutoff gate for both ingress (input) and egress (output).
/// Closed synchronously FIRST upon revocation, before waiting for child process termination.
#[derive(Debug)]
pub struct IoGate {
    open: AtomicBool,
    generation: u64,
}

impl IoGate {
    pub fn new_closed(generation: u64) -> Arc<Self> {
        Arc::new(Self {
            open: AtomicBool::new(false),
            generation,
        })
    }

    pub fn open(&self) {
        self.open.store(true, Ordering::SeqCst);
    }

    pub fn close(&self) {
        self.open.store(false, Ordering::SeqCst);
    }

    #[inline]
    pub fn allow_input(&self) -> bool {
        self.open.load(Ordering::SeqCst)
    }

    #[inline]
    pub fn allow_output(&self) -> bool {
        self.open.load(Ordering::SeqCst)
    }

    pub fn generation(&self) -> u64 {
        self.generation
    }
}

pub trait AuthorityVerifier: Send + Sync {
    fn verify(&self, workspace_key: &str) -> Result<AuthorityProof, String>;
}

pub trait LeaseProvider: Send + Sync {
    fn acquire_exclusive(&self, workspace_key: &str) -> Result<LeaseProof, String>;
    fn is_still_held(&self, lease: &LeaseProof) -> bool;
    fn release(&self, lease: &LeaseProof);
}

pub trait WriterFreezeVerifier: Send + Sync {
    fn verify_exclusive_freeze(
        &self,
        workspace_key: &str,
        lease: &LeaseProof,
    ) -> Result<FreezeProof, String>;
    fn is_freeze_intact(&self, freeze: &FreezeProof) -> bool;
}

pub trait Witness: Send + Sync {
    /// Strictly read-only probe for any prior un-reconciled durable enrollment.
    fn probe_readonly(&self, workspace_key: &str) -> Result<WitnessProbe, String>;
    /// Irreversible enrollment boundary: first possible durable write happens here.
    fn enroll(&self, req: EnrollmentRequest) -> WitnessEnrollOutcome;
    /// Optional hook to mark an enrollment reconciled after explicit human verification.
    fn mark_reconciled(&self, _workspace_key: &str, _truth: &ReconcileTruth) -> Result<(), String> {
        Ok(())
    }
}

pub trait RunningServiceHandle: Send + Sync {
    fn endpoint(&self) -> String;
    fn link_file(&self) -> Option<PathBuf> {
        None
    }
    fn terminate_and_reap(&self);
}

pub trait ServiceLauncher: Send + Sync {
    fn launch_once(
        &self,
        workspace_key: &str,
        receipt: &EnrollmentReceipt,
    ) -> Result<Arc<dyn RunningServiceHandle>, String>;
}

/// Real standalone `facet-server --workspaces` launcher (never DevBan, never legacy mode).
pub struct StandaloneFacetLauncher {
    pub facet_server_bin: PathBuf,
    pub browser_bin: PathBuf,
    pub state_root: PathBuf,
    pub listen_addr: String,
}

struct RealFacetHandle {
    endpoint: String,
    link_file: PathBuf,
    pid_file: PathBuf,
    child: Mutex<Option<Child>>,
}

fn kill_child_tree(c: &mut Child) {
    #[cfg(unix)]
    {
        let pid = c.id() as i32;
        if pid > 0 {
            // Child was spawned with process_group(0), so its pgid equals its pid.
            unsafe {
                libc::killpg(pid, libc::SIGKILL);
            }
        }
        let _ = c.kill();
        let _ = c.wait();
    }
    #[cfg(windows)]
    {
        let _ = c.kill();
        let _ = c.wait();
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = c.kill();
        let _ = c.wait();
    }
}

impl RunningServiceHandle for RealFacetHandle {
    fn endpoint(&self) -> String {
        self.endpoint.clone()
    }
    fn link_file(&self) -> Option<PathBuf> {
        Some(self.link_file.clone())
    }
    fn terminate_and_reap(&self) {
        if let Some(mut c) = self.child.lock().unwrap().take() {
            kill_child_tree(&mut c);
            if let Err(e) = std::fs::remove_file(&self.pid_file) {
                if e.kind() != std::io::ErrorKind::NotFound {
                    tracing::warn!(path = %self.pid_file.display(), error = %e, "failed to remove server.pid");
                }
            }
        }
    }
}

impl Drop for RealFacetHandle {
    fn drop(&mut self) {
        self.terminate_and_reap();
    }
}

impl ServiceLauncher for StandaloneFacetLauncher {
    fn launch_once(
        &self,
        workspace_key: &str,
        receipt: &EnrollmentReceipt,
    ) -> Result<Arc<dyn RunningServiceHandle>, String> {
        let ws = validate_workspace_key(workspace_key)?;
        let enr = validate_enrollment_id(&receipt.enrollment_id)?;
        if !self.facet_server_bin.is_file() {
            return Err(format!(
                "FACET_SERVER_MISSING: {}",
                self.facet_server_bin.display()
            ));
        }
        if !self.browser_bin.is_file() {
            return Err(format!(
                "FACET_BROWSER_MISSING: {}",
                self.browser_bin.display()
            ));
        }
        let state_dir = self.state_root.join(format!("{ws}-{enr}"));
        std::fs::create_dir_all(&state_dir)
            .map_err(|e| format!("STATE_DIR_CREATE_FAILED: {e}"))?;
        let _ = crate::util::restrict_dir_private(&state_dir);
        let link_file = state_dir.join("link.txt");
        let log_file = state_dir.join("server.log");
        let pid_file = state_dir.join("server.pid");
        let stdout_log = std::fs::File::create(&log_file)
            .map_err(|e| format!("LOG_CREATE_FAILED: {e}"))?;
        let stderr_log = stdout_log
            .try_clone()
            .map_err(|e| format!("LOG_CLONE_FAILED: {e}"))?;
        let mut cmd = Command::new(&self.facet_server_bin);
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            cmd.env("XDG_RUNTIME_DIR", &state_dir).process_group(0);
        }
        let mut child = cmd
            .arg("--workspaces")
            .arg("--browser")
            .arg(&self.browser_bin)
            .arg("--state")
            .arg(&state_dir)
            .arg("--listen")
            .arg(&self.listen_addr)
            .arg("--public-host")
            .arg("127.0.0.1")
            .arg("about:blank")
            .stdin(Stdio::null())
            .stdout(Stdio::from(stdout_log))
            .stderr(Stdio::from(stderr_log))
            .spawn()
            .map_err(|e| format!("FACET_SPAWN_FAILED: {e}"))?;

        if let Err(e) = write_private_atomic_synced(&pid_file, child.id().to_string().as_bytes()) {
            tracing::warn!(path = %pid_file.display(), error = %e, "failed to persist server.pid");
        }

        let deadline = Instant::now() + Duration::from_secs(20);
        while Instant::now() < deadline {
            if let Ok(Some(status)) = child.try_wait() {
                let _ = std::fs::remove_file(&pid_file);
                return Err(format!("FACET_EXITED_EARLY: {status}"));
            }
            let parsed_endpoint = if link_file.is_file() {
                std::fs::read_to_string(&link_file)
                    .ok()
                    .and_then(|raw| parse_endpoint_from_link(&raw).ok())
            } else {
                None
            };
            let input_up = std::fs::read_to_string(&log_file)
                .map(|log| log.contains("input link up"))
                .unwrap_or(false);
            if let Some(endpoint) = parsed_endpoint {
                if input_up {
                    return Ok(Arc::new(RealFacetHandle {
                        endpoint,
                        link_file,
                        pid_file,
                        child: Mutex::new(Some(child)),
                    }));
                }
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        kill_child_tree(&mut child);
        let _ = std::fs::remove_file(&pid_file);
        Err("FACET_START_TIMEOUT".into())
    }
}

/// Handle returned by `begin_revoke` / `begin_stop_barrier` so callers can tear down
/// viewer bindings & tokens before killing the child process tree and releasing the lease.
pub struct PendingRevoke {
    attempt_gen: u64,
    reason: RevokeReason,
    workspace_key: String,
    audit_path: Option<PathBuf>,
    service: Option<Arc<dyn RunningServiceHandle>>,
    lease: Option<LeaseProof>,
}

impl PendingRevoke {
    pub fn terminate_and_reap(&mut self) {
        if let Some(svc) = self.service.take() {
            svc.terminate_and_reap();
        }
    }

    pub fn finalize(mut self, lane: &ManagedStartupLane) {
        self.terminate_and_reap();
        if let Some(l) = self.lease.take() {
            lane.leases.release(&l);
        }
        {
            let mut g = lane.inner.lock().unwrap();
            if let LaneState::Revoking { attempt_gen, reason } = g.state.clone() {
                if attempt_gen == self.attempt_gen {
                    g.state = LaneState::Revoked {
                        attempt_gen,
                        reason,
                    };
                }
            }
        }
        if let Some(ref audit_path) = self.audit_path {
            if let Some(parent) = audit_path.parent() {
                if let Err(e) = append_audit(
                    parent,
                    json!({
                        "event": "revoked",
                        "workspace_key": self.workspace_key,
                        "attempt_gen": self.attempt_gen,
                        "reason": self.reason.as_str(),
                        "at_ms": crate::util::system_ms(),
                    }),
                ) {
                    tracing::error!(
                        path = %audit_path.display(),
                        error = %e,
                        "failed to append revoke audit log"
                    );
                }
            }
        }
    }
}

struct LaneInner {
    state: LaneState,
    stop_barrier_tripped: bool,
    unknown_latched: Option<String>,
    active_lease: Option<LeaseProof>,
    io_gate: Option<Arc<IoGate>>,
    service: Option<Arc<dyn RunningServiceHandle>>,
}

/// Optional deterministic hook invoked right before/after the atomic irreversible gate (for tests).
pub trait DispatchHook: Send + Sync {
    fn before_commit_gate(&self) {}
    fn after_commit_gate_before_witness(&self) {}
}

pub struct ManagedStartupLane {
    workspace_key: String,
    tombstone_path: Option<PathBuf>,
    audit_log_path: Option<PathBuf>,
    authority: Arc<dyn AuthorityVerifier>,
    leases: Arc<dyn LeaseProvider>,
    freeze: Arc<dyn WriterFreezeVerifier>,
    witness: Arc<dyn Witness>,
    launcher: Arc<dyn ServiceLauncher>,
    hook: Option<Arc<dyn DispatchHook>>,
    next_gen: AtomicU64,
    revoke_tx: Arc<watch::Sender<bool>>,
    inner: Mutex<LaneInner>,
}

impl ManagedStartupLane {
    pub fn new(
        workspace_key: impl Into<String>,
        tombstone_path: Option<PathBuf>,
        authority: Arc<dyn AuthorityVerifier>,
        leases: Arc<dyn LeaseProvider>,
        freeze: Arc<dyn WriterFreezeVerifier>,
        witness: Arc<dyn Witness>,
        launcher: Arc<dyn ServiceLauncher>,
    ) -> Self {
        let latched = tombstone_path
            .as_ref()
            .and_then(|p| std::fs::read_to_string(p).ok())
            .filter(|s| !s.trim().is_empty());
        let initial_state = match &latched {
            Some(cause) => LaneState::ResultUnknown {
                attempt_gen: 0,
                cause: cause.clone(),
            },
            None => LaneState::Idle,
        };
        let (revoke_tx, _) = watch::channel(false);
        Self {
            workspace_key: workspace_key.into(),
            tombstone_path,
            audit_log_path: None,
            authority,
            leases,
            freeze,
            witness,
            launcher,
            hook: None,
            next_gen: AtomicU64::new(1),
            revoke_tx: Arc::new(revoke_tx),
            inner: Mutex::new(LaneInner {
                state: initial_state,
                stop_barrier_tripped: false,
                unknown_latched: latched,
                active_lease: None,
                io_gate: None,
                service: None,
            }),
        }
    }

    pub fn with_hook(mut self, hook: Arc<dyn DispatchHook>) -> Self {
        self.hook = Some(hook);
        self
    }

    pub fn with_audit_log_path(mut self, path: PathBuf) -> Self {
        self.audit_log_path = Some(path);
        self
    }

    pub fn workspace_key(&self) -> &str {
        &self.workspace_key
    }

    pub fn state(&self) -> LaneState {
        self.inner.lock().unwrap().state.clone()
    }

    pub fn state_snapshot(&self) -> Value {
        let g = self.inner.lock().unwrap();
        let mut obj = g.state.to_sanitized_json();
        if let Some(map) = obj.as_object_mut() {
            map.insert("workspace_key".into(), json!(self.workspace_key));
            map.insert(
                "stop_barrier_tripped".into(),
                json!(g.stop_barrier_tripped),
            );
            map.insert(
                "unknown_latched".into(),
                json!(g.unknown_latched.is_some()),
            );
            let io_open = g
                .io_gate
                .as_ref()
                .map(|io| io.allow_input() && io.allow_output())
                .unwrap_or(false);
            map.insert("io_open".into(), json!(io_open));
        }
        obj
    }

    pub fn io_gate(&self) -> Option<Arc<IoGate>> {
        self.inner.lock().unwrap().io_gate.clone()
    }

    pub fn revoke_signal(&self) -> watch::Receiver<bool> {
        self.revoke_tx.subscribe()
    }

    pub fn service_handle(&self) -> Option<Arc<dyn RunningServiceHandle>> {
        self.inner.lock().unwrap().service.clone()
    }

    fn effective_audit_dir(&self) -> Option<PathBuf> {
        if let Some(ref p) = self.audit_log_path {
            return p.parent().map(Path::to_path_buf);
        }
        self.tombstone_path
            .as_ref()
            .and_then(|p| p.parent())
            .map(|parent| {
                if parent.file_name().and_then(|n| n.to_str()) == Some("tombstones") {
                    parent.parent().unwrap_or(parent).to_path_buf()
                } else {
                    parent.to_path_buf()
                }
            })
    }

    fn write_audit(&self, event: Value) -> Result<(), String> {
        if let Some(dir) = self.effective_audit_dir() {
            append_audit(&dir, event)?;
        }
        Ok(())
    }

    /// Synchronous step ① of stop barrier: closes IoGate and broadcasts `revoke_tx = true`.
    /// Returns `Some(PendingRevoke)` if a running/starting/enrolled service must be torn down.
    pub fn begin_stop_barrier(&self) -> Option<PendingRevoke> {
        let mut g = self.inner.lock().unwrap();
        g.stop_barrier_tripped = true;
        if let Some(ref io) = g.io_gate {
            io.close();
        }
        let _ = self.revoke_tx.send(true);
        match &g.state {
            LaneState::Running { attempt_gen, .. }
            | LaneState::StartingService { attempt_gen, .. }
            | LaneState::Enrolled { attempt_gen, .. } => {
                let ag = *attempt_gen;
                g.state = LaneState::Revoking {
                    attempt_gen: ag,
                    reason: RevokeReason::StopBarrier,
                };
                Some(PendingRevoke {
                    attempt_gen: ag,
                    reason: RevokeReason::StopBarrier,
                    workspace_key: self.workspace_key.clone(),
                    audit_path: self.effective_audit_dir().map(|d| d.join("audit.jsonl")),
                    service: g.service.take(),
                    lease: g.active_lease.take(),
                })
            }
            _ => None,
        }
    }

    /// Trips the stop/admission barrier. Precedes any irreversible path; if already
    /// running/starting, synchronously closes IoGate first and revokes.
    pub fn trip_stop_barrier(&self) {
        if let Some(pending) = self.begin_stop_barrier() {
            pending.finalize(self);
        }
    }

    /// Synchronous step ① of revocation: closes IoGate and broadcasts `revoke_tx = true`
    /// BEFORE reaping the service or releasing the lease.
    pub fn begin_revoke(&self, reason: RevokeReason) -> Option<PendingRevoke> {
        let mut g = self.inner.lock().unwrap();
        if let Some(ref io) = g.io_gate {
            io.close();
        }
        let _ = self.revoke_tx.send(true);
        let ag = match &g.state {
            LaneState::Running { attempt_gen, .. }
            | LaneState::StartingService { attempt_gen, .. }
            | LaneState::Enrolled { attempt_gen, .. } => *attempt_gen,
            LaneState::Revoking { .. } | LaneState::Revoked { .. } => {
                return None;
            }
            _ => {
                g.stop_barrier_tripped = true;
                return None;
            }
        };
        g.stop_barrier_tripped = true;
        g.state = LaneState::Revoking {
            attempt_gen: ag,
            reason: reason.clone(),
        };
        Some(PendingRevoke {
            attempt_gen: ag,
            reason,
            workspace_key: self.workspace_key.clone(),
            audit_path: self.effective_audit_dir().map(|d| d.join("audit.jsonl")),
            service: g.service.take(),
            lease: g.active_lease.take(),
        })
    }

    /// Explicit ongoing revocation: synchronously closes IoGate (cutting BOTH input and output)
    /// and signals `revoke_tx` BEFORE reaping the service and releasing the lease.
    pub fn revoke(&self, reason: RevokeReason) {
        if let Some(pending) = self.begin_revoke(reason) {
            pending.finalize(self);
        }
    }

    /// Explicitly reconciles a latched `ResultUnknown` state back to `Idle` once external
    /// Witness ground truth has been verified and resolved.
    /// Appends an audit entry and verifies the tombstone file is removed.
    pub fn reconcile(&self, truth: ReconcileTruth) -> Result<(), String> {
        let mut g = self.inner.lock().unwrap();
        if !matches!(g.state, LaneState::ResultUnknown { .. }) && g.unknown_latched.is_none() {
            return Err("NOT_IN_RESULT_UNKNOWN".into());
        }
        // Write audit entry first; fail closed if audit trail cannot be persisted.
        if self.effective_audit_dir().is_some() {
            self.write_audit(json!({
                "event": "reconcile",
                "workspace_key": self.workspace_key,
                "truth": truth.as_str(),
                "note": truth.note(),
                "previous_cause": g.unknown_latched,
                "at_ms": crate::util::system_ms(),
            }))?;
        }
        // Remove tombstone file; any error other than NotFound keeps the latch intact.
        if let Some(ref path) = self.tombstone_path {
            match std::fs::remove_file(path) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => {
                    return Err(format!("TOMBSTONE_REMOVE_FAILED: {e}"));
                }
            }
        }
        self.witness.mark_reconciled(&self.workspace_key, &truth)?;
        g.unknown_latched = None;
        g.stop_barrier_tripped = false;
        g.state = LaneState::Idle;
        Ok(())
    }

    fn latch_unknown(&self, attempt_gen: u64, cause: String) -> LaneState {
        if let Some(ref path) = self.tombstone_path {
            if let Err(e) = write_private_atomic_synced(path, cause.as_bytes()) {
                tracing::error!(
                    workspace = %self.workspace_key,
                    path = %path.display(),
                    error = %e,
                    cause = %cause,
                    "failed to persist ResultUnknown tombstone; keeping in-memory latch"
                );
            }
        }
        if let Err(e) = self.write_audit(json!({
            "event": "result_unknown_latched",
            "workspace_key": self.workspace_key,
            "attempt_gen": attempt_gen,
            "cause": cause,
            "at_ms": crate::util::system_ms(),
        })) {
            tracing::error!(
                workspace = %self.workspace_key,
                error = %e,
                "failed to append result_unknown audit log"
            );
        }
        let mut g = self.inner.lock().unwrap();
        if let Some(ref io) = g.io_gate {
            io.close();
        }
        let _ = self.revoke_tx.send(true);
        if let Some(l) = g.active_lease.take() {
            self.leases.release(&l);
        }
        g.unknown_latched = Some(cause.clone());
        g.state = LaneState::ResultUnknown {
            attempt_gen,
            cause: cause.clone(),
        };
        g.state.clone()
    }

    /// Executes Phases (a) -> (b) -> (c) strictly in order with zero silent retries.
    pub fn start(&self) -> LaneState {
        let attempt_gen = self.next_gen.fetch_add(1, Ordering::SeqCst);

        // ---- Phase (a): Read-Only Preflight (ZERO durable writes) ----
        if let Err(e) = validate_workspace_key(&self.workspace_key) {
            let mut g = self.inner.lock().unwrap();
            g.state = LaneState::PreflightRefused {
                attempt_gen,
                reason: RefusalReason::AdmissionDenied(e),
            };
            return g.state.clone();
        }

        {
            let mut g = self.inner.lock().unwrap();
            if let Some(ref cause) = g.unknown_latched {
                return LaneState::ResultUnknown {
                    attempt_gen: 0,
                    cause: cause.clone(),
                };
            }
            if matches!(g.state, LaneState::ResultUnknown { .. }) {
                return g.state.clone();
            }
            if g.stop_barrier_tripped {
                g.state = LaneState::PreflightRefused {
                    attempt_gen,
                    reason: RefusalReason::StopBarrierTripped,
                };
                return g.state.clone();
            }
            if matches!(
                g.state,
                LaneState::Running { .. }
                    | LaneState::StartingService { .. }
                    | LaneState::EnrollmentDispatching { .. }
                    | LaneState::Revoking { .. }
            ) {
                return LaneState::PreflightRefused {
                    attempt_gen,
                    reason: RefusalReason::AdmissionDenied("LANE_BUSY".into()),
                };
            }
            g.state = LaneState::PreflightChecking { attempt_gen };
        }

        // 1. Verify independent authority BEFORE any lease/freeze/witness write.
        let authority = match self.authority.verify(&self.workspace_key) {
            Ok(a) => a,
            Err(e) => {
                let mut g = self.inner.lock().unwrap();
                g.state = LaneState::PreflightRefused {
                    attempt_gen,
                    reason: RefusalReason::MissingAuthority(e),
                };
                return g.state.clone();
            }
        };

        // 2. Read-only Witness probe: detect prior un-reconciled durable enrollment.
        match self.witness.probe_readonly(&self.workspace_key) {
            Ok(WitnessProbe::Absent) => {}
            Ok(WitnessProbe::Existing(existing_id)) => {
                let mut g = self.inner.lock().unwrap();
                g.state = LaneState::PreflightRefused {
                    attempt_gen,
                    reason: RefusalReason::PriorEnrollmentExists(existing_id),
                };
                return g.state.clone();
            }
            Err(e) => {
                // Fail-closed: cannot prove durable intent is absent.
                return self.latch_unknown(attempt_gen, format!("WITNESS_PROBE_FAILED: {e}"));
            }
        }

        // 3. Acquire original exclusive lease.
        let lease = match self.leases.acquire_exclusive(&self.workspace_key) {
            Ok(l) => l,
            Err(e) => {
                let mut g = self.inner.lock().unwrap();
                g.state = LaneState::PreflightRefused {
                    attempt_gen,
                    reason: RefusalReason::LeaseUnavailable(e),
                };
                return g.state.clone();
            }
        };

        // 4. Obtain independently verified writer freeze bound to the held lease.
        let freeze = match self
            .freeze
            .verify_exclusive_freeze(&self.workspace_key, &lease)
        {
            Ok(f) if f.bound_fencing_token == lease.fencing_token => f,
            Ok(_) => {
                self.leases.release(&lease);
                let mut g = self.inner.lock().unwrap();
                g.state = LaneState::PreflightRefused {
                    attempt_gen,
                    reason: RefusalReason::WriterFreezeUnverified(
                        "FREEZE_FENCING_TOKEN_MISMATCH".into(),
                    ),
                };
                return g.state.clone();
            }
            Err(e) => {
                self.leases.release(&lease);
                let mut g = self.inner.lock().unwrap();
                g.state = LaneState::PreflightRefused {
                    attempt_gen,
                    reason: RefusalReason::WriterFreezeUnverified(e),
                };
                return g.state.clone();
            }
        };

        // Enter PreflightReady (still zero durable writes).
        {
            let mut g = self.inner.lock().unwrap();
            if g.stop_barrier_tripped {
                self.leases.release(&lease);
                g.state = LaneState::PreflightRefused {
                    attempt_gen,
                    reason: RefusalReason::StopBarrierTripped,
                };
                return g.state.clone();
            }
            g.active_lease = Some(lease.clone());
            g.state = LaneState::PreflightReady {
                attempt_gen,
                fencing_token: lease.fencing_token,
            };
        }

        if let Some(ref h) = self.hook {
            h.before_commit_gate();
        }

        // ---- Phase (b): Atomic Irreversible Enrollment Boundary ----
        let req_id = format!("req-{}-{}", attempt_gen, lease.fencing_token);
        {
            let mut g = self.inner.lock().unwrap();
            if g.stop_barrier_tripped {
                if let Some(l) = g.active_lease.take() {
                    self.leases.release(&l);
                }
                g.state = LaneState::PreflightRefused {
                    attempt_gen,
                    reason: RefusalReason::StopBarrierTripped,
                };
                return g.state.clone();
            }
            if !self.leases.is_still_held(&lease) {
                if let Some(l) = g.active_lease.take() {
                    self.leases.release(&l);
                }
                g.state = LaneState::PreflightRefused {
                    attempt_gen,
                    reason: RefusalReason::LeaseUnavailable("LEASE_EXPIRED_BEFORE_DISPATCH".into()),
                };
                return g.state.clone();
            }
            if !self.freeze.is_freeze_intact(&freeze) {
                if let Some(l) = g.active_lease.take() {
                    self.leases.release(&l);
                }
                g.state = LaneState::PreflightRefused {
                    attempt_gen,
                    reason: RefusalReason::WriterFreezeUnverified(
                        "FREEZE_BROKEN_BEFORE_DISPATCH".into(),
                    ),
                };
                return g.state.clone();
            }
            // Irreversible point crossed: any subsequent failure/stop latches ResultUnknown.
            g.state = LaneState::EnrollmentDispatching {
                attempt_gen,
                req_id: req_id.clone(),
                fencing_token: lease.fencing_token,
            };
        }

        if let Some(ref h) = self.hook {
            h.after_commit_gate_before_witness();
        }

        // If stop barrier tripped AFTER crossing commit gate, we must latch ResultUnknown
        // (never downgrade back to PreflightRefused).
        if self.inner.lock().unwrap().stop_barrier_tripped {
            return self.latch_unknown(attempt_gen, "STOP_TRIPPED_IN_FLIGHT".into());
        }

        let enroll_req = EnrollmentRequest {
            workspace_key: self.workspace_key.clone(),
            attempt_gen,
            req_id: req_id.clone(),
            authority,
            lease: lease.clone(),
            freeze,
        };

        let receipt = match self.witness.enroll(enroll_req) {
            WitnessEnrollOutcome::Committed(r)
                if r.attempt_gen == attempt_gen
                    && r.req_id == req_id
                    && r.fencing_token == lease.fencing_token =>
            {
                r
            }
            WitnessEnrollOutcome::Committed(_) => {
                // Stale/mismatched receipt cannot be trusted.
                return self.latch_unknown(attempt_gen, "WITNESS_RECEIPT_MISMATCH".into());
            }
            WitnessEnrollOutcome::RejectedNoWrite(reason) => {
                let mut g = self.inner.lock().unwrap();
                if let Some(l) = g.active_lease.take() {
                    self.leases.release(&l);
                }
                g.state = LaneState::EnrollmentRejected {
                    attempt_gen,
                    reason,
                };
                return g.state.clone();
            }
            WitnessEnrollOutcome::Unknown(cause) => {
                return self.latch_unknown(attempt_gen, cause);
            }
        };

        // ---- Phase (c): One-Shot Service Startup Decision (never retried) ----
        let io_gate = IoGate::new_closed(attempt_gen);
        {
            let mut g = self.inner.lock().unwrap();
            if g.stop_barrier_tripped {
                if let Some(l) = g.active_lease.take() {
                    self.leases.release(&l);
                }
                g.state = LaneState::Revoked {
                    attempt_gen,
                    reason: RevokeReason::StopBarrier,
                };
                return g.state.clone();
            }
            g.io_gate = Some(io_gate.clone());
            g.state = LaneState::StartingService {
                attempt_gen,
                receipt: receipt.clone(),
            };
        }

        let handle = match self.launcher.launch_once(&self.workspace_key, &receipt) {
            Ok(h) => h,
            Err(e) => {
                let mut g = self.inner.lock().unwrap();
                if let Some(l) = g.active_lease.take() {
                    self.leases.release(&l);
                }
                g.state = LaneState::StartupFailed {
                    attempt_gen,
                    error: e,
                };
                return g.state.clone();
            }
        };

        let endpoint = handle.endpoint();
        {
            let mut g = self.inner.lock().unwrap();
            if g.stop_barrier_tripped || !self.leases.is_still_held(&lease) {
                drop(g);
                io_gate.close();
                let _ = self.revoke_tx.send(true);
                handle.terminate_and_reap();
                let mut g = self.inner.lock().unwrap();
                if let Some(l) = g.active_lease.take() {
                    self.leases.release(&l);
                }
                g.state = LaneState::Revoked {
                    attempt_gen,
                    reason: RevokeReason::StopBarrier,
                };
                return g.state.clone();
            }
            g.service = Some(handle);
            // Open IoGate only after service is healthy AND revocation/lease checks pass.
            let _ = self.revoke_tx.send_replace(false);
            io_gate.open();
            g.state = LaneState::Running {
                attempt_gen,
                receipt,
                endpoint,
            };
            g.state.clone()
        }
    }
}

// ================================================================ Production Local Implementations

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct OwnerAuthorityTicket {
    pub workspace_key: String,
    pub scope: String,
    pub nonce: String,
    pub issued_at_ms: i64,
    pub expires_at_ms: i64,
    pub issuer: String,
    pub signature_b64: String,
}

impl OwnerAuthorityTicket {
    fn canonical_message(
        workspace_key: &str,
        scope: &str,
        nonce: &str,
        expires_at_ms: i64,
    ) -> Vec<u8> {
        format!("looklook-managed-auth-v1\n{workspace_key}\n{scope}\n{nonce}\n{expires_at_ms}")
            .into_bytes()
    }
}

/// Local Ed25519 owner authority verifier backed by `<managed_root>/authority.key`
/// and `<managed_root>/revoked_nonces.json`.
///
/// SECURITY: `verify()` / `verify_ticket()` NEVER generates keys and NEVER auto-issues tickets.
pub struct LocalOwnerAuthorityVerifier {
    root: PathBuf,
    key_path: PathBuf,
    revoked_path: PathBuf,
    lock: Mutex<()>,
}

impl LocalOwnerAuthorityVerifier {
    pub fn new(managed_root: PathBuf) -> Self {
        Self {
            key_path: managed_root.join("authority.key"),
            revoked_path: managed_root.join("revoked_nonces.json"),
            root: managed_root,
            lock: Mutex::new(()),
        }
    }

    fn load_signing_key(&self) -> Result<SigningKey, String> {
        let bytes = std::fs::read(&self.key_path)
            .map_err(|e| format!("MISSING_AUTHORITY: authority key unavailable ({e})"))?;
        let arr: [u8; 32] = bytes
            .try_into()
            .map_err(|_| "MISSING_AUTHORITY: authority key corrupt".to_string())?;
        Ok(SigningKey::from_bytes(&arr))
    }

    fn load_or_create_signing_key_for_issue(&self) -> Result<SigningKey, String> {
        if self.key_path.is_file() {
            return self.load_signing_key();
        }
        std::fs::create_dir_all(&self.root)
            .map_err(|e| format!("AUTHORITY_DIR_CREATE_FAILED: {e}"))?;
        crate::util::restrict_dir_private(&self.root)
            .map_err(|e| format!("AUTHORITY_DIR_PERM_FAILED: {e}"))?;
        let key_bytes = crate::util::random_bytes::<32>();
        write_private_atomic_synced(&self.key_path, &key_bytes)
            .map_err(|e| format!("AUTHORITY_KEY_WRITE_FAILED: {e}"))?;
        Ok(SigningKey::from_bytes(&key_bytes))
    }

    fn issuer_from_verifying_key(vk: &VerifyingKey) -> String {
        use sha2::{Digest, Sha256};
        let digest = Sha256::digest(vk.to_bytes());
        let hex: String = digest[..6].iter().map(|b| format!("{b:02x}")).collect();
        format!("looklook-local-owner:{hex}")
    }

    fn load_revoked_nonces(&self) -> Result<HashSet<String>, String> {
        match std::fs::read_to_string(&self.revoked_path) {
            Ok(raw) => serde_json::from_str::<HashSet<String>>(&raw)
                .map_err(|e| format!("MISSING_AUTHORITY: revoked_nonces corrupt ({e})")),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(HashSet::new()),
            Err(e) => Err(format!("MISSING_AUTHORITY: revoked_nonces unreadable ({e})")),
        }
    }

    fn save_revoked_nonces(&self, set: &HashSet<String>) -> Result<(), String> {
        let data = serde_json::to_vec(set)
            .map_err(|e| format!("MISSING_AUTHORITY: serialize revoked_nonces ({e})"))?;
        write_private_atomic_synced(&self.revoked_path, &data)
            .map_err(|e| format!("MISSING_AUTHORITY: persist revoked_nonces ({e})"))
    }

    /// Explicitly issues a short-lived Ed25519 owner authorization ticket.
    /// Must ONLY be called from an explicit owner-only authorization endpoint.
    pub fn issue_owner_ticket(
        &self,
        workspace_key: &str,
        scope: &str,
        ttl_ms: u64,
    ) -> Result<OwnerAuthorityTicket, String> {
        let ws = validate_workspace_key(workspace_key)?;
        if scope.trim().is_empty() || scope.len() > 64 {
            return Err("INVALID_SCOPE".into());
        }
        let ttl_clamped = ttl_ms.clamp(1_000, 900_000) as i64;
        let _g = self.lock.lock().unwrap();
        let sk = self.load_or_create_signing_key_for_issue()?;
        let vk = sk.verifying_key();
        let issuer = Self::issuer_from_verifying_key(&vk);
        let nonce = format!("n-{}-{}", crate::util::system_ms(), crate::util::random_id(12));
        let issued_at_ms = crate::util::system_ms();
        let expires_at_ms = issued_at_ms.saturating_add(ttl_clamped);
        let msg = OwnerAuthorityTicket::canonical_message(&ws, scope, &nonce, expires_at_ms);
        let sig = sk.sign(&msg);
        Ok(OwnerAuthorityTicket {
            workspace_key: ws,
            scope: scope.to_string(),
            nonce,
            issued_at_ms,
            expires_at_ms,
            issuer,
            signature_b64: base64::engine::general_purpose::STANDARD.encode(sig.to_bytes()),
        })
    }

    pub fn revoke_nonce(&self, nonce: &str) -> Result<(), String> {
        if nonce.trim().is_empty() {
            return Err("INVALID_NONCE".into());
        }
        let _g = self.lock.lock().unwrap();
        let mut set = self.load_revoked_nonces()?;
        set.insert(nonce.to_string());
        self.save_revoked_nonces(&set)
    }

    /// Strictly verifies a caller-presented ticket and consumes its nonce (one-time use).
    /// NEVER generates keys or issues tickets.
    pub fn verify_and_consume_ticket(
        &self,
        workspace_key: &str,
        expected_scope: &str,
        ticket: &OwnerAuthorityTicket,
    ) -> Result<AuthorityProof, String> {
        let ws = validate_workspace_key(workspace_key)
            .map_err(|e| format!("MISSING_AUTHORITY: {e}"))?;
        if ticket.workspace_key != ws {
            return Err("MISSING_AUTHORITY: workspace_key mismatch".into());
        }
        if ticket.scope != expected_scope {
            return Err("MISSING_AUTHORITY: scope mismatch".into());
        }
        if ticket.nonce.trim().is_empty() {
            return Err("MISSING_AUTHORITY: empty nonce".into());
        }
        let now = crate::util::system_ms();
        if now >= ticket.expires_at_ms {
            return Err("MISSING_AUTHORITY: ticket expired".into());
        }
        let _g = self.lock.lock().unwrap();
        let sk = self.load_signing_key()?;
        let vk = sk.verifying_key();
        let expected_issuer = Self::issuer_from_verifying_key(&vk);
        if ticket.issuer != expected_issuer {
            return Err("MISSING_AUTHORITY: issuer mismatch".into());
        }
        let sig_bytes = base64::engine::general_purpose::STANDARD
            .decode(ticket.signature_b64.trim())
            .map_err(|_| "MISSING_AUTHORITY: invalid signature encoding".to_string())?;
        let sig_arr: [u8; 64] = sig_bytes
            .try_into()
            .map_err(|_| "MISSING_AUTHORITY: invalid signature length".to_string())?;
        let sig = Signature::from_bytes(&sig_arr);
        let msg = OwnerAuthorityTicket::canonical_message(
            &ticket.workspace_key,
            &ticket.scope,
            &ticket.nonce,
            ticket.expires_at_ms,
        );
        vk.verify(&msg, &sig)
            .map_err(|_| "MISSING_AUTHORITY: signature verification failed".to_string())?;

        let mut revoked = self.load_revoked_nonces()?;
        if revoked.contains(&ticket.nonce) {
            return Err("MISSING_AUTHORITY: ticket nonce already used or revoked".into());
        }
        revoked.insert(ticket.nonce.clone());
        self.save_revoked_nonces(&revoked)?;

        Ok(AuthorityProof {
            issuer: expected_issuer,
            subject: "owner".into(),
            scope: ticket.scope.clone(),
            nonce: ticket.nonce.clone(),
        })
    }
}

impl AuthorityVerifier for LocalOwnerAuthorityVerifier {
    fn verify(&self, _workspace_key: &str) -> Result<AuthorityProof, String> {
        // No ticket presented -> always fail closed (NEVER auto-issue).
        Err("MISSING_AUTHORITY: explicit owner authority ticket required".into())
    }
}

/// Per-start verifier binding a caller-supplied `OwnerAuthorityTicket` to the shared
/// `LocalOwnerAuthorityVerifier`. Never auto-issues tickets.
pub struct TicketBoundAuthorityVerifier {
    authority: Arc<LocalOwnerAuthorityVerifier>,
    expected_scope: String,
    ticket: Option<OwnerAuthorityTicket>,
}

impl TicketBoundAuthorityVerifier {
    pub fn new(
        authority: Arc<LocalOwnerAuthorityVerifier>,
        expected_scope: impl Into<String>,
        ticket: Option<OwnerAuthorityTicket>,
    ) -> Self {
        Self {
            authority,
            expected_scope: expected_scope.into(),
            ticket,
        }
    }
}

impl AuthorityVerifier for TicketBoundAuthorityVerifier {
    fn verify(&self, workspace_key: &str) -> Result<AuthorityProof, String> {
        let Some(ref ticket) = self.ticket else {
            return Err("MISSING_AUTHORITY: ticket missing".into());
        };
        self.authority
            .verify_and_consume_ticket(workspace_key, &self.expected_scope, ticket)
    }
}

struct HeldLease {
    _file: File,
    expires_at_ms: u64,
}

/// Exclusive non-blocking OS file lock lease provider backed by `<managed_root>/locks/<ws>.lock`
/// with persistent monotonically incrementing fencing tokens in `locks/<ws>.fence`.
pub struct FileLeaseProvider {
    locks_dir: PathBuf,
    ttl_ms: u64,
    held: Mutex<HashMap<String, HeldLease>>,
}

impl FileLeaseProvider {
    pub fn new(managed_root: PathBuf) -> Self {
        Self {
            locks_dir: managed_root.join("locks"),
            ttl_ms: DEFAULT_LEASE_TTL_MS,
            held: Mutex::new(HashMap::new()),
        }
    }

    pub fn with_ttl_ms(mut self, ttl_ms: u64) -> Self {
        self.ttl_ms = ttl_ms.max(1_000);
        self
    }

    fn read_and_bump_fence(&self, ws: &str) -> Result<u64, String> {
        let fence_path = self.locks_dir.join(format!("{ws}.fence"));
        let current = match std::fs::read_to_string(&fence_path) {
            Ok(raw) => raw
                .trim()
                .parse::<u64>()
                .map_err(|e| format!("FENCE_CORRUPT: {e}"))?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => 0,
            Err(e) => return Err(format!("FENCE_READ_FAILED: {e}")),
        };
        let next = current
            .checked_add(1)
            .ok_or_else(|| "FENCE_OVERFLOW".to_string())?;
        write_private_atomic_synced(&fence_path, next.to_string().as_bytes())
            .map_err(|e| format!("FENCE_WRITE_FAILED: {e}"))?;
        Ok(next)
    }
}

impl LeaseProvider for FileLeaseProvider {
    fn acquire_exclusive(&self, workspace_key: &str) -> Result<LeaseProof, String> {
        let ws = validate_workspace_key(workspace_key)?;
        std::fs::create_dir_all(&self.locks_dir)
            .map_err(|e| format!("LOCKS_DIR_CREATE_FAILED: {e}"))?;
        crate::util::restrict_dir_private(&self.locks_dir)
            .map_err(|e| format!("LOCKS_DIR_PERM_FAILED: {e}"))?;
        let lock_path = self.locks_dir.join(format!("{ws}.lock"));

        let file = {
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                use std::os::unix::io::AsRawFd;
                let f = std::fs::OpenOptions::new()
                    .read(true)
                    .write(true)
                    .create(true)
                    .mode(0o600)
                    .open(&lock_path)
                    .map_err(|e| format!("LEASE_OPEN_FAILED: {e}"))?;
                let rc = unsafe { libc::flock(f.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
                if rc != 0 {
                    let err = std::io::Error::last_os_error();
                    return Err(format!("LEASE_LOCKED: {err}"));
                }
                f
            }
            #[cfg(windows)]
            {
                use std::os::windows::fs::OpenOptionsExt;
                // share_mode(0) grants an OS-enforced exclusive non-blocking lock without extra deps.
                std::fs::OpenOptions::new()
                    .read(true)
                    .write(true)
                    .create(true)
                    .share_mode(0)
                    .open(&lock_path)
                    .map_err(|e| format!("LEASE_LOCKED: {e}"))?
            }
            #[cfg(not(any(unix, windows)))]
            {
                return Err("LEASE_UNSUPPORTED_PLATFORM".into());
            }
        };

        let fencing_token = self.read_and_bump_fence(&ws)?;
        let now_ms = crate::util::system_ms().max(0) as u64;
        let expires_at_ms = now_ms.saturating_add(self.ttl_ms);
        let lease_id = format!("lease-{ws}-{fencing_token}-{}", crate::util::random_id(8));
        self.held.lock().unwrap().insert(
            lease_id.clone(),
            HeldLease {
                _file: file,
                expires_at_ms,
            },
        );
        Ok(LeaseProof {
            lease_id,
            fencing_token,
            expires_at_ms,
        })
    }

    fn is_still_held(&self, lease: &LeaseProof) -> bool {
        let now_ms = crate::util::system_ms().max(0) as u64;
        self.held
            .lock()
            .unwrap()
            .get(&lease.lease_id)
            .is_some_and(|h| now_ms < h.expires_at_ms && h.expires_at_ms == lease.expires_at_ms)
    }

    fn release(&self, lease: &LeaseProof) {
        let _ = self.held.lock().unwrap().remove(&lease.lease_id);
        // Dropping `File` releases flock / share_mode(0) lock automatically.
    }
}

fn is_pid_alive(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    #[cfg(unix)]
    {
        let rc = unsafe { libc::kill(pid as i32, 0) };
        if rc == 0 {
            return true;
        }
        matches!(
            std::io::Error::last_os_error().raw_os_error(),
            Some(libc::EPERM)
        )
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::Foundation::{CloseHandle, STILL_ACTIVE};
        use windows_sys::Win32::System::Threading::{
            GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
        };
        unsafe {
            let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if handle.is_null() {
                return false;
            }
            let mut code: u32 = 0;
            let ok = GetExitCodeProcess(handle, &mut code);
            CloseHandle(handle);
            ok != 0 && code == STILL_ACTIVE as u32
        }
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = pid;
        false
    }
}

/// Verifies the exclusive lease is still held and no lingering active `server.pid` writer
/// exists under `<state_root>/<workspace_key>-*`.
pub struct LocalProcessFreezeVerifier {
    state_root: PathBuf,
    leases: Arc<dyn LeaseProvider>,
    verified: Mutex<HashMap<String, (String, LeaseProof)>>,
}

impl LocalProcessFreezeVerifier {
    pub fn new(state_root: PathBuf, leases: Arc<dyn LeaseProvider>) -> Self {
        Self {
            state_root,
            leases,
            verified: Mutex::new(HashMap::new()),
        }
    }

    fn find_active_writer_pid(&self, ws: &str) -> Result<Option<u32>, String> {
        let prefix = format!("{ws}-");
        let entries = match std::fs::read_dir(&self.state_root) {
            Ok(it) => it,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(format!("STATE_ROOT_UNREADABLE: {e}")),
        };
        for entry in entries.flatten() {
            let name = entry.file_name();
            let Some(name_str) = name.to_str() else {
                continue;
            };
            if !name_str.starts_with(&prefix) {
                continue;
            }
            let pid_file = entry.path().join("server.pid");
            if !pid_file.is_file() {
                continue;
            }
            let raw = std::fs::read_to_string(&pid_file)
                .map_err(|e| format!("PID_FILE_UNREADABLE: {e}"))?;
            let pid: u32 = raw
                .trim()
                .parse()
                .map_err(|_| "PID_FILE_CORRUPT".to_string())?;
            if is_pid_alive(pid) {
                return Ok(Some(pid));
            }
        }
        Ok(None)
    }
}

impl WriterFreezeVerifier for LocalProcessFreezeVerifier {
    fn verify_exclusive_freeze(
        &self,
        workspace_key: &str,
        lease: &LeaseProof,
    ) -> Result<FreezeProof, String> {
        let ws = validate_workspace_key(workspace_key)?;
        if !self.leases.is_still_held(lease) {
            return Err("LEASE_NOT_HELD".into());
        }
        if let Some(pid) = self.find_active_writer_pid(&ws)? {
            return Err(format!("ACTIVE_WRITER_PID: {pid}"));
        }
        let freeze_token = format!("freeze-{ws}-{}-{}", lease.fencing_token, crate::util::random_id(8));
        self.verified
            .lock()
            .unwrap()
            .insert(freeze_token.clone(), (ws, lease.clone()));
        Ok(FreezeProof {
            freeze_token,
            freeze_epoch: lease.fencing_token,
            bound_fencing_token: lease.fencing_token,
        })
    }

    fn is_freeze_intact(&self, freeze: &FreezeProof) -> bool {
        let entry = self.verified.lock().unwrap().get(&freeze.freeze_token).cloned();
        let Some((ws, lease)) = entry else {
            return false;
        };
        if lease.fencing_token != freeze.bound_fencing_token
            || !self.leases.is_still_held(&lease)
        {
            return false;
        }
        matches!(self.find_active_writer_pid(&ws), Ok(None))
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct WitnessRecord {
    workspace_key: String,
    enrollment_id: String,
    attempt_gen: u64,
    req_id: String,
    fencing_token: u64,
    authority_issuer: String,
    authority_nonce: String,
    created_at_ms: i64,
    #[serde(default)]
    reconciled: bool,
    #[serde(default)]
    reconciled_at_ms: Option<i64>,
    #[serde(default)]
    reconcile_truth: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct WitnessLedger {
    version: u32,
    records: Vec<WitnessRecord>,
}

impl Default for WitnessLedger {
    fn default() -> Self {
        Self {
            version: WITNESS_LEDGER_VERSION,
            records: Vec::new(),
        }
    }
}

/// Durable local Witness ledger persisted atomically with fsync at `<managed_root>/witness.json`.
pub struct LocalFileWitness {
    ledger_path: PathBuf,
    lock: Mutex<()>,
}

impl LocalFileWitness {
    pub fn new(managed_root: PathBuf) -> Self {
        Self {
            ledger_path: managed_root.join("witness.json"),
            lock: Mutex::new(()),
        }
    }

    fn read_ledger_readonly(&self) -> Result<Option<WitnessLedger>, String> {
        let raw = match std::fs::read_to_string(&self.ledger_path) {
            Ok(s) => s,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(format!("WITNESS_READ_FAILED: {e}")),
        };
        let ledger: WitnessLedger =
            serde_json::from_str(&raw).map_err(|e| format!("WITNESS_CORRUPT: {e}"))?;
        if ledger.version != WITNESS_LEDGER_VERSION {
            return Err(format!("WITNESS_UNSUPPORTED_VERSION: {}", ledger.version));
        }
        Ok(Some(ledger))
    }

    pub fn has_unreconciled_readonly(&self, workspace_key: &str) -> Result<bool, String> {
        Ok(matches!(
            self.probe_readonly(workspace_key)?,
            WitnessProbe::Existing(_)
        ))
    }

    pub fn reconcile_workspace(
        &self,
        workspace_key: &str,
        truth: &ReconcileTruth,
    ) -> Result<usize, String> {
        let ws = validate_workspace_key(workspace_key)?;
        let _g = self.lock.lock().unwrap();
        let Some(mut ledger) = self.read_ledger_readonly()? else {
            return Ok(0);
        };
        let now = crate::util::system_ms();
        let mut count = 0usize;
        for rec in &mut ledger.records {
            if rec.workspace_key == ws && !rec.reconciled {
                rec.reconciled = true;
                rec.reconciled_at_ms = Some(now);
                rec.reconcile_truth = Some(truth.as_str().to_string());
                count += 1;
            }
        }
        if count > 0 {
            let data = serde_json::to_vec_pretty(&ledger)
                .map_err(|e| format!("WITNESS_ENCODE_FAILED: {e}"))?;
            write_private_atomic_synced(&self.ledger_path, &data)
                .map_err(|e| format!("WITNESS_RECONCILE_WRITE_FAILED: {e}"))?;
        }
        Ok(count)
    }
}

impl Witness for LocalFileWitness {
    fn probe_readonly(&self, workspace_key: &str) -> Result<WitnessProbe, String> {
        let ws = validate_workspace_key(workspace_key)?;
        let _g = self.lock.lock().unwrap();
        let Some(ledger) = self.read_ledger_readonly()? else {
            return Ok(WitnessProbe::Absent);
        };
        if let Some(rec) = ledger
            .records
            .iter()
            .rev()
            .find(|r| r.workspace_key == ws && !r.reconciled)
        {
            return Ok(WitnessProbe::Existing(rec.enrollment_id.clone()));
        }
        Ok(WitnessProbe::Absent)
    }

    fn enroll(&self, req: EnrollmentRequest) -> WitnessEnrollOutcome {
        let ws = match validate_workspace_key(&req.workspace_key) {
            Ok(w) => w,
            Err(e) => return WitnessEnrollOutcome::RejectedNoWrite(e),
        };
        let _g = self.lock.lock().unwrap();
        let mut ledger = match self.read_ledger_readonly() {
            Ok(Some(l)) => l,
            Ok(None) => WitnessLedger::default(),
            Err(e) => return WitnessEnrollOutcome::Unknown(e),
        };
        if let Some(existing) = ledger
            .records
            .iter()
            .find(|r| r.workspace_key == ws && !r.reconciled)
        {
            return WitnessEnrollOutcome::RejectedNoWrite(format!(
                "PRIOR_ENROLLMENT_EXISTS: {}",
                existing.enrollment_id
            ));
        }
        let enrollment_id = format!("enr-{}-{}", req.attempt_gen, crate::util::random_id(10));
        ledger.records.push(WitnessRecord {
            workspace_key: ws,
            enrollment_id: enrollment_id.clone(),
            attempt_gen: req.attempt_gen,
            req_id: req.req_id.clone(),
            fencing_token: req.lease.fencing_token,
            authority_issuer: req.authority.issuer,
            authority_nonce: req.authority.nonce,
            created_at_ms: crate::util::system_ms(),
            reconciled: false,
            reconciled_at_ms: None,
            reconcile_truth: None,
        });
        let data = match serde_json::to_vec_pretty(&ledger) {
            Ok(d) => d,
            Err(e) => return WitnessEnrollOutcome::RejectedNoWrite(format!("WITNESS_ENCODE: {e}")),
        };
        if let Err(e) = write_private_atomic_synced(&self.ledger_path, &data) {
            // Write outcome may be ambiguous -> MUST latch ResultUnknown tombstone.
            return WitnessEnrollOutcome::Unknown(format!("WITNESS_WRITE_FAILED: {e}"));
        }
        WitnessEnrollOutcome::Committed(EnrollmentReceipt {
            attempt_gen: req.attempt_gen,
            req_id: req.req_id,
            enrollment_id,
            fencing_token: req.lease.fencing_token,
        })
    }

    fn mark_reconciled(&self, workspace_key: &str, truth: &ReconcileTruth) -> Result<(), String> {
        self.reconcile_workspace(workspace_key, truth).map(|_| ())
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct ManagedBinaryStatus {
    pub facet_server: Option<String>,
    pub facet_browser: Option<String>,
    pub server_source: &'static str,
    pub browser_source: &'static str,
    pub ready: bool,
    #[serde(skip)]
    pub facet_server_path: Option<PathBuf>,
    #[serde(skip)]
    pub facet_browser_path: Option<PathBuf>,
}

fn find_on_path(names: &[&str]) -> Option<PathBuf> {
    let path_var = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path_var) {
        for name in names {
            let cand = dir.join(name);
            if cand.is_file() {
                return Some(cand);
            }
        }
    }
    None
}

fn resolve_one_binary(
    home: &Path,
    env_key: &str,
    candidates: &[&str],
) -> (Option<PathBuf>, &'static str) {
    if let Ok(raw) = std::env::var(env_key) {
        let trimmed = raw.trim();
        if !trimmed.is_empty() {
            let p = PathBuf::from(trimmed);
            if p.is_file() {
                return (Some(p), "env");
            }
        }
    }
    for sub in ["bin", "tools"] {
        let dir = home.join(sub);
        for name in candidates {
            let p = dir.join(name);
            if p.is_file() {
                return (Some(p), if sub == "bin" { "home_bin" } else { "home_tools" });
            }
        }
    }
    if let Some(p) = find_on_path(candidates) {
        return (Some(p), "path");
    }
    (None, "missing")
}

/// Strictly read-only detection of standalone `facet-server` and Facet browser binaries.
/// Precedence: env (`FACET_SERVER_BIN`, `FACET_BROWSER_BIN`) -> `<home>/bin/` -> `<home>/tools/` -> `PATH`.
pub fn resolve_managed_binaries(home: &Path) -> ManagedBinaryStatus {
    #[cfg(windows)]
    let server_names = &["facet-server.exe", "facet-server"];
    #[cfg(not(windows))]
    let server_names = &["facet-server"];

    #[cfg(windows)]
    let browser_names = &["facet-browser.exe", "facet-firefox.exe", "facet-browser"];
    #[cfg(not(windows))]
    let browser_names = &["facet-browser", "facet-firefox"];

    let (server_path, server_source) = resolve_one_binary(home, "FACET_SERVER_BIN", server_names);
    let (browser_path, browser_source) =
        resolve_one_binary(home, "FACET_BROWSER_BIN", browser_names);
    let ready = server_path.is_some() && browser_path.is_some();
    ManagedBinaryStatus {
        facet_server: server_path.as_ref().map(|p| p.display().to_string()),
        facet_browser: browser_path.as_ref().map(|p| p.display().to_string()),
        server_source,
        browser_source,
        ready,
        facet_server_path: server_path,
        facet_browser_path: browser_path,
    }
}

// ================================================================ Lazy ManagedRegistry

pub struct ManagedRuntime {
    pub home: PathBuf,
    pub workspace_key: String,
    pub lane: Arc<ManagedStartupLane>,
    pub witness: Arc<LocalFileWitness>,
    server_id: Mutex<Option<String>>,
}

impl ManagedRuntime {
    pub fn new(
        home: PathBuf,
        workspace_key: String,
        lane: Arc<ManagedStartupLane>,
        witness: Arc<LocalFileWitness>,
    ) -> Self {
        Self {
            home,
            workspace_key,
            lane,
            witness,
            server_id: Mutex::new(None),
        }
    }

    pub fn io_gate(&self) -> Option<Arc<IoGate>> {
        self.lane.io_gate()
    }

    pub fn revoke_signal(&self) -> watch::Receiver<bool> {
        self.lane.revoke_signal()
    }

    pub fn server_id(&self) -> Option<String> {
        self.server_id.lock().unwrap().clone()
    }

    pub fn set_server_id(&self, sid: String) {
        *self.server_id.lock().unwrap() = Some(sid);
    }

    pub fn snapshot(&self) -> Value {
        let mut snap = self.lane.state_snapshot();
        if let Some(map) = snap.as_object_mut() {
            map.insert("server_id".into(), json!(self.server_id()));
        }
        snap
    }
}

#[derive(Default)]
struct ManagedRegistryState {
    runtimes: HashMap<(PathBuf, String), Arc<ManagedRuntime>>,
    by_server: HashMap<(PathBuf, String), Arc<ManagedRuntime>>,
    authorities: HashMap<PathBuf, Arc<LocalOwnerAuthorityVerifier>>,
    leases: HashMap<PathBuf, Arc<FileLeaseProvider>>,
    witnesses: HashMap<PathBuf, Arc<LocalFileWitness>>,
}

static MANAGED_REG: OnceLock<Mutex<ManagedRegistryState>> = OnceLock::new();

fn registry() -> std::sync::MutexGuard<'static, ManagedRegistryState> {
    MANAGED_REG
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

pub fn authority_for(home: &Path) -> Arc<LocalOwnerAuthorityVerifier> {
    let mut reg = registry();
    reg.authorities
        .entry(home.to_path_buf())
        .or_insert_with(|| Arc::new(LocalOwnerAuthorityVerifier::new(managed_root(home))))
        .clone()
}

pub fn leases_for(home: &Path) -> Arc<FileLeaseProvider> {
    let mut reg = registry();
    reg.leases
        .entry(home.to_path_buf())
        .or_insert_with(|| Arc::new(FileLeaseProvider::new(managed_root(home))))
        .clone()
}

pub fn witness_for(home: &Path) -> Arc<LocalFileWitness> {
    let mut reg = registry();
    reg.witnesses
        .entry(home.to_path_buf())
        .or_insert_with(|| Arc::new(LocalFileWitness::new(managed_root(home))))
        .clone()
}

pub fn get_runtime(home: &Path, workspace_key: &str) -> Option<Arc<ManagedRuntime>> {
    registry()
        .runtimes
        .get(&(home.to_path_buf(), workspace_key.to_string()))
        .cloned()
}

pub fn insert_runtime(home: &Path, workspace_key: &str, rt: Arc<ManagedRuntime>) {
    let mut reg = registry();
    // If replacing an older runtime for the same key, clean up its stale server index entry.
    if let Some(old) = reg
        .runtimes
        .insert((home.to_path_buf(), workspace_key.to_string()), rt)
    {
        if let Some(old_sid) = old.server_id() {
            reg.by_server.remove(&(home.to_path_buf(), old_sid));
        }
    }
}

pub fn register_server_binding(home: &Path, server_id: &str, rt: Arc<ManagedRuntime>) {
    rt.set_server_id(server_id.to_string());
    registry()
        .by_server
        .insert((home.to_path_buf(), server_id.to_string()), rt);
}

pub fn runtime_for_server(home: &Path, server_id: &str) -> Option<Arc<ManagedRuntime>> {
    registry()
        .by_server
        .get(&(home.to_path_buf(), server_id.to_string()))
        .cloned()
}

/// Checks whether a server bound to a managed lane currently allows input or output I/O.
/// Servers NOT managed by a lane return `Ok(())`.
pub fn check_server_io(home: &Path, server_id: &str, for_input: bool) -> Result<(), String> {
    let Some(rt) = runtime_for_server(home, server_id) else {
        return Ok(());
    };
    let Some(gate) = rt.io_gate() else {
        return Err("LANE_REVOKED".into());
    };
    let allowed = if for_input {
        gate.allow_input()
    } else {
        gate.allow_output()
    };
    if allowed {
        Ok(())
    } else {
        Err("LANE_REVOKED".into())
    }
}

/// Merges two watch cancellation signals so triggering either immediately cancels the returned receiver.
pub fn combined_cancel_rx(
    mut a: watch::Receiver<bool>,
    mut b: watch::Receiver<bool>,
) -> watch::Receiver<bool> {
    let (tx, rx) = watch::channel(false);
    if *a.borrow() || *b.borrow() {
        let _ = tx.send(true);
        return rx;
    }
    tokio::spawn(async move {
        loop {
            tokio::select! {
                _ = tx.closed() => break,
                res = a.changed() => {
                    match res {
                        Ok(()) if *a.borrow_and_update() => {
                            let _ = tx.send(true);
                            break;
                        }
                        Err(_) => break,
                        _ => {}
                    }
                }
                res = b.changed() => {
                    match res {
                        Ok(()) if *b.borrow_and_update() => {
                            let _ = tx.send(true);
                            break;
                        }
                        Err(_) => break,
                        _ => {}
                    }
                }
            }
        }
    });
    rx
}

/// Strictly read-only scan of `<managed_root>/tombstones/*.tombstone`.
pub fn list_tombstones_readonly(home: &Path) -> Vec<Value> {
    let dir = managed_root(home).join("tombstones");
    let Ok(entries) = std::fs::read_dir(&dir) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("tombstone") {
            continue;
        }
        let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
            continue;
        };
        let cause = std::fs::read_to_string(&path).unwrap_or_else(|_| "UNREADABLE".into());
        out.push(json!({
            "workspace_key": stem,
            "cause": cause,
        }));
    }
    out.sort_by(|a, b| {
        a["workspace_key"]
            .as_str()
            .unwrap_or_default()
            .cmp(b["workspace_key"].as_str().unwrap_or_default())
    });
    out
}

/// Strictly read-only summary for `GET /browser/state` and `GET /browser/managed`.
/// Never creates directories, writes files, generates keys, or starts processes.
pub fn read_managed_summary(home: &Path) -> Value {
    let binaries = resolve_managed_binaries(home);
    let mut lanes: Vec<Value> = registry()
        .runtimes
        .iter()
        .filter(|((h, _), _)| h == home)
        .map(|(_, rt)| rt.snapshot())
        .collect();
    lanes.sort_by(|a, b| {
        a["workspace_key"]
            .as_str()
            .unwrap_or_default()
            .cmp(b["workspace_key"].as_str().unwrap_or_default())
    });
    let tombstones = list_tombstones_readonly(home);
    json!({
        "ready": binaries.ready,
        "binaries": binaries,
        "lanes": lanes,
        "tombstones": tombstones,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    struct MockAuth(Mutex<Result<AuthorityProof, String>>);
    impl AuthorityVerifier for MockAuth {
        fn verify(&self, _: &str) -> Result<AuthorityProof, String> {
            self.0.lock().unwrap().clone()
        }
    }

    struct MockLease {
        fencing: AtomicU64,
        held: AtomicBool,
        fail_acquire: AtomicBool,
    }
    impl LeaseProvider for MockLease {
        fn acquire_exclusive(&self, _: &str) -> Result<LeaseProof, String> {
            if self.fail_acquire.load(Ordering::SeqCst) {
                return Err("LEASE_CONTENTION".into());
            }
            let f = self.fencing.fetch_add(1, Ordering::SeqCst);
            self.held.store(true, Ordering::SeqCst);
            Ok(LeaseProof {
                lease_id: format!("lease-{f}"),
                fencing_token: f,
                expires_at_ms: u64::MAX,
            })
        }
        fn is_still_held(&self, _: &LeaseProof) -> bool {
            self.held.load(Ordering::SeqCst)
        }
        fn release(&self, _: &LeaseProof) {
            self.held.store(false, Ordering::SeqCst);
        }
    }

    struct MockFreeze {
        intact: AtomicBool,
        fail_verify: AtomicBool,
        epoch: AtomicU64,
    }
    impl WriterFreezeVerifier for MockFreeze {
        fn verify_exclusive_freeze(&self, _: &str, lease: &LeaseProof) -> Result<FreezeProof, String> {
            if self.fail_verify.load(Ordering::SeqCst) {
                return Err("WRITER_ACTIVE".into());
            }
            Ok(FreezeProof {
                freeze_token: format!("freeze-{}", lease.fencing_token),
                freeze_epoch: self.epoch.load(Ordering::SeqCst),
                bound_fencing_token: lease.fencing_token,
            })
        }
        fn is_freeze_intact(&self, freeze: &FreezeProof) -> bool {
            self.intact.load(Ordering::SeqCst)
                && freeze.freeze_epoch == self.epoch.load(Ordering::SeqCst)
        }
    }

    #[derive(Clone)]
    enum WitnessMode {
        Commit,
        RejectNoWrite,
        TimeoutAfterWrite,
        TimeoutNoWrite,
        StaleReceipt,
    }

    struct MockWitness {
        probe: Mutex<Result<WitnessProbe, String>>,
        mode: Mutex<WitnessMode>,
        durable_writes: AtomicUsize,
        rpc_calls: AtomicUsize,
    }
    impl Witness for MockWitness {
        fn probe_readonly(&self, _: &str) -> Result<WitnessProbe, String> {
            self.probe.lock().unwrap().clone()
        }
        fn enroll(&self, req: EnrollmentRequest) -> WitnessEnrollOutcome {
            self.rpc_calls.fetch_add(1, Ordering::SeqCst);
            match self.mode.lock().unwrap().clone() {
                WitnessMode::Commit => {
                    self.durable_writes.fetch_add(1, Ordering::SeqCst);
                    WitnessEnrollOutcome::Committed(EnrollmentReceipt {
                        attempt_gen: req.attempt_gen,
                        req_id: req.req_id,
                        enrollment_id: format!("enr-{}", req.attempt_gen),
                        fencing_token: req.lease.fencing_token,
                    })
                }
                WitnessMode::RejectNoWrite => {
                    WitnessEnrollOutcome::RejectedNoWrite("STALE_FENCING".into())
                }
                WitnessMode::TimeoutAfterWrite => {
                    self.durable_writes.fetch_add(1, Ordering::SeqCst);
                    WitnessEnrollOutcome::Unknown("TCP_EOF_AFTER_COMMIT".into())
                }
                WitnessMode::TimeoutNoWrite => {
                    WitnessEnrollOutcome::Unknown("RPC_TIMEOUT".into())
                }
                WitnessMode::StaleReceipt => WitnessEnrollOutcome::Committed(EnrollmentReceipt {
                    attempt_gen: req.attempt_gen + 99,
                    req_id: "stale".into(),
                    enrollment_id: "enr-stale".into(),
                    fencing_token: req.lease.fencing_token,
                }),
            }
        }
    }

    struct MockServiceHandle {
        reaped: AtomicBool,
    }
    impl RunningServiceHandle for MockServiceHandle {
        fn endpoint(&self) -> String {
            "127.0.0.1:17878".into()
        }
        fn terminate_and_reap(&self) {
            self.reaped.store(true, Ordering::SeqCst);
        }
    }

    struct MockLauncher {
        spawns: AtomicUsize,
        fail: AtomicBool,
        last_handle: Mutex<Option<Arc<MockServiceHandle>>>,
    }
    impl ServiceLauncher for MockLauncher {
        fn launch_once(
            &self,
            _: &str,
            _: &EnrollmentReceipt,
        ) -> Result<Arc<dyn RunningServiceHandle>, String> {
            self.spawns.fetch_add(1, Ordering::SeqCst);
            if self.fail.load(Ordering::SeqCst) {
                return Err("SPAWN_EACCES".into());
            }
            let h = Arc::new(MockServiceHandle {
                reaped: AtomicBool::new(false),
            });
            *self.last_handle.lock().unwrap() = Some(h.clone());
            Ok(h)
        }
    }

    fn valid_auth() -> AuthorityProof {
        AuthorityProof {
            issuer: "looklook-owner".into(),
            subject: "ws-default".into(),
            scope: DEFAULT_MANAGED_SCOPE.into(),
            nonce: "n1".into(),
        }
    }

    fn fixture() -> (
        Arc<MockAuth>,
        Arc<MockLease>,
        Arc<MockFreeze>,
        Arc<MockWitness>,
        Arc<MockLauncher>,
    ) {
        (
            Arc::new(MockAuth(Mutex::new(Ok(valid_auth())))),
            Arc::new(MockLease {
                fencing: AtomicU64::new(1),
                held: AtomicBool::new(false),
                fail_acquire: AtomicBool::new(false),
            }),
            Arc::new(MockFreeze {
                intact: AtomicBool::new(true),
                fail_verify: AtomicBool::new(false),
                epoch: AtomicU64::new(1),
            }),
            Arc::new(MockWitness {
                probe: Mutex::new(Ok(WitnessProbe::Absent)),
                mode: Mutex::new(WitnessMode::Commit),
                durable_writes: AtomicUsize::new(0),
                rpc_calls: AtomicUsize::new(0),
            }),
            Arc::new(MockLauncher {
                spawns: AtomicUsize::new(0),
                fail: AtomicBool::new(false),
                last_handle: Mutex::new(None),
            }),
        )
    }

    #[test]
    fn validates_identifiers_and_rejects_path_traversal() {
        assert!(validate_workspace_key("ws_main-01").is_ok());
        assert!(validate_enrollment_id("enr-1-abcd1234").is_ok());
        for bad in ["", "../escape", "a/b", "a\\b", "a..b", "ws 1", "ws:1"] {
            assert!(validate_workspace_key(bad).is_err(), "should reject {bad:?}");
        }
        assert!(validate_workspace_key(&"a".repeat(65)).is_err());

        let (a, l, f, w, s) = fixture();
        let lane = ManagedStartupLane::new("../evil", None, a, l, f, w.clone(), s.clone());
        assert!(matches!(
            lane.start(),
            LaneState::PreflightRefused {
                reason: RefusalReason::AdmissionDenied(_),
                ..
            }
        ));
        assert_eq!(w.rpc_calls.load(Ordering::SeqCst), 0);
        assert_eq!(s.spawns.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn parses_real_endpoint_from_facet_link_without_leaking_token() {
        assert_eq!(
            parse_endpoint_from_link("facet://SECRET_TOKEN@127.0.0.1:43210?cert=abc").unwrap(),
            "127.0.0.1:43210"
        );
        assert_eq!(
            parse_endpoint_from_link("facet://TOK@[::1]:17878?workspace=ws1#frag").unwrap(),
            "[::1]:17878"
        );
        assert!(parse_endpoint_from_link("facet://TOK@127.0.0.1:0").is_err());
        assert!(parse_endpoint_from_link("http://127.0.0.1:8080").is_err());
    }

    #[test]
    fn preflight_zero_writes_on_missing_authority_lease_or_freeze() {
        // 1. Missing authority
        let (a, l, f, w, s) = fixture();
        *a.0.lock().unwrap() = Err("NO_AUTHORITY".into());
        let lane = ManagedStartupLane::new("ws1", None, a, l, f, w.clone(), s.clone());
        assert!(matches!(
            lane.start(),
            LaneState::PreflightRefused {
                reason: RefusalReason::MissingAuthority(_),
                ..
            }
        ));
        assert_eq!(w.durable_writes.load(Ordering::SeqCst), 0);
        assert_eq!(w.rpc_calls.load(Ordering::SeqCst), 0);
        assert_eq!(s.spawns.load(Ordering::SeqCst), 0);

        // 2. Lease unavailable
        let (a, l, f, w, s) = fixture();
        l.fail_acquire.store(true, Ordering::SeqCst);
        let lane = ManagedStartupLane::new("ws1", None, a, l, f, w.clone(), s.clone());
        assert!(matches!(
            lane.start(),
            LaneState::PreflightRefused {
                reason: RefusalReason::LeaseUnavailable(_),
                ..
            }
        ));
        assert_eq!(w.durable_writes.load(Ordering::SeqCst), 0);
        assert_eq!(s.spawns.load(Ordering::SeqCst), 0);

        // 3. Writer freeze unverified
        let (a, l, f, w, s) = fixture();
        f.fail_verify.store(true, Ordering::SeqCst);
        let lane = ManagedStartupLane::new("ws1", None, a, l, f, w.clone(), s.clone());
        assert!(matches!(
            lane.start(),
            LaneState::PreflightRefused {
                reason: RefusalReason::WriterFreezeUnverified(_),
                ..
            }
        ));
        assert_eq!(w.durable_writes.load(Ordering::SeqCst), 0);
        assert_eq!(s.spawns.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn witness_unknown_latches_and_blocks_auto_retry_until_reconciled_with_audit() {
        let dir = tempfile::tempdir().unwrap();
        let managed = dir.path().join("managed");
        let tomb = managed.join("tombstones").join("ws1.tombstone");
        let audit = managed.join("audit.jsonl");
        let (a, l, f, w, s) = fixture();
        *w.mode.lock().unwrap() = WitnessMode::TimeoutAfterWrite;
        let lane = ManagedStartupLane::new(
            "ws1",
            Some(tomb.clone()),
            a.clone(),
            l.clone(),
            f.clone(),
            w.clone(),
            s.clone(),
        )
        .with_audit_log_path(audit.clone());
        assert!(matches!(lane.start(), LaneState::ResultUnknown { .. }));
        assert_eq!(w.rpc_calls.load(Ordering::SeqCst), 1);
        assert_eq!(s.spawns.load(Ordering::SeqCst), 0);
        assert!(tomb.is_file());

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&tomb).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600, "tombstone must be private 0600");
        }

        // Subsequent start MUST be blocked without contacting Witness or spawning.
        assert!(matches!(lane.start(), LaneState::ResultUnknown { .. }));
        assert_eq!(w.rpc_calls.load(Ordering::SeqCst), 1);

        // Even after simulated restart with a fresh lane pointing at the same tombstone, stays latched.
        let restarted = ManagedStartupLane::new(
            "ws1",
            Some(tomb.clone()),
            a,
            l,
            f,
            w.clone(),
            s.clone(),
        )
        .with_audit_log_path(audit.clone());
        assert!(matches!(restarted.start(), LaneState::ResultUnknown { .. }));
        assert_eq!(w.rpc_calls.load(Ordering::SeqCst), 1);

        // Explicit reconcile writes audit entry, removes tombstone, unlocks Idle; then commit succeeds.
        *w.mode.lock().unwrap() = WitnessMode::Commit;
        restarted
            .reconcile(ReconcileTruth::CleanedUpExternal("enr-1".into()))
            .unwrap();
        assert!(!tomb.exists(), "tombstone must be removed on reconcile");
        let audit_text = std::fs::read_to_string(&audit).unwrap();
        assert!(audit_text.contains("\"event\":\"reconcile\""));
        assert!(audit_text.contains("cleaned_up_external"));
        assert!(matches!(restarted.start(), LaneState::Running { .. }));
        assert_eq!(s.spawns.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn local_owner_authority_never_auto_issues_and_verifies_issued_ticket() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("managed");
        let auth = Arc::new(LocalOwnerAuthorityVerifier::new(root.clone()));

        // Direct verify without ticket fails closed and creates ZERO files.
        assert!(auth.verify("ws1").unwrap_err().starts_with("MISSING_AUTHORITY"));
        assert!(!root.exists(), "verify() must never create files or keys");

        // Explicit owner ticket issuance succeeds and verifies once.
        let ticket = auth
            .issue_owner_ticket("ws1", DEFAULT_MANAGED_SCOPE, 60_000)
            .unwrap();
        let v_ok = TicketBoundAuthorityVerifier::new(
            auth.clone(),
            DEFAULT_MANAGED_SCOPE,
            Some(ticket.clone()),
        );
        assert!(v_ok.verify("ws1").is_ok());

        // Replaying the same ticket nonce MUST fail.
        let v_replay = TicketBoundAuthorityVerifier::new(
            auth.clone(),
            DEFAULT_MANAGED_SCOPE,
            Some(ticket.clone()),
        );
        assert!(v_replay
            .verify("ws1")
            .unwrap_err()
            .starts_with("MISSING_AUTHORITY"));

        // Wrong workspace_key MUST fail.
        let t2 = auth
            .issue_owner_ticket("ws1", DEFAULT_MANAGED_SCOPE, 60_000)
            .unwrap();
        let v_wrong_ws = TicketBoundAuthorityVerifier::new(
            auth.clone(),
            DEFAULT_MANAGED_SCOPE,
            Some(t2.clone()),
        );
        assert!(v_wrong_ws
            .verify("ws2")
            .unwrap_err()
            .starts_with("MISSING_AUTHORITY"));

        // Tampered signature MUST fail.
        let mut tampered = t2;
        tampered.signature_b64 = base64::engine::general_purpose::STANDARD.encode([0u8; 64]);
        let v_bad_sig = TicketBoundAuthorityVerifier::new(
            auth.clone(),
            DEFAULT_MANAGED_SCOPE,
            Some(tampered),
        );
        assert!(v_bad_sig
            .verify("ws1")
            .unwrap_err()
            .starts_with("MISSING_AUTHORITY"));

        // Revoked nonce MUST fail.
        let t3 = auth
            .issue_owner_ticket("ws1", DEFAULT_MANAGED_SCOPE, 60_000)
            .unwrap();
        auth.revoke_nonce(&t3.nonce).unwrap();
        let v_revoked = TicketBoundAuthorityVerifier::new(auth, DEFAULT_MANAGED_SCOPE, Some(t3));
        assert!(v_revoked
            .verify("ws1")
            .unwrap_err()
            .starts_with("MISSING_AUTHORITY"));
    }

    #[test]
    fn file_lease_provider_enforces_mutual_exclusion_and_monotonic_fencing() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("managed");
        let p1 = Arc::new(FileLeaseProvider::new(root.clone()));
        let p2 = Arc::new(FileLeaseProvider::new(root));

        let l1 = p1.acquire_exclusive("ws_lock").unwrap();
        assert_eq!(l1.fencing_token, 1);
        assert!(p1.is_still_held(&l1));

        // Second concurrent acquire MUST fail with exclusive lock contention.
        let err = p2.acquire_exclusive("ws_lock").unwrap_err();
        assert!(err.contains("LEASE_LOCKED"), "unexpected err: {err}");

        // Releasing lets the next acquirer obtain fencing_token 2.
        p1.release(&l1);
        assert!(!p1.is_still_held(&l1));
        let l2 = p2.acquire_exclusive("ws_lock").unwrap();
        assert_eq!(l2.fencing_token, 2);
        p2.release(&l2);
    }

    #[test]
    fn local_file_witness_probe_readonly_and_fail_closed_on_corrupt() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("managed");
        let witness = LocalFileWitness::new(root.clone());

        // Absent file -> Absent, zero writes.
        assert_eq!(witness.probe_readonly("ws1").unwrap(), WitnessProbe::Absent);
        assert!(!root.exists());

        // Corrupt ledger -> fail-closed Err.
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("witness.json"), b"{corrupt").unwrap();
        assert!(witness.probe_readonly("ws1").is_err());

        // Clean enroll -> probe returns Existing -> reconcile -> Absent.
        std::fs::remove_file(root.join("witness.json")).unwrap();
        let req = EnrollmentRequest {
            workspace_key: "ws1".into(),
            attempt_gen: 1,
            req_id: "req-1-1".into(),
            authority: valid_auth(),
            lease: LeaseProof {
                lease_id: "l1".into(),
                fencing_token: 1,
                expires_at_ms: u64::MAX,
            },
            freeze: FreezeProof {
                freeze_token: "f1".into(),
                freeze_epoch: 1,
                bound_fencing_token: 1,
            },
        };
        let receipt = match witness.enroll(req) {
            WitnessEnrollOutcome::Committed(r) => r,
            other => panic!("expected Committed, got {other:?}"),
        };
        assert_eq!(
            witness.probe_readonly("ws1").unwrap(),
            WitnessProbe::Existing(receipt.enrollment_id)
        );
        witness
            .reconcile_workspace("ws1", &ReconcileTruth::ConfirmedAbsent)
            .unwrap();
        assert_eq!(witness.probe_readonly("ws1").unwrap(), WitnessProbe::Absent);
    }

    #[test]
    fn witness_probe_detects_prior_enrollment_or_fails_closed() {
        // Prior durable enrollment on Witness after clean local crash -> refused.
        let (a, l, f, w, s) = fixture();
        *w.probe.lock().unwrap() = Ok(WitnessProbe::Existing("enr-old".into()));
        let lane = ManagedStartupLane::new("ws1", None, a, l, f, w.clone(), s.clone());
        assert!(matches!(
            lane.start(),
            LaneState::PreflightRefused {
                reason: RefusalReason::PriorEnrollmentExists(_),
                ..
            }
        ));
        assert_eq!(w.rpc_calls.load(Ordering::SeqCst), 0);

        // Witness unreachable during probe -> fail closed into ResultUnknown.
        let (a, l, f, w, s) = fixture();
        *w.probe.lock().unwrap() = Err("UNREACHABLE".into());
        let lane = ManagedStartupLane::new("ws1", None, a, l, f, w.clone(), s);
        assert!(matches!(lane.start(), LaneState::ResultUnknown { .. }));
        assert_eq!(w.rpc_calls.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn freeze_broken_before_dispatch_aborts_before_witness() {
        struct BreakFreeze(Arc<MockFreeze>);
        impl DispatchHook for BreakFreeze {
            fn before_commit_gate(&self) {
                self.0.epoch.fetch_add(1, Ordering::SeqCst);
            }
        }
        let (a, l, f, w, s) = fixture();
        let lane = ManagedStartupLane::new("ws1", None, a, l, f.clone(), w.clone(), s.clone())
            .with_hook(Arc::new(BreakFreeze(f)));
        assert!(matches!(
            lane.start(),
            LaneState::PreflightRefused {
                reason: RefusalReason::WriterFreezeUnverified(_),
                ..
            }
        ));
        assert_eq!(w.rpc_calls.load(Ordering::SeqCst), 0);
        assert_eq!(w.durable_writes.load(Ordering::SeqCst), 0);
        assert_eq!(s.spawns.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn one_shot_startup_failure_never_retries() {
        let (a, l, f, w, s) = fixture();
        s.fail.store(true, Ordering::SeqCst);
        let lane = ManagedStartupLane::new("ws1", None, a, l, f, w.clone(), s.clone());
        assert!(matches!(lane.start(), LaneState::StartupFailed { .. }));
        assert_eq!(w.rpc_calls.load(Ordering::SeqCst), 1);
        assert_eq!(s.spawns.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn stale_witness_receipt_latches_unknown() {
        let (a, l, f, w, s) = fixture();
        *w.mode.lock().unwrap() = WitnessMode::StaleReceipt;
        let lane = ManagedStartupLane::new("ws1", None, a, l, f, w, s.clone());
        assert!(matches!(lane.start(), LaneState::ResultUnknown { .. }));
        assert_eq!(s.spawns.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn revocation_immediately_closes_io_gate_and_signals_watch_and_reaps() {
        let (a, l, f, w, s) = fixture();
        let lane = ManagedStartupLane::new("ws1", None, a, l, f, w, s.clone());
        let revoke_rx = lane.revoke_signal();
        assert!(!*revoke_rx.borrow());
        assert!(matches!(lane.start(), LaneState::Running { .. }));
        let gate = lane.io_gate().unwrap();
        assert!(gate.allow_input());
        assert!(gate.allow_output());
        assert!(!*revoke_rx.borrow());

        lane.revoke(RevokeReason::ExplicitRevoke);
        assert!(!gate.allow_input());
        assert!(!gate.allow_output());
        assert!(*revoke_rx.borrow(), "revoke_signal must broadcast true");
        assert!(matches!(
            lane.state(),
            LaneState::Revoked {
                reason: RevokeReason::ExplicitRevoke,
                ..
            }
        ));
        assert!(s
            .last_handle
            .lock()
            .unwrap()
            .as_ref()
            .unwrap()
            .reaped
            .load(Ordering::SeqCst));
    }

    #[test]
    fn read_managed_summary_never_creates_dirs_or_keys() {
        let dir = tempfile::tempdir().unwrap();
        let summary = read_managed_summary(dir.path());
        assert!(!managed_root(dir.path()).exists());
        assert!(summary.get("binaries").is_some());
        assert!(summary["lanes"].is_array());
        assert!(summary["tombstones"].is_array());
    }

    #[test]
    fn freeze_verifier_blocks_when_live_pid_present() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("managed");
        let state_root = root.join("state");
        let leases = Arc::new(FileLeaseProvider::new(root));
        let freeze = LocalProcessFreezeVerifier::new(state_root.clone(), leases.clone());

        let lease = leases.acquire_exclusive("ws_pid").unwrap();
        // No lingering pid -> freeze succeeds.
        let fp = freeze.verify_exclusive_freeze("ws_pid", &lease).unwrap();
        assert!(freeze.is_freeze_intact(&fp));

        // Write current process PID as a lingering active writer -> freeze must fail!
        let stale_dir = state_root.join("ws_pid-enr1");
        std::fs::create_dir_all(&stale_dir).unwrap();
        std::fs::write(stale_dir.join("server.pid"), std::process::id().to_string()).unwrap();
        assert!(freeze
            .verify_exclusive_freeze("ws_pid", &lease)
            .unwrap_err()
            .contains("ACTIVE_WRITER_PID"));
        assert!(!freeze.is_freeze_intact(&fp));
        leases.release(&lease);
    }

    #[tokio::test]
    async fn combined_cancel_rx_fires_on_either_signal() {
        let (tx_a, rx_a) = watch::channel(false);
        let (tx_b, rx_b) = watch::channel(false);
        let mut combined = combined_cancel_rx(rx_a, rx_b);
        assert!(!*combined.borrow());
        let _ = tx_b.send(true);
        combined.changed().await.unwrap();
        assert!(*combined.borrow());

        // Triggering first channel also fires immediately.
        let (tx_c, rx_c) = watch::channel(false);
        let (_tx_d, rx_d) = watch::channel(false);
        let mut combined2 = combined_cancel_rx(rx_c, rx_d);
        let _ = tx_c.send(true);
        combined2.changed().await.unwrap();
        assert!(*combined2.borrow());

        drop(tx_a);
    }
}
