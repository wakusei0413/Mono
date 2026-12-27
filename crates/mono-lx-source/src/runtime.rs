//! Embedded pure-Rust JavaScript runtime (`boa_engine`) implementing the
//! LX Music custom source protocol (`globalThis.lx`).

use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::mpsc;
use std::time::Duration;

use anyhow::{Context as _, Result, anyhow, bail};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as B64;
use boa_engine::object::builtins::JsUint8Array;
use boa_engine::{
    Context, JsArgs, JsError, JsResult, JsString, JsValue, NativeFunction, Source, js_string,
};
use serde::{Deserialize, Serialize};
use tokio::sync::oneshot;

use crate::crypto;
use crate::meta::{InitPayload, ScriptMeta};

/// Maximum response body size read by `lx.request` (4 MiB) to protect against
/// audio endpoints that ignore `Range` headers.
const MAX_HTTP_BODY_BYTES: usize = 4 * 1024 * 1024;
/// Maximum time to wait for a script to emit `EVENT_NAMES.inited`.
const INIT_TIMEOUT: Duration = Duration::from_secs(5);

/// Song metadata passed as `info.musicInfo` to an LX Music source script.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LxMusicInfo {
    pub songmid: String,
    pub id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub str_media_mid: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hash: Option<String>,
    pub name: String,
    pub singer: String,
    #[serde(default)]
    pub album_name: String,
    #[serde(default)]
    pub interval: String,
}

enum WorkerMsg {
    Resolve {
        source: String,
        quality: String,
        music_info: LxMusicInfo,
        reply: oneshot::Sender<Result<String>>,
    },
    HttpDone {
        req_id: u64,
        result: Result<HttpResponseData, String>,
    },
    TimerFired {
        timer_id: u64,
    },
    Shutdown,
}

#[derive(Debug)]
struct HttpResponseData {
    status_code: u16,
    status_message: String,
    headers: HashMap<String, String>,
    bytes: usize,
    raw: String,
}

struct HostState {
    tokio: tokio::runtime::Handle,
    http: reqwest::Client,
    tx: mpsc::Sender<WorkerMsg>,
    inited: Option<InitPayload>,
    http_aborts: HashMap<u64, oneshot::Sender<()>>,
    timer_aborts: HashMap<u64, oneshot::Sender<()>>,
    pending_resolves: HashMap<u64, oneshot::Sender<Result<String>>>,
}

thread_local! {
    static HOST: RefCell<Option<HostState>> = const { RefCell::new(None) };
}

fn with_host<R>(f: impl FnOnce(&mut HostState) -> R) -> R {
    HOST.with(|cell| {
        let mut guard = cell.borrow_mut();
        let state = guard.as_mut().expect("LX host state not initialized");
        f(state)
    })
}

/// A live, sandboxed LX Music custom source script instance running on a
/// dedicated background worker thread.
pub struct LxScriptRunner {
    meta: ScriptMeta,
    init: InitPayload,
    tx: mpsc::Sender<WorkerMsg>,
}

impl LxScriptRunner {
    /// Boot and initialize an LX Music `.js` script, waiting until it emits
    /// `EVENT_NAMES.inited`.
    pub async fn spawn(script: String) -> Result<Self> {
        let tokio_handle = tokio::runtime::Handle::current();
        let meta = ScriptMeta::parse(&script);
        let (tx, rx) = mpsc::channel::<WorkerMsg>();
        let (init_tx, init_rx) = oneshot::channel::<Result<InitPayload>>();
        let tx_worker = tx.clone();
        let meta_worker = meta.clone();

        std::thread::Builder::new()
            .name(format!("lx-source-{}", meta.name))
            .stack_size(8 * 1024 * 1024)
            .spawn(move || {
                worker_main(script, meta_worker, tokio_handle, tx_worker, rx, init_tx);
            })
            .context("failed to spawn LX source worker thread")?;

        let init = tokio::time::timeout(INIT_TIMEOUT, init_rx)
            .await
            .map_err(|_| anyhow!("LX source script timed out waiting for inited event"))?
            .map_err(|_| anyhow!("LX source worker exited before initialization"))??;

        if !init.status {
            bail!("LX source script reported status=false during initialization");
        }
        Ok(Self { meta, init, tx })
    }

