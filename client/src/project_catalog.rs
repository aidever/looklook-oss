//! Device-local project identities. A workspace belongs to a project even after
//! its checkout disappears. Removing a project only removes its catalog entry.
mod workspace_probe;

use crate::history::dir_key;
use crate::store::Store;
use rusqlite::{params, OptionalExtension, Transaction};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

pub(crate) const PROJECTS_KEY: &str = "projects";

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub(crate) struct Project {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub legacy: bool,
    pub workdir: String,
    #[serde(default)]
    pub launch: String,
    #[serde(default)]
    pub shell: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub full_access: Option<bool>,
    #[serde(default)]
    pub auto_start: bool,
    #[serde(default)]
    pub used_at: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub pinned: bool,
    // Derived fields never enter the stored value or participate in compare-and-swap.
    #[serde(skip_deserializing, skip_serializing_if = "Vec::is_empty")]
    pub workspaces: Vec<Workspace>,
    #[serde(skip_deserializing, skip_serializing_if = "Option::is_none")]
    pub parent_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub(crate) struct Workspace {
    id: i64,
    pub workdir: String,
    status: &'static str,
}

pub(crate) fn linked_main(dir: &str) -> Option<String> {
    workspace_probe::probe(dir).main
}

fn workspace(tx: &Transaction<'_>, owner: &str, dir: &str) -> rusqlite::Result<i64> {
    tx.execute(
        "INSERT OR IGNORE INTO project_workspaces(project_id, workdir) VALUES (?1,?2)",
        params![owner, dir],
    )?;
    tx.query_row(
        "SELECT id FROM project_workspaces WHERE project_id=?1 AND workdir=?2",
        params![owner, dir],
        |r| r.get(0),
    )
}

fn owner<'a>(projects: &'a [Project], dir: &str, main: Option<&str>) -> Option<&'a Project> {
    let find = |path: &str| {
        projects
            .iter()
            .find(|p| !p.id.is_empty() && dir_key(&p.workdir) == dir_key(path))
    };
    let exact = find(dir);
    // An explicitly added checkout is a deliberate override.
    exact
        .filter(|p| !p.legacy)
        .or_else(|| main.and_then(find))
        .or(exact)
}

fn parent_workspace(
    tx: &Transaction<'_>,
    parent: &str,
    dir: &str,
) -> rusqlite::Result<Option<i64>> {
    let project: Option<String> = tx.query_row(
        "SELECT w.project_id FROM instances i JOIN project_workspaces w ON w.id=i.workspace_id WHERE i.id=?1",
        [parent], |row| row.get(0)).optional()?;
    project.map(|id| workspace(tx, &id, dir)).transpose()
}

// A managed Codex thread can change checkout without creating a new terminal.
pub(crate) fn record_checkout(store: &Store, instance: &str, dir: &str) -> anyhow::Result<()> {
    store.tx(|tx| parent_workspace(tx, instance, dir).map(|_| ()))
}

pub(crate) fn bind_instance(
    tx: &Transaction<'_>,
    id: &str,
    dir: &str,
    main: Option<&str>,
    parent: Option<&str>,
) -> rusqlite::Result<()> {
    if let Some(parent) = parent {
        if let Some(wid) = parent_workspace(tx, parent, dir)? {
            tx.execute(
                "UPDATE instances SET workspace_id=?1 WHERE id=?2",
                params![wid, id],
            )?;
            return Ok(());
        }
    }
    let raw: Option<String> = tx
        .query_row("SELECT value FROM kv WHERE key='projects'", [], |r| {
            r.get(0)
        })
        .optional()?;
    let projects = raw
        .and_then(|s| serde_json::from_str::<Vec<Project>>(&s).ok())
        .unwrap_or_default();
    if let Some(p) = owner(&projects, dir, main) {
        let wid = workspace(tx, &p.id, dir)?;
        tx.execute(
            "UPDATE instances SET workspace_id=?1 WHERE id=?2",
            params![wid, id],
        )?;
    }
    Ok(())
}

