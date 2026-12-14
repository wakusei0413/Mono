//! One local listener per profile. The lock outlives all playback state.
use crate::Command;
use anyhow::{Context, Result, ensure};
use mono_core::storage::data_dir;
use serde_json::{Value, json};
use std::{
    fs::{self, File},
    sync::mpsc,
    time::Duration,
};
#[cfg(windows)]
use tokio::net::windows::named_pipe::{ClientOptions, ServerOptions};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    sync::oneshot,
    time::timeout,
};

pub struct Request(pub Command, pub oneshot::Sender<Result<Value>>);
pub struct Host {
    ack: mpsc::Receiver<()>,
    pub handoff: std::cell::RefCell<Option<crate::Handoff>>,
    pub requests: mpsc::Receiver<Request>,
    _runtime: tokio::runtime::Runtime,
    _guard: File,
}

#[cfg(windows)]
fn endpoint(id: u128) -> String {
    format!(r"\\.\pipe\mono-{id:032x}")
}
#[cfg(unix)]
fn endpoint(_: u128) -> std::path::PathBuf {
    data_dir().join("control.sock")
}

impl Host {
    pub(crate) fn acknowledged(&self) -> bool {
        self.ack.recv_timeout(Duration::from_secs(3)).is_ok()
    }
    pub(crate) fn wait_shutdown(&self) {
        let _ = self.requests.recv_timeout(Duration::from_millis(150));
    }
    pub fn start() -> Result<Self> {
        let err = match Self::start_mode(false) {
            Ok(host) => return Ok(host),
            Err(e) => e,
        };
        if err.downcast_ref::<std::fs::TryLockError>().is_none() {
            return Err(err);
        }
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        let mut response = rt.block_on(timeout_request())?;
        ensure!(
            response["ok"] == true,
            "another desktop instance owns this profile"
        );
        let state: crate::Handoff = serde_json::from_value(response["data"].take())?;
        for _ in 0..100 {
            std::thread::sleep(Duration::from_millis(40));
            if let Ok(host) = Self::start_mode(false) {
                host.handoff.replace(Some(state));
                return Ok(host);
            }
        }
        Err(err)
    }
    pub(crate) fn start_mode(headless: bool) -> Result<Self> {
        let (confirm, ack) = mpsc::channel();
        let guard = File::options()
            .create(true)
            .truncate(false)
            .write(true)
            .open(data_dir().join("runtime.lock"))?;
        guard
            .try_lock()
            .context("Mono is already running for this profile")?;
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()?;
        let enter = runtime.enter();
        let id = rand::random::<u128>();
        let path = endpoint(id);
        #[cfg(windows)]
        let mut listener = ServerOptions::new()
            .first_pipe_instance(true)
            .reject_remote_clients(true)
            .create(&path)?;
        #[cfg(unix)]
        let listener = {
            use std::os::unix::fs::{FileTypeExt, PermissionsExt};
            if fs::symlink_metadata(&path).is_ok_and(|m| m.file_type().is_socket()) {
                fs::remove_file(&path)?;
            }
            let l = tokio::net::UnixListener::bind(&path)?;
            fs::set_permissions(&path, fs::Permissions::from_mode(0o600))?;
            l
        };
        let (tx, requests) = mpsc::sync_channel(8);
        runtime.spawn(async move {
            loop {
                #[cfg(windows)]
                let stream = {
                    if listener.connect().await.is_err() {
                        break;
                    }
                    let Ok(next) = ServerOptions::new()
                        .reject_remote_clients(true)
                        .create(&path)
                    else {
                        break;
                    };
                    std::mem::replace(&mut listener, next)
                };
                #[cfg(unix)]
                let Ok((stream, _)) = listener.accept().await else {
                    break;
                };
                let tx = tx.clone();
                let confirm = confirm.clone();
                tokio::spawn(async move {
                    let _ = timeout(
                        Duration::from_secs(25),
                        handle(stream, tx, headless, confirm),
                    )
                    .await;
                });
            }
        });
        drop(enter);
        #[cfg(windows)]
        fs::write(data_dir().join("control.id"), id.to_string())?;
        Ok(Self {
            ack,
            handoff: Default::default(),
            requests,
            _runtime: runtime,
            _guard: guard,
        })
    }
}

