use anyhow::{Result, anyhow};
use mono_core::{Database, ProviderId, UserProfile, storage};
use serde::{Deserialize, Serialize};
#[derive(Clone, Serialize, Deserialize)]
pub struct Saved {
    pub user: UserProfile,
    pub session: String,
}

#[derive(Default, Clone, Serialize, Deserialize)]
pub struct Profiles {
    pub active: Option<String>,
    pub entries: Vec<Saved>,
}

impl Profiles {
    pub fn path(id: ProviderId) -> String {
        format!("{}-accounts-v1.json", id.key())
    }

    pub fn load(id: ProviderId, db: &Database, legacy: &str) -> Result<Self> {
        let name = Self::path(id);
        if storage::data_dir().join(&name).try_exists()? {
            let raw =
                storage::load_secret(&name).ok_or_else(|| anyhow!("Unreadable account store"))?;
            return Ok(serde_json::from_str(&raw)?);
        }
        let mut profiles = Self::default();
        if let (Some(session), Some(user)) = (
            storage::load_secret_and_migrate(legacy),
            db.load_account_profile(id),
        ) {
            profiles.select(user, session);
        }
        Ok(profiles)
    }

    pub fn save(&self, id: ProviderId, legacy: &str) -> Result<()> {
        storage::save_secret(&Self::path(id), &serde_json::to_string(self)?)?;
        storage::remove(legacy);
        Ok(())
    }

    pub fn select(&mut self, user: UserProfile, session: String) {
        self.entries.retain(|e| e.user.id != user.id);
        self.active = Some(user.id.clone());
        self.entries.insert(0, Saved { user, session });
    }

    pub fn remove(&mut self, uid: &str) -> bool {
        self.entries.retain(|e| e.user.id != uid);
        if self.active.as_deref() == Some(uid) {
            self.active = None;
            return true;
        }
        false
    }

    pub fn current(&self) -> Option<(&UserProfile, &str)> {
        let uid = self.active.as_ref()?;
        self.entries
            .iter()
            .find(|e| e.user.id == *uid)
            .map(|e| (&e.user, e.session.as_str()))
    }
}

#[test]
fn only_active_account_is_selected() {
    let mut accounts: Profiles =
        serde_json::from_value(serde_json::json!({"active":"b","entries":[
            {"user":{"id":"a","nickname":"A","avatar_url":null},"session":"first"},
            {"user":{"id":"b","nickname":"B","avatar_url":null},"session":"second"}
        ]}))
        .unwrap();
    assert_eq!(accounts.current().map(|(_, s)| s), Some("second"));
    accounts.active = None;
    assert_eq!(accounts.current().map(|(_, s)| s), None);
}