    pub fn meta(&self) -> &ScriptMeta {
        &self.meta
    }

    pub fn init(&self) -> &InitPayload {
        &self.init
    }

    /// Resolve a playable audio URL for `(source, quality, music_info)`.
    pub async fn resolve_music_url(
        &self,
        source: &str,
        quality: &str,
        music_info: LxMusicInfo,
        timeout: Duration,
    ) -> Result<String> {
        let (reply_tx, reply_rx) = oneshot::channel();
        self.tx
            .send(WorkerMsg::Resolve {
                source: source.to_string(),
                quality: quality.to_string(),
                music_info,
                reply: reply_tx,
            })
            .map_err(|_| anyhow!("LX source worker is no longer running"))?;

        tokio::time::timeout(timeout, reply_rx)
            .await
            .map_err(|_| anyhow!("LX source resolve timed out after {}s", timeout.as_secs()))?
            .map_err(|_| anyhow!("LX source worker dropped resolve channel"))?
    }
}

impl Drop for LxScriptRunner {
    fn drop(&mut self) {
        let _ = self.tx.send(WorkerMsg::Shutdown);
    }
}

fn worker_main(
    script: String,
    meta: ScriptMeta,
    tokio_handle: tokio::runtime::Handle,
    tx: mpsc::Sender<WorkerMsg>,
    rx: mpsc::Receiver<WorkerMsg>,
    init_tx: oneshot::Sender<Result<InitPayload>>,
) {
    let http = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::limited(8))
        .timeout(Duration::from_secs(30))
        .user_agent("lx-music-desktop/2.0.0")
        .build()
        .unwrap_or_default();

    HOST.with(|cell| {
        *cell.borrow_mut() = Some(HostState {
            tokio: tokio_handle,
            http,
            tx,
            inited: None,
            http_aborts: HashMap::new(),
            timer_aborts: HashMap::new(),
            pending_resolves: HashMap::new(),
        });
    });

    let mut ctx = Context::default();
    if let Err(e) = install_host_bindings(&mut ctx, &meta, &script) {
        let _ = init_tx.send(Err(e));
        cleanup_host();
        return;
    }

    if let Err(e) = ctx.eval(Source::from_bytes(script.as_bytes())) {
        let _ = init_tx.send(Err(anyhow!("script evaluation error: {e}")));
        cleanup_host();
        return;
    }
    let _ = ctx.run_jobs();

    let init_payload = with_host(|h| h.inited.clone());
    match init_payload {
        Some(payload) => {
            let _ = init_tx.send(Ok(payload));
        }
        None => {
            let _ = init_tx.send(Err(anyhow!(
                "script did not call lx.send(EVENT_NAMES.inited, ...)"
            )));
            cleanup_host();
            return;
        }
    }

    let mut next_call_id: u64 = 1;
    while let Ok(msg) = rx.recv() {
        match msg {
            WorkerMsg::Shutdown => break,
            WorkerMsg::Resolve {
                source,
                quality,
                music_info,
                reply,
            } => {
                let call_id = next_call_id;
                next_call_id += 1;
                with_host(|h| {
                    h.pending_resolves.insert(call_id, reply);
                });
                let event = serde_json::json!({
                    "action": "musicUrl",
                    "source": source,
                    "info": {
                        "type": quality,
                        "musicInfo": music_info,
                    }
                });
                let event_json = event.to_string();
                let call_res = invoke_js_global(
                    &mut ctx,
                    "__lx_dispatch_request",
                    &[
                        JsValue::from(call_id as f64),
                        JsValue::from(JsString::from(event_json)),
                    ],
                );
                if let Err(e) = call_res {
                    let tx = with_host(|h| h.pending_resolves.remove(&call_id));
                    if let Some(tx) = tx {
                        let _ = tx.send(Err(anyhow!("dispatch failed: {e}")));
                    }
                }
                let _ = ctx.run_jobs();
            }
            WorkerMsg::HttpDone { req_id, result } => {
                with_host(|h| {
                    h.http_aborts.remove(&req_id);
                });
                let args = match result {
                    Ok(resp) => {
                        let meta_json = serde_json::json!({
                            "statusCode": resp.status_code,
                            "statusMessage": resp.status_message,
                            "headers": resp.headers,
                            "bytes": resp.bytes,
                        })
                        .to_string();
                        [
                            JsValue::from(req_id as f64),
                            JsValue::null(),
                            JsValue::from(JsString::from(meta_json)),
                            JsValue::from(JsString::from(resp.raw)),
                        ]
                    }
                    Err(err_msg) => [
                        JsValue::from(req_id as f64),
                        JsValue::from(JsString::from(err_msg)),
                        JsValue::null(),
                        JsValue::null(),
                    ],
                };
                if let Err(e) = invoke_js_global(&mut ctx, "__lx_fire_http", &args) {
                    log::debug!(target: "mono_lx_source", "http callback error: {e}");
                }
                let _ = ctx.run_jobs();
            }
            WorkerMsg::TimerFired { timer_id } => {
                with_host(|h| {
                    h.timer_aborts.remove(&timer_id);
                });
                if let Err(e) = invoke_js_global(
                    &mut ctx,
                    "__lx_fire_timer",
                    &[JsValue::from(timer_id as f64)],
                ) {
                    log::debug!(target: "mono_lx_source", "timer callback error: {e}");
                }
                let _ = ctx.run_jobs();
            }
        }
    }

    cleanup_host();
}

