//! One atomic secret per platform. Only the selected account has a live client.
use super::*;
use serde::{Deserialize, Serialize};

#[derive(Clone, Serialize, Deserialize)]
struct Saved {
    user: UserProfile,
    session: String,
}

#[derive(Default, Clone, Serialize, Deserialize)]
pub(super) struct Profiles {
    active: Option<String>,
    entries: Vec<Saved>,
}

impl Profiles {
    fn path(id: ProviderId) -> String {
        format!("{}-accounts-v1.json", id.key())
    }

    pub(super) fn load(id: ProviderId, db: &Database) -> Result<Self> {
        let name = Self::path(id);
        if storage::data_dir().join(&name).try_exists()? {
            let raw =
                storage::load_secret(&name).ok_or_else(|| anyhow!("Unreadable account store"))?;
            return Ok(serde_json::from_str(&raw)?);
        }
        let mut profiles = Self::default();
        if let (Some(session), Some(user)) = (
            storage::load_secret_and_migrate(&session_file(id)),
            db.load_account_profile(id),
        ) {
            profiles.select(user, session);
        }
        Ok(profiles)
    }

    fn save(&self, id: ProviderId) -> Result<()> {
        storage::save_secret(&Self::path(id), &serde_json::to_string(self)?)?;
        storage::remove(&session_file(id));
        Ok(())
    }

    fn select(&mut self, user: UserProfile, session: String) {
        self.entries.retain(|e| e.user.id != user.id);
        self.active = Some(user.id.clone());
        self.entries.insert(0, Saved { user, session });
    }

    fn remove(&mut self, uid: &str) -> bool {
        self.entries.retain(|e| e.user.id != uid);
        if self.active.as_deref() == Some(uid) {
            self.active = None;
            return true;
        }
        false
    }

    pub(super) fn current(&self) -> Option<(&UserProfile, &str)> {
        let uid = self.active.as_ref()?;
        self.entries
            .iter()
            .find(|e| e.user.id == *uid)
            .map(|e| (&e.user, e.session.as_str()))
    }
}

impl AppState {
    pub(crate) fn new_client(id: ProviderId) -> Option<Arc<dyn MusicProvider>> {
        Some(match id {
            ProviderId::NetEase => Arc::new(NetEaseProvider::new()),
            ProviderId::QqMusic => Arc::new(QqMusicProvider::new()),
            ProviderId::YouTubeMusic => Arc::new(YouTubeMusicProvider::new()),
            ProviderId::Spotify => Arc::new(SpotifyProvider::new()),
            ProviderId::AppleMusic => Arc::new(AppleMusicProvider::new()),
            ProviderId::Bilibili => Arc::new(BilibiliProvider::new()),
            _ => return None,
        })
    }

    pub fn profiles(&self, id: ProviderId) -> Vec<(&UserProfile, bool)> {
        let Some(list) = self.profiles.get(&id) else {
            return vec![];
        };
        list.entries
            .iter()
            .map(|e| (&e.user, list.active.as_ref() == Some(&e.user.id)))
            .collect()
    }

    pub fn switch_profile(&mut self, id: ProviderId, uid: &str, cx: &mut Context<Self>) {
        let Some(entry) = self
            .profiles
            .get(&id)
            .and_then(|v| v.entries.iter().find(|e| e.user.id == uid))
        else {
            return;
        };
        let Some(p) = Self::new_client(id) else {
            return;
        };
        p.import_session(&entry.session);
        self.verify_login(id, p, Some(uid.to_string()), cx);
    }

    pub(super) fn save_profile(
        &mut self,
        id: ProviderId,
        user: UserProfile,
        p: &dyn MusicProvider,
    ) -> Result<()> {
        let mut next = self
            .profiles
            .get(&id)
            .ok_or_else(|| anyhow!("Account store unavailable"))?
            .clone();
        next.select(
            user,
            p.export_session()
                .ok_or_else(|| anyhow!("Missing session"))?,
        );
        next.save(id)?;
        self.profiles.insert(id, next);
        Ok(())
    }

    pub fn remove_profile(&mut self, id: ProviderId, uid: &str, cx: &mut Context<Self>) {
        let Some(mut next) = self.profiles.get(&id).cloned() else {
            return;
        };
        let active = next.remove(uid);
        if let Err(e) = next.save(id) {
            cx.emit(AppEvent::Error(e.to_string()));
            return;
        }
        self.profiles.insert(id, next);
        if active {
            self.logout(id, cx);
        }
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::{Profiles, UserProfile};
    #[test]
    fn replace_switch_and_remove() {
        let user = |id: &str| UserProfile {
            id: id.into(),
            nickname: "same".into(),
            avatar_url: None,
        };
        let mut list = Profiles::default();
        list.select(user("a"), "old".into());
        list.select(user("b"), "second".into());
        list.select(user("a"), "fresh".into());
        let mut list: Profiles =
            serde_json::from_str(&serde_json::to_string(&list).unwrap()).unwrap();
        assert_eq!(list.entries.len(), 2);
        assert_eq!(list.current().unwrap().1, "fresh");
        assert!(!list.clone().remove("b"));
        assert!(list.remove("a"));
        assert!(list.current().is_none());
        assert_eq!(list.entries[0].user.id, "b");
    }
}
