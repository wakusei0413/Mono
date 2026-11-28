//! 收藏的专辑 / 关注的歌手: grids of what the user collected on a platform.

use gpui_kit::component::{ActiveTheme, StyledExt as _, v_flex};
use gpui_kit::*;
use mono_core::ProviderId;

use super::MonoApp;
use super::home::{GAP, grid_metrics};
use super::search::{album_card, artist_card};
use super::widgets::sz;

impl MonoApp {
    pub(super) fn render_collection(
        &mut self,
        provider: ProviderId,
        albums: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let state = self.state.clone();
        let (_, card) = grid_metrics(window);
        let s = self.state.read(cx);
        let Some(account) = s.account(provider) else {
            return div().into_any_element();
        };

        let (title, count, cards): (&str, usize, Vec<AnyElement>) = if albums {
            (
                if provider == ProviderId::Local {
                    "本地专辑"
                } else {
                    "收藏的专辑"
                },
                account.saved_albums.len(),
                account
                    .saved_albums
                    .iter()
                    .map(|a| album_card(&state, provider, a, card, cx).into_any_element())
                    .collect(),
            )
        } else {
            (
                if provider == ProviderId::Local {
                    "本地歌手"
                } else {
                    "关注的歌手"
                },
                account.followed_artists.len(),
                account
                    .followed_artists
                    .iter()
                    .map(|a| artist_card(&state, provider, a, card, cx).into_any_element())
                    .collect(),
            )
        };

        div()
            .id(if albums {
                "saved-albums"
            } else {
                "followed-artists"
            })
            .size_full()
            .overflow_y_scroll()
            .child(
                v_flex()
                    .px_8()
                    .pt_4()
                    .pb_10()
                    .gap_5()
                    .child(
                        v_flex()
                            .gap_1()
                            .child(div().text_2xl().font_bold().child(title))
                            .child(
                                div()
                                    .text_sm()
                                    .text_color(cx.theme().muted_foreground)
                                    .child(format!("共 {count} 个 · {}", provider.name())),
                            ),
                    )
                    .child(div().flex().flex_wrap().gap(sz(GAP)).children(cards)),
            )
            .into_any_element()
    }
}
