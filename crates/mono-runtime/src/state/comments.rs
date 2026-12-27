//! Track comments, comment likes, and posting. Overlay/tab state lives in `navigation`.

use std::collections::HashSet;
use std::time::Instant;

use super::Events;
use mono_core::{Capability, Track};
use rust_i18n::t;

use super::{AppEvent, AppState, COMMENTS_RETRY, Load, NowTab};

impl AppState {
    pub(super) fn load_track_social(&mut self, track: &Track, cx: &mut Events) {
        let token = self.playback.track_token;
        self.like_count = None;
        let Some(p) = self.provider(track.key.provider) else {
            self.comments = Load::Idle;
            return;
        };
        self.housekeeping.comments_retry_at = None;
        let caps = p.capabilities();
        if caps.has(Capability::LikeCount) {
            let id = track.id().to_string();
            let p2 = p.clone();
            self.io(
                cx,
                async move { p2.track_like_count(&id).await },
                move |this, res, _| {
                    if this.playback.track_token == token {
                        this.like_count = res.ok().map(|(_, desc)| desc);
                    }
                },
            );
        }
        if !caps.has(Capability::Comments) {
            self.comments = Load::Idle;
            if self.now_tab == NowTab::Comments {
                self.now_tab = NowTab::Lyrics;
            }
            return;
        }
        self.comments = Load::Loading;
        let id = track.id().to_string();
        self.io(
            cx,
            async move { p.comments(&id, 0, 30).await },
            move |this, res, _| {
                if this.playback.track_token == token {
                    this.comments = match res {
                        Ok(page) => Load::Ready(page),
                        Err(e) => Load::Failed(e.to_string()),
                    };
                }
            },
        );
    }

    pub fn load_more_comments(&mut self, cx: &mut Events) {
        let (Some(track), Load::Ready(page)) = (self.current_track().cloned(), &self.comments)
        else {
            return;
        };
        // The page asks again on every redraw while it is scrolled to the end.
        if self.comments_loading_more
            || !page.has_more
            || self
                .housekeeping
                .comments_retry_at
                .is_some_and(|t| t > Instant::now())
        {
            return;
        }
        let Some(p) = self.provider(track.key.provider) else {
            return;
        };
        self.comments_loading_more = true;
        let offset = page.comments.len() as u32;
        let token = self.playback.track_token;
        let id = track.id().to_string();
        self.io(
            cx,
            async move { p.comments(&id, offset, 30).await },
            move |this, res, cx| {
                this.comments_loading_more = false;
                if this.playback.track_token != token {
                    return;
                }
                match (res, &mut this.comments) {
                    (Ok(more), Load::Ready(page)) => {
                        let before = page.comments.len();
                        let mut seen: HashSet<String> =
                            page.comments.iter().map(|c| c.id.clone()).collect();
                        for c in more.comments {
                            if seen.insert(c.id.clone()) {
                                page.comments.push(c);
                            }
                        }
                        page.total = page.total.max(page.comments.len() as u64);
                        // Nothing new: the same offset would return the same page.
                        page.has_more = more.has_more && page.comments.len() > before;
                    }
                    (Err(e), _) => {
                        this.housekeeping.comments_retry_at = Some(Instant::now() + COMMENTS_RETRY);
                        cx.emit(AppEvent::Error(
                            t!("state.comments_load_failed", error = e).into_owned(),
                        ));
                    }
                    _ => {}
                }
            },
        );
    }

    pub fn toggle_comment_like(&mut self, comment_id: &str, cx: &mut Events) {
        let Some(track) = self.current_track().cloned() else {
            return;
        };
        if !self
            .provider_caps(track.key.provider)
            .has(Capability::CommentWrite)
        {
            return;
        }
        if self
            .account(track.key.provider)
            .is_none_or(|a| a.user.is_none())
        {
            cx.emit(AppEvent::Error(t!("state.login_required").into_owned()));
            return;
        }
        let Load::Ready(page) = &mut self.comments else {
            return;
        };
        let mut liked = None;
        for c in page.hot.iter_mut().chain(page.comments.iter_mut()) {
            if c.id == comment_id {
                c.liked = !c.liked;
                c.liked_count = if c.liked {
                    c.liked_count + 1
                } else {
                    c.liked_count.saturating_sub(1)
                };
                liked = Some(c.liked);
            }
        }
        let Some(liked) = liked else { return };
        cx.notify();
        let Some(p) = self.provider(track.key.provider) else {
            return;
        };
        let (tid, cid) = (track.id().to_string(), comment_id.to_string());
        let rollback = cid.clone();
        self.io(
            cx,
            async move { p.set_comment_liked(&tid, &cid, liked).await },
            move |this, res, cx| {
                if let Err(e) = res {
                    if let Load::Ready(page) = &mut this.comments {
                        for c in page.hot.iter_mut().chain(page.comments.iter_mut()) {
                            if c.id == rollback {
                                c.liked = !liked;
                                c.liked_count = if liked {
                                    c.liked_count.saturating_sub(1)
                                } else {
                                    c.liked_count + 1
                                };
                            }
                        }
                    }
                    cx.emit(AppEvent::Error(
                        t!("state.comment_like_failed", error = e).into_owned(),
                    ));
                }
            },
        );
    }

    /// Returns false when nothing was sent (empty text / signed out).
    pub fn post_comment(&mut self, content: String, cx: &mut Events) -> bool {
        let content = content.trim().to_string();
        let Some(track) = self.current_track().cloned() else {
            return false;
        };
        if !self
            .provider_caps(track.key.provider)
            .has(Capability::CommentWrite)
        {
            return false;
        }
        if content.is_empty() {
            return false;
        }
        if self
            .account(track.key.provider)
            .is_none_or(|a| a.user.is_none())
        {
            cx.emit(AppEvent::Error(t!("state.login_required").into_owned()));
            return false;
        }
        let Some(p) = self.provider(track.key.provider) else {
            return false;
        };
        let token = self.playback.track_token;
        let id = track.id().to_string();
        self.io(
            cx,
            async move { p.post_comment(&id, &content).await },
            move |this, res, cx| match res {
                Ok(comment) => {
                    if this.playback.track_token == token
                        && let Load::Ready(page) = &mut this.comments
                    {
                        page.comments.insert(0, comment);
                        page.total += 1;
                    }
                    cx.emit(AppEvent::Notify(t!("state.comment_posted").into_owned()));
                }
                Err(e) => cx.emit(AppEvent::Error(
                    t!("state.comment_post_failed", error = e).into_owned(),
                )),
            },
        );
        true
    }
}