fn cleanup_host() {
    HOST.with(|cell| {
        if let Some(mut state) = cell.borrow_mut().take() {
            for (_, abort) in state.http_aborts.drain() {
                let _ = abort.send(());
            }
            for (_, abort) in state.timer_aborts.drain() {
                let _ = abort.send(());
            }
        }
    });
}

fn invoke_js_global(ctx: &mut Context, name: &str, args: &[JsValue]) -> Result<JsValue> {
    let func_val = ctx
        .global_object()
        .get(JsString::from(name), ctx)
        .map_err(|e| anyhow!("{e}"))?;
    let func = func_val
        .as_callable()
        .ok_or_else(|| anyhow!("global {name} is not callable"))?;
    func.call(&JsValue::undefined(), args, ctx)
        .map_err(|e| anyhow!("{e}"))
}

fn install_host_bindings(ctx: &mut Context, meta: &ScriptMeta, raw_script: &str) -> Result<()> {
    let register = |ctx: &mut Context,
                    name: &str,
                    f: fn(&JsValue, &[JsValue], &mut Context) -> JsResult<JsValue>,
                    len: usize|
     -> Result<()> {
        ctx.register_global_builtin_callable(
            JsString::from(name),
            len,
            NativeFunction::from_fn_ptr(f),
        )
        .map_err(|e| anyhow!("register {name}: {e}"))
    };

    register(ctx, "__lx_native_send", native_send, 2)?;
    register(ctx, "__lx_native_http", native_http, 3)?;
    register(ctx, "__lx_native_http_abort", native_http_abort, 1)?;
    register(ctx, "__lx_native_set_timeout", native_set_timeout, 2)?;
    register(ctx, "__lx_native_clear_timeout", native_clear_timeout, 1)?;
    register(ctx, "__lx_native_resolve_done", native_resolve_done, 3)?;
    register(ctx, "__lx_native_log", native_log, 2)?;
    register(ctx, "__lx_native_parse_url", native_parse_url, 2)?;
    register(ctx, "__lx_native_atob", native_atob, 1)?;
    register(ctx, "__lx_native_btoa", native_btoa, 1)?;
    register(ctx, "__lx_native_md5", native_md5, 1)?;
    register(ctx, "__lx_native_aes_encrypt", native_aes_encrypt, 4)?;
    register(ctx, "__lx_native_random_bytes", native_random_bytes, 1)?;
    register(ctx, "__lx_native_rsa_encrypt", native_rsa_encrypt, 2)?;
    register(ctx, "__lx_native_buf_from", native_buf_from, 2)?;
    register(ctx, "__lx_native_buf_to_string", native_buf_to_string, 2)?;
    register(ctx, "__lx_native_zlib_inflate", native_zlib_inflate, 1)?;
    register(ctx, "__lx_native_zlib_deflate", native_zlib_deflate, 1)?;

    let script_info_json = serde_json::json!({
        "name": meta.name,
        "description": meta.description,
        "version": meta.version,
        "author": meta.author,
        "homepage": meta.homepage,
        "rawScript": raw_script,
    })
    .to_string();

    let shim = format!(
        r#"
(function() {{
  'use strict';
  var __nextReqId = 1;
  var __nextTimerId = 1;
  var __httpCbs = Object.create(null);
  var __timers = Object.create(null);
  var __requestHandler = null;

  globalThis.setTimeout = function(fn, ms) {{
    var id = __nextTimerId++;
    var args = Array.prototype.slice.call(arguments, 2);
    __timers[id] = {{ fn: fn, args: args }};
    __lx_native_set_timeout(id, Number(ms) || 0);
    return id;
  }};

  globalThis.clearTimeout = function(id) {{
    if (id == null) return;
    delete __timers[id];
    __lx_native_clear_timeout(Number(id) || 0);
  }};

  globalThis.__lx_fire_timer = function(id) {{
    var entry = __timers[id];
    if (!entry) return;
    delete __timers[id];
    if (typeof entry.fn === 'function') {{
      entry.fn.apply(null, entry.args);
    }}
  }};

  globalThis.__lx_fire_http = function(reqId, errMsg, metaJson, rawBody) {{
    var cb = __httpCbs[reqId];
    if (!cb) return;
    delete __httpCbs[reqId];
    if (errMsg != null) {{
      cb(new Error(String(errMsg)), null, null);
      return;
    }}
    var meta = JSON.parse(String(metaJson));
    var body = rawBody;
    if (typeof rawBody === 'string') {{
      var trimmed = rawBody.trim();
      if (trimmed && (trimmed.charAt(0) === '{{' || trimmed.charAt(0) === '[')) {{
        try {{ body = JSON.parse(trimmed); }} catch (e) {{}}
      }}
    }}
    var resp = {{
      statusCode: meta.statusCode,
      statusMessage: meta.statusMessage,
      headers: meta.headers,
      bytes: meta.bytes,
      raw: rawBody,
      body: body
    }};
    cb(null, resp, body);
  }};

  globalThis.__lx_dispatch_request = function(callId, eventJson) {{
    if (typeof __requestHandler !== 'function') {{
      __lx_native_resolve_done(callId, false, 'script has not registered a request handler');
      return;
    }}
    try {{
      var ev = JSON.parse(String(eventJson));
      Promise.resolve(__requestHandler(ev)).then(
        function(val) {{
          if (typeof val === 'string' && val.length > 0) {{
            __lx_native_resolve_done(callId, true, val);
          }} else {{
            __lx_native_resolve_done(callId, false, 'empty url returned');
          }}
        }},
        function(err) {{
          var msg = (err && err.message) ? String(err.message) : String(err || 'unknown error');
          __lx_native_resolve_done(callId, false, msg);
        }}
      );
    }} catch (e) {{
      __lx_native_resolve_done(callId, false, (e && e.message) ? String(e.message) : String(e));
    }}
  }};

  function formatArgs(args) {{
    var out = [];
    for (var i = 0; i < args.length; i++) {{
      var a = args[i];
      if (typeof a === 'object' && a !== null) {{
        try {{ out.push(JSON.stringify(a)); }} catch (e) {{ out.push(String(a)); }}
      }} else {{
        out.push(String(a));
      }}
    }}
    return out.join(' ');
  }}

  globalThis.console = {{
    log: function() {{ __lx_native_log('debug', formatArgs(arguments)); }},
    info: function() {{ __lx_native_log('info', formatArgs(arguments)); }},
    debug: function() {{ __lx_native_log('debug', formatArgs(arguments)); }},
    warn: function() {{ __lx_native_log('warn', formatArgs(arguments)); }},
    error: function() {{ __lx_native_log('error', formatArgs(arguments)); }},
    group: function() {{ __lx_native_log('debug', formatArgs(arguments)); }},
    groupEnd: function() {{}}
  }};

  globalThis.atob = function(s) {{ return __lx_native_atob(String(s)); }};
  globalThis.btoa = function(s) {{ return __lx_native_btoa(String(s)); }};

  globalThis.URL = function URL(input, base) {{
    var json = __lx_native_parse_url(String(input), base !== undefined ? String(base) : '');
    var p = JSON.parse(json);
    this.href = p.href;
    this.protocol = p.protocol;
    this.host = p.host;
    this.hostname = p.hostname;
    this.port = p.port;
    this.pathname = p.pathname;
    this.search = p.search;
    this.hash = p.hash;
    this.origin = p.origin;
  }};
  globalThis.URL.prototype.toString = function() {{ return this.href; }};

  globalThis.lx = {{
    EVENT_NAMES: {{
      inited: 'inited',
      request: 'request',
      updateAlert: 'updateAlert'
    }},
    env: 'desktop',
    version: '2.0.0',
    currentScriptInfo: {script_info_json},
    on: function(eventName, handler) {{
      if (eventName === 'request' && typeof handler === 'function') {{
        __requestHandler = handler;
      }}
    }},
    send: function(eventName, data) {{
      __lx_native_send(String(eventName), JSON.stringify(data || {{}}));
    }},
    request: function(url, options, callback) {{
      if (typeof options === 'function') {{
        callback = options;
        options = {{}};
      }}
      var reqId = __nextReqId++;
      if (typeof callback === 'function') {{
        __httpCbs[reqId] = callback;
      }}
      __lx_native_http(reqId, String(url), JSON.stringify(options || {{}}));
      return function abort() {{
        delete __httpCbs[reqId];
        __lx_native_http_abort(reqId);
      }};
    }},
    utils: {{
      crypto: {{
        md5: function(str) {{ return __lx_native_md5(String(str)); }},
        aesEncrypt: function(buf, mode, key, iv) {{
          return __lx_native_aes_encrypt(buf, String(mode || 'aes-128-ecb'), key || '', iv || '');
        }},
        randomBytes: function(size) {{ return __lx_native_random_bytes(Number(size) || 0); }},
        rsaEncrypt: function(buf, key) {{ return __lx_native_rsa_encrypt(buf, String(key || '')); }}
      }},
      buffer: {{
        from: function(input, encoding) {{
          return __lx_native_buf_from(input, encoding !== undefined ? String(encoding) : 'utf8');
        }},
        bufToString: function(buf, format) {{
          return __lx_native_buf_to_string(buf, format !== undefined ? String(format) : 'utf8');
        }}
      }},
      zlib: {{
        inflate: function(buf) {{
          return new Promise(function(resolve, reject) {{
            try {{ resolve(__lx_native_zlib_inflate(buf)); }} catch (e) {{ reject(e); }}
          }});
        }},
        deflate: function(buf) {{
          return new Promise(function(resolve, reject) {{
            try {{ resolve(__lx_native_zlib_deflate(buf)); }} catch (e) {{ reject(e); }}
          }});
        }}
      }}
    }}
  }};
}})();
"#
    );

    ctx.eval(Source::from_bytes(shim.as_bytes()))
        .map_err(|e| anyhow!("LX host shim init failed: {e}"))?;
    Ok(())
}

