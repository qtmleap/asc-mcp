//! Short-lived, single-use confirmation tokens bound to a previewed change.
//! A token proves that this exact change was previewed, not that a person
//! approved it. The key lives only in this process, so a restart invalidates
//! outstanding tokens.
use anyhow::{Result, anyhow, ensure};
use hmac::{Hmac, Mac};
use rand::RngCore;
use sha2::Sha256;
use std::{
    collections::HashMap,
    sync::{Mutex, OnceLock},
    time::{SystemTime, UNIX_EPOCH},
};

pub const TTL_SECONDS: u64 = 900;
const HEAD: usize = 48;

/// `head` is the token's expiry and nonce, both hex.
fn mac(head: &str, change: &str) -> Result<Hmac<Sha256>> {
    static KEY: OnceLock<[u8; 32]> = OnceLock::new();
    let key = KEY.get_or_init(|| {
        let mut key = [0; 32];
        rand::rngs::OsRng.fill_bytes(&mut key);
        key
    });
    let mut mac = Hmac::<Sha256>::new_from_slice(key)
        .map_err(|_| anyhow!("unable to initialize confirmation tokens"))?;
    mac.update(head.as_bytes());
    mac.update(change.as_bytes());
    Ok(mac)
}
pub fn now() -> Result<u64> {
    Ok(SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs())
}
pub fn issue(change: &str, now: u64) -> Result<String> {
    let expiry = now + TTL_SECONDS;
    // The nonce keeps two identical previews in one second from sharing a token.
    let mut nonce = [0; 16];
    rand::rngs::OsRng.fill_bytes(&mut nonce);
    let head = format!("{expiry:016x}{}", hex::encode(nonce));
    let tag = mac(&head, change)?.finalize().into_bytes();
    Ok(format!("{head}{}", hex::encode(tag)))
}
/// Verifies and consumes `token`; a second use fails.
pub fn consume(token: &str, change: &str, now: u64) -> Result<()> {
    static USED: OnceLock<Mutex<HashMap<String, u64>>> = OnceLock::new();
    const STALE: &str =
        "confirmation_token does not match this change or the current prices; run a new dry run";
    ensure!(
        token.len() == HEAD + 64
            && token
                .bytes()
                .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')),
        "{STALE}"
    );
    let expiry = u64::from_str_radix(&token[..16], 16)?;
    let tag = hex::decode(&token[HEAD..])?;
    mac(&token[..HEAD], change)?
        .verify_slice(&tag)
        .map_err(|_| anyhow!("{STALE}"))?;
    ensure!(
        now < expiry,
        "confirmation_token has expired; run a new dry run"
    );
    let mut used = USED
        .get_or_init(Default::default)
        .lock()
        .map_err(|_| anyhow!("confirmation token state unavailable"))?;
    used.retain(|_, expiry| *expiry > now);
    ensure!(
        used.insert(token.to_owned(), expiry).is_none(),
        "confirmation_token was already used; run a new dry run"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn tokens_are_bound_expiring_and_single_use() {
        let token = issue("change", 1000).unwrap();
        assert_ne!(token, issue("change", 1000).unwrap());
        assert!(consume(&token, "other", 1001).is_err());
        let late = consume(&token, "change", 1000 + TTL_SECONDS).unwrap_err();
        assert!(late.to_string().contains("expired"));
        consume(&token, "change", 1001).unwrap();
        let again = consume(&token, "change", 1002).unwrap_err();
        assert!(again.to_string().contains("already used"));
        assert!(consume("", "change", 1).is_err());
        assert!(consume(&"é".repeat(56), "change", 1).is_err());
    }
}
