//! 设备端只读探测。目录可用性与 Git 归属相互独立，读不到 Git 元数据不代表目录已删除。
use crate::chat::worktree::dunce_canon;
use std::fs;
use std::io::{ErrorKind, Read};
use std::path::{Path, PathBuf};

#[derive(Debug)]
pub(super) struct Probe {
    pub status: &'static str,
    pub main: Option<String>,
}

pub(super) fn probe(dir: &str) -> Probe {
    let path = Path::new(dir);
    if path.is_absolute() {
        match fs::metadata(path) {
            Ok(meta) if meta.is_dir() => {
                return Probe {
                    status: "ready",
                    main: linked_main(path),
                }
            }
            Err(e) if e.kind() == ErrorKind::NotFound => {
                return Probe {
                    status: "missing",
                    main: None,
                }
            }
            _ => {}
        }
    }
    Probe {
        status: "unknown",
        main: None,
    }
}

// Git 的三个指针都允许相对路径，以各自文件的父目录为基准。
fn pointer(base: &Path, name: &str, prefix: &str) -> Option<PathBuf> {
    let path = base.join(name);
    if !fs::symlink_metadata(&path).ok()?.is_file() {
        return None;
    }
    let mut value = String::new();
    fs::File::open(path)
        .ok()?
        .take(32769)
        .read_to_string(&mut value)
        .ok()?;
    if value.len() > 32768 {
        return None;
    }
    let raw = value.strip_prefix(prefix)?.trim_end_matches(['\r', '\n']);
    if raw.is_empty() {
        return None;
    }
    dunce_canon(&base.join(raw))
}

// 只认根目录本身。双向核实 Git 的登记记录，避免把子目录、子模块、
// 拷贝出来的 .git 文件或独立克隆误认为主项目的工作树。
fn linked_main(root: &Path) -> Option<String> {
    let admin = pointer(root, ".git", "gitdir: ")?;
    let common = pointer(&admin, "commondir", "")?;
    if !common.ends_with(".git")
        || admin.parent()? != common.join("worktrees")
        || pointer(&admin, "gitdir", "")? != dunce_canon(&root.join(".git"))?
        || !common.join("HEAD").is_file()
        || !common.join("objects").is_dir()
    {
        return None;
    }
    Some(common.parent()?.to_str()?.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    fn git(dir: &Path, args: &[&str]) {
        let result = Command::new("git")
            .current_dir(dir)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", dir.join("no-global-config"))
            .args([
                "-c",
                "user.name=Test",
                "-c",
                "user.email=test@example.invalid",
            ])
            .args(args)
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&result.stderr)
        );
    }

    #[test]
    fn project_survives_worktree_release_and_restart() {
        use crate::project_catalog::{catalog, Project, PROJECTS_KEY};
        use crate::store::{InstanceRow, Store};
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        git(root, &["init", "main"]);
        let main = dunce_canon(&root.join("main")).unwrap();
        git(&main, &["commit", "--allow-empty", "-m", "base"]);
        git(&main, &["worktree", "add", "--detach", "../linked"]);
        let checkout = dunce_canon(&root.join("linked"))
            .unwrap()
            .display()
            .to_string();
        let db = root.join("catalog.db");
        let s = Store::open(&db).unwrap();
        let project = Project {
            id: "primary".into(),
            workdir: main.display().to_string(),
            ..Default::default()
        };
        s.set(PROJECTS_KEY, &[project]).unwrap();
        let session = InstanceRow {
            id: "worker".into(),
            name: "Test".into(),
            workdir: checkout.clone(),
            launch: "shell".into(),
            command: String::new(),
            shell: String::new(),
            auto_start: false,
            want_running: false,
            port: 42001,
            created_at: String::new(),
            updated_at: String::new(),
            archived_at: None,
        };
        s.insert_instance(&session).unwrap();
        let child = InstanceRow {
            id: "child".into(),
            workdir: root.join("temporary").display().to_string(),
            port: 42002,
            ..session.clone()
        };
        s.insert_child_instance(&child, Some("worker")).unwrap();
        drop(s);
        git(&main, &["worktree", "remove", "../linked"]);
        let s = Store::open(&db).unwrap();
        let list = catalog(&s).unwrap();
        assert_eq!(list.len(), 1);
        let paths = &list[0].workspaces;
        assert_eq!(paths.len(), 3);
        assert_eq!(paths[0].workdir, main.display().to_string());
        assert!(paths
            .iter()
            .any(|w| w.workdir == checkout && w.status == "missing"));
        assert!(paths.iter().any(|w| w.workdir == child.workdir));
        assert_eq!(catalog(&s).unwrap(), list);
        s.set(PROJECTS_KEY, &Vec::<Project>::new()).unwrap();
        assert!(catalog(&s).unwrap().is_empty());
        assert_eq!(s.instance("worker").unwrap().unwrap().workdir, checkout);
    }

    #[test]
    fn verifies_worktree_registration_and_removal() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        git(root, &["init", "main"]);
        let main = root.join("main");
        git(&main, &["commit", "--allow-empty", "-m", "init"]);
        git(&main, &["worktree", "add", "--detach", "../linked tree"]);
        git(root, &["clone", "main", "independent"]);
        let linked = root.join("linked tree");
        let check = |path: &Path| probe(path.to_str().unwrap());
        assert_eq!(
            check(&linked).main.as_deref(),
            dunce_canon(&main).unwrap().to_str()
        );

        let nested = linked.join("src");
        fs::create_dir(&nested).unwrap();
        let copy = root.join("copy");
        fs::create_dir(&copy).unwrap();
        fs::copy(linked.join(".git"), copy.join(".git")).unwrap();
        for path in [main.clone(), root.join("independent"), nested, copy] {
            let result = check(&path);
            assert_eq!(result.status, "ready");
            assert_eq!(result.main, None);
        }

        git(&main, &["worktree", "remove", "--force", "../linked tree"]);
        let gone = check(&linked);
        assert_eq!(gone.status, "missing");
        assert_eq!(gone.main, None);
        assert_eq!(check(&main.join(".git/HEAD")).status, "unknown");
        assert_eq!(probe("relative").status, "unknown");
    }
}
