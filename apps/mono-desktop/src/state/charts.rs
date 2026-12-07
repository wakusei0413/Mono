//! Official song popularity / heat charts across platforms.

use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui_kit::*;
use mono_core::{Capability, Chart, ChartSummary, ProviderId, Track};

use super::{AppState, Load};

impl AppState {
    // ----------------------------------------------------------------- charts

    /// Online platforms that offer song popularity charts, primary first, then
    /// signed-in platforms, then remaining chart-capable platforms.
    pub fn chart_platforms(&self) -> Vec<ProviderId> {
        let primary = self.primary();
        let mut out: Vec<ProviderId> = ProviderId::ALL
            .into_iter()
            .filter(|pid| {
                self.accounts
                    .get(pid)
                    .is_some_and(|a| a.provider.capabilities().has(Capability::Charts))
            })
            .collect();
        out.sort_by_key(|pid| {
            let signed_in = self.accounts.get(pid).is_some_and(|a| a.user.is_some());
            (*pid != primary, !signed_in)
        });
        out
    }

    pub fn chart_list(&self, pid: ProviderId) -> Load<Vec<ChartSummary>> {
        self.chart_lists.get(&pid).cloned().unwrap_or(Load::Idle)
    }

    pub fn selected_chart_id(&self, pid: ProviderId) -> Option<String> {
        if let Some(id) = self.chart_selected.get(&pid) {
            return Some(id.clone());
        }
        if let Some(Load::Ready(list)) = self.chart_lists.get(&pid) {
            return list.first().map(|c| c.id.clone());
        }
        None
    }

    pub fn chart_detail(&self, pid: ProviderId, id: &str) -> Load<Arc<Chart>> {
        self.chart_details
            .get(&(pid, id.to_string()))
            .cloned()
            .unwrap_or(Load::Idle)
    }

    pub fn select_chart_provider(&mut self, pid: ProviderId, cx: &mut Context<Self>) {
        if self.chart_provider != pid {
            self.chart_provider = pid;
            cx.notify();
        }
        self.load_charts(pid, false, cx);
    }

    pub fn select_chart(&mut self, pid: ProviderId, chart_id: String, cx: &mut Context<Self>) {
        self.chart_selected.insert(pid, chart_id.clone());
        self.load_chart_detail(pid, chart_id, false, cx);
        cx.notify();
    }

    pub fn refresh_active_chart(&mut self, cx: &mut Context<Self>) {
        let pid = self.chart_provider;
        self.load_charts(pid, true, cx);
        if let Some(id) = self.selected_chart_id(pid) {
            self.load_chart_detail(pid, id, true, cx);
        }
    }

    pub fn load_charts(&mut self, pid: ProviderId, force: bool, cx: &mut Context<Self>) {
        const CHART_FRESH: Duration = Duration::from_secs(15 * 60);
        let Some(p) = self.provider(pid) else {
            return;
        };
        if !p.capabilities().has(Capability::Charts) {
            return;
        }
        // Hydrate from SQLite so switching platforms shows immediately.
        if !matches!(self.chart_lists.get(&pid), Some(Load::Ready(_)))
            && let Some(cached) = self.db.load_collection::<Vec<ChartSummary>>(pid, "charts")
            && !cached.is_empty()
        {
            let pick = self
                .chart_selected
                .get(&pid)
                .cloned()
                .filter(|id| cached.iter().any(|c| c.id == *id))
                .or_else(|| cached.first().map(|c| c.id.clone()));
            self.chart_lists.insert(pid, Load::Ready(cached));
            if let Some(id) = pick {
                self.chart_selected.insert(pid, id.clone());
                self.load_chart_detail(pid, id, false, cx);
            }
        }
        let is_fresh = self
            .chart_lists_loaded_at
            .get(&pid)
            .is_some_and(|t| t.elapsed() < CHART_FRESH);
        if !force
            && (matches!(self.chart_lists.get(&pid), Some(Load::Loading))
                || (is_fresh && matches!(self.chart_lists.get(&pid), Some(Load::Ready(_)))))
        {
            if let Some(id) = self.selected_chart_id(pid) {
                self.load_chart_detail(pid, id, false, cx);
            }
            return;
        }
        let had = matches!(self.chart_lists.get(&pid), Some(Load::Ready(_)));
        if !had {
            self.chart_lists.insert(pid, Load::Loading);
        }
        self.io(
            cx,
            async move { p.charts().await },
            move |this, res, cx| match res {
                Ok(list) => {
                    let _ = this.db.save_collection(pid, "charts", &list);
                    this.chart_lists_loaded_at.insert(pid, Instant::now());
                    let pick = this
                        .chart_selected
                        .get(&pid)
                        .cloned()
                        .filter(|id| list.iter().any(|c| c.id == *id))
                        .or_else(|| list.first().map(|c| c.id.clone()));
                    this.chart_lists.insert(pid, Load::Ready(list));
                    if let Some(id) = pick {
                        this.chart_selected.insert(pid, id.clone());
                        this.load_chart_detail(pid, id, force, cx);
                    }
                }
                Err(_) if had && matches!(this.chart_lists.get(&pid), Some(Load::Ready(_))) => {}
                Err(e) => {
                    this.chart_lists.insert(pid, Load::Failed(e.to_string()));
                }
            },
        );
    }

