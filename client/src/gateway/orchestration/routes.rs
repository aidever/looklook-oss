use super::{App, LocalError};
use crate::{
    agy_profiles as agy, chat::next_profile::revision, claude_profiles as claude,
    codex_profiles as codex,
};
use rusqlite::OptionalExtension;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

#[derive(PartialEq, Eq)]
pub(super) struct Route {
    pub profile: String,
    signature: String,
    grant: Option<String>,
    generation: Option<String>,
}

struct Account {
    id: String,
    name: String,
    origin: Option<String>,
    generation: Option<String>,
    signature: String,
}

fn account(app: &App, instance: Option<&str>, engine: &str) -> Result<Account, LocalError> {
    let store = &app.store;
    let pin = match (instance, engine) {
        (Some(id), "claude") => Some(claude::pin_key(id)),
        (Some(id), "codex") => Some(codex::pin_key(id)),
        (Some(id), "agy") => Some(agy::pin_key(id)),
        _ => None,
    };
    let pinned = pin
        .as_ref()
        .map(|key| store.get::<String>(key))
        .transpose()?
        .flatten();
    let binding = match (&pinned, pin) {
        (Some(_), Some(key)) => key,
        _ => format!("{engine}_profiles.default"),
    };
    let generation = store.get::<String>(&format!("{binding}.generation"))?;
    let (id, name, base, signature) = match engine {
        "claude" => {
            let id = pinned.unwrap_or_else(|| claude::default_id(store));
            let p =
                claude::get(store, &id).ok_or_else(|| LocalError::new("MODEL_ROUTE_CHANGED"))?;
            let signature = claude::signature(&app.paths.home, &p);
            (p.id, p.name, p.base_url, signature)
        }
        "codex" => {
            let id = pinned.unwrap_or_else(|| codex::default_id(store));
            let p = codex::get(store, &id).ok_or_else(|| LocalError::new("MODEL_ROUTE_CHANGED"))?;
            let signature = codex::signature(&app.paths.home, &p);
            (p.id, p.name, p.base_url, signature)
        }
        "agy" => {
            let id = pinned.unwrap_or_else(|| agy::default_id(store));
            let p = agy::get(store, &id).ok_or_else(|| LocalError::new("MODEL_ROUTE_CHANGED"))?;
            let signature = agy::signature(&app.paths.home, &p);
            (p.id, p.name, None, signature)
        }
        _ => return Err(LocalError::new("SUPER_ROUTE")),
    };
    let origin = base
        .and_then(|b| reqwest::Url::parse(&b).ok())
        .map(|u| u.origin().ascii_serialization());
    Ok(Account {
        id,
        name,
        origin,
        generation,
        signature: revision(&signature),
    })
}

#[derive(Serialize, Deserialize)]
struct Grant {
    revision: String,
    generation: String,
}

fn key(master: &str, engine: &str) -> String {
    format!("super.grant.{master}.{engine}")
}

fn candidate(
    app: &App,
    master: &str,
    session: &str,
    lead: &str,
    engine: &str,
) -> Result<(Account, String), LocalError> {
    let source = account(app, Some(master), lead)?;
    let target = account(app, None, engine)?;
    let version = revision(
        &json!([
            master,
            session,
            lead,
            source.signature,
            source.generation,
            engine,
            target.signature,
            target.generation
        ])
        .to_string(),
    );
    Ok((target, version))
}

fn control_version(version: &str, grant: Option<&Grant>) -> String {
    revision(&format!(
        "{version}:{}",
        grant.map_or("", |g| &g.generation)
    ))
}

fn granted(
    app: &App,
    master: &str,
    engine: &str,
    version: &str,
) -> Result<Option<String>, LocalError> {
    Ok(app
        .store
        .get::<Grant>(&key(master, engine))?
        .filter(|g| g.revision == version)
        .map(|g| g.generation))
}

pub(super) fn options(app: &App, master: &str, session: &str) -> Result<Vec<Value>, LocalError> {
    let lead = app
        .store
        .instance(master)?
        .ok_or_else(LocalError::not_found)?
        .launch;
    let mut options = Vec::new();
    for engine in ["claude", "codex", "agy"] {
        if engine == lead {
            continue;
        }
        let (target, version) = candidate(app, master, session, &lead, engine)?;
        let grant = app.store.get::<Grant>(&key(master, engine))?;
        let enabled = grant.as_ref().is_some_and(|g| g.revision == version);
        let version = control_version(&version, grant.as_ref());
        options.push(json!({
            "engine":engine, "name":target.name, "origin":target.origin,
            "revision":version, "enabled":enabled
        }));
    }
    Ok(options)
}

