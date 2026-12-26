//! Sign-in. Network calls run on a fresh provider client; only a verified
//! session replaces the current account (`AppState::verify_login`).

use std::sync::Arc;
use std::time::Duration;

use mono_core::{
    Credentials, LoginChallenge, LoginMethod, LoginStatus, MusicProvider, ProviderId, QrImage,
    QrVariant,
};
use mono_runtime::state::{AppState, Events};
use mono_runtime::{online, runtime, transfer};

use crate::pages::provider_of;
use crate::{Message, MonoCore, Session, UserItem};

const QR_POLL: Duration = Duration::from_secs(2);

#[derive(Debug, Clone, PartialEq, uniffi::Enum)]
pub enum LoginState {
    /// Nothing in progress; the form can be edited.
    Idle,
    SendingCode,
    CodeSent,
    /// Checking the credentials or the new session.
    Verifying,
    LoadingQr,
    Qr {
        code: QrCode,
        /// The code was scanned and waits for a confirmation in the other app.
        scanned: bool,
    },
    QrExpired,
    Failed {
        error: String,
        /// The platform's page the user must complete before trying again.
        verify_url: Option<String>,
    },
    Done,
}

/// A square QR matrix, row by row; `true` is dark.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct QrCode {
    pub width: u32,
    pub modules: Vec<bool>,
}

impl QrCode {
    fn encode(text: &str) -> Option<Self> {
        let code = qrcode::QrCode::new(text.as_bytes()).ok()?;
        Some(Self {
            width: code.width() as u32,
            modules: code
                .into_colors()
                .into_iter()
                .map(|c| c == qrcode::Color::Dark)
                .collect(),
        })
    }
}

/// The sign-in attempt of a [`Session`].
#[derive(Default)]
pub(crate) struct Login {
    client: Option<Arc<dyn MusicProvider>>,
    /// Bumped by every new attempt, so late answers of older ones are ignored.
    attempt: u64,
    pub state: Option<LoginState>,
}

impl Session {
    pub(crate) fn set_login(&mut self, state: LoginState) {
        if self.login.state.as_ref() != Some(&state) {
            self.listener.on_login(state.clone());
            self.login.state = Some(state);
        }
    }

    fn new_attempt(&mut self, pid: ProviderId) -> Option<(u64, Arc<dyn MusicProvider>)> {
        self.login.attempt += 1;
        if self.login.client.as_ref().is_none_or(|c| c.id() != pid) {
            self.login.client = AppState::new_client(pid);
        }
        Some((self.login.attempt, self.login.client.clone()?))
    }

    fn verify(&mut self, client: Arc<dyn MusicProvider>, cx: &mut Events) {
        self.login.client = None;
        self.set_login(LoginState::Verifying);
        self.verifying = Some(client.clone());
        self.app.verify_login(client.id(), client, None, cx);
    }
}

/// Run `job` on the core thread if `attempt` is still the current one.
fn reply(
    tx: &std::sync::mpsc::Sender<Message>,
    attempt: u64,
    job: impl FnOnce(&mut Session, &mut Events) + Send + 'static,
) -> bool {
    tx.send(Message::Run(Box::new(move |s, cx| {
        if s.login.attempt == attempt {
            job(s, cx);
        }
    })))
    .is_ok()
}

#[uniffi::export]
impl MonoCore {
    /// Forget the running attempt (the sign-in page was opened, closed or switched).
    pub fn reset_login(&self) {
        self.run(|s, _| {
            s.login.attempt += 1;
            s.set_login(LoginState::Idle);
        });
    }

    pub fn send_login_code(&self, provider: String, phone: String, country_code: String) {
        self.run(move |s, _| {
            let Some((attempt, client)) = s.new_attempt(provider_of(&provider)) else {
                return;
            };
            s.set_login(LoginState::SendingCode);
            let tx = s.tx.clone();
            runtime::handle().spawn(async move {
                let result = client
                    .login_send_code(phone.trim(), &calling_code(&country_code))
                    .await;
                reply(&tx, attempt, move |s, _| {
                    s.set_login(match result {
                        Ok(()) => LoginState::CodeSent,
                        Err(e) => failed(client.as_ref(), e.to_string()),
                    })
                });
            });
        });
    }

    pub fn login_with_code(
        &self,
        provider: String,
        phone: String,
        code: String,
        country_code: String,
    ) {
        self.login_with(
            provider,
            Credentials::SmsCode {
                phone: phone.trim().to_string(),
                code: code.trim().to_string(),
                country_code: calling_code(&country_code),
            },
        );
    }

    pub fn login_with_password(
        &self,
        provider: String,
        account: String,
        password: String,
        country_code: String,
    ) {
        self.login_with(
            provider,
            Credentials::Password {
                account: account.trim().to_string(),
                password,
                country_code: calling_code(&country_code),
            },
        );
    }