// ---------------------------------------------------------------------------
// Native JS bindings
// ---------------------------------------------------------------------------

fn arg_string(args: &[JsValue], idx: usize, ctx: &mut Context) -> JsResult<String> {
    let v = args.get_or_undefined(idx);
    Ok(v.to_string(ctx)?.to_std_string_escaped())
}

fn value_to_bytes(val: &JsValue, ctx: &mut Context) -> JsResult<Vec<u8>> {
    if let Some(obj) = val.as_object() {
        if let Ok(u8a) = JsUint8Array::from_object(obj.clone()) {
            let len = u8a.length(ctx)?;
            let mut out = Vec::with_capacity(len);
            for i in 0..len {
                let b = u8a.get(i, ctx)?.to_u32(ctx)? as u8;
                out.push(b);
            }
            return Ok(out);
        }
        // Fallback: array-like object with `.length`
        let len_val = obj.get(js_string!("length"), ctx)?;
        if len_val.is_number() {
            let len = len_val.to_u32(ctx)? as usize;
            let mut out = Vec::with_capacity(len);
            for i in 0..len {
                let b = obj.get(i, ctx)?.to_u32(ctx)? as u8;
                out.push(b);
            }
            return Ok(out);
        }
    }
    Ok(val.to_string(ctx)?.to_std_string_escaped().into_bytes())
}

