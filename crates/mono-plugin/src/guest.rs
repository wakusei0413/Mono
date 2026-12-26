//! The plugin's side: exports the host calls and the little event loop.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::sync::Arc;

use anyhow::{Context as _, Result};
use futures::channel::oneshot;
use futures::executor::{LocalPool, LocalSpawner};
use futures::task::LocalSpawnExt as _;
use mono_core::MusicProvider;
use serde::{Serialize, de::DeserializeOwned};
use serde_json::Value;

use crate::wire::{Call, Described, Failure, Operation, Outcome, State, unpack};

mod host {
    #[link(wasm_import_module = "mono")]
    unsafe extern "C" {
        pub fn log(level: u32, ptr: *const u8, len: usize);
        pub fn random(ptr: *mut u8, len: usize);
        pub fn reply(call: u64, ptr: *const u8, len: usize);
        pub fn start(operation: u64, ptr: *const u8, len: usize);
        pub fn state(ptr: *const u8, len: usize);
    }
}

pub(crate) fn random(bytes: &mut [u8]) {
    // SAFETY: the host only fills these bytes, during the call.
    unsafe { host::random(bytes.as_mut_ptr(), bytes.len()) }
}

type Answer = oneshot::Sender<Vec<u8>>;

struct Plugin {
    provider: Arc<dyn MusicProvider>,
    pool: LocalPool,
    spawner: LocalSpawner,
    state: State,
    locale: String,
}

thread_local! {
    static PLUGIN: RefCell<Option<Plugin>> = const { RefCell::new(None) };
    static WAITING: RefCell<HashMap<u64, Answer>> = RefCell::new(HashMap::new());
    static NEXT: Cell<u64> = const { Cell::new(1) };
}

struct HostLog;

impl log::Log for HostLog {
    fn enabled(&self, _: &log::Metadata) -> bool {
        true
    }
    fn log(&self, record: &log::Record) {
        let text = record.args().to_string();
        // SAFETY: the host only reads the text during the call.
        unsafe { host::log(record.level() as u32, text.as_ptr(), text.len()) }
    }
    fn flush(&self) {}
}

pub fn init(provider: Arc<dyn MusicProvider>) {
    let _ = log::set_logger(&HostLog);
    log::set_max_level(log::LevelFilter::Debug);
    std::panic::set_hook(Box::new(|info| log::error!("{info}")));
    let pool = LocalPool::new();
    let spawner = pool.spawner();
    PLUGIN.set(Some(Plugin {
        provider,
        pool,
        spawner,
        state: State::default(),
        locale: String::new(),
    }));
    run();
}

/// Room for a message from the host, which `take` turns back into a `Vec`.
#[unsafe(no_mangle)]
extern "C" fn mono_alloc(len: usize) -> *mut u8 {
    Box::into_raw(vec![0u8; len].into_boxed_slice()) as *mut u8
}

/// # Safety
/// `ptr` and `len` must come from `mono_alloc`, once.
unsafe fn take(ptr: *mut u8, len: usize) -> Vec<u8> {
    unsafe { Box::from_raw(std::ptr::slice_from_raw_parts_mut(ptr, len)) }.into_vec()
}

#[unsafe(no_mangle)]
extern "C" fn mono_call(ptr: *mut u8, len: usize) {
    // SAFETY: the host passes on what it got from `mono_alloc`.
    let bytes = unsafe { take(ptr, len) };
    let call: Call = serde_json::from_slice(&bytes).expect("a call");
    PLUGIN.with_borrow_mut(|plugin| {
        let plugin = plugin.as_mut().expect("initialized");
        if plugin.locale != call.locale {
            rust_i18n::set_locale(&call.locale);
            plugin.locale = call.locale;
        }
        let provider = plugin.provider.clone();
        let task = async move {
            let reply = dispatch(&*provider, &call.method, call.args).await;
            let bytes =
                reply.unwrap_or_else(|e| serde_json::to_vec(&Err::<(), _>(e)).expect("plain JSON"));
            // SAFETY: the host copies the bytes during the call.
            unsafe { host::reply(call.id, bytes.as_ptr(), bytes.len()) }
        };
        plugin.spawner.spawn_local(task).expect("pool is alive");
    });
    run();
}

#[unsafe(no_mangle)]
extern "C" fn mono_done(operation: u64, ptr: *mut u8, len: usize) {
    // SAFETY: the host passes on what it got from `mono_alloc`.
    let bytes = unsafe { take(ptr, len) };
    if let Some(answer) = WAITING.with_borrow_mut(|w| w.remove(&operation)) {
        let _ = answer.send(bytes);
        run();
    }
}

/// Continue everything that can, then tell the host what changed.
fn run() {
    PLUGIN.with_borrow_mut(|plugin| {
        let plugin = plugin.as_mut().expect("initialized");
        plugin.pool.run_until_stalled();
        let p = &plugin.provider;
        let health = p.session_health();
        let state = State {
            logged_in: p.is_logged_in(),
            expired: health.is_some_and(|h| h.is_expired()),
            updated: health.is_some_and(|h| h.take_updated()),
            session: p.export_session(),
            device: p.device(),
            verification_url: p.take_verification_url(),
        };
        if state != plugin.state {
            let bytes = serde_json::to_vec(&state).expect("plain JSON");
            // SAFETY: the host copies the bytes during the call.
            unsafe { host::state(bytes.as_ptr(), bytes.len()) }
            // One-shot parts are told once.
            plugin.state = State {
                updated: false,
                verification_url: None,
                ..state
            };
        }
    });
}

