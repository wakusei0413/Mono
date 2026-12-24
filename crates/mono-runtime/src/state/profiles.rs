use super::*;
pub(super) use crate::profiles::Profiles;
impl AppState {
    pub fn new_client(id: ProviderId) -> Option<Arc<dyn MusicProvider>> {
        crate::online::client(id)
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

    pub fn switch_profile(&mut self, id: ProviderId, uid: &str, cx: &mut Events) {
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

    /// The current account as a [`crate::transfer`] payload for another device.
    pub fn export_account(&self, id: ProviderId) -> Option<String> {
        let client = &self.accounts.get(&id)?.provider;
        if !crate::transfer::is_supported(id) || !client.is_logged_in() {
            return None;
        }
        Some(crate::transfer::encode(id, &client.export_session()?))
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
        next.save(id, &session_file(id))?;
        self.profiles.insert(id, next);
        Ok(())
    }

    pub fn remove_profile(&mut self, id: ProviderId, uid: &str, cx: &mut Events) {
        let Some(mut next) = self.profiles.get(&id).cloned() else {
            return;
        };
        let active = next.remove(uid);
        if let Err(e) = next.save(id, &session_file(id)) {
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
