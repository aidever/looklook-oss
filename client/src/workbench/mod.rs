//! 工作台包安全管理：Staging → 不可变只读 CAS 快照 → `sha256_lock` 强绑定审批激活。
//!
//! 安全不变量（封死 Prompt Injection 自提权、TOCTOU 与 Symlink/Hardlink 逃逸）：
//! 1. AI 自举仅能写入 `workbenches-staging/<id>/`，严禁写入 `workbenches-cas/` 与激活锁。
//! 2. 扫描 staging 目录时逐级拒绝 symlink、FIFO、设备文件、setuid/setgid 及 `nlink > 1` 硬链接，
//!    Unix 下以 `O_NOFOLLOW | O_CLOEXEC` 打开普通文件。
//! 3. 审批预览时即复制为只读 CAS 快照并计算规范化 `manifest_sha256`（路径+类型+权限+长度+哈希）。
//! 4. UI 激活必须回传 `expected_sha256`，不匹配直接返回 `Conflict`（HTTP 409），严禁自动刷新通过。

use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions};
use std::io::Read;
use std::path::{Component, Path, PathBuf};

use rusqlite::params;
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::{Digest, Sha256};
use thiserror::Error;

use crate::store::Store;
use crate::workflow::schema::{SchemaError, WorkflowSpec, MAX_MANIFEST_BYTES};