/// Have the host do something and wait for it.
pub(crate) async fn operation(operation: Operation) -> Result<(Outcome, Vec<u8>)> {
    let id = NEXT.replace(NEXT.get() + 1);
    let (answer, answered) = oneshot::channel();
    WAITING.with_borrow_mut(|w| w.insert(id, answer));
    let bytes = serde_json::to_vec(&operation)?;
    // SAFETY: the host copies the bytes during the call.
    unsafe { host::start(id, bytes.as_ptr(), bytes.len()) }
    unpack(answered.await.context("the host dropped the request")?)
}

fn args<T: DeserializeOwned>(v: Value) -> Result<T, Failure> {
    serde_json::from_value(v).map_err(|e| Failure::other(format!("bad arguments: {e}")))
}

fn reply<T: Serialize>(result: Result<T>) -> Result<Vec<u8>, Failure> {
    let value = result.map_err(|e| Failure::from_error(&e))?;
    serde_json::to_vec(&Ok::<_, Failure>(value)).map_err(|e| Failure::other(e.to_string()))
}

/// Methods are named after [`MusicProvider`]'s. Keep in step with the host's
/// `provider.rs`.
async fn dispatch(p: &dyn MusicProvider, method: &str, a: Value) -> Result<Vec<u8>, Failure> {
    macro_rules! call {
        ($name:ident()) => {
            reply(p.$name().await)
        };
        ($name:ident(&)) => {{
            let (x,): (_,) = args(a)?;
            reply(p.$name(&x).await)
        }};
        ($name:ident(str)) => {{
            let (x,): (String,) = args(a)?;
            reply(p.$name(&x).await)
        }};
        ($name:ident(&, &)) => {{
            let (x, y): (String, String) = args(a)?;
            reply(p.$name(&x, &y).await)
        }};
        ($name:ident(&, _)) => {{
            let (x, y): (String, _) = args(a)?;
            reply(p.$name(&x, y).await)
        }};
        ($name:ident(&, _, _)) => {{
            let (x, y, z): (String, _, _) = args(a)?;
            reply(p.$name(&x, y, z).await)
        }};
    }
    match method {
        "describe" => reply(Ok(Described::from(p.capabilities()))),
        "import_session" => {
            let (session,): (String,) = args(a)?;
            p.import_session(&session);
            reply(Ok(()))
        }
        "logout" => {
            p.logout();
            reply(Ok(()))
        }
        "keep_alive" => call!(keep_alive()),
        "login_start" => {
            let (method,) = args(a)?;
            reply(p.login_start(method).await)
        }
        "login_poll" => call!(login_poll(&)),
        "login_complete" => {
            let (challenge, code): (_, String) = args(a)?;
            reply(p.login_complete(&challenge, &code).await)
        }
        "login_send_code" => call!(login_send_code(&, &)),
        "login_with" => call!(login_with(&)),
        "current_user" => call!(current_user()),
        "search" => {
            let (keyword, kind, offset, limit): (String, _, _, _) = args(a)?;
            reply(p.search(&keyword, kind, offset, limit).await)
        }
        "playlist" => call!(playlist(str)),
        "hot_searches" => call!(hot_searches()),
        "search_suggestions" => call!(search_suggestions(str)),
        "home" => call!(home()),
        "home_more" => {
            let (page,): (u32,) = args(a)?;
            reply(p.home_more(page).await)
        }
        "charts" => call!(charts()),
        "chart" => call!(chart(str)),
        "daily_tracks" => call!(daily_tracks()),
        "radio" => {
            let (seed,): (Option<String>,) = args(a)?;
            reply(p.radio(seed.as_deref()).await)
        }
        "user_playlists" => call!(user_playlists(str)),
        "album" => call!(album(str)),
        "artist" => call!(artist(str)),
        "artist_tracks" => call!(artist_tracks(&, _, _)),
        "artist_albums" => call!(artist_albums(str)),
        "stream" => call!(stream(&, _)),
        "track_qualities" => call!(track_qualities(str)),
        "lyrics" => call!(lyrics(str)),
        "chapters" => call!(chapters(str)),
        "liked_track_ids" => call!(liked_track_ids(str)),
        "set_liked" => call!(set_liked(&, _)),
        "set_playlist_subscribed" => call!(set_playlist_subscribed(&, _)),
        "create_playlist" => call!(create_playlist(str)),
        "add_to_playlist" => call!(add_to_playlist(&, &)),
        "remove_from_playlist" => call!(remove_from_playlist(&, &)),
        "saved_albums" => call!(saved_albums()),
        "set_album_saved" => call!(set_album_saved(&, _)),
        "followed_artists" => call!(followed_artists()),
        "set_artist_followed" => call!(set_artist_followed(&, _)),
        "track_like_count" => call!(track_like_count(str)),
        "comments" => call!(comments(&, _, _)),
        "set_comment_liked" => {
            let (track, comment, liked): (String, String, _) = args(a)?;
            reply(p.set_comment_liked(&track, &comment, liked).await)
        }
        "post_comment" => call!(post_comment(&, &)),
        _ => Err(Failure::unsupported("unsupported.plugin")),
    }
}
