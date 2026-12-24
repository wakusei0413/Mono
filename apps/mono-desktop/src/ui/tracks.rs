//! Track list page (playlist / daily / search / local), virtualized with `gpui::list`.

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Arc;

use super::widgets::lucide;
use gpui_kit::component::button::{Button, ButtonVariant, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::menu::{ContextMenuExt as _, DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::tag::Tag;
use gpui_kit::component::{
    ActiveTheme, Icon, IconName, Sizable as _, StyledExt as _, WindowExt as _,
};
#[allow(unused_imports)]
use gpui_kit::component::{Disableable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use mono_core::{Capability, ProviderId, Track, format_duration};
use mono_provider_local::LOCAL_ALL_ID;
use pinyin::ToPinyin as _;
use rust_i18n::t;

use super::MonoApp;
use super::crystal_cover::{CRYSTAL_STAGE_PX, CrystalContent, CrystalCoverView, CrystalSpec};
use super::dynamic::DynamicExt as _;
use super::widgets::{
    LONG_AUDIO_MS, album_link, artist_links, cover, cover_round, own_icon, provider_icon,
    source_label, source_pill, suppress_autoscroll, sz,
};
use crate::assets::own;
use crate::state::{AppState, ArtistTab, Load, LocalLibraryView, Route, TrackPage};

const ROW_HEIGHT: f32 = 64.;
const RANKED_ROW_HEIGHT: f32 = 48.;
pub(super) const SONG_ALBUM_WIDTH: f32 = 0.27;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum EditablePlaylist {
    Provider(ProviderId, String),
    Hybrid(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SortCol {
    #[default]
    Default,
    Title,
    Album,
    Duration,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct TrackSort {
    pub col: SortCol,
    pub desc: bool,
}

impl TrackSort {
    fn toggle(&mut self, col: SortCol) {
        if col == SortCol::Default {
            *self = Self::default();
            return;
        }
        if self.col != col {
            self.col = col;
            self.desc = false;
        } else if !self.desc {
            self.desc = true;
        } else {
            *self = Self::default();
        }
    }
}

pub struct TrackListState {
    list: ListState,
    key: Option<(Route, LocalLibraryView, Option<PathBuf>, bool, usize)>,
    filter_route: Option<Route>,
    filter_input: Option<Entity<InputState>>,
    _filter_sub: Option<Subscription>,
    sort: TrackSort,
    local_view: LocalLibraryView,
    selected_folder: Option<PathBuf>,
    folder_recursive: bool,
    collapsed_folders: HashSet<PathBuf>,
    folder_tree_scroll: ScrollHandle,
    crystal_cover: Option<Entity<CrystalCoverView>>,
}

impl Default for TrackListState {
    fn default() -> Self {
        Self {
            list: ListState::new(0, ListAlignment::Top, sz(600.)),
            key: None,
            filter_route: None,
            filter_input: None,
            _filter_sub: None,
            sort: TrackSort::default(),
            local_view: LocalLibraryView::All,
            selected_folder: None,
            folder_recursive: true,
            collapsed_folders: HashSet::new(),
            folder_tree_scroll: ScrollHandle::new(),
            crystal_cover: None,
        }
    }
}

impl TrackListState {
    pub fn invalidate(&mut self) {
        self.key = None;
    }

    fn ensure_crystal_cover(
        &mut self,
        spec: CrystalSpec,
        cx: &mut Context<MonoApp>,
    ) -> Entity<CrystalCoverView> {
        match &self.crystal_cover {
            Some(existing) => {
                existing.update(cx, |view, cx| view.sync_spec(spec, cx));
                existing.clone()
            }
            None => {
                let entity = cx.new(|cx| CrystalCoverView::new(spec, cx));
                self.crystal_cover = Some(entity.clone());
                entity
            }
        }
    }

    fn ensure_filter_input(
        &mut self,
        route: &Route,
        window: &mut Window,
        cx: &mut Context<MonoApp>,
    ) -> Entity<InputState> {
        let input = match &self.filter_input {
            Some(existing) => existing.clone(),
            None => {
                let st = cx.new(|cx| {
                    InputState::new(window, cx).placeholder(t!("tracks.filter_placeholder"))
                });
                let sub =
                    cx.subscribe_in(
                        &st,
                        window,
                        |this, _, ev: &InputEvent, window, cx| match ev {
                            InputEvent::Change => cx.notify(),
                            InputEvent::Blur => this.reclaim_root_focus_if_unfocused(window, cx),
                            _ => {}
                        },
                    );
                self.filter_input = Some(st.clone());
                self._filter_sub = Some(sub);
                st
            }
        };
        if self.filter_route.as_ref() != Some(route) {
            self.filter_route = Some(route.clone());
            self.sort = TrackSort::default();
            if !input.read(cx).value().is_empty() {
                input.update(cx, |st, cx| st.set_value("", window, cx));
            }
        }
        input
    }

    fn sync(
        &mut self,
        route: &Route,
        view: LocalLibraryView,
        folder: &Option<PathBuf>,
        recursive: bool,
        len: usize,
    ) {
        let items = len + 1; // + header
        match &self.key {
            Some((r, v, f, rec, old))
                if r == route && *v == view && f == folder && *rec == recursive =>
            {
                if *old != len {
                    self.list.splice(1..old + 1, len);
                }
            }
            _ => self.list.reset(items),
        }
        self.key = Some((route.clone(), view, folder.clone(), recursive, len));
    }
}

/// Match `track` against a whitespace-separated query using direct case-insensitive
/// substring matching plus Chinese pinyin (full spelling & initials, e.g. `zjl` / `zhoujielun`).
fn track_matches_query(track: &Track, query: &str) -> bool {
    let tokens: Vec<String> = query
        .split_whitespace()
        .map(|w| w.to_lowercase())
        .filter(|w| !w.is_empty())
        .collect();
    if tokens.is_empty() {
        return true;
    }
    let artist_names = track.artist_names();
    let haystack_lower = format!(
        "{}\0{}\0{}",
        track.name.to_lowercase(),
        artist_names.to_lowercase(),
        track.album.name.to_lowercase()
    );
    let mut pinyin_cache: Option<(String, String)> = None;
    for tok in &tokens {
        if haystack_lower.contains(tok.as_str()) {
            continue;
        }
        if !tok.chars().any(|c| c.is_ascii_alphabetic()) {
            return false;
        }
        let (full, initials) = pinyin_cache.get_or_insert_with(|| {
            let combined = format!("{} {} {}", track.name, artist_names, track.album.name);
            to_pinyin_keys(&combined)
        });
        if !full.contains(tok.as_str()) && !initials.contains(tok.as_str()) {
            return false;
        }
    }
    true
}

fn to_pinyin_keys(text: &str) -> (String, String) {
    let mut full = String::with_capacity(text.len() * 2);
    let mut initials = String::with_capacity(text.len());
    for ch in text.chars() {
        if let Some(py) = ch.to_pinyin() {
            let plain = py.plain();
            full.push_str(plain);
            if let Some(first) = plain.chars().next() {
                initials.push(first);
            }
        } else if !ch.is_whitespace() {
            for lc in ch.to_lowercase() {
                full.push(lc);
                initials.push(lc);
            }
        }
    }
    (full, initials)
}

fn filter_and_sort_tracks(
    tracks: &Arc<Vec<Track>>,
    query: &str,
    sort: TrackSort,
) -> Arc<Vec<Track>> {
    let trimmed = query.trim();
    if trimmed.is_empty() && sort.col == SortCol::Default {
        return tracks.clone();
    }
    let mut out: Vec<Track> = if trimmed.is_empty() {
        tracks.as_ref().clone()
    } else {
        tracks
            .iter()
            .filter(|t| track_matches_query(t, trimmed))
            .cloned()
            .collect()
    };
    match sort.col {
        SortCol::Default => {}
        SortCol::Title => out.sort_by(|a, b| {
            let ord = a.name.to_lowercase().cmp(&b.name.to_lowercase());
            if sort.desc { ord.reverse() } else { ord }
        }),
        SortCol::Album => out.sort_by(|a, b| {
            let ord = a
                .album
                .name
                .to_lowercase()
                .cmp(&b.album.name.to_lowercase());
            if sort.desc { ord.reverse() } else { ord }
        }),
        SortCol::Duration => out.sort_by(|a, b| {
            let ord = a.duration_ms.cmp(&b.duration_ms);
            if sort.desc { ord.reverse() } else { ord }
        }),
    }
    Arc::new(out)
}

impl MonoApp {
    pub(super) fn render_track_page(
        &mut self,
        route: Route,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let filter_input = self.track_list.ensure_filter_input(&route, window, cx);
        let filter_query = filter_input.read(cx).value().to_string();
        let sort = self.track_list.sort;
        let state = self.state.clone();
        let app = cx.entity().clone();
        let s = self.state.read(cx);
        // Artist pages can show the album grid instead of the hot songs.
        let albums = match (&route, s.artist_tab) {
            (Route::Artist(pid, id), ArtistTab::Albums) => Some(s.artist_albums(*pid, id)),
            _ => None,
        };
        // Editable user-owned playlist (Mono hybrid, Local custom, or NetEase / QQ own non-liked playlist).
        let editable_pl: Option<EditablePlaylist> = match &route {
            Route::HybridPlaylist(id) => Some(EditablePlaylist::Hybrid(id.clone())),
            Route::Playlist(ProviderId::Local, id)
                if mono_runtime::state::AppState::is_custom_local_playlist(id)
                    && !s
                        .local_playlists
                        .iter()
                        .any(|p| p.id == *id && p.query.is_some()) =>
            {
                Some(EditablePlaylist::Provider(ProviderId::Local, id.clone()))
            }
            Route::Playlist(pid, id)
                if *pid != ProviderId::Local
                    && !(*pid == ProviderId::NetEase
                        && id == mono_provider_netease::CLOUD_PLAYLIST_ID)
                    && s.provider_caps(*pid).has(Capability::PlaylistWrite)
                    && s.account(*pid).is_some_and(|a| {
                        a.owns_playlist(id) && a.liked_playlist().is_none_or(|l| l.id != *id)
                    }) =>
            {
                Some(EditablePlaylist::Provider(*pid, id.clone()))
            }
            _ => None,
        };
        let is_hybrid = matches!(route, Route::HybridPlaylist(_));
        let (cols, card) = super::home::grid_metrics(window);
        let artist_more = match (&route, &albums) {
            (Route::Artist(pid, id), None) if s.can_load_more_artist(*pid, id) => {
                Some((*pid, id.clone(), s.is_loading_more_artist(*pid, id)))
            }
            _ => None,
        };
        let is_local_all =
            matches!(&route, Route::Playlist(ProviderId::Local, id) if id == LOCAL_ALL_ID);
        let local_view = if is_local_all && !s.local_folders.is_empty() {
            self.track_list.local_view
        } else {
            LocalLibraryView::All
        };
        let selected_folder = if local_view == LocalLibraryView::Folders {
            self.track_list.selected_folder.clone()
        } else {
            None
        };
        let folder_recursive = self.track_list.folder_recursive;
        let folder_tree_nodes = if local_view == LocalLibraryView::Folders {
            s.local_folder_tree()
        } else {
            Vec::new()
        };
        let folder_tracks = match (&selected_folder, local_view) {
            (Some(dir), LocalLibraryView::Folders) => {
                Some(Arc::new(s.local_tracks_in_folder(dir, folder_recursive)))
            }
            _ => None,
        };
        match s.page(&route) {
            Load::Ready(page) => {
                let source_tracks = folder_tracks.as_ref().unwrap_or(&page.tracks);
                let source_count = source_tracks.len();
                let advanced = (is_local_all && filter_query.trim_start().starts_with('%'))
                    .then(|| s.local_query_ids(&filter_query));
                let displayed_tracks = if let Some(result) = &advanced {
                    let matched = Arc::new(
                        source_tracks
                            .iter()
                            .filter(|t| result.as_ref().is_ok_and(|ids| ids.contains(t.id())))
                            .cloned()
                            .collect(),
                    );
                    filter_and_sort_tracks(&matched, "", sort)
                } else {
                    filter_and_sort_tracks(source_tracks, &filter_query, sort)
                };
                let filtering = !filter_query.trim().is_empty();
                let show_artist_more = !filtering && artist_more.is_some();
                let body_items = match &albums {
                    Some(Load::Ready(list)) => list.len().div_ceil(cols),
                    Some(_) => 1,
                    None => displayed_tracks.len() + usize::from(show_artist_more),
                };
                self.track_list.sync(
                    &route,
                    local_view,
                    &selected_folder,
                    folder_recursive,
                    body_items,
                );
                let total_local_tracks = page.tracks.len();
                let advanced_fx = s.settings.theme.advanced_visual_effects;
                let page = Arc::new(page);
                let crystal_cover = (!is_local_all && advanced_fx && crate::gpu_fx::is_ready())
                    .then(|| {
                        use std::hash::{Hash as _, Hasher as _};
                        let mut h = std::collections::hash_map::DefaultHasher::new();
                        route.hash(&mut h);
                        let spec = CrystalSpec {
                            route_key: h.finish(),
                            cover_url: page.cover_url.clone(),
                            round_shape: page.round_cover,
                            content: if page.is_liked_list {
                                CrystalContent::LikedHeart
                            } else if page.cover_url.is_some() {
                                CrystalContent::Cover
                            } else {
                                CrystalContent::Placeholder
                            },
                            stage_px: CRYSTAL_STAGE_PX as u32,
                            cover_fetch_px: 512,
                            force_dark: false,
                            face_front: false,
                            interactive: true,
                            animate_on_init: true,
                            music_reactive: false,
                        };
                        self.track_list.ensure_crystal_cover(spec, cx)
                    });
                let page_route = route.clone();
                let albums = albums.map(Arc::new);
                let selected_folder_hdr = selected_folder.clone();
                let track_list_el = list(self.track_list.list.clone(), move |ix, window, cx| {
                    if ix == 0 {
                        return header(
                            &app,
                            &state,
                            &page_route,
                            &page,
                            crystal_cover.as_ref(),
                            &displayed_tracks,
                            source_count,
                            &filter_input,
                            &filter_query,
                            sort,
                            local_view,
                            selected_folder_hdr.as_deref(),
                            window.scale_factor(),
                            cx,
                        )
                        .into_any_element();
                    }
                    match (&albums, &page_route) {
                        (Some(load), Route::Artist(pid, _)) => match &**load {
                            Load::Ready(list) => super::search::grid_row(
                                super::search::row(list, ix, cols).map(|a| {
                                    super::search::album_card(&state, *pid, a, card, cx)
                                        .into_any_element()
                                }),
                            ),
                            Load::Failed(e) => {
                                super::home::page_error(&state, e.clone(), cx).into_any_element()
                            }
                            _ => div()
                                .py_16()
                                .flex()
                                .justify_center()
                                .child(Spinner::new())
                                .into_any_element(),
                        },
                        _ => {
                            if show_artist_more
                                && ix - 1 == displayed_tracks.len()
                                && let Some((pid, id, loading)) = artist_more.clone()
                            {
                                let state = state.clone();
                                return div()
                                    .w_full()
                                    .py_6()
                                    .flex()
                                    .justify_center()
                                    .child(
                                        Button::new("artist-load-more")
                                            .outline()
                                            .label(if loading {
                                                t!("common.loading")
                                            } else {
                                                t!("common.load_more")
                                            })
                                            .disabled(loading)
                                            .on_click(move |_, _, cx| {
                                                let id = id.clone();
                                                state.update(cx, |s, cx| {
                                                    s.load_more_artist_tracks(pid, id, cx)
                                                })
                                            }),
                                    )
                                    .into_any_element();
                            }
                            track_row_inner(
                                &app,
                                &state,
                                &displayed_tracks,
                                ix - 1,
                                editable_pl.clone(),
                                is_hybrid,
                                cx,
                            )
                            .into_any_element()
                        }
                    }
                })
                .size_full();

                if local_view == LocalLibraryView::Folders {
                    let sidebar =
                        self.render_local_folder_tree(&folder_tree_nodes, total_local_tracks, cx);
                    h_flex()
                        .size_full()
                        .min_w_0()
                        .child(sidebar)
                        .child(div().flex_1().min_w_0().h_full().child(track_list_el))
                        .into_any_element()
                } else {
                    track_list_el.into_any_element()
                }
            }
            Load::Failed(err) => super::home::page_error(&state, err, cx).into_any_element(),
            Load::Idle | Load::Loading => div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .child(Spinner::new().large())
                .into_any_element(),
        }
    }

    fn render_local_folder_tree(
        &self,
        roots: &[mono_provider_local::LocalFolderNode],
        total_tracks: usize,
        cx: &mut Context<Self>,
    ) -> Div {
        let theme = cx.theme();
        let muted = theme.muted_foreground;
        let accent = theme.primary;
        let selected = self.track_list.selected_folder.clone();
        let recursive = self.track_list.folder_recursive;
        let collapsed = &self.track_list.collapsed_folders;

        let mut flat: Vec<(&mono_provider_local::LocalFolderNode, usize)> = Vec::new();
        flatten_folder_tree(roots, 0, collapsed, &mut flat);

        let all_selected = selected.is_none();
        v_flex()
            .w(sz(268.))
            .flex_none()
            .h_full()
            .border_r_1()
            .border_color(theme.border)
            .bg(theme.sidebar.opacity(0.45))
            .child(
                h_flex()
                    .w_full()
                    .px_3()
                    .py_2p5()
                    .justify_between()
                    .items_center()
                    .border_b_1()
                    .border_color(theme.border)
                    .child(
                        h_flex()
                            .gap_1p5()
                            .items_center()
                            .child(lucide("folder-tree").xsmall().text_color(muted))
                            .child(
                                div()
                                    .text_xs()
                                    .font_semibold()
                                    .child(t!("tracks.folder_tree")),
                            ),
                    )
                    .child(
                        Button::new("folder-recursive-toggle")
                            .xsmall()
                            .label(t!("tracks.include_subfolders"))
                            .when(recursive, |b| b.primary())
                            .when(!recursive, |b| b.outline())
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.track_list.folder_recursive =
                                    !this.track_list.folder_recursive;
                                cx.notify();
                            })),
                    ),
            )
            .child(
                div()
                    .id("local-folder-tree-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .track_scroll(&self.track_list.folder_tree_scroll)
                    .p_2()
                    .child(
                        v_flex()
                            .w_full()
                            .gap_0p5()
                            .child(
                                h_flex()
                                    .id("folder-node-all")
                                    .w_full()
                                    .px_2p5()
                                    .py_1p5()
                                    .gap_2()
                                    .items_center()
                                    .rounded(theme.radius)
                                    .cursor_pointer()
                                    .when(all_selected, |d| {
                                        d.bg(theme.list_active).text_color(accent).font_medium()
                                    })
                                    .hover(|d| d.bg(theme.list_hover))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.track_list.selected_folder = None;
                                        cx.notify();
                                    }))
                                    .child(lucide("hard-drive").xsmall())
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .text_xs()
                                            .truncate()
                                            .child(t!("tracks.all_folders")),
                                    )
                                    .child(
                                        div()
                                            .flex_none()
                                            .text_xs()
                                            .text_color(muted)
                                            .child(total_tracks.to_string()),
                                    ),
                            )
                            .children(flat.into_iter().enumerate().map(|(idx, (node, depth))| {
                                let path = node.path.clone();
                                let toggle_path = node.path.clone();
                                let is_sel = selected.as_ref() == Some(&path);
                                let has_children = !node.children.is_empty();
                                let is_collapsed = collapsed.contains(&path);
                                let count = if recursive {
                                    node.total_tracks
                                } else {
                                    node.direct_tracks
                                };
                                let indent = sz(6. + (depth.min(8) as f32) * 14.);
                                h_flex()
                                    .id(SharedString::from(format!("folder-node-{idx}")))
                                    .w_full()
                                    .pl(indent)
                                    .pr_2()
                                    .py_1p5()
                                    .gap_1p5()
                                    .items_center()
                                    .rounded(theme.radius)
                                    .cursor_pointer()
                                    .when(is_sel, |d| {
                                        d.bg(theme.list_active).text_color(accent).font_medium()
                                    })
                                    .hover(|d| d.bg(theme.list_hover))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.track_list.selected_folder = Some(path.clone());
                                        cx.notify();
                                    }))
                                    .child(if has_children {
                                        div()
                                            .id(SharedString::from(format!("folder-exp-{idx}")))
                                            .size(sz(16.))
                                            .flex_none()
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .text_color(muted)
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                cx.stop_propagation();
                                                if !this
                                                    .track_list
                                                    .collapsed_folders
                                                    .remove(&toggle_path)
                                                {
                                                    this.track_list
                                                        .collapsed_folders
                                                        .insert(toggle_path.clone());
                                                }
                                                cx.notify();
                                            }))
                                            .child(
                                                lucide(if is_collapsed {
                                                    "chevron-right"
                                                } else {
                                                    "chevron-down"
                                                })
                                                .size(sz(12.)),
                                            )
                                            .into_any_element()
                                    } else {
                                        div().w(sz(16.)).flex_none().into_any_element()
                                    })
                                    .child(
                                        lucide(if is_sel || (has_children && !is_collapsed) {
                                            "folder-open"
                                        } else {
                                            "folder"
                                        })
                                        .xsmall()
                                        .text_color(if is_sel { accent } else { muted }),
                                    )
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .text_xs()
                                            .truncate()
                                            .child(node.name.clone()),
                                    )
                                    .child(
                                        div()
                                            .flex_none()
                                            .text_xs()
                                            .text_color(muted)
                                            .child(count.to_string()),
                                    )
                            })),
                    ),
            )
    }
}