    /// Show a QR code and wait until it is confirmed in the platform's app.
    pub fn login_with_qr(&self, provider: String) {
        self.run(move |s, _| {
            let Some((attempt, client)) = s.new_attempt(provider_of(&provider)) else {
                return;
            };
            s.set_login(LoginState::LoadingQr);
            let tx = s.tx.clone();
            runtime::handle().spawn(async move {
                let failed = |error: String| {
                    let state = failed(client.as_ref(), error);
                    reply(&tx, attempt, |s, _| s.set_login(state));
                };
                let challenge = match client.login_start(LoginMethod::Qr(QrVariant::App)).await {
                    Ok(challenge) => challenge,
                    Err(e) => return failed(e.to_string()),
                };
                let code = match &challenge {
                    LoginChallenge::Qr {
                        image: QrImage::Text(text),
                        ..
                    } => QrCode::encode(text),
                    _ => None,
                };
                let Some(code) = code else {
                    return failed("unsupported QR code".into());
                };
                let mut scanned = false;
                loop {
                    let shown = LoginState::Qr {
                        code: code.clone(),
                        scanned,
                    };
                    // A new attempt or a closed page ends the polling.
                    let (alive_tx, alive_rx) = tokio::sync::oneshot::channel();
                    reply(&tx, attempt, move |s, _| {
                        s.set_login(shown);
                        let _ = alive_tx.send(());
                    });
                    if alive_rx.await.is_err() {
                        return;
                    }
                    tokio::time::sleep(QR_POLL).await;
                    match client.login_poll(&challenge).await {
                        // Network errors are common while the phone switches apps.
                        Ok(LoginStatus::Waiting) | Err(_) => {}
                        Ok(LoginStatus::Scanned { .. }) => scanned = true,
                        Ok(LoginStatus::Confirmed) => {
                            reply(&tx, attempt, |s, cx| s.verify(client, cx));
                            return;
                        }
                        Ok(LoginStatus::Expired) => {
                            reply(&tx, attempt, |s, _| s.set_login(LoginState::QrExpired));
                            return;
                        }
                        Ok(LoginStatus::Failed(e)) => return failed(e),
                    }
                }
            });
        });
    }

    /// Take over the account in a code shown by Mono on a computer. Returns
    /// `false` when the scanned text is something else.
    pub fn import_account(&self, payload: String) -> bool {
        let Some((pid, session)) = transfer::decode(&payload) else {
            return false;
        };
        let session = session.to_string();
        self.run(move |s, cx| {
            // Always a fresh client: nothing of an earlier attempt may stay.
            s.login.client = None;
            online::adopt_device(pid, &session);
            let Some((_, client)) = s.new_attempt(pid) else {
                return;
            };
            client.import_session(&session);
            s.verify(client, cx);
        });
        true
    }

    /// Sign the account of a platform out and forget its session.
    pub fn logout(&self, provider: String) {
        self.run(move |s, cx| {
            let pid = provider_of(&provider);
            let user = s.app.account(pid).and_then(|a| a.user.clone());
            if let Some(user) = user {
                s.app.remove_profile(pid, &user.id, cx);
            }
        });
    }
}

impl MonoCore {
    fn login_with(&self, provider: String, credentials: Credentials) {
        self.run(move |s, _| {
            let Some((attempt, client)) = s.new_attempt(provider_of(&provider)) else {
                return;
            };
            s.set_login(LoginState::Verifying);
            let tx = s.tx.clone();
            runtime::handle().spawn(async move {
                let result = client.login_with(&credentials).await;
                reply(&tx, attempt, move |s, cx| match result {
                    Ok(()) => s.verify(client, cx),
                    Err(e) => s.set_login(failed(client.as_ref(), e.to_string())),
                });
            });
        });
    }
}

pub(crate) fn failed(client: &dyn MusicProvider, error: String) -> LoginState {
    LoginState::Failed {
        error,
        verify_url: client.take_verification_url(),
    }
}

/// `+86` / ` 86 ` -> `86`; empty means mainland China.
fn calling_code(raw: &str) -> String {
    let digits: String = raw.chars().filter(char::is_ascii_digit).collect();
    if digits.is_empty() {
        "86".into()
    } else {
        digits
    }
}

impl UserItem {
    pub(crate) fn of(app: &AppState, pid: ProviderId) -> Option<Self> {
        let user = app.account(pid)?.user.as_ref()?;
        Some(Self {
            nickname: user.nickname.clone(),
            avatar_url: user.avatar_url.clone(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn calling_codes_are_normalized() {
        assert_eq!(calling_code("+852 "), "852");
        assert_eq!(calling_code(""), "86");
    }

    #[test]
    fn qr_matrix_is_square() {
        let qr = QrCode::encode("https://music.163.com/login?codekey=x").unwrap();
        assert_eq!(qr.modules.len() as u32, qr.width * qr.width);
        assert!(qr.modules[0], "finder pattern starts in the corner");
    }
}