async fn handle(
    mut stream: impl AsyncReadExt + AsyncWriteExt + Unpin,
    tx: mpsc::SyncSender<Request>,
    headless: bool,
    confirm: mpsc::Sender<()>,
) -> Result<()> {
    let mut takeover = false;
    let result: Result<Value> = async {
        let n = stream.read_u32().await? as usize;
        ensure!(n <= 256 * 1024, "request too large");
        let mut buf = vec![0; n];
        stream.read_exact(&mut buf).await?;
        let cmd: Command = serde_json::from_slice(&buf)?;
        cmd.validate()?;
        takeover = matches!(cmd, Command::Takeover) && headless;
        let cmd = match cmd {
            Command::History | Command::Library(_) => {
                return tokio::task::spawn_blocking(move || {
                    let db = mono_core::Database::shared();
                    let tracks = if let Command::Library(query) = cmd {
                        let q = query.to_lowercase();
                        db.local_load_tracks()
                            .into_iter()
                            .map(|row| row.track)
                            .filter(|t| {
                                format!("{} {} {}", t.name, t.artist_names(), t.album.name)
                                    .to_lowercase()
                                    .contains(&q)
                            })
                            .take(100)
                            .collect()
                    } else {
                        db.list_play_history(100)
                    };
                    Ok(json!({"tracks":tracks}))
                })
                .await?;
            }
            other => other,
        };
        let (reply, rx) = oneshot::channel();
        tx.try_send(Request(cmd, reply))
            .map_err(|_| anyhow::anyhow!("player busy"))?;
        rx.await?
    }
    .await;
    let response = match result {
        Ok(data) => json!({"ok":true,"data":data}),
        Err(e) => json!({"ok":false,"error":e.to_string()}),
    };
    let bytes = serde_json::to_vec(&response)?;
    stream.write_u32(bytes.len() as u32).await?;
    stream.write_all(&bytes).await?;
    // Keep the Windows pipe alive until the client has consumed the reply.
    if stream.read_u8().await.is_ok() && takeover && response["ok"] == true {
        let _ = confirm.send(());
    }
    Ok(())
}

async fn timeout_request() -> Result<Value> {
    timeout(Duration::from_secs(4), send(Command::Takeover)).await?
}

pub async fn send(cmd: Command) -> Result<Value> {
    timeout(Duration::from_secs(26), async {
        #[cfg(windows)]
        let mut stream = loop {
            let id = fs::read_to_string(data_dir().join("control.id"))?.parse()?;
            match ClientOptions::new().open(endpoint(id)) {
                Ok(s) => break s,
                Err(e) if e.raw_os_error() == Some(231) => {
                    tokio::time::sleep(Duration::from_millis(20)).await
                }
                Err(e) => return Err(e.into()),
            }
        };
        #[cfg(unix)]
        let mut stream = tokio::net::UnixStream::connect(endpoint(0)).await?;
        let bytes = serde_json::to_vec(&cmd)?;
        ensure!(bytes.len() <= 256 * 1024, "request too large");
        stream.write_u32(bytes.len() as u32).await?;
        stream.write_all(&bytes).await?;
        let n = stream.read_u32().await? as usize;
        ensure!(n <= 32 * 1024 * 1024, "response too large");
        let mut buf = vec![0; n];
        stream.read_exact(&mut buf).await?;
        let response: Value = serde_json::from_slice(&buf)?;
        if matches!(cmd, Command::Takeover) && response["ok"] == true {
            serde_json::from_value::<crate::Handoff>(response["data"].clone())?;
        }
        stream.write_u8(1).await?;
        Ok(response)
    })
    .await
    .context("control timeout")?
}