    pub fn load_chart_detail(
        &mut self,
        pid: ProviderId,
        id: String,
        force: bool,
        cx: &mut Context<Self>,
    ) {
        const CHART_FRESH: Duration = Duration::from_secs(15 * 60);
        let Some(p) = self.provider(pid) else {
            return;
        };
        let key = (pid, id.clone());
        let cache_key = format!("chart_detail:{}:{}", pid.key(), id);

        if !self.chart_details.contains_key(&key)
            && let Some((cached, _)) = self.db.load_page::<Chart>(&cache_key)
        {
            self.chart_details
                .insert(key.clone(), Load::Ready(Arc::new(cached)));
            self.prune_charts();
        }

        let is_fresh = self
            .chart_loaded_at
            .get(&key)
            .is_some_and(|t| t.elapsed() < CHART_FRESH);
        if !force
            && (matches!(self.chart_details.get(&key), Some(Load::Loading))
                || (is_fresh && matches!(self.chart_details.get(&key), Some(Load::Ready(_)))))
        {
            return;
        }
        let had = matches!(self.chart_details.get(&key), Some(Load::Ready(_)));
        if !had {
            self.chart_details.insert(key.clone(), Load::Loading);
        }
        self.io(
            cx,
            async move { p.chart(&id).await },
            move |this, res, _| match res {
                Ok(chart) => {
                    let chart = Arc::new(chart);
                    let _ = this.db.save_page(&cache_key, pid, &*chart);
                    this.chart_loaded_at.insert(key.clone(), Instant::now());
                    this.chart_details.insert(key, Load::Ready(chart));
                    this.prune_charts();
                }
                Err(_) if had && matches!(this.chart_details.get(&key), Some(Load::Ready(_))) => {}
                Err(e) => {
                    this.chart_details.insert(key, Load::Failed(e.to_string()));
                }
            },
        );
    }

    pub fn play_chart(&mut self, pid: ProviderId, id: &str, index: usize, cx: &mut Context<Self>) {
        if let Some(Load::Ready(chart)) = self.chart_details.get(&(pid, id.to_string())) {
            let tracks: Vec<Track> = chart.entries.iter().map(|e| e.track.clone()).collect();
            if !tracks.is_empty() {
                self.play_list(&tracks, index.min(tracks.len() - 1), cx);
            }
        }
    }

    pub fn shuffle_chart(&mut self, pid: ProviderId, id: &str, cx: &mut Context<Self>) {
        if let Some(Load::Ready(chart)) = self.chart_details.get(&(pid, id.to_string())) {
            let tracks: Vec<Track> = chart.entries.iter().map(|e| e.track.clone()).collect();
            if !tracks.is_empty() {
                self.play_shuffled(&tracks, cx);
            }
        }
    }
}
