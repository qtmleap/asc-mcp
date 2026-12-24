//! Streaming output classifier. Subprocess output is matched chunk by chunk
//! against fixed signatures and dropped: only the resulting flags and the
//! Fastlane version leave this file. Scanning the stream, not a capped copy,
//! means a late error is still seen after a long log.
use super::error::ErrorCode;
use zeroize::Zeroizing;

pub type Version = (u32, u32, u32);

/// Bytes kept between chunks; longer than any signature or version line.
const OVERLAP: usize = 256;

const PASSWORD: u8 = 1;
const GIT: u8 = 1 << 1;
const MISSING: u8 = 1 << 2;
const IMPORT: u8 = 1 << 3;
const KEYCHAIN: u8 = 1 << 4;
const CONFIGURATION: u8 = 1 << 5;

/// Text printed by Fastlane 2.243.0 or by `security`, which Fastlane relays.
const SIGNATURES: &[(u8, &str)] = &[
    (PASSWORD, "Invalid password passed via 'MATCH_PASSWORD'"),
    (PASSWORD, "Couldn't decrypt the repo"),
    (
        PASSWORD,
        "Neither the MATCH_PASSWORD environment variable nor",
    ),
    (PASSWORD, "Try setting the MATCH_PASSWORD"),
    (GIT, "Error cloning certificates repo"),
    (GIT, "Error cloning repo"),
    (MISSING, "No code signing identity found and cannot create"),
    (MISSING, "No matching provisioning profiles found"),
    (MISSING, "No certificate or key found for certificate_id"),
    (MISSING, "is not valid, please check end date and renew it"),
    (IMPORT, "Security::Error"),
    (IMPORT, "Unable to import"),
    (IMPORT, "User interaction is not allowed"),
    (IMPORT, "Could not import"),
    (KEYCHAIN, "Could not locate the provided keychain"),
    (KEYCHAIN, "Could not configure imported keychain item"),
    (KEYCHAIN, "SecKeychainItemSetAccessWithPassword"),
    (
        KEYCHAIN,
        "The user name or passphrase you entered is not correct",
    ),
    (CONFIGURATION, "Syntax error in your configuration file"),
    (CONFIGURATION, "Error while parsing config file"),
    (CONFIGURATION, "Could not find option"),
    (CONFIGURATION, "No value found for"),
    (CONFIGURATION, "Unsupported storage_mode"),
    (CONFIGURATION, "Unsupported platform"),
    (CONFIGURATION, "Unsupported environment"),
    (CONFIGURATION, "invalid option:"),
];

/// Any other `SecKeychain…` failure is an import failure. This one only means
/// that the partition list was not set, after a successful import.
const KEYCHAIN_API: &[u8] = b"SecKeychain";
const PARTITION_SUFFIX: &[u8] = b"ItemSetAccessWithPassword";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Signals {
    flags: u8,
    pub version: Option<Version>,
}

impl Signals {
    pub fn of(text: &str) -> Self {
        let mut scanner = Scanner::default();
        scanner.push(text.as_bytes());
        scanner.finish()
    }

    pub fn merge(self, other: Self) -> Self {
        Self {
            flags: self.flags | other.flags,
            version: self.version.or(other.version),
        }
    }

    /// Fastlane logs some keychain errors and still exits 0, so a clean exit
    /// is not proof of an installed identity.
    pub fn failure(self, success: bool) -> Option<ErrorCode> {
        let has = |flag: u8| self.flags & flag != 0;
        let keychain = if has(IMPORT) {
            Some(ErrorCode::KeychainImportFailed)
        } else if has(KEYCHAIN) {
            Some(ErrorCode::KeychainError)
        } else {
            None
        };
        if success {
            return keychain;
        }
        // The first three abort the run, so they explain it better than an
        // earlier keychain message that Fastlane ignored.
        Some(if has(PASSWORD) {
            ErrorCode::MatchPasswordInvalid
        } else if has(GIT) {
            ErrorCode::GitAccessFailed
        } else if has(MISSING) {
            ErrorCode::ReadonlyMissingAssets
        } else if let Some(code) = keychain {
            code
        } else if has(CONFIGURATION) {
            ErrorCode::MatchConfigurationError
        } else {
            ErrorCode::FastlaneFailed
        })
    }
}

pub struct Scanner {
    carry: Zeroizing<Vec<u8>>,
    signals: Signals,
}

impl Default for Scanner {
    fn default() -> Self {
        Self {
            // The stream starts at the beginning of a line.
            carry: Zeroizing::new(vec![b'\n']),
            signals: Signals::default(),
        }
    }
}

impl Scanner {
    pub fn push(&mut self, chunk: &[u8]) {
        let mut buffer = Zeroizing::new(Vec::with_capacity(self.carry.len() + chunk.len()));
        buffer.extend_from_slice(&self.carry);
        buffer.extend_from_slice(chunk);
        self.scan(&buffer, false);
        let keep = buffer.len().saturating_sub(OVERLAP);
        self.carry = Zeroizing::new(buffer[keep..].to_vec());
    }

    pub fn finish(&mut self) -> Signals {
        let carry = std::mem::take(&mut self.carry);
        self.scan(&carry, true);
        self.signals
    }

    fn scan(&mut self, buffer: &[u8], end: bool) {
        for (flag, text) in SIGNATURES {
            if self.signals.flags & flag == 0 && find(buffer, text.as_bytes()).next().is_some() {
                self.signals.flags |= flag;
            }
        }
        if find(buffer, KEYCHAIN_API).any(|at| {
            let rest = &buffer[at + KEYCHAIN_API.len()..];
            // An unfinished suffix is decided with the next chunk.
            !rest.starts_with(PARTITION_SUFFIX) && (end || !PARTITION_SUFFIX.starts_with(rest))
        }) {
            self.signals.flags |= IMPORT;
        }
        if self.signals.version.is_none() {
            const PREFIX: &[u8] = b"\nfastlane ";
            self.signals.version = find(buffer, PREFIX)
                .find_map(|at| parse_version(&buffer[at + PREFIX.len()..], end));
        }
    }
}

fn find<'a>(buffer: &'a [u8], needle: &'a [u8]) -> impl Iterator<Item = usize> + 'a {
    buffer
        .windows(needle.len())
        .enumerate()
        .filter(move |(_, window)| *window == needle)
        .map(|(at, _)| at)
}

/// `X.Y.Z` up to whitespace. An unterminated number waits for more input.
fn parse_version(rest: &[u8], end: bool) -> Option<Version> {
    let stop = rest.iter().position(u8::is_ascii_whitespace);
    let token = match stop {
        Some(stop) => &rest[..stop],
        None if end => rest,
        None => return None,
    };
    let mut parts = std::str::from_utf8(token).ok()?.split('.');
    let mut next = || {
        let part = parts.next()?;
        (!part.is_empty() && part.bytes().all(|b| b.is_ascii_digit()))
            .then(|| part.parse::<u32>().ok())?
    };
    let version = (next()?, next()?, next()?);
    // A fourth part, such as `.pre`, does not lower the release it precedes
    // enough to matter for a minimum-version check.
    Some(version)
}