fn bytes_to_uint8array(bytes: &[u8], ctx: &mut Context) -> JsResult<JsValue> {
    let arr = JsUint8Array::from_iter(bytes.iter().copied(), ctx)?;
    Ok(arr.into())
}

fn native_send(_this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let event = arg_string(args, 0, ctx)?;
    let data = arg_string(args, 1, ctx)?;
    if event == "inited" {
        match serde_json::from_str::<InitPayload>(&data) {
            Ok(payload) => with_host(|h| h.inited = Some(payload)),
            Err(e) => {
                log::warn!(target: "mono_lx_source", "invalid inited payload: {e}");
            }
        }
    } else if event == "updateAlert" {
        log::info!(target: "mono_lx_source", "updateAlert: {data}");
    }
    Ok(JsValue::undefined())
}

#[derive(Debug, Deserialize, Default)]
#[serde(default)]
struct HttpOptions {
    method: Option<String>,
    headers: Option<HashMap<String, serde_json::Value>>,
    body: Option<serde_json::Value>,
    form: Option<HashMap<String, serde_json::Value>>,
    timeout: Option<u64>,
}

fn native_http(_this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let req_id = args.get_or_undefined(0).to_number(ctx)? as u64;
    let url = arg_string(args, 1, ctx)?;
    let opts_json = arg_string(args, 2, ctx)?;
    let opts: HttpOptions = serde_json::from_str(&opts_json).unwrap_or_default();

    let (abort_tx, abort_rx) = oneshot::channel::<()>();
    let (tokio, client, tx) = with_host(|h| {
        h.http_aborts.insert(req_id, abort_tx);
        (h.tokio.clone(), h.http.clone(), h.tx.clone())
    });

    tokio.spawn(async move {
        let fut = execute_http(client, url, opts);
        let result = tokio::select! {
            res = fut => res,
            _ = abort_rx => Err("aborted".to_string()),
        };
        let _ = tx.send(WorkerMsg::HttpDone { req_id, result });
    });

    Ok(JsValue::undefined())
}