fn flatten_folder_tree<'a>(
    nodes: &'a [mono_provider_local::LocalFolderNode],
    depth: usize,
    collapsed: &HashSet<PathBuf>,
    out: &mut Vec<(&'a mono_provider_local::LocalFolderNode, usize)>,
) {
    for node in nodes {
        out.push((node, depth));
        if !node.children.is_empty() && !collapsed.contains(&node.path) {
            flatten_folder_tree(&node.children, depth + 1, collapsed, out);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn local_header_actions(
    app: &Entity<MonoApp>,
    state: &Entity<AppState>,
    route: &Route,
    page: &Arc<TrackPage>,
    cx: &App,
) -> Vec<AnyElement> {
    // Local music header actions: folder picker / rescan on "全部歌曲", rename / delete on custom local playlists.
    let mut local_actions: Vec<AnyElement> = Vec::new();
    let is_local_all =
        matches!(route, Route::Playlist(ProviderId::Local, id) if id == LOCAL_ALL_ID);
    let local_scanning = state.read(cx).local_scanning;
    let has_local_folders = !state.read(cx).local_folders.is_empty();
    if is_local_all {
        let app_pick = app.clone();
        let state_open = state.clone();
        local_actions.push(
            Button::new("local-header-open")
                .small()
                .icon(lucide("folder-open"))
                .label(t!("tracks.open_files"))
                .tooltip(t!("tracks.open_files_hint"))
                .outline()
                .on_click(move |_, _, cx| {
                    super::local_tools::open_files(state_open.clone(), cx);
                })
                .into_any_element(),
        );
        if has_local_folders || !page.tracks.is_empty() {
            local_actions.push(
                Button::new("local-header-add")
                    .small()
                    .icon(lucide("folder-plus"))
                    .label(t!("tracks.add_folder"))
                    .outline()
                    .on_click(move |_, window, cx| {
                        app_pick.update(cx, |this, cx| this.pick_local_folders(window, cx));
                    })
                    .into_any_element(),
            );
        }
        if has_local_folders {
            let state_scan = state.clone();
            local_actions.push(
                Button::new("local-header-scan")
                    .small()
                    .icon(lucide("refresh-cw"))
                    .label(if local_scanning {
                        t!("tracks.scanning")
                    } else {
                        t!("tracks.rescan")
                    })
                    .ghost()
                    .disabled(local_scanning)
                    .on_click(move |_, _, cx| state_scan.update(cx, |s, cx| s.rescan_local(cx)))
                    .into_any_element(),
            );
        }
        let state = state.clone();
        let app = app.clone();
        let extensions = state.read(cx).settings.library_extensions.clone();
        let busy = state.read(cx).importing_audio || local_scanning;
        local_actions.push(
            Button::new("local-tools")
                .small()
                .ghost()
                .icon(lucide("ellipsis"))
                .tooltip(t!("player.more"))
                .dropdown_menu_with_anchor(Anchor::BottomRight, move |menu, _, _| {
                    let import_state = state.clone();
                    let smart_app = app.clone();
                    let gain_state = state.clone();
                    let nas = state.clone();
                    let upnp = state.clone();
                    let disc = state.clone();
                    let install = state.clone();
                    let mut menu = menu
                        .item(
                            PopupMenuItem::new(t!("tracks.network_folder"))
                                .disabled(busy)
                                .on_click(move |_, w, cx| {
                                    super::local_tools::network_dialog(nas.clone(), false, w, cx)
                                }),
                        )
                        .item(
                            PopupMenuItem::new(t!("tracks.upnp_import"))
                                .disabled(busy)
                                .on_click(move |_, w, cx| {
                                    super::local_tools::network_dialog(upnp.clone(), true, w, cx)
                                }),
                        )
                        .item(
                            PopupMenuItem::new(t!("tracks.disc_import"))
                                .disabled(busy)
                                .on_click(move |_, _, cx| {
                                    super::local_tools::choose_import(disc.clone(), None, false, cx)
                                }),
                        )
                        .item(PopupMenuItem::new(t!("tracks.extension")).on_click(
                            move |_, _, cx| {
                                super::local_tools::choose_import(install.clone(), None, true, cx)
                            },
                        ));
                    for (name, query) in extensions.clone() {
                        let run = state.clone();
                        let remove = state.clone();
                        let key = name.clone();
                        menu = menu
                            .item(PopupMenuItem::new(name.clone()).on_click(move |_, _, cx| {
                                run.update(cx, |s, cx| {
                                    s.save_smart_playlist(&key, &query, cx);
                                })
                            }))
                            .item(
                                PopupMenuItem::new(
                                    t!("tracks.remove_extension", name = name).into_owned(),
                                )
                                .on_click(move |_, _, cx| {
                                    remove.update(cx, |s, cx| s.remove_extension(&name, cx))
                                }),
                            );
                    }
                    let menu = menu
                        .item(PopupMenuItem::new(t!("tracks.playlist_import")).on_click(
                            move |_, _, cx| {
                                super::local_tools::import_playlist(import_state.clone(), cx)
                            },
                        ))
                        .item(PopupMenuItem::new(t!("tracks.smart_playlist")).on_click(
                            move |_, window, cx| {
                                smart_app.update(cx, |app, cx| app.open_smart_playlist(window, cx))
                            },
                        ));
                    if has_local_folders {
                        menu.item(
                            PopupMenuItem::new(t!("tracks.scan_gain"))
                                .disabled(local_scanning)
                                .on_click(move |_, _, cx| {
                                    gain_state.update(cx, |s, cx| s.scan_local_loudness(cx))
                                }),
                        )
                    } else {
                        menu
                    }
                })
                .into_any_element(),
        );
    } else if let Route::Playlist(ProviderId::Local, id) = route
        && mono_runtime::state::AppState::is_custom_local_playlist(id)
    {
        let export_state = state.clone();
        let export_id = id.clone();
        local_actions.push(
            Button::new("playlist-export")
                .outline()
                .label(t!("tracks.playlist_export"))
                .on_click(move |_, _, cx| {
                    super::local_tools::export_playlist(export_state.clone(), export_id.clone(), cx)
                })
                .into_any_element(),
        );
        let app_ren = app.clone();
        let ren_id = id.clone();
        let cur_title = page.title.raw().unwrap_or_default().to_string();
        local_actions.push(
            Button::new("local-pl-rename")
                .icon(lucide("pencil"))
                .label(t!("tracks.rename"))
                .outline()
                .on_click(move |_, window, cx| {
                    let id = ren_id.clone();
                    let cur = cur_title.clone();
                    app_ren.update(cx, |this, cx| {
                        this.open_rename_local_playlist(id, cur, window, cx)
                    });
                })
                .into_any_element(),
        );
        let state_del = state.clone();
        let del_id = id.clone();
        let del_title = page.title.raw().unwrap_or_default().to_string();
        local_actions.push(
            Button::new("local-pl-delete")
                .icon(lucide("trash"))
                .label(t!("tracks.delete_playlist"))
                .outline()
                .on_click(move |_, window, cx| {
                    let state = state_del.clone();
                    let id = del_id.clone();
                    let name = del_title.clone();
                    window.open_alert_dialog(cx, move |alert, _, _| {
                        let state = state.clone();
                        let id = id.clone();
                        alert
                            .title(t!("tracks.delete_local_playlist_title", name = name))
                            .description(t!("tracks.delete_local_playlist_desc"))
                            .confirm()
                            .ok_text(t!("common.delete"))
                            .ok_variant(ButtonVariant::Danger)
                            .on_ok(move |_, _, cx| {
                                let id = id.clone();
                                state.update(cx, |s, cx| s.delete_local_playlist(id, cx));
                                true
                            })
                    });
                })
                .into_any_element(),
        );
    } else if let Route::HybridPlaylist(id) = route {
        let app_ren = app.clone();
        let ren_id = id.clone();
        let cur_title = page.title.raw().unwrap_or_default().to_string();
        local_actions.push(
            Button::new("hybrid-pl-rename")
                .icon(lucide("pencil"))
                .label(t!("tracks.rename"))
                .outline()
                .on_click(move |_, window, cx| {
                    let id = ren_id.clone();
                    let cur = cur_title.clone();
                    app_ren.update(cx, |this, cx| {
                        this.open_rename_hybrid_playlist(id, cur, window, cx)
                    });
                })
                .into_any_element(),
        );
        let state_del = state.clone();
        let del_id = id.clone();
        let del_title = page.title.raw().unwrap_or_default().to_string();
        local_actions.push(
            Button::new("hybrid-pl-delete")
                .icon(lucide("trash"))
                .label(t!("tracks.delete_playlist"))
                .outline()
                .on_click(move |_, window, cx| {
                    let state = state_del.clone();
                    let id = del_id.clone();
                    let name = del_title.clone();
                    window.open_alert_dialog(cx, move |alert, _, _| {
                        let state = state.clone();
                        let id = id.clone();
                        alert
                            .title(t!("tracks.delete_hybrid_playlist_title", name = name))
                            .description(t!("tracks.delete_hybrid_playlist_desc"))
                            .confirm()
                            .ok_text(t!("common.delete"))
                            .ok_variant(ButtonVariant::Danger)
                            .on_ok(move |_, _, cx| {
                                let id = id.clone();
                                state.update(cx, |s, cx| s.delete_hybrid_playlist(id, cx));
                                true
                            })
                    });
                })
                .into_any_element(),
        );
    }
    local_actions
}

#[allow(clippy::too_many_arguments)]
fn header(
    app: &Entity<MonoApp>,
    state: &Entity<AppState>,
    route: &Route,
    page: &Arc<TrackPage>,
    crystal_cover: Option<&Entity<CrystalCoverView>>,
    displayed_tracks: &Arc<Vec<Track>>,
    source_count: usize,
    filter_input: &Entity<InputState>,
    filter_query: &str,
    sort: TrackSort,
    local_view: LocalLibraryView,
    selected_folder: Option<&std::path::Path>,
    dpi: f32,
    cx: &App,
) -> impl IntoElement {
    let theme = cx.theme();
    let collect = collect_button(state, route, page, cx);
    let artist_tab = matches!(route, Route::Artist(..)).then(|| state.read(cx).artist_tab);
    let album_count = match route {
        Route::Artist(pid, id) => state
            .read(cx)
            .artist_albums(*pid, id)
            .ready()
            .map(|l| l.len()),
        _ => None,
    };
    let clear_recent = (route == &Route::Recent && !page.tracks.is_empty()).then(|| {
        let state = state.clone();
        Button::new("clear-recent")
            .icon(lucide("trash"))
            .label(t!("tracks.clear_recent"))
            .on_click(move |_, _, cx| state.update(cx, |s, cx| s.clear_recent(cx)))
    });

    let is_local_all =
        matches!(route, Route::Playlist(ProviderId::Local, id) if id == LOCAL_ALL_ID);
    let local_scanning = state.read(cx).local_scanning;
    let has_local_folders = !state.read(cx).local_folders.is_empty();
    let mut local_actions = local_header_actions(app, state, route, page, cx);
    if is_local_all && !filter_query.trim().is_empty() && !displayed_tracks.is_empty() {
        let app = app.clone();
        let tracks = displayed_tracks.clone();
        local_actions.push(
            Button::new("batch-edit-tags")
                .outline()
                .label(t!("tracks.edit_tags"))
                .disabled(local_scanning)
                .on_click(move |_, window, cx| {
                    let ids = tracks.iter().map(|t| t.id().to_owned()).collect();
                    app.update(cx, |app, cx| app.open_tag_editor(ids, window, cx));
                })
                .into_any_element(),
        );
    }

    // 我喜欢的音乐 / 每日推荐 on several platforms: switch with pills (no
    // merged "all" view, so each platform's list stays its own).
    let feed_bar = {
        let s = state.read(cx);
        let routes = s
            .feed_of(route)
            .map(|f| s.feed_routes(f))
            .unwrap_or_default();
        (routes.len() > 1).then(|| {
            h_flex()
                .gap_2()
                .flex_wrap()
                .children(routes.into_iter().map(|(pid, to)| {
                    let state = state.clone();
                    let active = &to == route;
                    source_pill(
                        format!("feed-src-{}", pid.key()),
                        source_label(pid),
                        Some(pid),
                        active,
                        cx,
                        move |_, _, cx| {
                            let to = to.clone();
                            state.update(cx, |s, cx| s.switch_feed(to, cx));
                        },
                    )
                }))
        })
    };

    let tracks = displayed_tracks.clone();
    let tracks2 = displayed_tracks.clone();
    let state_play = state.clone();
    let state_shuffle = state.clone();
    let total_empty = page.tracks.is_empty();
    let empty = tracks.is_empty();
    let filtering = !filter_query.trim().is_empty();
    let show_filter_bar = artist_tab != Some(ArtistTab::Albums) && (!total_empty || filtering);
    let app_empty_pick = app.clone();
    let clear_filter_input = filter_input.clone();

    let local_tabs = (is_local_all && has_local_folders).then(|| {
        h_flex()
            .gap_4()
            .children(
                [
                    (LocalLibraryView::All, t!("tracks.all_local"), "music"),
                    (
                        LocalLibraryView::Folders,
                        t!("tracks.folder_tree"),
                        "folder",
                    ),
                ]
                .into_iter()
                .map(|(view, label, icon)| {
                    let app = app.clone();
                    let active = view == local_view;
                    h_flex()
                        .id(icon)
                        .gap_1p5()
                        .py_2()
                        .text_sm()
                        .cursor_pointer()
                        .border_b_2()
                        .border_color(if active {
                            theme.primary
                        } else {
                            transparent_black()
                        })
                        .when(active, |d| d.font_semibold())
                        .when(!active, |d| {
                            d.text_color(theme.muted_foreground)
                                .hover(|d| d.text_color(theme.foreground))
                        })
                        .child(lucide(icon).size(sz(15.)))
                        .child(label)
                        .on_click(move |_, _, cx| {
                            app.update(cx, |this, cx| {
                                this.track_list.local_view = view;
                                cx.notify();
                            })
                        })
                }),
            )
            .into_any_element()
    });
    let management = if is_local_all {
        std::mem::take(&mut local_actions)
    } else {
        Vec::new()
    };
    let toolbar = h_flex()
        .children(local_tabs)
        .when(!is_local_all, |row| row.mt_6())
        .when(is_local_all, |row| row.flex_wrap().w_full())
        .gap_3()
        .child(
            Button::new("play-all")
                .primary()
                .icon(own_icon(own::PLAY))
                .label(t!("search.play_all"))
                .disabled(empty)
                .on_click(move |_, _, cx| {
                    state_play.update(cx, |s, cx| s.play_list(&tracks, 0, cx))
                }),
        )
        .child(
            Button::new("shuffle")
                .icon(lucide("shuffle"))
                .label(t!("tracks.shuffle"))
                .disabled(empty)
                .on_click(move |_, _, cx| {
                    state_shuffle.update(cx, |s, cx| s.play_shuffled(&tracks2, cx))
                }),
        )
        .children(collect)
        .children(local_actions)
        .children(clear_recent)
        .when(show_filter_bar, |h| {
            h.child(div().flex_1()).child(
                h_flex()
                    .items_center()
                    .gap_2()
                    .when(filtering, |row| {
                        row.child(
                            div()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(format!("{} / {}", displayed_tracks.len(), source_count)),
                        )
                    })
                    .child(
                        div().w(sz(210.)).child(suppress_autoscroll(
                            Input::new(filter_input)
                                .small()
                                .prefix(
                                    Icon::new(IconName::Search)
                                        .xsmall()
                                        .text_color(theme.muted_foreground),
                                )
                                .cleanable(true),
                        )),
                    ),
            )
        });
    let (inline, separate) = if is_local_all {
        (None, Some(toolbar))
    } else {
        (Some(toolbar), None)
    };
    v_flex()
        .w_full()
        .px_8()
        .pt_4()
        .when(is_local_all, |d| d.gap_3())
        .when(!is_local_all, |d| d.gap_6())
        .children(feed_bar)
        .child(
            h_flex()
                .when(is_local_all, |h| h.gap_3().items_center().flex_wrap())
                .when(!is_local_all, |h| h.gap_8().items_end())
                .when(!is_local_all, |h| {
                    h.child(if let Some(crystal) = crystal_cover {
                        let grid = super::motion::PixelGrid::new(dpi);
                        div()
                            .flex_none()
                            .ml(px(grid.snap(sz(-18.).as_f32())))
                            .mt(px(grid.snap(sz(-22.).as_f32())))
                            .mb(px(grid.snap(sz(-26.).as_f32())))
                            .child(crystal.clone())
                            .into_any_element()
                    } else {
                        match (&page.cover_url, page.is_liked_list) {
                            (_, true) => div()
                                .size(sz(200.))
                                .flex_none()
                                .rounded(sz(16.))
                                .bg(linear_gradient(
                                    135.,
                                    linear_color_stop(theme.primary.opacity(0.75), 0.),
                                    linear_color_stop(theme.primary, 1.),
                                ))
                                .flex()
                                .items_center()
                                .justify_center()
                                .text_color(white())
                                .child(own_icon(own::HEART_FILL).size(sz(72.)))
                                .into_any_element(),
                            (Some(url), _) if page.round_cover => cover_round(Some(url), 200., cx),
                            (Some(url), _) => cover(Some(url), 200., cx),
                            (None, _) => div()
                                .size(sz(200.))
                                .flex_none()
                                .rounded(sz(16.))
                                .bg(theme.secondary)
                                .flex()
                                .items_center()
                                .justify_center()
                                .text_color(theme.muted_foreground)
                                .child(lucide("music").size(sz(64.)))
                                .into_any_element(),
                        }
                    })
                })
                .child(
                    v_flex()
                        .flex_1()
                        .when(is_local_all, |d| d.min_w(sz(136.)))
                        .when(!is_local_all, |d| d.min_w_0())
                        .gap_2()
                        .child(
                            div()
                                .when(is_local_all, |d| d.text_xl())
                                .when(!is_local_all, |d| d.text_3xl())
                                .font_bold()
                                .line_clamp(2)
                                .child(
                                    selected_folder
                                        .and_then(|p| p.file_name().and_then(|n| n.to_str()))
                                        .map(ToString::to_string)
                                        .unwrap_or_else(|| page.title.display()),
                                ),
                        )
                        .child(
                            div()
                                .text_sm()
                                .text_color(theme.muted_foreground)
                                .truncate()
                                .child(match selected_folder {
                                    Some(dir) => format!(
                                        "{} · {}",
                                        dir.display(),
                                        t!("common.track_count", count = source_count)
                                    ),
                                    None if is_local_all => {
                                        let secs =
                                            page.tracks.iter().map(|t| t.duration_ms).sum::<u64>()
                                                / 1000;
                                        let duration = format!(
                                            "{}:{:02}:{:02}",
                                            secs / 3600,
                                            secs / 60 % 60,
                                            secs % 60
                                        );
                                        t!(
                                            "tracks.library_summary",
                                            count = source_count,
                                            duration = duration,
                                            folders = state.read(cx).local_folders.len()
                                        )
                                        .into_owned()
                                    }
                                    None => page.subtitle.display(),
                                }),
                        )
                        .children(inline),
                )
                .children(management),
        )
        .when(!is_local_all || !total_empty || filtering, |d| {
            d.children(separate)
        })
        .when_some(artist_tab, |d, tab| {
            d.child(artist_tabs(state, tab, page.tracks.len(), album_count, cx))
        })
        .when(
            artist_tab != Some(ArtistTab::Albums) && !(is_local_all && empty),
            |d| d.child(sortable_column_header(app, sort, cx)),
        )
        .when(empty, |this| {
            this.child(
                v_flex()
                    .py_16()
                    .gap_3()
                    .items_center()
                    .text_sm()
                    .text_color(theme.muted_foreground)
                    .child(if filtering && !total_empty {
                        t!("tracks.filter_empty")
                    } else if is_local_all && !has_local_folders {
                        t!("tracks.local_no_folders")
                    } else if local_scanning && is_local_all {
                        t!("tracks.local_scanning")
                    } else {
                        t!("tracks.empty")
                    })
                    .when(filtering && !total_empty, |d| {
                        d.child(
                            Button::new("clear-track-filter")
                                .outline()
                                .small()
                                .label(t!("tracks.clear_filter"))
                                .on_click(move |_, window, cx| {
                                    clear_filter_input
                                        .update(cx, |st, cx| st.set_value("", window, cx));
                                }),
                        )
                    })
                    .when(is_local_all && !has_local_folders && !filtering, |d| {
                        d.child(
                            Button::new("empty-add-folder")
                                .primary()
                                .icon(lucide("folder-plus"))
                                .label(t!("tracks.pick_folder"))
                                .on_click(move |_, window, cx| {
                                    app_empty_pick
                                        .update(cx, |this, cx| this.pick_local_folders(window, cx));
                                }),
                        )
                    }),
            )
        })
}

/// 收藏 / 关注 for a playlist, album or artist page (`None` where it makes
/// no sense: daily, search, own playlists, liked songs, local, signed out).
fn collect_button(
    state: &Entity<AppState>,
    route: &Route,
    page: &Arc<TrackPage>,
    cx: &App,
) -> Option<AnyElement> {
    let s = state.read(cx);
    let (pid, id) = match route {
        Route::Playlist(p, id) | Route::Album(p, id) | Route::Artist(p, id) => (*p, id.as_str()),
        _ => return None,
    };
    if !s.provider_caps(pid).requires_login {
        return None;
    }
    let account = s.account(pid).filter(|a| a.user.is_some())?;
    let (on, label_on, label_off) = match route {
        Route::Playlist(..) => {
            if page.is_liked_list || account.owns_playlist(id) {
                return None;
            }
            (
                account.has_playlist(id),
                t!("tracks.saved"),
                t!("tracks.save"),
            )
        }
        Route::Album(..) => (account.has_album(id), t!("tracks.saved"), t!("tracks.save")),
        _ => (
            account.follows(id),
            t!("tracks.followed"),
            t!("tracks.follow"),
        ),
    };
    let state = state.clone();
    let route = route.clone();
    let page = page.clone();
    Some(
        Button::new("collect")
            .map(|b| {
                if on {
                    b.icon(IconName::Check).label(label_on)
                } else {
                    b.icon(IconName::Plus).label(label_off)
                }
            })
            .on_click(move |_, _, cx| state.update(cx, |s, cx| s.toggle_collect(&route, &page, cx)))
            .into_any_element(),
    )
}

/// 热门歌曲 / 专辑 tabs on an artist page (same style as the search tabs).
fn artist_tabs(
    state: &Entity<AppState>,
    current: ArtistTab,
    songs: usize,
    albums: Option<usize>,
    cx: &App,
) -> impl IntoElement {
    let theme = cx.theme();
    let selection = super::selection::Selection::default();
    let tab = |tab: ArtistTab, label: String| {
        let active = tab == current;
        let state = state.clone();
        v_flex()
            .id(if tab == ArtistTab::Songs {
                "artist-songs"
            } else {
                "artist-albums"
            })
            .relative()
            .items_center()
            .gap(sz(6.))
            .cursor_pointer()
            .text_lg()
            .font_semibold()
            .when(active, |d| {
                d.text_color(theme.foreground).child(selection.target())
            })
            .when(!active, |d| {
                d.text_color(theme.muted_foreground)
                    .hover(|d| d.text_color(theme.foreground))
            })
            .on_click(move |_, _, cx| state.update(cx, |s, cx| s.set_artist_tab(tab, cx)))
            .child(label)
            .child(div().h(sz(3.)).w(sz(20.)))
    };
    h_flex()
        .relative()
        .gap(sz(36.))
        .child(selection.indicator(
            "artist-tab-indicator",
            super::selection::Marker::Underline,
            theme.primary,
        ))
        .child(tab(
            ArtistTab::Songs,
            t!("tracks.hot_songs", count = songs).into_owned(),
        ))
        .child(tab(
            ArtistTab::Albums,
            match albums {
                Some(n) => t!("tracks.albums_tab", count = n).into_owned(),
                None => t!("tracks.albums").into_owned(),
            },
        ))
}

/// Clickable sortable `# 标题 专辑 喜欢 时长` header for track pages.
fn sortable_column_header(app: &Entity<MonoApp>, sort: TrackSort, cx: &App) -> impl IntoElement {
    let theme = cx.theme();
    let indicator = |col: SortCol| -> &'static str {
        if sort.col == col {
            if sort.desc { " ↓" } else { " ↑" }
        } else {
            ""
        }
    };
    let sort_click = |col: SortCol| {
        let app = app.clone();
        move |_: &ClickEvent, _: &mut Window, cx: &mut App| {
            app.update(cx, |this, cx| {
                this.track_list.sort.toggle(col);
                cx.notify();
            });
        }
    };
    h_flex()
        .w_full()
        .h_9()
        .px_2()
        .gap_4()
        .text_xs()
        .text_color(theme.muted_foreground)
        .border_b_1()
        .border_color(theme.border)
        .child(
            div()
                .id("col-sort-default")
                .w(sz(36.))
                .text_center()
                .cursor_pointer()
                .hover(|d| d.text_color(theme.foreground))
                .on_click(sort_click(SortCol::Default))
                .child("#"),
        )
        .child(
            div()
                .id("col-sort-title")
                .flex_1()
                .cursor_pointer()
                .when(sort.col == SortCol::Title, |d| {
                    d.text_color(theme.foreground).font_medium()
                })
                .hover(|d| d.text_color(theme.foreground))
                .on_click(sort_click(SortCol::Title))
                .child(format!(
                    "{}{}",
                    t!("tracks.col_title"),
                    indicator(SortCol::Title)
                )),
        )
        .child(
            div()
                .id("col-sort-album")
                .w(relative(SONG_ALBUM_WIDTH))
                .cursor_pointer()
                .when(sort.col == SortCol::Album, |d| {
                    d.text_color(theme.foreground).font_medium()
                })
                .hover(|d| d.text_color(theme.foreground))
                .on_click(sort_click(SortCol::Album))
                .child(format!(
                    "{}{}",
                    t!("tracks.col_album"),
                    indicator(SortCol::Album)
                )),
        )
        .child(div().w(sz(40.)).text_center().child(t!("tracks.col_liked")))
        .child(
            div()
                .id("col-sort-duration")
                .w(sz(52.))
                .text_right()
                .cursor_pointer()
                .when(sort.col == SortCol::Duration, |d| {
                    d.text_color(theme.foreground).font_medium()
                })
                .hover(|d| d.text_color(theme.foreground))
                .on_click(sort_click(SortCol::Duration))
                .child(format!(
                    "{}{}",
                    t!("tracks.col_duration"),
                    indicator(SortCol::Duration)
                )),
        )
        .child(div().w(sz(32.)))
}

/// `# 标题 专辑 喜欢 时长` header shared by non-sortable lists (e.g. search).
pub(super) fn column_header(cx: &App) -> impl IntoElement {
    let theme = cx.theme();
    h_flex()
        .w_full()
        .h_9()
        .px_2()
        .gap_4()
        .text_xs()
        .text_color(theme.muted_foreground)
        .border_b_1()
        .border_color(theme.border)
        .child(div().w(sz(36.)).text_center().child("#"))
        .child(div().flex_1().child(t!("tracks.col_title")))
        .child(
            div()
                .w(relative(SONG_ALBUM_WIDTH))
                .child(t!("tracks.col_album")),
        )
        .child(div().w(sz(40.)).text_center().child(t!("tracks.col_liked")))
        .child(
            div()
                .w(sz(52.))
                .text_right()
                .child(t!("tracks.col_duration")),
        )
        .child(div().w(sz(32.)))
}

/// Shared track action menu used by both the row's `···` ("更多") button and right-click.
#[allow(clippy::too_many_arguments)]
fn build_track_menu(
    mut menu: gpui_kit::component::menu::PopupMenu,
    app: &Entity<MonoApp>,
    state: &Entity<AppState>,
    track: &Track,
    play_fn: impl Fn(&mut App) + Clone + 'static,
    like_fn: impl Fn(&mut App) + Clone + 'static,
    can_like: bool,
    liked: bool,
    _can_playlist_write: bool,
    can_radio: bool,
    cur_editable_pl: Option<EditablePlaylist>,
) -> gpui_kit::component::menu::PopupMenu {
    let pid = track.key.provider;

    menu = menu.item(
        PopupMenuItem::new(t!("tracks.play"))
            .icon(IconName::Play)
            .on_click(move |_, _, cx| play_fn(cx)),
    );
    {
        let state = state.clone();
        let t = track.clone();
        menu = menu.item(
            PopupMenuItem::new(t!("tracks.play_next"))
                .icon(lucide("list-plus"))
                .on_click(move |_, _, cx| {
                    let t = t.clone();
                    state.update(cx, |s, cx| s.play_next(t, cx));
                }),
        );
    }
    if can_radio {
        let state = state.clone();
        let t = track.clone();
        menu = menu.item(
            PopupMenuItem::new(t!("tracks.similar_radio"))
                .icon(lucide("radio"))
                .on_click(move |_, _, cx| {
                    let t = t.clone();
                    state.update(cx, |s, cx| s.start_similar_radio(t, cx));
                }),
        );
    }
    if can_like {
        menu = menu.item(
            PopupMenuItem::new(if liked {
                t!("player.unlike")
            } else {
                t!("player.like")
            })
            .icon(IconName::Heart)
            .on_click(move |_, _, cx| like_fn(cx)),
        );
    }
    menu = menu.item(PopupMenuItem::separator());
    {
        let app = app.clone();
        let t = track.clone();
        menu = menu.item(
            PopupMenuItem::new(t!("player.add_to_playlist"))
                .icon(lucide("list-music"))
                .on_click(move |_, window, cx| {
                    let t = t.clone();
                    app.update(cx, |this, cx| this.open_add_to_playlist(t, window, cx));
                }),
        );
    }
    if let Some(target) = cur_editable_pl {
        let state = state.clone();
        let key = track.key.clone();
        menu = menu.item(
            PopupMenuItem::new(t!("tracks.remove_from_playlist"))
                .icon(lucide("trash"))
                .on_click(move |_, _, cx| {
                    let target = target.clone();
                    let key = key.clone();
                    state.update(cx, |s, cx| match target {
                        EditablePlaylist::Provider(p, pl_id) => {
                            s.remove_track_from_playlist(p, pl_id, key.id, cx);
                        }
                        EditablePlaylist::Hybrid(pl_id) => {
                            s.remove_track_from_hybrid_playlist(pl_id, key, cx);
                        }
                    });
                }),
        );
    }
    let has_album = !track.album.id.is_empty();
    let first_artist = track.artists.first().filter(|a| !a.id.is_empty()).cloned();
    if has_album || first_artist.is_some() {
        menu = menu.item(PopupMenuItem::separator());
        if has_album {
            let state = state.clone();
            let album_id = track.album.id.clone();
            menu = menu.item(
                PopupMenuItem::new(t!("player.view_album"))
                    .icon(lucide("disc-3"))
                    .on_click(move |_, _, cx| {
                        let id = album_id.clone();
                        state.update(cx, |s, cx| s.navigate(Route::Album(pid, id), cx));
                    }),
            );
        }
        if let Some(artist) = first_artist {
            let state = state.clone();
            let artist_id = artist.id;
            menu = menu.item(
                PopupMenuItem::new(t!("player.view_artist", name = artist.name))
                    .icon(lucide("mic-vocal"))
                    .on_click(move |_, _, cx| {
                        let id = artist_id.clone();
                        state.update(cx, |s, cx| s.navigate(Route::Artist(pid, id), cx));
                    }),
            );
        }
    }
    menu = menu.item(PopupMenuItem::separator());
    {
        let app = app.clone();
        let t = track.clone();
        menu = menu.item(
            PopupMenuItem::new(t!("properties.title"))
                .icon(lucide("info"))
                .on_click(move |_, window, cx| {
                    let t = t.clone();
                    app.update(cx, |this, cx| this.open_track_properties(t, window, cx));
                }),
        );
    }
    if pid == ProviderId::Local {
        let editor = app.clone();
        let tag_id = track.id().to_owned();
        menu = menu.item(
            PopupMenuItem::new(t!("tracks.edit_tags"))
                .icon(lucide("pencil"))
                .on_click(move |_, window, cx| {
                    editor.update(cx, |app, cx| {
                        app.open_tag_editor(vec![tag_id.clone()], window, cx)
                    })
                }),
        );
        let state = state.clone();
        let id = track.id().to_string();
        menu = menu.item(
            PopupMenuItem::new(t!("properties.reveal_in_folder"))
                .icon(lucide("folder-open"))
                .on_click(move |_, _, cx| {
                    if let Some(details) = state.read(cx).local_track_details(&id) {
                        AppState::reveal_in_file_manager(&details.path);
                    }
                }),
        );
    }
    menu
}

pub(super) fn track_row(
    app: &Entity<MonoApp>,
    state: &Entity<AppState>,
    tracks: &Arc<Vec<Track>>,
    ix: usize,
    editable_playlist: Option<(ProviderId, &str)>,
    cx: &App,
) -> impl IntoElement {
    let editable = editable_playlist.map(|(p, id)| EditablePlaylist::Provider(p, id.to_string()));
    track_row_inner(app, state, tracks, ix, editable, false, cx)
}

fn track_row_inner(
    app: &Entity<MonoApp>,
    state: &Entity<AppState>,
    tracks: &Arc<Vec<Track>>,
    ix: usize,
    editable_playlist: Option<EditablePlaylist>,
    show_provider_badge: bool,
    cx: &App,
) -> AnyElement {
    let Some(track) = tracks.get(ix) else {
        return div().into_any_element();
    };
    let play_state = state.clone();
    let play_tracks = tracks.clone();
    song_row(
        app,
        state,
        track,
        SongRowLayout {
            index: ix,
            rank: None,
            trend: None,
            show_provider_badge,
        },
        editable_playlist,
        move |cx| play_state.update(cx, |s, cx| s.play_list(&play_tracks, ix, cx)),
        cx,
    )
}

pub(super) struct SongRowLayout {
    pub index: usize,
    pub rank: Option<u32>,
    pub trend: Option<AnyElement>,
    pub show_provider_badge: bool,
}

pub(super) fn song_row(
    app: &Entity<MonoApp>,
    state: &Entity<AppState>,
    track: &Track,
    layout: SongRowLayout,
    editable_playlist: Option<EditablePlaylist>,
    play: impl Fn(&mut App) + Clone + 'static,
    cx: &App,
) -> AnyElement {
    let theme = cx.theme();
    let s = state.read(cx);
    let pid = track.key.provider;
    let caps = s.provider_caps(pid);
    let is_current = s.current_track().is_some_and(|t| t.key == track.key);
    let playing = is_current && s.is_playing();
    let liked = s.is_liked(track);
    let progress_pct = (track.duration_ms > LONG_AUDIO_MS)
        .then(|| s.track_progress_pct(&track.key))
        .flatten();
    let can_like = caps.has(Capability::Like);
    let can_playlist_write = caps.has(Capability::PlaylistWrite);
    let can_radio = caps.has(Capability::Radio);
    let editable_playlist = editable_playlist.filter(|target| match target {
        EditablePlaylist::Provider(provider, _) => *provider == pid,
        EditablePlaylist::Hybrid(_) => true,
    });
    let accent = theme.primary;
    let ix = layout.index;
    let row_id = SharedString::from(format!("song-row-{}-{}-{}", pid.key(), ix, track.id()));
    let rank_color = match layout.rank {
        _ if is_current => accent,
        Some(1) => accent,
        Some(2 | 3) => theme.foreground,
        _ => theme.muted_foreground,
    };
    let ranked = layout.rank.is_some();
    let compact = ranked || pid == ProviderId::Local;
    let row_height = if compact {
        RANKED_ROW_HEIGHT
    } else {
        ROW_HEIGHT
    };
    let cover_size = if compact { 36. } else { 44. };

    let play_row = play.clone();
    let play_index = play.clone();
    let like = {
        let state = state.clone();
        let track = track.clone();
        move |cx: &mut App| state.update(cx, |s, cx| s.toggle_like(&track, cx))
    };
    let like_btn = like.clone();
    let track_menu = {
        let app = app.clone();
        let state = state.clone();
        let track = track.clone();
        move |menu| {
            build_track_menu(
                menu,
                &app,
                &state,
                &track,
                play.clone(),
                like.clone(),
                can_like,
                liked,
                can_playlist_write,
                can_radio,
                editable_playlist.clone(),
            )
        }
    };
    let context_menu = track_menu.clone();

    div()
        .w_full()
        .px_8()
        .child(
            h_flex()
                .id(row_id)
                .group("song-row")
                .h(sz(row_height))
                .px_2()
                .gap_4()
                .items_center()
                .rounded(theme.radius)
                .when(is_current, |r| r.bg(theme.list_active))
                .hover(|r| r.bg(theme.list_hover))
                .cursor_pointer()
                .on_click(move |ev, _, cx| {
                    if ev.click_count() <= 1 {
                        play_row(cx);
                    }
                })
                .child(
                    div()
                        .id("song-index")
                        .relative()
                        .w(sz(36.))
                        .flex_none()
                        .flex()
                        .justify_center()
                        .items_center()
                        .text_sm()
                        .text_color(rank_color)
                        .when(layout.rank.is_some_and(|rank| rank <= 3), |d| d.font_bold())
                        .on_click(move |_, _, cx| {
                            cx.stop_propagation();
                            play_index(cx);
                        })
                        .child(
                            div()
                                .group_hover("song-row", |d| d.invisible())
                                .child(if playing {
                                    lucide("volume-2").small().into_any_element()
                                } else {
                                    let number = layout.rank.map_or(ix + 1, |rank| rank as usize);
                                    div().child(format!("{number:02}")).into_any_element()
                                }),
                        )
                        .child(
                            div()
                                .absolute()
                                .invisible()
                                .group_hover("song-row", |d| d.visible())
                                .text_color(theme.foreground)
                                .child(own_icon(own::PLAY).small()),
                        ),
                )
                .children(layout.trend)
                .child(
                    h_flex()
                        .flex_1()
                        .min_w_0()
                        .gap_3()
                        .child(cover(track.album.cover_url.as_deref(), cover_size, cx))
                        .child(
                            v_flex()
                                .flex_1()
                                .min_w_0()
                                .gap_0p5()
                                .child(
                                    h_flex()
                                        .gap_1p5()
                                        .min_w_0()
                                        .child(
                                            div()
                                                .text_sm()
                                                .font_medium()
                                                .min_w_0()
                                                .truncate()
                                                .when(is_current, |d| d.text_color(accent))
                                                .child(track.name.clone()),
                                        )
                                        .when(pid == ProviderId::Local, |d| {
                                            d.when_some(s.local_format(track.id()), |d, format| {
                                                d.child(
                                                    div()
                                                        .flex_none()
                                                        .text_xs()
                                                        .text_color(theme.muted_foreground)
                                                        .child(format),
                                                )
                                            })
                                        })
                                        .when(track.vip, |d| {
                                            d.child(div().flex_none().child(
                                                Tag::danger().outline().xsmall().child("VIP"),
                                            ))
                                        })
                                        .when(layout.show_provider_badge, |d| {
                                            d.child(
                                                div().flex_none().child(
                                                    provider_icon(pid)
                                                        .size(sz(12.))
                                                        .text_color(rgb(pid.color())),
                                                ),
                                            )
                                        })
                                        .when_some(track.alias.clone(), |d, alias| {
                                            d.child(
                                                div()
                                                    .min_w_0()
                                                    .text_sm()
                                                    .truncate()
                                                    .text_color(theme.muted_foreground)
                                                    .child(alias),
                                            )
                                        }),
                                )
                                .child(div().min_w_0().text_xs().child(artist_links(
                                    state,
                                    track,
                                    theme.muted_foreground,
                                    theme.foreground,
                                ))),
                        ),
                )
                .child(
                    div()
                        .w(relative(SONG_ALBUM_WIDTH))
                        .flex_none()
                        .text_sm()
                        .text_color(theme.muted_foreground)
                        .child(album_link(
                            state,
                            track,
                            "song-album",
                            track.album.name.clone(),
                            theme.foreground,
                        )),
                )
                .child(
                    div()
                        .w(sz(40.))
                        .flex_none()
                        .flex()
                        .justify_center()
                        .when(can_like, |d| {
                            d.child(
                                Button::new("song-like")
                                    .ghost()
                                    .xsmall()
                                    .icon(if liked {
                                        own_icon(own::HEART_FILL).text_color(accent)
                                    } else {
                                        Icon::new(IconName::Heart)
                                            .text_color(theme.muted_foreground)
                                    })
                                    .tooltip(if liked {
                                        t!("player.unlike")
                                    } else {
                                        t!("player.like")
                                    })
                                    .on_click(move |_, _, cx| {
                                        cx.stop_propagation();
                                        like_btn(cx);
                                    }),
                            )
                        }),
                )
                .child(
                    v_flex()
                        .w(sz(52.))
                        .flex_none()
                        .text_right()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(if track.duration_ms == 0 {
                            "—".into()
                        } else {
                            format_duration(track.duration_ms)
                        })
                        .when_some(progress_pct, |d, pct| {
                            d.child(
                                div()
                                    .text_size(sz(9.))
                                    .truncate()
                                    .child(t!("tracks.progress_pct", pct = pct)),
                            )
                        }),
                )
                .child(
                    div()
                        .w(sz(32.))
                        .flex_none()
                        .flex()
                        .justify_center()
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .child(
                            Button::new("song-more")
                                .ghost()
                                .xsmall()
                                .icon(lucide("ellipsis"))
                                .tooltip(t!("player.more"))
                                .dropdown_menu_with_anchor(
                                    Anchor::BottomRight,
                                    move |menu, _, _| track_menu(menu),
                                ),
                        ),
                )
                .context_menu(move |menu, _, _| context_menu(menu)),
        )
        .dynamic_reveal(SharedString::from(format!(
            "dyn-row-{}-{}-{}",
            track.key.provider.key(),
            track.key.id,
            layout.index
        )))
        .reveal_offset(6.)
        .reveal_duration(std::time::Duration::from_millis(160))
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use mono_core::{Album, Artist, ProviderId, Track, TrackKey};

    use super::{SortCol, TrackSort, filter_and_sort_tracks, track_matches_query};

    fn make_track(id: &str, name: &str, artist: &str, album: &str, duration_ms: u64) -> Track {
        Track {
            key: TrackKey {
                provider: ProviderId::NetEase,
                id: id.into(),
            },
            name: name.into(),
            alias: None,
            artists: vec![Artist {
                id: "a1".into(),
                name: artist.into(),
            }],
            album: Album {
                id: "al1".into(),
                name: album.into(),
                cover_url: None,
            },
            duration_ms,
            vip: false,
        }
    }

    #[test]
    fn pinyin_filter_and_sort_work_for_chinese_and_ascii() {
        let t1 = make_track("1", "晴天", "周杰伦", "叶惠美", 269_000);
        let t2 = make_track("2", "夜曲", "周杰伦", "十一月的萧邦", 226_000);
        let t3 = make_track("3", "Lemon", "米津玄師", "STRAY SHEEP", 255_000);

        assert!(track_matches_query(&t1, "晴天"));
        assert!(track_matches_query(&t1, "zjl"));
        assert!(track_matches_query(&t1, "zhoujielun"));
        assert!(track_matches_query(&t1, "zjl qt"));
        assert!(track_matches_query(&t1, "yhm"));
        assert!(!track_matches_query(&t1, "lemon"));
        assert!(track_matches_query(&t3, "lemon"));

        let list = Arc::new(vec![t1, t2, t3]);
        let filtered = filter_and_sort_tracks(
            &list,
            "zjl",
            TrackSort {
                col: SortCol::Duration,
                desc: false,
            },
        );
        assert_eq!(filtered.len(), 2);
        assert_eq!(filtered[0].name, "夜曲");
        assert_eq!(filtered[1].name, "晴天");
    }
}
