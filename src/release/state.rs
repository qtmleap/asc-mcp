use crate::developer::fs_safe;
use anyhow::{Result, anyhow, bail};
use fs2::FileExt;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use sha2::{Digest, Sha256};
use std::{
    fs::File,
    marker::PhantomData,
    path::{Path, PathBuf},
};

const MAX_RECEIPT: usize = 16 << 10;

/// What a receipt authorizes. `CODE` prefixes the receipt file and the error
/// codes, so receipts and tokens of different actions never mix.
pub trait Subject: Serialize + DeserializeOwned {
    const CODE: &'static str;
    /// Whether every build of a version has its own receipt. Otherwise the
    /// version has one receipt, which an attempt for any build occupies.
    const PER_BUILD: bool;
    type Outcome: Serialize + DeserializeOwned;
    fn version_id(&self) -> &str;
    fn build_id(&self) -> &str;
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Target {
    pub app_id: String,
    pub version_id: String,
    pub expected_version_string: String,
    pub expected_build_id: String,
}

impl Subject for Target {
    const CODE: &'static str = "release";
    const PER_BUILD: bool = false;
    type Outcome = Outcome;
    fn version_id(&self) -> &str {
        &self.version_id
    }
    fn build_id(&self) -> &str {
        &self.expected_build_id
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Outcome {
    pub status: String,
    pub request_id: Option<String>,
    pub reason: Option<String>,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Receipt<T, O> {
    pub schema: u8,
    pub target: T,
    pub token_sha256: String,
    pub issued_at: u64,
    pub expires_at: u64,
    pub attempted: bool,
    pub outcome: Option<O>,
}

fn digest(id: &str) -> String {
    hex::encode(Sha256::digest(id.as_bytes()))
}

pub struct Store<T> {
    root: PathBuf,
    version_id: String,
    build_id: String,
    _lock: File,
    subject: PhantomData<T>,
}

impl<T: Subject> Store<T> {
    pub fn open(root: &Path, version_id: &str, build_id: &str) -> Result<Self> {
        // Every action on a version takes the same lock, so a release and its
        // cancellation never overlap.
        let lock = fs_safe::private_lock(root, &format!("release-{}.lock", digest(version_id)))?;
        lock.try_lock_exclusive()
            .map_err(|_| anyhow!("{}_busy", T::CODE))?;
        Ok(Self {
            root: root.to_path_buf(),
            version_id: version_id.to_string(),
            build_id: build_id.to_string(),
            _lock: lock,
            subject: PhantomData,
        })
    }

    fn path<S: Subject>(&self) -> PathBuf {
        let mut name = format!("{}-{}", S::CODE, digest(&self.version_id));
        if S::PER_BUILD {
            name = format!("{name}-{}", digest(&self.build_id));
        }
        self.root.join(format!("{name}.json"))
    }

    pub fn load(&self) -> Result<Option<Receipt<T, T::Outcome>>> {
        self.read::<T>()
    }

    /// Whether the opposing action `O` was already attempted for this build.
    /// The lock held by this store covers the receipts of both actions.
    pub fn attempted<O: Subject>(&self) -> Result<bool> {
        Ok(self
            .read::<O>()?
            .is_some_and(|receipt| receipt.attempted && receipt.target.build_id() == self.build_id))
    }

    fn read<S: Subject>(&self) -> Result<Option<Receipt<S, S::Outcome>>> {
        let path = self.path::<S>();
        match std::fs::symlink_metadata(&path) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(_) => bail!("{}_state_unreadable", S::CODE),
            Ok(_) => (),
        }
        let bytes = fs_safe::private_read(&path, MAX_RECEIPT)?;
        let invalid = || anyhow!("{}_receipt_invalid", S::CODE);
        let receipt: Receipt<S, S::Outcome> =
            serde_json::from_slice(&bytes).map_err(|_| invalid())?;
        let hash_valid = receipt.token_sha256.len() == 64
            && receipt
                .token_sha256
                .bytes()
                .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'));
        let target = &receipt.target;
        let related = target.version_id() == self.version_id
            && (!S::PER_BUILD || target.build_id() == self.build_id);
        if receipt.schema != 1 || !hash_valid || !related {
            return Err(invalid());
        }
        Ok(Some(receipt))
    }

    pub fn save(&self, receipt: &Receipt<T, T::Outcome>) -> Result<()> {
        let bytes = serde_json::to_vec(receipt)?;
        let path = self.path::<T>();
        fs_safe::atomic_write(&path, &bytes)?;
        if fs_safe::private_read(&path, MAX_RECEIPT)? != bytes {
            bail!("{}_state_unwritable", T::CODE);
        }
        Ok(())
    }
}