async fn execute_http(
    client: reqwest::Client,
    url: String,
    opts: HttpOptions,
) -> Result<HttpResponseData, String> {
    let method_str = opts.method.as_deref().unwrap_or("GET").to_ascii_uppercase();
    let method = reqwest::Method::from_bytes(method_str.as_bytes())
        .map_err(|e| format!("invalid method: {e}"))?;

    let mut req = client.request(method, &url);
    if let Some(ms) = opts.timeout
        && ms > 0
    {
        req = req.timeout(Duration::from_millis(ms.min(60_000)));
    }

    let mut has_content_type = false;
    if let Some(headers) = opts.headers {
        for (k, v) in headers {
            if k.eq_ignore_ascii_case("content-type") {
                has_content_type = true;
            }
            let val_str = match v {
                serde_json::Value::String(s) => s,
                serde_json::Value::Null => continue,
                other => other.to_string(),
            };
            req = req.header(&k, val_str);
        }
    }

    if let Some(body) = opts.body {
        match body {
            serde_json::Value::String(s) => {
                req = req.body(s);
            }
            serde_json::Value::Null => {}
            other => {
                if !has_content_type {
                    req = req.header("Content-Type", "application/json");
                }
                req = req.body(other.to_string());
            }
        }
    } else if let Some(form) = opts.form {
        let pairs: Vec<(String, String)> = form
            .into_iter()
            .map(|(k, v)| {
                let s = match v {
                    serde_json::Value::String(s) => s,
                    other => other.to_string(),
                };
                (k, s)
            })
            .collect();
        req = req.form(&pairs);
    }

    let mut resp = req.send().await.map_err(|e| {
        if e.is_timeout() {
            "timeout".to_string()
        } else {
            e.to_string()
        }
    })?;

    let status = resp.status();
    let mut headers = HashMap::new();
    for (k, v) in resp.headers() {
        if let Ok(s) = v.to_str() {
            headers.insert(k.as_str().to_ascii_lowercase(), s.to_string());
        }
    }

    let mut buf = Vec::new();
    while let Some(chunk) = resp.chunk().await.map_err(|e| e.to_string())? {
        let remaining = MAX_HTTP_BODY_BYTES.saturating_sub(buf.len());
        if remaining == 0 {
            break;
        }
        let take = chunk.len().min(remaining);
        buf.extend_from_slice(&chunk[..take]);
        if buf.len() >= MAX_HTTP_BODY_BYTES {
            break;
        }
    }

    let bytes = buf.len();
    let is_binary = headers
        .get("content-type")
        .is_some_and(|ct| ct.starts_with("audio/") || ct.starts_with("application/octet-stream"));
    let raw = if is_binary {
        String::new()
    } else {
        String::from_utf8_lossy(&buf).into_owned()
    };

    Ok(HttpResponseData {
        status_code: status.as_u16(),
        status_message: status.canonical_reason().unwrap_or("").to_string(),
        headers,
        bytes,
        raw,
    })
}

