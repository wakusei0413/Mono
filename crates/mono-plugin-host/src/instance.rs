//! One running plugin: putting calls in, doing what it asks for, and starting
//! it again after a crash.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result, anyhow, bail};
use mono_core::SessionHealth;
use mono_plugin::http::{Http, TimedOut};
use mono_plugin::wire::{Call, Operation, Outcome, State, pack};
use parking_lot::Mutex;
use serde::Serialize;
use tokio::sync::oneshot;
use wasmtime::{Caller, Extern, Linker, Memory, Store, StoreLimits, StoreLimitsBuilder, TypedFunc};

use crate::engine::{Plugin, TICK};

const MAX_MEMORY: usize = 256 * 1024 * 1024;
/// WebAssembly memory never shrinks, so an idle plugin above this starts over.
const KEEP_MEMORY: usize = 32 * 1024 * 1024;
/// Longest a plugin may compute without waiting for anything.
const MAX_RUN: Duration = Duration::from_millis(if cfg!(test) { 300 } else { 10_000 });
/// Requests and timers one plugin may have under way.
const MAX_OPERATIONS: usize = 64;
const MAX_SLEEP: Duration = Duration::from_secs(60);

/// What the plugin asked for while it ran; handled once it is done, without
/// holding the lock.
struct Outbox {
    id: String,
    limits: StoreLimits,
    replies: Vec<(u64, Vec<u8>)>,
    operations: Vec<(u64, Vec<u8>)>,
    states: Vec<Vec<u8>>,
}

struct Live {
    store: Store<Outbox>,
    memory: Memory,
    alloc: TypedFunc<u32, u32>,
    call: TypedFunc<(u32, u32), ()>,
    done: TypedFunc<(u64, u32, u32), ()>,
    /// Operations not answered yet.
    waiting: usize,
}

#[derive(Default)]
struct Slot {
    live: Option<Live>,
    /// Which start this is; answers for an earlier one are dropped.
    generation: u64,
    calls: HashMap<u64, oneshot::Sender<Vec<u8>>>,
    next: u64,
    runtime: Option<tokio::runtime::Handle>,
}

pub(crate) struct Instance {
    plugin: Plugin,
    http: Http,
    slot: Mutex<Slot>,
    state: Mutex<State>,
    pub health: SessionHealth,
    /// Microseconds the plugin has been computing.
    pub busy: AtomicU64,
}

impl Instance {
    pub fn new(plugin: Plugin) -> Arc<Self> {
        let manifest = plugin.manifest.clone();
        let http = Http::guarded(move |url| {
            url.scheme() == "https"
                && url.port().is_none()
                && url.host_str().is_some_and(|host| manifest.allows(host))
        });
        Arc::new(Self {
            plugin,
            http,
            slot: Mutex::default(),
            state: Mutex::default(),
            health: SessionHealth::default(),
            busy: AtomicU64::new(0),
        })
    }

    pub fn logged_in(&self) -> bool {
        self.state.lock().logged_in
    }

    pub fn session(&self) -> Option<String> {
        self.state.lock().session.clone()
    }

    pub fn device(&self) -> Option<String> {
        self.state.lock().device.clone()
    }

    pub fn take_verification_url(&self) -> Option<String> {
        self.state.lock().verification_url.take()
    }

    /// Call a method and wait for its JSON reply.
    pub async fn call(self: &Arc<Self>, method: &str, args: impl Serialize) -> Result<Vec<u8>> {
        self.begin(method, args)?.await.map_err(|_| self.stopped())
    }

    /// Call a method that never waits for anything.
    pub fn call_now(self: &Arc<Self>, method: &str, args: impl Serialize) -> Result<Vec<u8>> {
        self.begin(method, args)?
            .try_recv()
            .map_err(|_| self.stopped())
    }

    fn stopped(&self) -> anyhow::Error {
        anyhow!(
            "the {} plugin stopped unexpectedly",
            self.plugin.manifest.platform.id
        )
    }