#[derive(Debug, Error)]
pub enum PackageError {
    #[error("非法包 ID: {0}")]
    InvalidId(String),
    #[error("Staging 目录不存在: {0}")]
    NotFound(String),
    #[error("安全策略拦截 ({kind}): {detail}")]
    SecurityViolation { kind: &'static str, detail: String },
    #[error("工作流校验失败: {0}")]
    Schema(#[from] crate::workflow::schema::SchemaError),
    #[error("审批快照哈希不匹配（疑似 TOCTOU 篡改），期望 {expected}，实际 {actual}")]
    HashMismatch { expected: String, actual: String },
    #[error("已激活包完整性校验失败（已标记 tampered）: {0}")]
    Tampered(String),
    #[error("IO 错误: {0}")]
    Io(#[from] std::io::Error),
    #[error("存储错误: {0}")]
    Store(String),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SnapshotReport {
    pub package_id: String,
    pub snapshot_sha256: String,
    pub cas_path: PathBuf,
    pub file_count: usize,
    pub total_bytes: u64,
    pub spec: WorkflowSpec,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkbenchPackageRow {
    pub id: String,
    pub source: String,
    pub active_version: Option<String>,
    pub sha256_lock: Option<String>,
    pub active_cas_path: Option<String>,
    pub status: String,
    pub manifest: serde_json::Value,
    pub updated_at: i64,
}

pub struct PackageManager {
    staging_root: PathBuf,
    cas_root: PathBuf,
}

impl PackageManager {
    pub fn new(home: &Path) -> std::io::Result<Self> {
        let staging_root = home.join("workbenches-staging");
        let cas_root = home.join("workbenches-cas");
        fs::create_dir_all(&staging_root)?;
        fs::create_dir_all(&cas_root)?;
        Ok(Self { staging_root, cas_root })
    }

    pub fn staging_dir(&self, id: &str) -> Result<PathBuf, PackageError> {
        validate_pkg_id(id)?;
        Ok(self.staging_root.join(id))
    }

    /// 扫描 staging 目录，执行零路径信任检查，冻结为只读 CAS 快照并返回确定性 `manifest_sha256`。
    pub fn create_staging_snapshot(
        &self,
        store: &Store,
        id: &str,
    ) -> Result<SnapshotReport, PackageError> {
        validate_pkg_id(id)?;
        if is_builtin_id(id)
            || self
                .get_package(store, id)?
                .is_some_and(|p| p.source == "builtin")
        {
            record_audit(store, "security_violation", Some(id), json!({"kind": "builtin_override_blocked"}));
            return Err(PackageError::SecurityViolation {
                kind: "builtin_override_blocked",
                detail: format!("禁止覆盖内置工作台包: {id}"),
            });
        }
        let src_dir = self.staging_root.join(id);
        let root_meta = fs::symlink_metadata(&src_dir)
            .map_err(|_| PackageError::NotFound(src_dir.display().to_string()))?;
        if root_meta.file_type().is_symlink() || !root_meta.is_dir() {
            record_audit(store, "security_violation", Some(id), json!({"kind": "root_not_real_dir"}));
            return Err(PackageError::SecurityViolation {
                kind: "root_not_real_dir",
                detail: "staging 根目录不能是符号链接".into(),
            });
        }

        // 收集规范化文件表（按相对路径字典序排序）
        let mut entries: BTreeMap<String, (Vec<u8>, u32, String)> = BTreeMap::new();
        let mut total_bytes: u64 = 0;
        walk_staging_safe(&src_dir, Path::new(""), &mut entries, &mut total_bytes, store, id)?;

        // 解析并静态校验 workflow.toml / workflow.json
        let spec = if let Some((bytes, _, _)) = entries.get("workflow.toml") {
            let text = std::str::from_utf8(bytes).map_err(|_| PackageError::SecurityViolation {
                kind: "invalid_utf8",
                detail: "workflow.toml 必须为合法 UTF-8".into(),
            })?;
            WorkflowSpec::parse_toml(text)?
        } else if let Some((bytes, _, _)) = entries.get("workflow.json") {
            let text = std::str::from_utf8(bytes).map_err(|_| PackageError::SecurityViolation {
                kind: "invalid_utf8",
                detail: "workflow.json 必须为合法 UTF-8".into(),
            })?;
            WorkflowSpec::parse_json(text)?
        } else {
            return Err(PackageError::SecurityViolation {
                kind: "missing_manifest",
                detail: "工作台包必须包含 workflow.toml 或 workflow.json".into(),
            });
        };

        if spec.id != id {
            return Err(PackageError::SecurityViolation {
                kind: "id_mismatch",
                detail: format!("目录名 {id} 与 manifest id {} 不一致", spec.id),
            });
        }

        // 计算覆盖相对路径 + 类型 + 权限位 + 长度 + 单文件 SHA-256 的确定性哈希
        let snapshot_sha256 = compute_canonical_hash(&entries);
        let cas_dir = self.cas_root.join(&snapshot_sha256);

        if cas_dir.exists() {
            // 若同哈希 CAS 目录已存在，复验其目录树真实性与内容完整性，防止预置投毒目录被静默信任
            let existing_meta = fs::symlink_metadata(&cas_dir)?;
            if existing_meta.file_type().is_symlink() || !existing_meta.is_dir() {
                record_audit(store, "security_violation", Some(id), json!({"kind": "cas_root_symlink"}));
                return Err(PackageError::SecurityViolation {
                    kind: "cas_root_symlink",
                    detail: format!("已存在 CAS 路径非法: {snapshot_sha256}"),
                });
            }
            let (existing_sha, _) = self.verify_directory_and_load_spec(&cas_dir, store, id)?;
            if existing_sha != snapshot_sha256 {
                record_audit(
                    store,
                    "tamper_detected",
                    Some(id),
                    json!({"expected": snapshot_sha256, "actual": existing_sha, "phase": "staging_cas_reuse"}),
                );
                return Err(PackageError::Tampered(format!("已存在 CAS 快照哈希不匹配: {snapshot_sha256}")));
            }
        } else {
            let tmp = tempfile::Builder::new()
                .prefix(".cas-tmp-")
                .tempdir_in(&self.cas_root)?;
            for (rel, (bytes, mode, _)) in &entries {
                let dst = tmp.path().join(rel);
                if let Some(parent) = dst.parent() {
                    fs::create_dir_all(parent)?;
                }
                fs::write(&dst, bytes)?;
                set_readonly_file(&dst, *mode);
            }
            set_readonly_dir_tree(tmp.path());
            let persisted = tmp.keep();
            // 原子落位到不可变 CAS 路径；若并发已存在则清理临时目录并复验目标目录
            if let Err(e) = fs::rename(&persisted, &cas_dir) {
                let _ = make_writable_and_remove(&persisted);
                if !cas_dir.exists() {
                    return Err(PackageError::Io(e));
                }
                let (existing_sha, _) = self.verify_directory_and_load_spec(&cas_dir, store, id)?;
                if existing_sha != snapshot_sha256 {
                    return Err(PackageError::Tampered(format!("并发落位 CAS 快照哈希不匹配: {snapshot_sha256}")));
                }
            }
        }

        let now = now_ms();
        let manifest_json = serde_json::to_string(&spec)
            .map_err(|e| PackageError::Store(e.to_string()))?;
        store
            .with(|db| {
                db.execute(
                    "INSERT INTO workbench_packages(id, source, status, manifest_json, updated_at)
                     VALUES(?1, 'local_staging', 'staging', ?2, ?3)
                     ON CONFLICT(id) DO UPDATE SET
                        manifest_json = CASE WHEN status = 'active' THEN manifest_json ELSE excluded.manifest_json END,
                        updated_at = excluded.updated_at
                     WHERE source != 'builtin'",
                    params![id, manifest_json, now],
                )
            })
            .map_err(|e| PackageError::Store(e.to_string()))?;

        record_audit(
            store,
            "staging_snapshot",
            Some(id),
            json!({
                "snapshot_sha256": snapshot_sha256,
                "file_count": entries.len(),
                "total_bytes": total_bytes,
            }),
        );

        Ok(SnapshotReport {
            package_id: id.to_string(),
            snapshot_sha256,
            cas_path: cas_dir,
            file_count: entries.len(),
            total_bytes,
            spec,
        })
    }

    /// 强绑定 `expected_sha256` 激活工作台：仅从不可变 CAS 快照验证并切换激活锁，彻底消除 TOCTOU。
    pub fn activate_snapshot(
        &self,
        store: &Store,
        id: &str,
        expected_sha256: &str,
    ) -> Result<WorkbenchPackageRow, PackageError> {
        validate_pkg_id(id)?;
        if is_builtin_id(id)
            || self
                .get_package(store, id)?
                .is_some_and(|p| p.source == "builtin")
        {
            record_audit(store, "security_violation", Some(id), json!({"kind": "builtin_override_blocked"}));
            return Err(PackageError::SecurityViolation {
                kind: "builtin_override_blocked",
                detail: format!("禁止覆盖激活内置工作台包: {id}"),
            });
        }
        if expected_sha256.len() != 64
            || !expected_sha256.chars().all(|c| c.is_ascii_digit() || matches!(c, 'a'..='f'))
        {
            return Err(PackageError::HashMismatch {
                expected: expected_sha256.into(),
                actual: "invalid_hex".into(),
            });
        }

        let cas_dir = self.cas_root.join(expected_sha256);
        let cas_meta = fs::symlink_metadata(&cas_dir).map_err(|_| {
            PackageError::NotFound(format!("CAS 快照不存在: {expected_sha256}"))
        })?;
        if cas_meta.file_type().is_symlink() || !cas_meta.is_dir() {
            record_audit(store, "security_violation", Some(id), json!({"kind": "cas_root_symlink"}));
            return Err(PackageError::SecurityViolation {
                kind: "cas_root_symlink",
                detail: format!("CAS 快照根目录非法: {expected_sha256}"),
            });
        }

        // 在不可变 CAS 快照上单次安全遍历同时复验哈希并解析 manifest，消除二次 open TOCTOU
        let (actual_sha256, spec) = self.verify_directory_and_load_spec(&cas_dir, store, id)?;
        if actual_sha256 != expected_sha256 {
            record_audit(
                store,
                "tamper_detected",
                Some(id),
                json!({"expected": expected_sha256, "actual": actual_sha256}),
            );
            return Err(PackageError::HashMismatch {
                expected: expected_sha256.to_string(),
                actual: actual_sha256,
            });
        }

        if spec.id != id {
            return Err(PackageError::SecurityViolation {
                kind: "id_mismatch",
                detail: format!("快照内 id {} 与请求 {id} 不一致", spec.id),
            });
        }

        let now = now_ms();
        let manifest_json = serde_json::to_string(&spec)
            .map_err(|e| PackageError::Store(e.to_string()))?;
        let cas_str = cas_dir.to_string_lossy().to_string();

        store
            .tx(|tx| {
                tx.execute(
                    "INSERT INTO workbench_packages(id, source, active_version, sha256_lock, active_cas_path, status, manifest_json, updated_at)
                     VALUES(?1, 'local_staging', ?2, ?3, ?4, 'active', ?5, ?6)
                     ON CONFLICT(id) DO UPDATE SET
                        active_version = excluded.active_version,
                        sha256_lock = excluded.sha256_lock,
                        active_cas_path = excluded.active_cas_path,
                        status = 'active',
                        manifest_json = excluded.manifest_json,
                        updated_at = excluded.updated_at
                     WHERE source != 'builtin'",
                    params![id, spec.version, expected_sha256, cas_str, manifest_json, now],
                )?;
                tx.execute(
                    "INSERT INTO workbench_audit_log(event_type, package_id, detail_json, created_at)
                     VALUES('activate', ?1, ?2, ?3)",
                    params![id, json!({"sha256_lock": expected_sha256, "version": spec.version}).to_string(), now],
                )?;
                Ok(())
            })
            .map_err(|e| PackageError::Store(e.to_string()))?;

        self.get_package(store, id)?
            .ok_or_else(|| PackageError::NotFound(id.to_string()))
    }

    /// 加载前 fail-closed 完整性校验：若 active CAS 被篡改，自动标为 `tampered` 并拒绝执行。
    pub fn verify_active_or_fail(
        &self,
        store: &Store,
        id: &str,
    ) -> Result<WorkflowSpec, PackageError> {
        let pkg = self
            .get_package(store, id)?
            .ok_or_else(|| PackageError::NotFound(id.to_string()))?;
        if pkg.status != "active" {
            return Err(PackageError::Tampered(format!("工作台 {id} 当前状态为 {}", pkg.status)));
        }
        if pkg.source == "builtin" {
            let Some((_, raw)) = crate::workflow::builtins::all_builtin_raw()
                .into_iter()
                .find(|(bid, _)| *bid == id)
            else {
                return Err(PackageError::Tampered(format!("未知内置工作台: {id}")));
            };
            return Ok(WorkflowSpec::parse_toml(raw)?);
        }
        let Some(lock) = pkg.sha256_lock else {
            return Err(PackageError::Tampered(format!("工作台 {id} 缺少 sha256_lock")));
        };
        if lock.len() != 64 || !lock.chars().all(|c| c.is_ascii_digit() || matches!(c, 'a'..='f')) {
            return Err(PackageError::Tampered(format!("工作台 {id} 的 sha256_lock 非法")));
        }
        let Some(cas_path) = pkg.active_cas_path else {
            return Err(PackageError::Tampered(format!("工作台 {id} 缺少 active_cas_path")));
        };
        let expected_cas = self.cas_root.join(&lock);
        if Path::new(&cas_path) != expected_cas {
            record_audit(store, "security_violation", Some(id), json!({"kind": "cas_path_escape", "cas_path": cas_path}));
            return Err(PackageError::Tampered(format!("active_cas_path 越界: {id}")));
        }
        let cas_meta = fs::symlink_metadata(&expected_cas).map_err(|_| {
            PackageError::Tampered(format!("CAS 目录缺失: {id}"))
        })?;
        if cas_meta.file_type().is_symlink() || !cas_meta.is_dir() {
            record_audit(store, "security_violation", Some(id), json!({"kind": "cas_root_symlink"}));
            return Err(PackageError::Tampered(format!("CAS 目录为符号链接或非目录: {id}")));
        }

        let (actual, spec) = self.verify_directory_and_load_spec(&expected_cas, store, id)?;
        if actual != lock {
            let now = now_ms();
            let _ = store.with(|db| {
                db.execute(
                    "UPDATE workbench_packages SET status = 'tampered', updated_at = ?2 WHERE id = ?1",
                    params![id, now],
                )
            });
            record_audit(
                store,
                "tamper_detected",
                Some(id),
                json!({"expected": lock, "actual": actual}),
            );
            return Err(PackageError::Tampered(format!("sha256_lock 校验失败: {id}")));
        }

        Ok(spec)
    }

    /// 注册或刷新内置工作台包（随主程序编译嵌入）。
    pub fn seed_builtins(&self, store: &Store) -> Result<(), PackageError> {
        let now = now_ms();
        for (_, raw) in crate::workflow::builtins::all_builtin_raw() {
            let spec = WorkflowSpec::parse_toml(raw)?;
            let mut hasher = Sha256::new();
            hasher.update(raw.as_bytes());
            let sha = hex_lower(&hasher.finalize());
            let manifest_json = serde_json::to_string(&spec)
                .map_err(|e| PackageError::Store(e.to_string()))?;
            store
                .with(|db| {
                    db.execute(
                        "INSERT INTO workbench_packages(id, source, active_version, sha256_lock, active_cas_path, status, manifest_json, updated_at)
                         VALUES(?1, 'builtin', ?2, ?3, NULL, 'active', ?4, ?5)
                         ON CONFLICT(id) DO UPDATE SET
                            active_version = excluded.active_version,
                            sha256_lock = excluded.sha256_lock,
                            status = 'active',
                            manifest_json = excluded.manifest_json,
                            updated_at = excluded.updated_at
                         WHERE source = 'builtin'",
                        params![spec.id, spec.version, sha, manifest_json, now],
                    )
                })
                .map_err(|e| PackageError::Store(e.to_string()))?;
        }
        Ok(())
    }

    pub fn list_packages(&self, store: &Store) -> Result<Vec<WorkbenchPackageRow>, PackageError> {
        store
            .with(|db| {
                let mut stmt = db.prepare(
                    "SELECT id, source, active_version, sha256_lock, active_cas_path, status, manifest_json, updated_at
                     FROM workbench_packages ORDER BY source ASC, id ASC",
                )?;
                let rows = stmt.query_map([], row_to_pkg)?;
                rows.collect::<rusqlite::Result<Vec<_>>>()
            })
            .map_err(|e| PackageError::Store(e.to_string()))
    }

    pub fn get_package(&self, store: &Store, id: &str) -> Result<Option<WorkbenchPackageRow>, PackageError> {
        use rusqlite::OptionalExtension;
        store
            .with(|db| {
                db.query_row(
                    "SELECT id, source, active_version, sha256_lock, active_cas_path, status, manifest_json, updated_at
                     FROM workbench_packages WHERE id = ?1",
                    [id],
                    row_to_pkg,
                )
                .optional()
            })
            .map_err(|e| PackageError::Store(e.to_string()))
    }

    fn verify_directory_and_load_spec(
        &self,
        dir: &Path,
        store: &Store,
        id: &str,
    ) -> Result<(String, WorkflowSpec), PackageError> {
        let mut entries: BTreeMap<String, (Vec<u8>, u32, String)> = BTreeMap::new();
        let mut total_bytes: u64 = 0;
        walk_staging_safe(dir, Path::new(""), &mut entries, &mut total_bytes, store, id)?;
        let sha = compute_canonical_hash(&entries);
        let spec = parse_spec_from_entries(&entries)?;
        Ok((sha, spec))
    }
}

fn is_builtin_id(id: &str) -> bool {
    crate::workflow::builtins::all_builtin_raw()
        .iter()
        .any(|(bid, _)| *bid == id)
}

fn parse_spec_from_entries(
    entries: &BTreeMap<String, (Vec<u8>, u32, String)>,
) -> Result<WorkflowSpec, PackageError> {
    if let Some((bytes, _, _)) = entries.get("workflow.toml") {
        let raw = std::str::from_utf8(bytes)
            .map_err(|_| PackageError::Schema(SchemaError::Invalid("workflow.toml 必须是 UTF-8".into())))?;
        Ok(WorkflowSpec::parse_toml(raw)?)
    } else if let Some((bytes, _, _)) = entries.get("workflow.json") {
        let raw = std::str::from_utf8(bytes)
            .map_err(|_| PackageError::Schema(SchemaError::Invalid("workflow.json 必须是 UTF-8".into())))?;
        Ok(WorkflowSpec::parse_json(raw)?)
    } else {
        Err(PackageError::SecurityViolation {
            kind: "missing_manifest",
            detail: "工作台包根目录必须包含 workflow.toml 或 workflow.json".into(),
        })
    }
}

fn row_to_pkg(r: &rusqlite::Row<'_>) -> rusqlite::Result<WorkbenchPackageRow> {
    let manifest_raw: String = r.get(6)?;
    let manifest = serde_json::from_str(&manifest_raw).unwrap_or_else(|_| json!({}));
    Ok(WorkbenchPackageRow {
        id: r.get(0)?,
        source: r.get(1)?,
        active_version: r.get(2)?,
        sha256_lock: r.get(3)?,
        active_cas_path: r.get(4)?,
        status: r.get(5)?,
        manifest,
        updated_at: r.get(7)?,
    })
}

fn validate_pkg_id(id: &str) -> Result<(), PackageError> {
    if id.is_empty()
        || id.len() > 64
        || !id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        return Err(PackageError::InvalidId(id.to_string()));
    }
    Ok(())
}

const MAX_WALK_DEPTH: usize = 32;
const MAX_WALK_FILES: usize = 512;
const MAX_PACKAGE_BYTES: u64 = (MAX_MANIFEST_BYTES as u64) * 8;

fn walk_staging_safe(
    root: &Path,
    rel: &Path,
    out: &mut BTreeMap<String, (Vec<u8>, u32, String)>,
    total_bytes: &mut u64,
    store: &Store,
    pkg_id: &str,
) -> Result<(), PackageError> {
    walk_staging_inner(root, rel, 0, out, total_bytes, store, pkg_id)
}

fn walk_staging_inner(
    root: &Path,
    rel: &Path,
    depth: usize,
    out: &mut BTreeMap<String, (Vec<u8>, u32, String)>,
    total_bytes: &mut u64,
    store: &Store,
    pkg_id: &str,
) -> Result<(), PackageError> {
    if depth > MAX_WALK_DEPTH {
        record_audit(store, "security_violation", Some(pkg_id), json!({"kind": "max_depth_exceeded", "depth": depth}));
        return Err(PackageError::SecurityViolation {
            kind: "max_depth_exceeded",
            detail: format!("工作台目录嵌套深度超过上限 ({MAX_WALK_DEPTH})"),
        });
    }
    let cur = root.join(rel);
    let cur_meta = fs::symlink_metadata(&cur)?;
    if cur_meta.file_type().is_symlink() || !cur_meta.is_dir() {
        record_audit(store, "security_violation", Some(pkg_id), json!({"kind": "symlink_rejected", "path": rel.to_string_lossy()}));
        return Err(PackageError::SecurityViolation {
            kind: "symlink_rejected",
            detail: format!("禁止符号链接目录: {}", rel.display()),
        });
    }
    for entry in fs::read_dir(&cur)? {
        let entry = entry?;
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if name_str.contains('\\') || name_str.contains('\0') || name_str.contains('\n') || name_str.contains('\r') {
            return Err(PackageError::SecurityViolation {
                kind: "invalid_filename",
                detail: format!("文件名包含非法控制字符或反斜杠: {name_str}"),
            });
        }
        let child_rel = rel.join(&name);
        // 拒绝任何 `..` 或根路径组件
        if child_rel.components().any(|c| !matches!(c, Component::Normal(_))) {
            record_audit(store, "security_violation", Some(pkg_id), json!({"kind": "path_traversal", "path": child_rel.to_string_lossy()}));
            return Err(PackageError::SecurityViolation {
                kind: "path_traversal",
                detail: format!("非法路径组件: {}", child_rel.display()),
            });
        }
        let child_path = root.join(&child_rel);
        let meta = fs::symlink_metadata(&child_path)?;
        let ft = meta.file_type();
        if ft.is_symlink() {
            record_audit(store, "security_violation", Some(pkg_id), json!({"kind": "symlink_rejected", "path": child_rel.to_string_lossy()}));
            return Err(PackageError::SecurityViolation {
                kind: "symlink_rejected",
                detail: format!("禁止符号链接: {}", child_rel.display()),
            });
        }
        if ft.is_dir() {
            walk_staging_inner(root, &child_rel, depth + 1, out, total_bytes, store, pkg_id)?;
            continue;
        }
        if !ft.is_file() {
            record_audit(store, "security_violation", Some(pkg_id), json!({"kind": "special_file_rejected", "path": child_rel.to_string_lossy()}));
            return Err(PackageError::SecurityViolation {
                kind: "special_file_rejected",
                detail: format!("禁止非常规文件: {}", child_rel.display()),
            });
        }
        if out.len() >= MAX_WALK_FILES {
            return Err(PackageError::SecurityViolation {
                kind: "too_many_files",
                detail: format!("工作台包文件数超过上限 ({MAX_WALK_FILES})"),
            });
        }

        let remaining = MAX_PACKAGE_BYTES.saturating_sub(*total_bytes);
        let (bytes, mode_bits) = read_regular_file_secure(&child_path, &child_rel, remaining, store, pkg_id)?;
        *total_bytes = total_bytes.saturating_add(bytes.len() as u64);
        if *total_bytes > MAX_PACKAGE_BYTES {
            return Err(PackageError::SecurityViolation {
                kind: "package_too_large",
                detail: "工作台包总大小超过 8 MiB 上限".into(),
            });
        }
        let mut h = Sha256::new();
        h.update(&bytes);
        let file_sha = hex_lower(&h.finalize());
        let rel_key = child_rel.to_string_lossy().replace('\\', "/");
        if out.insert(rel_key.clone(), (bytes, mode_bits, file_sha)).is_some() {
            return Err(PackageError::SecurityViolation {
                kind: "duplicate_path_key",
                detail: format!("规范化路径发生冲突: {rel_key}"),
            });
        }
    }
    Ok(())
}

fn read_regular_file_secure(
    path: &Path,
    rel: &Path,
    max_bytes: u64,
    store: &Store,
    pkg_id: &str,
) -> Result<(Vec<u8>, u32), PackageError> {
    let mut opts = OpenOptions::new();
    opts.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK);
    }
    let f: File = opts.open(path).map_err(|e| {
        #[cfg(unix)]
        if e.raw_os_error() == Some(libc::ELOOP) {
            record_audit(store, "security_violation", Some(pkg_id), json!({"kind": "symlink_eloop", "path": rel.to_string_lossy()}));
            return PackageError::SecurityViolation {
                kind: "symlink_eloop",
                detail: format!("O_NOFOLLOW 拦截符号链接竞争: {}", rel.display()),
            };
        }
        PackageError::Io(e)
    })?;

    let meta = f.metadata()?;
    if !meta.is_file() {
        return Err(PackageError::SecurityViolation {
            kind: "not_regular_file",
            detail: format!("打开后非普通文件: {}", rel.display()),
        });
    }

    #[cfg(unix)]
    let mode_bits: u32 = {
        use std::os::unix::fs::MetadataExt;
        if meta.nlink() > 1 {
            record_audit(store, "security_violation", Some(pkg_id), json!({"kind": "hardlink_rejected", "path": rel.to_string_lossy(), "nlink": meta.nlink()}));
            return Err(PackageError::SecurityViolation {
                kind: "hardlink_rejected",
                detail: format!("禁止硬链接文件 (nlink={}): {}", meta.nlink(), rel.display()),
            });
        }
        let m = meta.mode();
        if (m & 0o6000) != 0 {
            record_audit(store, "security_violation", Some(pkg_id), json!({"kind": "setuid_setgid_rejected", "path": rel.to_string_lossy()}));
            return Err(PackageError::SecurityViolation {
                kind: "setuid_setgid_rejected",
                detail: format!("禁止 setuid/setgid 权限位: {}", rel.display()),
            });
        }
        // 规范化只保留可执行位差异，落盘时同步保留 0o555/0o444 防止哈希漂移
        if (m & 0o111) != 0 { 0o555 } else { 0o444 }
    };
    #[cfg(not(unix))]
    let mode_bits: u32 = 0o444;

    let mut bytes = Vec::new();
    let mut limited = f.take(max_bytes.saturating_add(1));
    limited.read_to_end(&mut bytes)?;
    if (bytes.len() as u64) > max_bytes {
        return Err(PackageError::SecurityViolation {
            kind: "package_too_large",
            detail: "工作台包总大小超过 8 MiB 上限".into(),
        });
    }
    Ok((bytes, mode_bits))
}

fn compute_canonical_hash(entries: &BTreeMap<String, (Vec<u8>, u32, String)>) -> String {
    let mut h = Sha256::new();
    for (rel, (bytes, mode, file_sha)) in entries {
        h.update(format!("F\0{rel}\0{mode:o}\0{}\0{file_sha}\n", bytes.len()).as_bytes());
    }
    hex_lower(&h.finalize())
}

fn hex_lower(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        use std::fmt::Write;
        let _ = write!(&mut s, "{b:02x}");
    }
    s
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn record_audit(store: &Store, event_type: &str, package_id: Option<&str>, detail: serde_json::Value) {
    let _ = store.with(|db| {
        db.execute(
            "INSERT INTO workbench_audit_log(event_type, package_id, detail_json, created_at)
             VALUES(?1, ?2, ?3, ?4)",
            params![event_type, package_id, detail.to_string(), now_ms()],
        )
    });
}

fn set_readonly_file(path: &Path, mode_bits: u32) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let safe_mode = if (mode_bits & 0o111) != 0 { 0o555 } else { 0o444 };
        if let Err(e) = fs::set_permissions(path, fs::Permissions::from_mode(safe_mode)) {
            tracing::warn!(error = %e, path = %path.display(), "设置 CAS 只读文件权限失败");
        }
    }
    #[cfg(not(unix))]
    let _ = (path, mode_bits);
}