fn native_http_abort(_this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let req_id = args.get_or_undefined(0).to_number(ctx)? as u64;
    if let Some(abort) = with_host(|h| h.http_aborts.remove(&req_id)) {
        let _ = abort.send(());
    }
    Ok(JsValue::undefined())
}

fn native_set_timeout(_this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let timer_id = args.get_or_undefined(0).to_number(ctx)? as u64;
    let ms = args.get_or_undefined(1).to_number(ctx)?.max(0.0) as u64;

    let (abort_tx, abort_rx) = oneshot::channel::<()>();
    let (tokio, tx) = with_host(|h| {
        h.timer_aborts.insert(timer_id, abort_tx);
        (h.tokio.clone(), h.tx.clone())
    });

    tokio.spawn(async move {
        tokio::select! {
            _ = tokio::time::sleep(Duration::from_millis(ms)) => {
                let _ = tx.send(WorkerMsg::TimerFired { timer_id });
            }
            _ = abort_rx => {}
        }
    });

    Ok(JsValue::undefined())
}

fn native_clear_timeout(_this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let timer_id = args.get_or_undefined(0).to_number(ctx)? as u64;
    if let Some(abort) = with_host(|h| h.timer_aborts.remove(&timer_id)) {
        let _ = abort.send(());
    }
    Ok(JsValue::undefined())
}

fn native_resolve_done(_this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let call_id = args.get_or_undefined(0).to_number(ctx)? as u64;
    let ok = args.get_or_undefined(1).to_boolean();
    let payload = arg_string(args, 2, ctx)?;
    if let Some(tx) = with_host(|h| h.pending_resolves.remove(&call_id)) {
        let res = if ok {
            Ok(payload)
        } else {
            Err(anyhow!("{payload}"))
        };
        let _ = tx.send(res);
    }
    Ok(JsValue::undefined())
}

fn native_log(_this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let level = arg_string(args, 0, ctx)?;
    let msg = arg_string(args, 1, ctx)?;
    match level.as_str() {
        "error" => log::warn!(target: "mono_lx_source", "{msg}"),
        "warn" => log::warn!(target: "mono_lx_source", "{msg}"),
        "info" => log::info!(target: "mono_lx_source", "{msg}"),
        _ => log::debug!(target: "mono_lx_source", "{msg}"),
    }
    Ok(JsValue::undefined())
}