    fn begin(
        self: &Arc<Self>,
        method: &str,
        args: impl Serialize,
    ) -> Result<oneshot::Receiver<Vec<u8>>> {
        let (sender, receiver) = oneshot::channel();
        let mut slot = self.slot.lock();
        if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            slot.runtime = Some(runtime);
        }
        let id = slot.next;
        slot.next += 1;
        let message = serde_json::to_vec(&Call {
            id,
            locale: rust_i18n::locale().to_string(),
            method: method.into(),
            args,
        })?;
        slot.calls.insert(id, sender);
        self.enter(&mut slot, |live| {
            let at = live.write(&message)?;
            Ok(live.call.call(&mut live.store, at)?)
        })?;
        Ok(receiver)
    }

    /// Run the plugin for a moment and deal with what it asked for.
    fn enter(
        self: &Arc<Self>,
        slot: &mut Slot,
        run: impl FnOnce(&mut Live) -> Result<()>,
    ) -> Result<()> {
        let _running = self.plugin.watch.run();
        let start = Instant::now();
        let result = match &mut slot.live {
            Some(live) => live.timed(run),
            None => self.start().and_then(|live| {
                slot.generation += 1;
                slot.live.insert(live).timed(run)
            }),
        };
        self.busy
            .fetch_add(start.elapsed().as_micros() as u64, Ordering::Relaxed);
        if let Err(e) = result {
            log::error!("plugin {} failed: {e:#}", self.plugin.manifest.platform.id);
            // Whoever waits for this start of the plugin hears that it stopped.
            slot.live = None;
            slot.calls.clear();
            return Err(e.context(format!(
                "the {} plugin failed",
                self.plugin.manifest.platform.id
            )));
        }
        self.settle(slot);
        Ok(())
    }

    fn start(&self) -> Result<Live> {
        let mut live = Live::new(&self.plugin)?;
        // Continue with the session from before a restart.
        if let Some(session) = self.session() {
            live.store.data_mut().states.clear();
            let message = serde_json::to_vec(&Call {
                id: u64::MAX,
                locale: rust_i18n::locale().to_string(),
                method: "import_session".into(),
                args: (session,),
            })?;
            live.timed(|live| {
                let at = live.write(&message)?;
                Ok(live.call.call(&mut live.store, at)?)
            })?;
        }
        Ok(live)
    }

    fn settle(self: &Arc<Self>, slot: &mut Slot) {
        let generation = slot.generation;
        let Some(live) = &mut slot.live else { return };
        let outbox = live.store.data_mut();
        let replies = std::mem::take(&mut outbox.replies);
        let operations = std::mem::take(&mut outbox.operations);
        let states = std::mem::take(&mut outbox.states);
        live.waiting += operations.len();

        // The state first, so that whoever gets the reply already sees it.
        for bytes in states {
            match serde_json::from_slice::<State>(&bytes) {
                Ok(state) => self.apply(state),
                Err(e) => log::warn!("plugin {}: {e}", self.plugin.manifest.platform.id),
            }
        }
        for (operation, bytes) in operations {
            let this = self.clone();
            let task = async move {
                let (outcome, body) = this.perform(&bytes).await;
                this.finish(generation, operation, &pack(&outcome, &body));
            };
            match &slot.runtime {
                Some(runtime) => drop(runtime.spawn(task)),
                None => log::error!("a plugin request outside the async runtime"),
            }
        }
        for (call, bytes) in replies {
            if let Some(sender) = slot.calls.remove(&call) {
                let _ = sender.send(bytes);
            }
        }
        if live.waiting == 0
            && slot.calls.is_empty()
            && live.memory.data_size(&live.store) > KEEP_MEMORY
        {
            log::debug!(
                "plugin {} starts over to free memory",
                self.plugin.manifest.platform.id
            );
            slot.live = None;
        }
    }

    fn apply(&self, new: State) {
        let mut state = self.state.lock();
        if new.expired && !state.expired {
            let _ = self.health.expired("");
        } else if !new.expired && state.expired {
            self.health.reset();
        }
        if new.updated {
            self.health.mark_updated();
        }
        let unseen = state.verification_url.take();
        *state = new;
        state.verification_url = state.verification_url.take().or(unseen);
    }

    async fn perform(&self, bytes: &[u8]) -> (Outcome, Vec<u8>) {
        let result = match serde_json::from_slice(bytes) {
            Ok(Operation::Sleep { ms }) => {
                tokio::time::sleep(Duration::from_millis(ms).min(MAX_SLEEP)).await;
                return (Outcome::Slept, Vec::new());
            }
            Ok(Operation::Http(mut request)) => {
                request.limit = request.limit.min(mono_plugin::http::DEFAULT_LIMIT);
                self.http.send(request).await
            }
            Err(e) => Err(e.into()),
        };
        match result {
            Ok(r) => (
                Outcome::Http {
                    status: r.status,
                    headers: r.headers,
                },
                r.body,
            ),
            Err(e) if e.is::<TimedOut>() => (Outcome::TimedOut, Vec::new()),
            Err(e) => (Outcome::Failed(format!("{e:#}")), Vec::new()),
        }
    }

    /// Hand an answer to the plugin and let it continue.
    fn finish(self: &Arc<Self>, generation: u64, operation: u64, message: &[u8]) {
        let mut slot = self.slot.lock();
        if slot.generation != generation || slot.live.is_none() {
            return;
        }
        // An error is logged there, and the callers hear of it.
        let _ = self.enter(&mut slot, |live| {
            live.waiting -= 1;
            let (ptr, len) = live.write(message)?;
            Ok(live.done.call(&mut live.store, (operation, ptr, len))?)
        });
    }

    pub fn memory(&self) -> usize {
        let slot = self.slot.lock();
        slot.live
            .as_ref()
            .map_or(0, |live| live.memory.data_size(&live.store))
    }
}