pub(super) fn set(
    app: &App,
    master: &str,
    session: &str,
    engine: &str,
    version: &str,
    enable: bool,
) -> Result<(), LocalError> {
    let lead = app
        .store
        .instance(master)?
        .ok_or_else(LocalError::not_found)?
        .launch;
    let (_, target) = candidate(app, master, session, &lead, engine)?;
    let key = key(master, engine);
    let next = Grant {
        revision: if enable {
            target.clone()
        } else {
            String::new()
        },
        generation: crate::util::random_id(20),
    };
    let data = json!(next).to_string();
    let applied = app.store.tx(|db| {
        let raw: Option<String> = db.query_row("SELECT value FROM kv WHERE key=?", [&key], |r| r.get(0)).optional()?;
        let grant = raw.and_then(|s| serde_json::from_str::<Grant>(&s).ok());
        if engine == lead || version != control_version(&target, grant.as_ref()) {
            return Ok(false);
        }
        db.execute("INSERT OR REPLACE INTO kv(key,value) VALUES(?,?)", rusqlite::params![key,data])?;
        if !enable {
            db.execute(
                "UPDATE super_tasks SET status='cancelled'
                 WHERE master=?1 AND agent=?2 AND status IN ('queued','starting')
                   AND group_id IN (SELECT group_id FROM super_groups WHERE master=?1 AND session=?3)",
                rusqlite::params![master, engine, session],
            )?;
        }
        Ok(true)
    })?;
    if !applied {
        return Err(LocalError::new("MODEL_ROUTE_CHANGED"));
    }
    Ok(())
}

pub(super) fn resolve(
    app: &App,
    master: &str,
    session: &str,
    lead: &str,
    engine: &str,
) -> Result<Route, LocalError> {
    let (target, grant) = if engine == lead {
        (account(app, Some(master), lead)?, None)
    } else {
        let (target, version) = candidate(app, master, session, lead, engine)?;
        let grant = granted(app, master, engine, &version)?
            .ok_or_else(|| LocalError::new("SUPER_ROUTE"))?;
        (target, Some(grant))
    };
    Ok(Route {
        profile: target.id,
        signature: target.signature,
        generation: target.generation,
        grant,
    })
}

impl Route {
    pub(super) fn matches(
        &self,
        app: &App,
        worker: &str,
        engine: &str,
    ) -> Result<bool, LocalError> {
        Ok(account(app, Some(worker), engine)?.signature == self.signature)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn option(app: &App, engine: &str) -> Value {
        options(app, "master01", "session")
            .unwrap()
            .into_iter()
            .find(|o| o["engine"] == engine)
            .unwrap()
    }

    #[tokio::test]
    async fn returning_to_the_same_lead_does_not_restore_a_grant_or_an_old_confirmation() {
        let home = tempfile::tempdir().unwrap();
        let app = super::super::tests::two_controllers(home.path());
        codex::pin(&app.store, "master01", Some(codex::OFFICIAL)).unwrap();
        let other = codex::add_official(&app.store, home.path()).unwrap();
        let enable = |v: &Value| {
            set(
                &app,
                "master01",
                "session",
                "claude",
                v["revision"].as_str().unwrap(),
                true,
            )
        };
        enable(&option(&app, "claude")).unwrap();
        let original = option(&app, "claude");
        let route = || resolve(&app, "master01", "session", "codex", "claude");
        assert!(route().is_ok());
        codex::pin(&app.store, "master01", Some(codex::OFFICIAL)).unwrap();
        assert_eq!(original, option(&app, "claude"));
        codex::pin(&app.store, "master01", Some(&other.id)).unwrap();
        codex::pin(&app.store, "master01", Some(codex::OFFICIAL)).unwrap();
        assert!(route().is_err());
        assert!(enable(&original).is_err());
        enable(&option(&app, "claude")).unwrap();
        assert!(route().is_ok());
    }

    #[tokio::test]
    async fn agy_tier_and_label_changes_keep_the_route_but_an_account_change_invalidates_it() {
        let home = tempfile::tempdir().unwrap();
        let app = super::super::tests::two_controllers(home.path());
        let target = agy::Profile {
            id: "testagy".into(),
            name: "initial".into(),
            email: None,
            plan: None,
            created_at: "created".into(),
            tuning: Default::default(),
        };
        app.store.set("agy_profiles", &[&target]).unwrap();
        std::fs::create_dir_all(agy::account_dir(home.path(), &target.id)).unwrap();
        agy::set_default(&app.store, &target.id).unwrap();
        let file = agy::account_dir(home.path(), &target.id).join("google_accounts.json");
        std::fs::write(&file, r#"{"active":"one@example.test"}"#).unwrap();
        let initial = option(&app, "agy");
        set(
            &app,
            "master01",
            "session",
            "agy",
            initial["revision"].as_str().unwrap(),
            true,
        )
        .unwrap();
        let route = || resolve(&app, "master01", "session", "codex", "agy");
        let queued = route().unwrap();
        agy::pin(&app.store, "child", Some(&target.id)).unwrap();
        agy::remember_plan(&app.store, &target.id, "new tier");
        agy::update(&app.store, &target.id, Some("renamed")).unwrap();
        assert!(route().unwrap() == queued);
        assert!(queued.matches(&app, "child", "agy").unwrap());
        std::fs::write(&file, r#"{"active":"two@example.test"}"#).unwrap();
        assert!(!queued.matches(&app, "child", "agy").unwrap());
        assert!(route().is_err());
        std::fs::write(&file, r#"{"active":"one@example.test"}"#).unwrap();
        std::fs::write(
            file.with_file_name(".looklook-agy-login.json"),
            r#"{"logged_in_at":"new login"}"#,
        )
        .unwrap();
        assert!(route().is_err());
    }
}
