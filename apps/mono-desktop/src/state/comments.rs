//! Now-playing overlays, track comments, comment likes, and posting.

use std::collections::HashSet;

use gpui_kit::*;
use mono_core::{Capability, Track};
use rust_i18n::t;

use super::{AppEvent, AppState, CommentView, Load, NowTab};

impl AppState {
    // -------------------------------------------------------------- comments

    /// Comments live on the now-playing page: open it on the 评论 tab, or
    /// close it when that is already what is showing.
    pub fn toggle_comments(&mut self, cx: &mut Context<Self>) {
        if self.current_track().is_none() {
            return;
        }
        if self.show_lyrics && self.now_tab == NowTab::Comments {
            self.show_lyrics = false;
        } else {
            self.show_lyrics = true;
            self.now_tab = NowTab::Comments;
            self.show_queue = false;
        }
        cx.notify();
    }

    pub fn set_now_tab(&mut self, tab: NowTab, cx: &mut Context<Self>) {
        self.now_tab = tab;
        cx.notify();
    }

    pub fn set_comment_view(&mut self, view: CommentView, cx: &mut Context<Self>) {
        self.comment_view = view;
        cx.notify();
    }

    pub fn toggle_queue(&mut self, cx: &mut Context<Self>) {
        self.show_queue = !self.show_queue;
        cx.notify();
    }

    /// Esc: close the top-most overlay (queue drawer, then now-playing page).
    pub fn close_overlay(&mut self, cx: &mut Context<Self>) {
        if self.show_queue {
            self.show_queue = false;
        } else if self.show_lyrics {
            self.show_lyrics = false;
        }
        cx.notify();
    }

    pub(super) fn load_track_social(&mut self, token: u64, track: &Track, cx: &mut Context<Self>) {
        let Some(p) = self.provider(track.key.provider) else {
            return;
        };
        self.like_count = None;
        let caps = p.capabilities();
        if caps.has(Capability::LikeCount) {
            let id = track.id().to_string();
            let p2 = p.clone();
            self.io(
                cx,
                async move { p2.track_like_count(&id).await },
                move |this, res, _| {
                    if this.play_token == token {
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
                if this.play_token == token {
                    this.comments = match res {
                        Ok(page) => Load::Ready(page),
                        Err(e) => Load::Failed(e.to_string()),
                    };
                }
            },
        );
    }

    pub fn load_more_comments(&mut self, cx: &mut Context<Self>) {
        let (Some(track), Load::Ready(page)) = (self.current_track().cloned(), &self.comments)
        else {
            return;
        };
        if self.comments_loading_more || !page.has_more {
            return;
        }
        let Some(p) = self.provider(track.key.provider) else {
            return;
        };
        self.comments_loading_more = true;
        let offset = page.comments.len() as u32;
        let token = self.play_token;
        let id = track.id().to_string();
        self.io(
            cx,
            async move { p.comments(&id, offset, 30).await },
            move |this, res, cx| {
                this.comments_loading_more = false;
                if this.play_token != token {
                    return;
                }
                match (res, &mut this.comments) {
                    (Ok(more), Load::Ready(page)) => {
                        let mut seen: HashSet<String> =
                            page.comments.iter().map(|c| c.id.clone()).collect();
                        for c in more.comments {
                            if seen.insert(c.id.clone()) {
                                page.comments.push(c);
                            }
                        }
                        page.total = page.total.max(page.comments.len() as u64);
                        page.has_more = more.has_more;
                    }
                    (Err(e), _) => cx.emit(AppEvent::Error(
                        t!("state.comments_load_failed", error = e).into_owned(),
                    )),
                    _ => {}
                }
            },
        );
    }

    pub fn toggle_comment_like(&mut self, comment_id: &str, cx: &mut Context<Self>) {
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
    pub fn post_comment(&mut self, content: String, cx: &mut Context<Self>) -> bool {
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
        let token = self.play_token;
        let id = track.id().to_string();
        self.io(
            cx,
            async move { p.post_comment(&id, &content).await },
            move |this, res, cx| match res {
                Ok(comment) => {
                    if this.play_token == token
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