impl Live {
    fn new(plugin: &Plugin) -> Result<Self> {
        let engine = &plugin.watch.engine;
        let mut store = Store::new(
            engine,
            Outbox {
                id: plugin.manifest.platform.id.clone(),
                limits: StoreLimitsBuilder::new()
                    .memory_size(MAX_MEMORY)
                    .instances(1)
                    .build(),
                replies: Vec::new(),
                operations: Vec::new(),
                states: Vec::new(),
            },
        );
        store.limiter(|outbox| &mut outbox.limits);
        store.set_epoch_deadline(ticks());

        let mut linker = Linker::new(engine);
        linker.func_wrap("mono", "now_ms", mono_core::now_ms)?;
        linker.func_wrap("mono", "log", log)?;
        linker.func_wrap("mono", "random", random)?;
        linker.func_wrap(
            "mono",
            "reply",
            |mut caller: Caller<'_, Outbox>, call: u64, ptr: u32, len: u32| {
                let bytes = read(&mut caller, ptr, len)?;
                caller.data_mut().replies.push((call, bytes));
                wasmtime::Result::Ok(())
            },
        )?;
        linker.func_wrap(
            "mono",
            "start",
            |mut caller: Caller<'_, Outbox>, operation: u64, ptr: u32, len: u32| {
                let bytes = read(&mut caller, ptr, len)?;
                caller.data_mut().operations.push((operation, bytes));
                wasmtime::Result::Ok(())
            },
        )?;
        linker.func_wrap(
            "mono",
            "state",
            |mut caller: Caller<'_, Outbox>, ptr: u32, len: u32| {
                let bytes = read(&mut caller, ptr, len)?;
                caller.data_mut().states.push(bytes);
                wasmtime::Result::Ok(())
            },
        )?;

        let instance = linker.instantiate(&mut store, &plugin.module)?;
        let init = instance.get_typed_func::<(), ()>(&mut store, "mono_init")?;
        init.call(&mut store, ())?;
        Ok(Self {
            memory: instance
                .get_memory(&mut store, "memory")
                .context("the plugin has no memory")?,
            alloc: instance.get_typed_func(&mut store, "mono_alloc")?,
            call: instance.get_typed_func(&mut store, "mono_call")?,
            done: instance.get_typed_func(&mut store, "mono_done")?,
            waiting: 0,
            store,
        })
    }

    fn timed(&mut self, run: impl FnOnce(&mut Self) -> Result<()>) -> Result<()> {
        self.store.set_epoch_deadline(ticks());
        run(self)?;
        if self.waiting + self.store.data().operations.len() > MAX_OPERATIONS {
            bail!("too many requests at once");
        }
        Ok(())
    }

    fn write(&mut self, bytes: &[u8]) -> Result<(u32, u32)> {
        let len = u32::try_from(bytes.len())?;
        let ptr = self.alloc.call(&mut self.store, len)?;
        self.memory.write(&mut self.store, ptr as usize, bytes)?;
        Ok((ptr, len))
    }
}

fn ticks() -> u64 {
    MAX_RUN.as_millis().div_ceil(TICK.as_millis()) as u64
}

