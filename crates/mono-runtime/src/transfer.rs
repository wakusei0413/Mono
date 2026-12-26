//! Hands a signed-in account to Mono on another device as a QR code.
//!
//! The payload is the session itself, so it must never be logged or stored:
//! whoever reads it is signed in.

use mono_core::ProviderId;

const PREFIX: &str = "mono-account:1:";

/// Platforms the mobile app can take over: it offers the same ones.
pub fn is_supported(id: ProviderId) -> bool {
    crate::online::platforms().contains(&id)
}

pub fn encode(id: ProviderId, session: &str) -> String {
    format!("{PREFIX}{}:{session}", id.key())
}

/// The platform and its session, `None` when the text is not a Mono account.
pub fn decode(payload: &str) -> Option<(ProviderId, &str)> {
    let (key, session) = payload.trim().strip_prefix(PREFIX)?.split_once(':')?;
    let id = ProviderId::from_key(key).filter(|id| is_supported(*id))?;
    (!session.is_empty()).then_some((id, session))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip() {
        let session = r#"{"MUSIC_U":"a:b"}"#;
        let payload = encode(ProviderId::from_static("netease"), session);
        assert_eq!(
            decode(&payload),
            Some((ProviderId::from_static("netease"), session))
        );
        let payload = encode(ProviderId::from_static("bilibili"), session);
        assert_eq!(
            decode(&payload),
            Some((ProviderId::from_static("bilibili"), session))
        );
    }

    #[test]
    fn foreign_codes_are_rejected() {
        for text in [
            "https://music.163.com/login?codekey=x",
            "mono-account:1:netease:",
            "mono-account:1:nothing:{}",
            "mono-account:1:spotify:{}",
            "mono-account:2:netease:{}",
        ] {
            assert_eq!(decode(text), None, "{text}");
        }
    }
}
