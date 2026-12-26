use std::sync::Arc;
use std::sync::atomic::{AtomicU8, AtomicU32, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::time::{Duration, Instant};

use parking_lot::Mutex;
use rodio::{Sink, Source};
use rust_i18n::t;

use crate::cache::AudioCache;
use crate::decode::{BoxedSource, spawn_probe};
use crate::eq::{EqSource, SharedEq};
use crate::output::{
    ActiveOutput, OutputResult, build_signal_path, open_output, should_reopen_device,
};
use crate::seamless::{PreparedTrack, SeamlessShared, SeamlessSource, TrackAudioMeta};
use crate::speed::{Clock, Stretch};
use crate::stream::{CacheTarget, Shared};
use crate::{
    LoadRequest, OutputMode, PlaybackEvent, PlaybackState, PrefetchRequest, Status,
    default_output_device_name, list_asio_devices, list_output_devices, meter, resample, stream,
};

/// How often (in 50ms ticks) the audio thread polls for default/plugged output device changes.
const HOTPLUG_POLL_TICKS: u32 = 30;

pub(crate) enum Command {
    Load(LoadRequest, u64),
    QueueNext(LoadRequest, u64),
    ClearNext,
    Prefetch(PrefetchRequest),
    CancelPrefetch,
    Ready {
        generation: u64,
        source: BoxedSource,
        meta: TrackAudioMeta,
    },
    NextReady {
        generation: u64,
        source: BoxedSource,
        meta: TrackAudioMeta,
    },
    Failed {
        generation: u64,
        error: String,
        expired: bool,
    },
    Play,
    Pause,
    Seek(Duration),
    Volume(f32),
    Gain(f32, Option<f32>),
    Speed(f32),
    SetOutputDevice(Option<String>),
    SetOutputMode(OutputMode),
    SetOutputTarget {
        mode: OutputMode,
        device: Option<String>,
    },
    OpenAsioControlPanel,
    SetCrossfadeMs(u32),
    Stop,
    Shutdown(mpsc::SyncSender<()>),
}

pub(crate) struct EngineHandles {
    pub rx: Receiver<Command>,
    pub tx: Sender<Command>,
    pub status: Arc<Mutex<Status>>,
    pub events: Arc<Mutex<Vec<PlaybackEvent>>>,
    pub speed_bits: Arc<AtomicU32>,
    pub eq: Arc<SharedEq>,
    pub crossfade_ms: Arc<AtomicU32>,
    pub output_mode_requested: Arc<AtomicU8>,
    pub cache: Arc<AudioCache>,
}

pub(crate) struct AudioEngine {
    rx: Receiver<Command>,
    tx: Sender<Command>,
    status: Arc<Mutex<Status>>,
    events: Arc<Mutex<Vec<PlaybackEvent>>>,
    speed_bits: Arc<AtomicU32>,
    eq: Arc<SharedEq>,
    crossfade_ms_atomic: Arc<AtomicU32>,
    cache: Arc<AudioCache>,

    selected_device: Option<String>,
    active_device: Option<String>,
    output_mode_requested: OutputMode,
    exclusive_fallback: Option<String>,
    output: Option<(ActiveOutput, Sink)>,

    current: Option<Arc<Shared>>,
    next_stream: Option<Arc<Shared>>,
    prefetched: Option<(String, Arc<Shared>)>,
    last_load: Option<(LoadRequest, u64)>,
    next_load: Option<(LoadRequest, u64)>,
    pending_seek: Option<Duration>,
    active_gen: u64,
    seamless_ctrl: Option<Arc<SeamlessShared>>,
    source_loaded: bool,
    want_playing: bool,
    /// Where the track was started, resumed or moved to: see [`crate::heard`].
    heard_from: Duration,
    volume: f32,
    reported: bool,
    hotplug_ticks: u32,
    last_dead_reopen: Option<Instant>,
}

impl AudioEngine {
    pub(crate) fn new(
        handles: EngineHandles,
        open_initial_output: impl FnOnce() -> OutputResult,
    ) -> Self {
        let output_mode_requested =
            OutputMode::from_u8(handles.output_mode_requested.load(Ordering::Relaxed));
        let mut active_device = None;
        let mut exclusive_fallback = None;
        let output = match open_initial_output() {
            Ok((out, name, fb)) => {
                let sink = Sink::connect_new(out.mixer());
                active_device = name.clone();
                exclusive_fallback = fb;
                handles.status.lock().output_device = name;
                Some((out, sink))
            }
            Err(e) => {
                log::warn!("initial audio output open failed: {e}");
                None
            }
        };

        Self {
            rx: handles.rx,
            tx: handles.tx,
            status: handles.status,
            events: handles.events,
            speed_bits: handles.speed_bits,
            eq: handles.eq,
            crossfade_ms_atomic: handles.crossfade_ms,
            cache: handles.cache,
            selected_device: None,
            active_device,
            output_mode_requested,
            exclusive_fallback,
            output,
            current: None,
            next_stream: None,
            prefetched: None,
            last_load: None,
            next_load: None,
            pending_seek: None,
            active_gen: 0,
            seamless_ctrl: None,
            source_loaded: false,
            want_playing: false,
            heard_from: Duration::ZERO,
            volume: 1.0,
            reported: false,
            hotplug_ticks: 0,
            last_dead_reopen: None,
        }
    }

    pub(crate) fn run(mut self) {
        loop {
            match self.rx.recv_timeout(Duration::from_millis(50)) {
                Ok(cmd) => {
                    if !self.handle_command(cmd) {
                        return;
                    }
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return,
            }

            self.handle_seamless_transition();
            self.check_dead_output();
            self.check_asio_reset();
            self.poll_hotplug();
            self.publish_status();
        }
    }

    fn emit(&self, event: PlaybackEvent) {
        self.events.lock().push(event);
    }

    fn current_format(&self) -> Option<(u32, u16)> {
        self.seamless_ctrl.as_ref().map(|c| {
            let m = c.current_meta();
            (m.sample_rate, m.channels)
        })
    }

    fn reopen_output(&mut self, preferred_fmt: Option<(u32, u16)>) {
        let had_output = self.output.is_some();
        let resume_pos = if self.source_loaded {
            self.seamless_ctrl
                .as_ref()
                .map(|c| c.position())
                .unwrap_or_else(|| self.status.lock().position)
        } else {
            self.pending_seek
                .unwrap_or_else(|| self.status.lock().position)
        };
        // Drop old stream before opening the new one so WASAPI exclusive / ASIO drivers release cleanly.
        self.output = None;
        self.seamless_ctrl = None;
        match open_output(
            self.selected_device.as_deref(),
            self.output_mode_requested,
            preferred_fmt,
        ) {
            Ok((out, name, fb)) => {
                let sink = Sink::connect_new(out.mixer());
                sink.set_volume(self.volume * self.volume);
                self.output = Some((out, sink));
                self.active_device = name.clone();
                self.exclusive_fallback = fb;
                self.status.lock().output_device = name.clone();
                log::info!(
                    "audio output switched -> {:?} (selected: {:?}, mode: {:?})",
                    name,
                    self.selected_device,
                    self.output_mode_requested
                );

                if let Some((req, load_gen)) = self.last_load.clone()
                    && load_gen == self.active_gen
                    && !self.reported
                    && (self.source_loaded || !had_output)
                {
                    self.source_loaded = false;
                    self.pending_seek = Some(resume_pos);
                    self.status.lock().position = resume_pos;
                    spawn_probe(
                        &req,
                        load_gen,
                        false,
                        &self.cache,
                        &mut self.current,
                        &mut self.prefetched,
                        true,
                        self.tx.clone(),
                    );
                }
            }
            Err(e) => {
                log::warn!("audio output open failed: {e}");
                self.active_device = None;
                self.exclusive_fallback = None;
                self.source_loaded = false;
                let mut s = self.status.lock();
                s.output_device = None;
                if self
                    .last_load
                    .as_ref()
                    .is_some_and(|(_, g)| *g == self.active_gen)
                    && !self.reported
                {
                    s.state = PlaybackState::Paused;
                }
            }
        }
    }

    /// Dispatches a single command. Returns `false` when the engine should exit.
    fn handle_command(&mut self, cmd: Command) -> bool {
        match cmd {
            Command::Prefetch(req) => self.handle_prefetch(req),
            Command::CancelPrefetch => {
                if let Some((_, old)) = self.prefetched.take() {
                    old.cancel();
                }
            }
            Command::ClearNext => self.handle_clear_next(),
            Command::QueueNext(req, generation) => self.handle_queue_next(req, generation),
            Command::Load(req, generation) => self.load_track(req, generation),
            Command::Ready {
                generation,
                source,
                meta,
            } => self.handle_ready(generation, source, meta),
            Command::NextReady {
                generation,
                source,
                meta,
            } => self.handle_next_ready(generation, source, meta),
            Command::Failed {
                generation,
                error,
                expired,
            } => self.handle_failed(generation, error, expired),
            Command::Play => self.handle_play(),
            Command::Pause => self.handle_pause(),
            Command::Seek(to) => self.handle_seek(to),
            Command::Volume(v) => {
                self.volume = v;
                if let Some((_, sink)) = &self.output {
                    sink.set_volume(self.volume * self.volume); // perceptual curve
                }
            }
            Command::Gain(g, rg_db) => {
                if let Some(ctrl) = &self.seamless_ctrl {
                    ctrl.set_current_gain(g, rg_db);
                }
                if let Some((req, _)) = &mut self.last_load {
                    req.gain = g;
                    req.replay_gain_db = rg_db;
                }
            }
            Command::Speed(sp) => {
                if let Some(ctrl) = &self.seamless_ctrl {
                    ctrl.set_speed(sp);
                }
            }
            Command::SetOutputDevice(name) => self.switch_output_device(name),
            Command::SetOutputMode(mode) => self.switch_output_mode(mode),
            Command::SetOutputTarget { mode, device } => self.switch_output_target(mode, device),
            Command::OpenAsioControlPanel => {
                #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
                if let Some((ActiveOutput::Asio(stream), _)) = &self.output {
                    stream.open_control_panel();
                }
            }
            Command::SetCrossfadeMs(ms) => {
                if let Some(ctrl) = &self.seamless_ctrl {
                    ctrl.set_crossfade_ms(ms);
                }
            }
            Command::Stop => self.handle_stop(),
            Command::Shutdown(ack) => {
                self.handle_shutdown(ack);
                return false;
            }
        }
        true
    }

    fn handle_prefetch(&mut self, req: PrefetchRequest) {
        if self.cache.lookup(&req.cache_key).is_some() {
            return;
        }
        if let Some((k, s)) = &self.prefetched
            && k == &req.cache_key
            && s.is_usable()
        {
            return;
        }
        if let Some((_, old)) = self.prefetched.take() {
            old.cancel();
        }
        let target = req.cache_meta.map(|meta| CacheTarget {
            cache: self.cache.clone(),
            key: req.cache_key.clone(),
            meta,
        });
        let shared = stream::spawn_download(
            req.url,
            req.size,
            req.headers,
            Some(req.limit_bytes.max(256 * 1024)),
            target,
        );
        self.prefetched = Some((req.cache_key, shared));
    }

    fn handle_clear_next(&mut self) {
        self.next_load = None;
        if let Some(old) = self.next_stream.take() {
            old.cancel();
        }
        if let Some(ctrl) = &self.seamless_ctrl {
            ctrl.set_next(None);
        }
    }

    fn handle_queue_next(&mut self, req: LoadRequest, generation: u64) {
        if let Some(old) = self.next_stream.take() {
            old.cancel();
        }
        if let Some(ctrl) = &self.seamless_ctrl {
            ctrl.set_next(None);
        }
        self.next_load = Some((req.clone(), generation));
        spawn_probe(
            &req,
            generation,
            true,
            &self.cache,
            &mut self.next_stream,
            &mut self.prefetched,
            false,
            self.tx.clone(),
        );
    }

    fn load_track(&mut self, req: LoadRequest, generation: u64) {
        if let Some(old) = self.current.take() {
            old.cancel();
        }
        if let Some(old) = self.next_stream.take() {
            old.cancel();
        }
        self.next_load = None;
        self.seamless_ctrl = None;
        if let Some((_, sink)) = &self.output {
            // clear() waits for the render callback, which may be blocked in I/O.
            sink.stop();
        }
        self.active_gen = generation;
        self.source_loaded = false;
        self.reported = false;
        self.want_playing = req.autoplay;
        self.pending_seek = Some(req.start_at);
        self.last_load = Some((req.clone(), generation));

        if self.output.is_none() {
            match open_output(
                self.selected_device.as_deref(),
                self.output_mode_requested,
                None,
            ) {
                Ok((out, name, fb)) => {
                    let sink = Sink::connect_new(out.mixer());
                    self.active_device = name.clone();
                    self.exclusive_fallback = fb;
                    self.status.lock().output_device = name;
                    self.output = Some((out, sink));
                }
                Err(e) => {
                    let error = t!("playback.device_failed", error = e).into_owned();
                    self.reported = true;
                    self.status.lock().state = PlaybackState::Error(error.clone());
                    self.emit(PlaybackEvent::Failed {
                        generation,
                        error,
                        expired: false,
                    });
                    return;
                }
            }
        }
        if let Some((_, sink)) = &self.output {
            sink.set_volume(self.volume * self.volume);
        }

        spawn_probe(
            &req,
            generation,
            false,
            &self.cache,
            &mut self.current,
            &mut self.prefetched,
            false,
            self.tx.clone(),
        );
    }

    fn handle_ready(&mut self, generation: u64, source: BoxedSource, meta: TrackAudioMeta) {
        if generation != self.active_gen {
            return;
        }
        // In direct hardware modes (WASAPI Exclusive / ASIO), match hardware sample rate & channels to the track!
        let need_exclusive_reopen = self.output_mode_requested.is_exclusive()
            && self.output.as_ref().is_none_or(|(out, _)| {
                out.mode() != self.output_mode_requested
                    || out.sample_rate() != meta.sample_rate
                    // Android's output is always stereo.
                    || (out.channels() != meta.channels && !cfg!(target_os = "android"))
            });
        if need_exclusive_reopen {
            self.output = None;
            match open_output(
                self.selected_device.as_deref(),
                self.output_mode_requested,
                Some((meta.sample_rate, meta.channels)),
            ) {
                Ok((out, name, fb)) => {
                    let sink = Sink::connect_new(out.mixer());
                    sink.set_volume(self.volume * self.volume);
                    self.active_device = name.clone();
                    self.exclusive_fallback = fb;
                    self.status.lock().output_device = name;
                    self.output = Some((out, sink));
                }
                Err(e) => {
                    let error = t!("playback.device_failed", error = e).into_owned();
                    self.reported = true;
                    self.status.lock().state = PlaybackState::Error(error.clone());
                    self.emit(PlaybackEvent::Failed {
                        generation,
                        error,
                        expired: false,
                    });
                    return;
                }
            }
        }

        let Some((out, sink)) = &mut self.output else {
            return;
        };
        // Appending to a stopped sink would also wait for the old queue.
        *sink = Sink::connect_new(out.mixer());
        sink.pause();
        sink.set_volume(self.volume * self.volume);

        {
            let mut s = self.status.lock();
            if s.duration.is_zero() && !meta.duration.is_zero() {
                s.duration = meta.duration;
            }
        }

        let speed = f32::from_bits(self.speed_bits.load(Ordering::Relaxed));
        let clock = Arc::new(Clock::default());
        clock.set_speed(speed);
        let stretched = Stretch::new(source, clock.clone(), Duration::ZERO);
        let prepared = PreparedTrack {
            meta: meta.clone(),
            clock,
            source: stretched,
        };
        let lock_fmt = out.mode().is_exclusive();
        let cf_ms = self.crossfade_ms_atomic.load(Ordering::Relaxed);
        let shared_ctrl = Arc::new(SeamlessShared::new(&prepared, cf_ms, lock_fmt));
        let seamless_src = SeamlessSource::new(prepared, shared_ctrl.clone());
        let eq_src = EqSource::new(seamless_src, self.eq.clone());
        let metered_src = meter::MeterSource::new(eq_src);
        if metered_src.sample_rate() == out.sample_rate() {
            sink.append(metered_src);
        } else {
            match resample::DeviceResampler::new(metered_src, out.sample_rate()) {
                Ok(source) => sink.append(source),
                Err(source) => {
                    log::warn!("Sinc resampler unavailable; using mixer conversion");
                    sink.append(source);
                }
            }
        }
        self.seamless_ctrl = Some(shared_ctrl);
        self.source_loaded = true;

        let rel_pos = self
            .pending_seek
            .take()
            .unwrap_or_else(|| self.status.lock().position);
        let abs_pos = meta.range_start + rel_pos;
        if !abs_pos.is_zero()
            && let Err(e) = sink.try_seek(abs_pos)
        {
            log::warn!("initial seek to {abs_pos:?} failed: {e}");
        }
        self.heard_from = rel_pos;
        if self.want_playing {
            sink.play();
        } else {
            sink.pause();
        }
    }

    fn handle_next_ready(&mut self, generation: u64, source: BoxedSource, meta: TrackAudioMeta) {
        if self
            .next_load
            .as_ref()
            .is_none_or(|(_, g)| *g != generation)
        {
            return;
        }
        let Some(ctrl) = &self.seamless_ctrl else {
            return;
        };
        let speed = f32::from_bits(self.speed_bits.load(Ordering::Relaxed));
        let clock = Arc::new(Clock::default());
        clock.set_speed(speed);
        let stretched = Stretch::new(source, clock.clone(), meta.range_start);
        ctrl.set_next(Some(PreparedTrack {
            meta,
            clock,
            source: stretched,
        }));
    }

    fn handle_failed(&mut self, generation: u64, error: String, expired: bool) {
        if generation == self.active_gen && !self.reported {
            self.reported = true;
            self.status.lock().state = PlaybackState::Error(error.clone());
            self.emit(PlaybackEvent::Failed {
                generation,
                error,
                expired,
            });
        }
    }

    fn handle_play(&mut self) {
        if !self.want_playing
            && let Some(ctrl) = &self.seamless_ctrl
        {
            self.heard_from = ctrl.position();
        }
        self.want_playing = true;
        if self.output.is_none() {
            let fmt = self.current_format();
            self.reopen_output(fmt);
        }
        if let Some((_, sink)) = &self.output {
            sink.play();
        }
    }

    fn handle_pause(&mut self) {
        self.want_playing = false;
        meter::reset_live_audio_energy();
        if let Some((_, sink)) = &self.output {
            sink.pause();
        }
    }

    fn handle_seek(&mut self, to: Duration) {
        if self.source_loaded {
            if let (Some((_, sink)), Some(ctrl)) = (&self.output, &self.seamless_ctrl) {
                let abs = ctrl.current_meta().range_start + to;
                match sink.try_seek(abs) {
                    Ok(()) => self.heard_from = to,
                    Err(e) => log::warn!("seek failed: {e}"),
                }
            }
        } else {
            self.pending_seek = Some(to);
        }
    }

    fn switch_output_device(&mut self, name: Option<String>) {
        let normalized = name.filter(|s| !s.is_empty());
        let target_changed = self.selected_device != normalized;
        self.selected_device = normalized;
        let need_reopen = match self.selected_device.as_deref() {
            Some(want) => self.output.is_none() || self.active_device.as_deref() != Some(want),
            None => {
                if self.output_mode_requested == OutputMode::Asio {
                    let first = list_asio_devices().into_iter().next().map(|d| d.name);
                    self.output.is_none() || self.active_device != first
                } else {
                    let def = default_output_device_name();
                    self.output.is_none() || self.active_device != def
                }
            }
        };
        if target_changed || need_reopen {
            let fmt = self.current_format();
            self.reopen_output(fmt);
        }
    }

    fn switch_output_mode(&mut self, mode: OutputMode) {
        let mode_changed = self.output_mode_requested != mode;
        let needs_retry = self.output.as_ref().is_none_or(|(o, _)| o.mode() != mode);
        if mode_changed || needs_retry {
            self.output_mode_requested = mode;
            let fmt = self.current_format();
            self.reopen_output(fmt);
        }
    }

    fn switch_output_target(&mut self, mode: OutputMode, device: Option<String>) {
        let normalized = device.filter(|s| !s.is_empty());
        let mode_changed = self.output_mode_requested != mode;
        let dev_changed = self.selected_device != normalized;
        let needs_retry = self.output.as_ref().is_none_or(|(o, _)| o.mode() != mode);
        self.output_mode_requested = mode;
        self.selected_device = normalized;
        if mode_changed || dev_changed || needs_retry {
            let fmt = self.current_format();
            self.reopen_output(fmt);
        }
    }

    fn handle_stop(&mut self) {
        meter::reset_live_audio_energy();
        if let Some(old) = self.current.take() {
            old.cancel();
        }
        if let Some(old) = self.next_stream.take() {
            old.cancel();
        }
        if let Some((_, old)) = self.prefetched.take() {
            old.cancel();
        }
        if let Some((_, sink)) = &self.output {
            sink.stop();
        }
        self.seamless_ctrl = None;
        self.last_load = None;
        self.next_load = None;
        self.pending_seek = None;
        self.source_loaded = false;
        self.want_playing = false;
        self.status.lock().state = PlaybackState::Idle;
    }

    fn handle_shutdown(&mut self, ack: mpsc::SyncSender<()>) {
        if let Some(old) = self.current.take() {
            old.cancel();
        }
        if let Some(old) = self.next_stream.take() {
            old.cancel();
        }
        if let Some((_, old)) = self.prefetched.take() {
            old.cancel();
        }
        if let Some((_, sink)) = &self.output {
            sink.stop();
        }
        drop(self.seamless_ctrl.take());
        // Explicitly drop the hardware output stream (ASIO / WASAPI Exclusive / Shared)
        // before acknowledging shutdown so drivers release cleanly prior to exit.
        drop(self.output.take());
        self.status.lock().state = PlaybackState::Idle;
        let _ = ack.send(());
    }

    /// Handle any sample-accurate gapless / crossfade transitions that occurred inside the audio callback.
    fn handle_seamless_transition(&mut self) {
        let Some(ctrl) = self.seamless_ctrl.clone() else {
            return;
        };
        for tr in ctrl.drain_transitions() {
            self.active_gen = tr.to;
            self.reported = false;
            if let Some((next_req, g)) = self.next_load.take()
                && g == tr.to
            {
                self.last_load = Some((next_req, g));
            }
            if let Some(old) = self.current.take() {
                old.cancel();
            }
            self.current = self.next_stream.take();
            self.heard_from = Duration::ZERO;
            {
                let mut s = self.status.lock();
                s.generation = tr.to;
                s.duration = tr.meta.duration;
                s.position = Duration::ZERO;
                s.measured_at = Some(Instant::now() + crate::heard::latency());
                s.buffered = if self.current.is_some() {
                    self.current.as_ref().map_or(1.0, |c| c.progress())
                } else {
                    1.0
                };
            }
            self.emit(PlaybackEvent::Transitioned {
                from: tr.from,
                to: tr.to,
            });
        }
    }

    /// Recover immediately if a WASAPI Exclusive or ASIO render thread exited
    /// unexpectedly (e.g. USB DAC unplugged or exclusive session preempted).
    fn check_dead_output(&mut self) {
        let Some((out, _)) = &self.output else {
            return;
        };
        if !out.is_dead()
            || self
                .last_dead_reopen
                .is_some_and(|t| t.elapsed() < Duration::from_secs(1))
        {
            return;
        }
        self.last_dead_reopen = Some(Instant::now());
        let reason = out
            .death_reason()
            .unwrap_or_else(|| "audio output stream lost".into());
        log::warn!("active audio output died ({reason}); reopening output");
        let fmt = self.current_format();
        self.reopen_output(fmt);
        if self.exclusive_fallback.is_none()
            && self
                .output
                .as_ref()
                .is_some_and(|(o, _)| o.mode() == OutputMode::Shared)
            && self.output_mode_requested.is_exclusive()
        {
            self.exclusive_fallback = Some(reason);
        }
    }

    /// Honor ASIO driver reset requests (e.g. buffer size or clock changed in driver control panel).
    fn check_asio_reset(&mut self) {
        #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
        if let Some((ActiveOutput::Asio(stream), _)) = &self.output
            && stream.take_reset_request()
        {
            log::info!("ASIO driver requested reset; reopening stream");
            let fmt = self.current_format();
            self.reopen_output(fmt);
        }
    }

    /// Poll periodically for hot-plugged or default-changed audio output devices.
    /// Skip WASAPI hotplug polling when ASIO mode is requested, or when active device
    /// uses the synthetic fallback label "Default Audio Device", to avoid reopen loops.
    fn poll_hotplug(&mut self) {
        self.hotplug_ticks = self.hotplug_ticks.wrapping_add(1);
        if self.hotplug_ticks < HOTPLUG_POLL_TICKS {
            return;
        }
        self.hotplug_ticks = 0;
        let using_synthetic_default = self.active_device.as_deref() == Some("Default Audio Device");
        if self.output_mode_requested == OutputMode::Asio || using_synthetic_default {
            return;
        }
        // Android closes the stream itself when the route changes.
        if cfg!(target_os = "android") && self.output.is_some() {
            return;
        }
        let sys_default = default_output_device_name();
        let avail_names: Option<Vec<String>> = self
            .selected_device
            .as_ref()
            .map(|_| list_output_devices().into_iter().map(|d| d.name).collect());
        if should_reopen_device(
            self.output.is_some(),
            self.selected_device.as_deref(),
            self.active_device.as_deref(),
            sys_default.as_deref(),
            avail_names.as_deref(),
        ) {
            let fmt = self.current_format();
            self.reopen_output(fmt);
        }
    }

    /// Publish status + live signal path telemetry.
    fn publish_status(&mut self) {
        let cur_meta = self.seamless_ctrl.as_ref().map(|c| c.current_meta());
        let speed = f32::from_bits(self.speed_bits.load(Ordering::Relaxed));
        let signal_path = build_signal_path(
            cur_meta.as_ref(),
            self.output.as_ref().map(|(o, _)| o),
            self.active_device.as_ref(),
            self.exclusive_fallback.as_ref(),
            self.eq.is_active(),
            speed,
            self.crossfade_ms_atomic.load(Ordering::Relaxed),
            self.volume,
        );

        let mut s = self.status.lock();
        s.output_device = self.active_device.clone();
        s.signal_path = signal_path;
        if s.generation != self.active_gen {
            return;
        }
        if let Some(cur) = &self.current {
            s.buffered = cur.progress();
        } else if self.source_loaded {
            s.buffered = 1.0;
        }
        if matches!(s.state, PlaybackState::Error(_) | PlaybackState::Idle) {
            return;
        }
        if self.source_loaded
            && let (Some((_, sink)), Some(ctrl)) = (&self.output, &self.seamless_ctrl)
        {
            // Paused, the buffered rest is played out.
            if sink.is_paused() {
                s.position = ctrl.position();
                s.measured_at = Some(Instant::now());
            } else if let Some(heard) =
                crate::heard::measure(|| ctrl.position(), self.heard_from, speed)
            {
                s.position = heard.position;
                s.measured_at = Some(heard.at);
            }
            let finished_naturally = ctrl.finished_generation() == self.active_gen;
            if (sink.empty() || finished_naturally) && !self.reported {
                self.reported = true;
                match self.current.as_ref().filter(|c| c.failed()) {
                    Some(cur) => {
                        let error = t!(
                            "playback.download_interrupted",
                            error = cur.error().unwrap_or_default()
                        )
                        .into_owned();
                        s.state = PlaybackState::Error(error.clone());
                        self.emit(PlaybackEvent::Failed {
                            generation: self.active_gen,
                            error,
                            expired: cur.url_expired(),
                        });
                        return;
                    }
                    None => self.emit(PlaybackEvent::Ended(self.active_gen)),
                }
            }
            s.state = if sink.empty() || finished_naturally {
                PlaybackState::Ended
            } else if sink.is_paused() {
                PlaybackState::Paused
            } else {
                PlaybackState::Playing
            };
        } else if self.output.is_some() {
            s.state = if self.want_playing {
                PlaybackState::Loading
            } else {
                PlaybackState::Paused
            };
        }
    }
}