fn native_parse_url(_this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let input = arg_string(args, 0, ctx)?;
    let base = arg_string(args, 1, ctx)?;
    let parsed = if base.is_empty() {
        url::Url::parse(&input)
    } else {
        url::Url::parse(&base).and_then(|b| b.join(&input))
    }
    .map_err(|e| JsError::from_opaque(JsString::from(format!("Invalid URL: {e}")).into()))?;

    let protocol = format!("{}:", parsed.scheme());
    let hostname = parsed.host_str().unwrap_or("").to_string();
    let port = parsed.port().map(|p| p.to_string()).unwrap_or_default();
    let host = if port.is_empty() {
        hostname.clone()
    } else {
        format!("{hostname}:{port}")
    };
    let search = parsed.query().map(|q| format!("?{q}")).unwrap_or_default();
    let hash = parsed
        .fragment()
        .map(|f| format!("#{f}"))
        .unwrap_or_default();
    let origin = parsed.origin().ascii_serialization();

    let json = serde_json::json!({
        "href": parsed.as_str(),
        "protocol": protocol,
        "host": host,
        "hostname": hostname,
        "port": port,
        "pathname": parsed.path(),
        "search": search,
        "hash": hash,
        "origin": origin,
    })
    .to_string();
    Ok(JsValue::from(JsString::from(json)))
}

fn native_atob(_this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let s = arg_string(args, 0, ctx)?;
    let bytes = B64
        .decode(s.trim())
        .map_err(|e| JsError::from_opaque(JsString::from(e.to_string()).into()))?;
    let out: String = bytes.into_iter().map(|b| b as char).collect();
    Ok(JsValue::from(JsString::from(out)))
}

fn native_btoa(_this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let s = arg_string(args, 0, ctx)?;
    let bytes: Vec<u8> = s.chars().map(|c| c as u8).collect();
    Ok(JsValue::from(JsString::from(B64.encode(bytes))))
}

fn native_md5(_this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let s = arg_string(args, 0, ctx)?;
    Ok(JsValue::from(JsString::from(crypto::md5_hex(s.as_bytes()))))
}

fn native_aes_encrypt(_this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let data = value_to_bytes(args.get_or_undefined(0), ctx)?;
    let mode = arg_string(args, 1, ctx)?;
    let key = value_to_bytes(args.get_or_undefined(2), ctx)?;
    let iv = value_to_bytes(args.get_or_undefined(3), ctx)?;
    let out = crypto::aes_encrypt(&data, &mode, &key, &iv)
        .map_err(|e| JsError::from_opaque(JsString::from(e.to_string()).into()))?;
    bytes_to_uint8array(&out, ctx)
}

fn native_random_bytes(_this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let len = args.get_or_undefined(0).to_u32(ctx)? as usize;
    let out = crypto::random_bytes(len);
    bytes_to_uint8array(&out, ctx)
}

fn native_rsa_encrypt(_this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let data = value_to_bytes(args.get_or_undefined(0), ctx)?;
    let key = arg_string(args, 1, ctx)?;
    let out = crypto::rsa_encrypt(&data, &key)
        .map_err(|e| JsError::from_opaque(JsString::from(e.to_string()).into()))?;
    bytes_to_uint8array(&out, ctx)
}

fn native_buf_from(_this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let input = args.get_or_undefined(0);
    let encoding = arg_string(args, 1, ctx)?;
    let bytes = if input.is_string() {
        let s = input.to_string(ctx)?.to_std_string_escaped();
        crypto::buffer_from_str(&s, &encoding)
            .map_err(|e| JsError::from_opaque(JsString::from(e.to_string()).into()))?
    } else {
        value_to_bytes(input, ctx)?
    };
    bytes_to_uint8array(&bytes, ctx)
}

fn native_buf_to_string(_this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let bytes = value_to_bytes(args.get_or_undefined(0), ctx)?;
    let format = arg_string(args, 1, ctx)?;
    let out = crypto::buffer_to_string(&bytes, &format)
        .map_err(|e| JsError::from_opaque(JsString::from(e.to_string()).into()))?;
    Ok(JsValue::from(JsString::from(out)))
}

fn native_zlib_inflate(_this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let bytes = value_to_bytes(args.get_or_undefined(0), ctx)?;
    let out = crypto::zlib_inflate(&bytes)
        .map_err(|e| JsError::from_opaque(JsString::from(e.to_string()).into()))?;
    bytes_to_uint8array(&out, ctx)
}

fn native_zlib_deflate(_this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let bytes = value_to_bytes(args.get_or_undefined(0), ctx)?;
    let out = crypto::zlib_deflate(&bytes)
        .map_err(|e| JsError::from_opaque(JsString::from(e.to_string()).into()))?;
    bytes_to_uint8array(&out, ctx)
}