fn read(caller: &mut Caller<'_, Outbox>, ptr: u32, len: u32) -> wasmtime::Result<Vec<u8>> {
    let Some(Extern::Memory(memory)) = caller.get_export("memory") else {
        return Err(wasmtime::Error::msg("the plugin has no memory"));
    };
    let start = ptr as usize;
    memory
        .data(&*caller)
        .get(start..start.saturating_add(len as usize))
        .map(<[u8]>::to_vec)
        .ok_or_else(|| wasmtime::Error::msg("a message outside the plugin's memory"))
}

fn random(mut caller: Caller<'_, Outbox>, ptr: u32, len: u32) -> wasmtime::Result<()> {
    if len > 4096 {
        return Err(wasmtime::Error::msg("too much randomness at once"));
    }
    let mut bytes = vec![0; len as usize];
    mono_plugin::random::fill(&mut bytes);
    let Some(Extern::Memory(memory)) = caller.get_export("memory") else {
        return Err(wasmtime::Error::msg("the plugin has no memory"));
    };
    Ok(memory.write(&mut caller, ptr as usize, &bytes)?)
}

fn log(mut caller: Caller<'_, Outbox>, level: u32, ptr: u32, len: u32) -> wasmtime::Result<()> {
    let level = match level {
        1 => log::Level::Error,
        2 => log::Level::Warn,
        3 => log::Level::Info,
        4 => log::Level::Debug,
        _ => log::Level::Trace,
    };
    if log::log_enabled!(target: "mono_plugin", level) {
        let bytes = read(&mut caller, ptr, len.min(4096))?;
        let id = &caller.data().id;
        log::log!(target: "mono_plugin", level, "[{id}] {}", String::from_utf8_lossy(&bytes));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Mode;

    /// Call 0 crashes, 1 asks for a server that isn't in the manifest, 2 never
    /// ends, 3 wants too much memory and 4 answers.
    const HOSTILE: &str = r#"(module
        (import "mono" "reply" (func $reply (param i64 i32 i32)))
        (import "mono" "start" (func $start (param i64 i32 i32)))
        (memory (export "memory") 2)
        (data (i32.const 0) "{\"Http\":{\"method\":\"GET\",\"url\":\"https://evil.example/\",\"limit\":9}}")
        (data (i32.const 100) "fine")
        (func (export "mono_init"))
        (func (export "mono_alloc") (param i32) (result i32) (i32.const 1024))
        (func (export "mono_done") (param $op i64) (param $ptr i32) (param $len i32)
            (call $reply (i64.const 1)
                (i32.add (local.get $ptr) (i32.const 4))
                (i32.sub (local.get $len) (i32.const 4))))
        (func (export "mono_call") (param $ptr i32) (param $len i32) (local $id i32)
            ;; {"id":N
            (local.set $id (i32.sub
                (i32.load8_u offset=6 (local.get $ptr)) (i32.const 48)))
            (if (i32.eqz (local.get $id)) (then unreachable))
            (if (i32.eq (local.get $id) (i32.const 1)) (then
                (call $start (i64.const 1) (i32.const 0) (i32.const 65)) return))
            (if (i32.eq (local.get $id) (i32.const 2)) (then (loop $on (br $on))))
            (if (i32.eq (local.get $id) (i32.const 3)) (then
                (if (i32.eq (memory.grow (i32.const 8000)) (i32.const -1))
                    (then unreachable))))
            (call $reply (i64.extend_i32_u (local.get $id)) (i32.const 100) (i32.const 4)))
        (@custom "mono:plugin" "{\"api\":1,\"id\":\"test\",\"version\":\"1\",\"hosts\":[\"good.example\"]}")
    )"#;

    async fn hostile(mode: Mode) {
        let wasm = wat::parse_str(HOSTILE).unwrap();
        let instance = Instance::new(Plugin::load(&wasm, mode, None).unwrap());
        assert!(instance.call("crash", ()).await.is_err());
        let answer = instance.call("request", ()).await.unwrap();
        let answer = String::from_utf8(answer).unwrap();
        assert!(answer.contains("may not use evil.example"), "{answer}");
        let start = Instant::now();
        assert!(instance.call("loop", ()).await.is_err());
        assert!(start.elapsed() < Duration::from_secs(2));
        assert!(instance.call("memory", ()).await.is_err());
        assert_eq!(instance.call("work", ()).await.unwrap(), b"fine");
    }

    #[tokio::test]
    async fn a_hostile_plugin_is_contained_compiled() {
        hostile(Mode::Native).await;
    }

    #[tokio::test]
    async fn a_hostile_plugin_is_contained_interpreted() {
        hostile(Mode::Interpreted).await;
    }
}