pub(crate) fn catalog(store: &Store) -> anyhow::Result<Vec<Project>> {
    let mut projects = store.get::<Vec<Project>>(PROJECTS_KEY)?.unwrap_or_default();
    if projects.is_empty() {
        return Ok(projects);
    }
    let (mut known, pending) = store.with(|db| {
        let mut q = db.prepare("SELECT id,project_id,workdir FROM project_workspaces")?;
        let known = q
            .query_map([], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let mut q =
            db.prepare("SELECT DISTINCT workdir FROM instances WHERE workspace_id IS NULL")?;
        let pending = q
            .query_map([], |r| r.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok((known, pending))
    })?;
    known.retain(|(_, id, _)| projects.iter().any(|p| &p.id == id));
    // Network filesystems may block. Never probe inside a SQLite transaction.
    let mut facts = HashMap::new();
    for path in projects
        .iter()
        .map(|p| &p.workdir)
        .chain(pending.iter())
        .chain(known.iter().map(|r| &r.2))
    {
        facts
            .entry(path.clone())
            .or_insert_with(|| workspace_probe::probe(path));
    }
    let mut links: HashMap<_, _> = known
        .into_iter()
        .map(|(id, owner, path)| ((owner, path), id))
        .collect();
    let mut changes = std::collections::HashSet::new();
    let mut assigned = HashMap::new();
    for dir in projects.iter().map(|p| &p.workdir).chain(pending.iter()) {
        let prior = links
            .keys()
            .find(|(_, path)| path == dir)
            .map(|(id, _)| id.as_str());
        let main = facts[dir].main.as_deref();
        let exact = projects.iter().find(|p| p.workdir == *dir);
        let previous =
            prior.filter(|_| facts[dir].status != "ready" && exact.is_none_or(|p| p.legacy));
        let selected = previous.or_else(|| owner(&projects, dir, main).map(|p| p.id.as_str()));
        if let Some(id) = selected {
            assigned.insert(dir.clone(), id.to_owned());
            let key = (id.to_owned(), dir.clone());
            if !links.contains_key(&key) || pending.contains(dir) {
                changes.insert(key);
            }
        }
    }
    if !changes.is_empty() {
        store.tx(|tx| {
            for (owner, dir) in changes {
                let id = workspace(tx, &owner, &dir)?;
                tx.execute("UPDATE instances SET workspace_id=?1 WHERE workdir=?2 AND workspace_id IS NULL", params![id, dir])?;
                links.insert((owner, dir), id);
            }
            Ok(())
        })?;
    }
    for p in &mut projects {
        p.parent_id = assigned.get(&p.workdir).filter(|id| **id != p.id).cloned();
        for ((owner, dir), id) in &links {
            if *owner == p.id && assigned.get(dir).is_none_or(|chosen| chosen == owner) {
                p.workspaces.push(Workspace {
                    id: *id,
                    workdir: dir.clone(),
                    status: facts[dir].status,
                });
            }
        }
        p.workspaces.sort_by_key(|w| (w.workdir != p.workdir, w.id));
    }
    Ok(projects)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn workspaces_survive_removal_and_relink_without_changing_session_cwd() {
        let s = Store::memory().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_str().unwrap().to_owned();
        let tmp = dir.path().join("linked").display().to_string();
        let mut project = Project {
            id: "persist".into(),
            workdir: root.clone(),
            ..Default::default()
        };
        s.set(PROJECTS_KEY, &[&project]).unwrap();
        catalog(&s).unwrap();
        s.tx(|tx| {
            tx.execute("INSERT INTO instances(id,name,workdir,port,created_at,updated_at) VALUES('s','session',?1,41001,'','')",[&tmp])?;
            bind_instance(tx, "s", &tmp, Some(&root), None)
        }).unwrap();
        project.workdir = dir.path().join("moved").display().to_string();
        s.set(PROJECTS_KEY, &[&project]).unwrap();
        let p = catalog(&s).unwrap().pop().unwrap();
        assert_eq!(p.workspaces.len(), 3);
        assert_eq!(p.workspaces[0].workdir, project.workdir);
        assert!(p
            .workspaces
            .iter()
            .any(|w| w.workdir == tmp && w.status == "missing"));
        assert_eq!(s.instance("s").unwrap().unwrap().workdir, tmp);
        assert_eq!(catalog(&s).unwrap(), vec![p]);
        s.set(PROJECTS_KEY, &Vec::<Project>::new()).unwrap();
        assert!(catalog(&s).unwrap().is_empty());
        assert!(s.instance("s").unwrap().is_some());
    }
}