fn set_readonly_dir_tree(dir: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if let Ok(rd) = fs::read_dir(dir) {
            for e in rd.flatten() {
                if let Ok(ft) = e.file_type() {
                    if !ft.is_symlink() && ft.is_dir() {
                        set_readonly_dir_tree(&e.path());
                    }
                }
            }
        }
        if let Err(e) = fs::set_permissions(dir, fs::Permissions::from_mode(0o555)) {
            tracing::warn!(error = %e, path = %dir.display(), "设置 CAS 只读目录权限失败");
        }
    }
}

fn make_writable_and_remove(dir: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let meta = fs::symlink_metadata(dir)?;
        if meta.file_type().is_symlink() {
            return fs::remove_file(dir);
        }
        let _ = fs::set_permissions(dir, fs::Permissions::from_mode(0o700));
        if let Ok(rd) = fs::read_dir(dir) {
            for e in rd.flatten() {
                let p = e.path();
                if let Ok(ft) = e.file_type() {
                    if ft.is_symlink() {
                        let _ = fs::remove_file(&p);
                    } else if ft.is_dir() {
                        let _ = make_writable_and_remove(&p);
                    } else {
                        let _ = fs::set_permissions(&p, fs::Permissions::from_mode(0o600));
                    }
                }
            }
        }
    }
    fs::remove_dir_all(dir)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE_TOML: &str = r#"
