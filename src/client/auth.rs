//! ES256 API key authentication (Team and Individual keys) and client
//! construction from server configuration. Key material, key IDs and issuer
//! IDs never leave this module except inside the signed `Authorization` header
//! and as local redaction inputs. Local storage sees only a one-way hash.
use super::{ApiClient, is_loopback, profiles};
use anyhow::{Result, anyhow, bail};
use jsonwebtoken::{Algorithm, EncodingKey, Header};
use reqwest::Url;
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::{
    env, fs,
    sync::{Arc, Mutex},
    time::{SystemTime, UNIX_EPOCH},
};

/// Kind of App Store Connect API key; decides the JWT claims.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum KeyType {
    /// Claims carry the issuer ID (`iss`).
    Team,
    /// Claims carry `sub: "user"` and no issuer.
    Individual,
}
impl KeyType {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Team => "team",
            Self::Individual => "individual",
        }
    }
}
pub(super) enum Auth {
    Key {
        /// `None` for Individual keys.
        issuer: Option<String>,
        key_id: String,
        key: EncodingKey,
        cached: Mutex<Option<(String, u64)>>,
    },
    Offline,
}
#[derive(Serialize)]
struct Claims<'a> {
    #[serde(skip_serializing_if = "Option::is_none")]
    iss: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    sub: Option<&'static str>,
    iat: u64,
    exp: u64,
    aud: &'static str,
}
fn now() -> Result<u64> {
    Ok(SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs())
}
impl Auth {
    fn token(&self) -> Result<String> {
        let Self::Key {
            issuer,
            key_id,
            key,
            cached,
        } = self
        else {
            return Ok("offline-test-token".into());
        };
        let time = now()?;
        let mut state = cached
            .lock()
            .map_err(|_| anyhow!("JWT cache unavailable"))?;
        if let Some((token, exp)) = &*state
            && *exp > time + 120
        {
            return Ok(token.clone());
        }
        let exp = time + 900;
        let mut header = Header::new(Algorithm::ES256);
        header.kid = Some(key_id.clone());
        let claims = Claims {
            iss: issuer.as_deref(),
            sub: issuer.is_none().then_some("user"),
            iat: time,
            exp,
            aud: "appstoreconnect-v1",
        };
        let token = jsonwebtoken::encode(&header, &claims, key)
            .map_err(|_| anyhow!("unable to sign ES256 JWT"))?;
        *state = Some((token.clone(), exp));
        Ok(token)
    }
}
impl ApiClient {
    /// Client configured by the environment: either one key from `ASC_*`
    /// variables or one explicitly selected named profile. `None` when no
    /// public API credential is configured.
    pub fn from_env() -> Result<Option<Self>> {
        Self::from_lookup(|key| env::var(key).ok())
    }
    /// [`Self::from_env`] with the variables supplied by `get`, so profile
    /// selection can be exercised without touching the process environment.
    pub fn from_lookup(get: impl Fn(&str) -> Option<String>) -> Result<Option<Self>> {
        let Some(selected) = profiles::resolve(get)? else {
            return Ok(None);
        };
        let pem = zeroize::Zeroizing::new(
            fs::read(&selected.key_path).map_err(|_| anyhow!("unable to read API private key"))?,
        );
        let mut client = match &selected.issuer {
            Some(issuer) => Self::with_key(issuer, &selected.key_id, &pem),
            None => Self::with_individual_key(&selected.key_id, &pem),
        }?;
        client.profile = selected.profile.map(Into::into);
        Ok(Some(client))
    }
    /// Team key client.
    pub fn with_key(issuer: &str, key_id: &str, pem: &[u8]) -> Result<Self> {
        Self::keyed(Some(issuer), key_id, pem)
    }
    /// Individual key client; Apple expects `sub: "user"` instead of an issuer.
    pub fn with_individual_key(key_id: &str, pem: &[u8]) -> Result<Self> {
        Self::keyed(None, key_id, pem)
    }
    fn keyed(issuer: Option<&str>, key_id: &str, pem: &[u8]) -> Result<Self> {
        let key =
            EncodingKey::from_ec_pem(pem).map_err(|_| anyhow!("invalid ES256 API private key"))?;
        Self::from_auth(
            Url::parse("https://api.appstoreconnect.apple.com")?,
            Url::parse("https://appstoreconnect.apple.com")?,
            Auth::Key {
                issuer: issuer.map(Into::into),
                key_id: key_id.into(),
                key,
                cached: Mutex::new(None),
            },
        )
    }
    pub(super) fn from_auth(origin: Url, notary_origin: Url, auth: Auth) -> Result<Self> {
        Ok(Self {
            http: Self::http()?,
            origin,
            notary_origin,
            s3_endpoint: None,
            notary_file_policy: None,
            profile: None,
            review_history_db: None,
            allowed_apps: None,
            auth: Arc::new(auth),
        })
    }
    /// Offline-test-only: keep real key signing but send every request to a
    /// loopback server. Neither the CLI nor MCP arguments expose this.
    pub fn with_loopback_endpoint(mut self, endpoint: &str) -> Result<Self> {
        let origin = Url::parse(endpoint)?;
        if !is_loopback(&origin) {
            bail!("test endpoint must be loopback")
        }
        self.notary_origin = origin.clone();
        self.s3_endpoint = Some(origin.clone());
        self.origin = origin;
        Ok(self)
    }
    pub fn token(&self) -> Result<String> {
        self.auth.token()
    }
    /// Name of the explicitly selected server profile, if profiles are in use.
    pub fn profile_name(&self) -> Option<&str> {
        self.profile.as_deref()
    }
    /// `None` for the credential-less offline test client.
    pub fn key_type(&self) -> Option<KeyType> {
        match &*self.auth {
            Auth::Key { issuer: None, .. } => Some(KeyType::Individual),
            Auth::Key { .. } => Some(KeyType::Team),
            Auth::Offline => None,
        }
    }
    /// Names the owner of the local customer review history: 64 lowercase hex
    /// characters that reveal neither ID and never depend on the private key.
    pub fn review_history_fingerprint(&self) -> String {
        let (kind, identity) = match &*self.auth {
            Auth::Key {
                issuer: Some(issuer),
                key_id,
                ..
            } => ("team", format!("{issuer}\0{key_id}")),
            Auth::Key {
                issuer: None,
                key_id,
                ..
            } => ("individual", key_id.clone()),
            Auth::Offline => ("offline", self.origin().as_str().to_owned()),
        };
        hex::encode(Sha256::digest(format!(
            "asc-mcp:review-history:v1\0{kind}\0{identity}"
        )))
    }
    /// Key and issuer IDs, only for scrubbing Apple error text.
    pub(super) fn identifiers(&self) -> Vec<String> {
        let Auth::Key { issuer, key_id, .. } = &*self.auth else {
            return Vec::new();
        };
        // Real IDs are 10 (key) and 36 (issuer) characters; skipping short
        // values keeps placeholders from redacting ordinary words.
        issuer
            .iter()
            .chain([key_id])
            .filter(|value| value.len() >= 8)
            .cloned()
            .collect()
    }
}

#[cfg(test)]
#[path = "auth_tests.rs"]
mod tests;
