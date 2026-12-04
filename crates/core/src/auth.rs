use anyhow::{bail, Result};
use md5::{Digest, Md5};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Session {
    pub name: String,
    pub uuid: String,
    pub access_token: String,
    pub user_type: String,
}

/// Точка розширення: пізніше сюди додається вхід через Microsoft.
pub trait AuthProvider {
    fn session(&self) -> Result<Session>;
}

pub struct OfflineAuth {
    nick: String,
}

/// Нік: 3–16 символів `[A-Za-z0-9_]`.
pub fn validate_nick(nick: &str) -> bool {
    (3..=16).contains(&nick.len())
        && nick.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// UUID v3 від MD5("OfflinePlayer:" + нік) — так само, як офлайн-сервер.
pub fn offline_uuid(nick: &str) -> String {
    let mut b: [u8; 16] = Md5::digest(format!("OfflinePlayer:{nick}").as_bytes()).into();
    b[6] = (b[6] & 0x0f) | 0x30;
    b[8] = (b[8] & 0x3f) | 0x80;
    let h: String = b.iter().map(|x| format!("{x:02x}")).collect();
    format!("{}-{}-{}-{}-{}", &h[0..8], &h[8..12], &h[12..16], &h[16..20], &h[20..32])
}

impl OfflineAuth {
    pub fn new(nick: impl Into<String>) -> Result<Self> {
        let nick = nick.into();
        if !validate_nick(&nick) {
            bail!("нік має бути 3–16 символів: літери, цифри, '_'");
        }
        Ok(Self { nick })
    }
}

impl AuthProvider for OfflineAuth {
    fn session(&self) -> Result<Session> {
        Ok(Session {
            name: self.nick.clone(),
            uuid: offline_uuid(&self.nick),
            access_token: "0".into(),
            user_type: "legacy".into(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uuid_matches_reference() {
        // Еталон пораховано незалежною реалізацією (Python, алгоритм Java nameUUIDFromBytes).
        assert_eq!(offline_uuid("Notch"), "b50ad385-829d-3141-a216-7e7d7539ba7f");
    }

    #[test]
    fn nick_rules() {
        assert!(validate_nick("Abc"));
        assert!(validate_nick("A_1234567890123b"));
        assert!(!validate_nick("ab"));
        assert!(!validate_nick("A_12345678901234b"));
        assert!(!validate_nick("Ігор"));
        assert!(!validate_nick("a b"));
    }

    #[test]
    fn offline_session() {
        let s = OfflineAuth::new("Test").unwrap().session().unwrap();
        assert_eq!(s.access_token, "0");
        assert_eq!(s.user_type, "legacy");
        assert!(OfflineAuth::new("x").is_err());
    }
}