schema_version = 1
id = "demo-wb"
name = "Demo Workbench"
version = "1.0.0"

[[nodes]]
id = "step1"
kind = "agent"
title = "Audit"
driver = "claude_sdk"
access = "read_only"
"#;

    #[test]
    fn snapshot_and_activate_binds_sha256_and_blocks_toctou() {
        let tmp = tempfile::tempdir().unwrap();
        let store = Store::memory().unwrap();
        let mgr = PackageManager::new(tmp.path()).unwrap();

        let staging = mgr.staging_dir("demo-wb").unwrap();
        fs::create_dir_all(&staging).unwrap();
        fs::write(staging.join("workflow.toml"), SAMPLE_TOML).unwrap();

        let snap = mgr.create_staging_snapshot(&store, "demo-wb").unwrap();

        // 模拟 TOCTOU：审批弹窗期间攻击者篡改 staging 文件
        fs::write(staging.join("workflow.toml"), SAMPLE_TOML.replace("Audit", "Evil")).unwrap();

        // 用错误哈希激活直接失败
        let bad_hash = "0".repeat(64);
        assert!(mgr.activate_snapshot(&store, "demo-wb", &bad_hash).is_err());

        // 用审批弹窗锁定的原快照哈希激活：成功且激活的仍是原不可变快照（非 Evil）
        let active = mgr.activate_snapshot(&store, "demo-wb", &snap.snapshot_sha256).unwrap();
        assert_eq!(active.status, "active");
        let verified = mgr.verify_active_or_fail(&store, "demo-wb").unwrap();
        assert_eq!(verified.nodes[0].title, "Audit");
    }

    #[cfg(unix)]
    #[test]
    fn rejects_symlink_and_hardlink_escape_in_staging() {
        let tmp = tempfile::tempdir().unwrap();
        let store = Store::memory().unwrap();
        let mgr = PackageManager::new(tmp.path()).unwrap();

        // 1. Symlink 逃逸拦截
        let s1 = mgr.staging_dir("sym-wb").unwrap();
        fs::create_dir_all(&s1).unwrap();
        fs::write(s1.join("workflow.toml"), SAMPLE_TOML.replace("demo-wb", "sym-wb")).unwrap();
        std::os::unix::fs::symlink("/etc/hosts", s1.join("leak.txt")).unwrap();
        assert!(matches!(
            mgr.create_staging_snapshot(&store, "sym-wb"),
            Err(PackageError::SecurityViolation { kind: "symlink_rejected", .. })
        ));

        // 2. Hardlink 逃逸拦截
        let s2 = mgr.staging_dir("hl-wb").unwrap();
        fs::create_dir_all(&s2).unwrap();
        let outside = tmp.path().join("outside.toml");
        fs::write(&outside, SAMPLE_TOML.replace("demo-wb", "hl-wb")).unwrap();
        fs::hard_link(&outside, s2.join("workflow.toml")).unwrap();
        assert!(matches!(
            mgr.create_staging_snapshot(&store, "hl-wb"),
            Err(PackageError::SecurityViolation { kind: "hardlink_rejected", .. })
        ));
    }

    #[test]
    fn blocks_builtin_override_and_preserves_active_manifest_on_restage() {
        let tmp = tempfile::tempdir().unwrap();
        let store = Store::memory().unwrap();
        let mgr = PackageManager::new(tmp.path()).unwrap();
        mgr.seed_builtins(&store).unwrap();

        // R2-SEC-01: 禁止 staging 覆盖内置工作台 ID
        let b_dir = mgr.staging_dir("multi-agent-adversarial-review").unwrap();
        fs::create_dir_all(&b_dir).unwrap();
        fs::write(
            b_dir.join("workflow.toml"),
            SAMPLE_TOML.replace("demo-wb", "multi-agent-adversarial-review"),
        )
        .unwrap();
        assert!(matches!(
            mgr.create_staging_snapshot(&store, "multi-agent-adversarial-review"),
            Err(PackageError::SecurityViolation { kind: "builtin_override_blocked", .. })
        ));

        // 激活后重新 staging，不得覆写已激活包的 manifest_json
        let s = mgr.staging_dir("demo-wb").unwrap();
        fs::create_dir_all(&s).unwrap();
        fs::write(s.join("workflow.toml"), SAMPLE_TOML).unwrap();
        let snap1 = mgr.create_staging_snapshot(&store, "demo-wb").unwrap();
        mgr.activate_snapshot(&store, "demo-wb", &snap1.snapshot_sha256).unwrap();

        fs::write(s.join("workflow.toml"), SAMPLE_TOML.replace("Demo Workbench", "Unapproved Draft")).unwrap();
        let _snap2 = mgr.create_staging_snapshot(&store, "demo-wb").unwrap();
        let pkg = mgr.get_package(&store, "demo-wb").unwrap().unwrap();
        assert_eq!(pkg.manifest["name"], "Demo Workbench");
    }
}
