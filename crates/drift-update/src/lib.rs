//! All transports use the same signed index and staging checks.
mod changelog;
mod source;
pub use changelog::{Changelog, NOTES, encode_history};
pub use source::{Assets, Source};
use std::{
    fs::{self, File},
    io::{self, Read, Write},
    path::{Path, PathBuf},
};

use drift_core::v1::{
    InstallerDigest, SignedUpdate, StagedUpdate, UpdateCheck, UpdateManifest,
    update_decision::{Outcome, StopReason},
};
use prost::Message;
use ring::{digest, signature};

pub const PACKAGE: &str = "Drift.Windows.x64";
pub const SETUP: &str = "DriftSetup.exe";
pub const INDEX: &str = "latest.pb";

pub struct Feed<R = PathBuf> {
    pub root: R,
    pub public_key: Vec<u8>,
}

fn invalid() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "invalid Drift release")
}

pub fn measure(file: &mut File) -> io::Result<InstallerDigest> {
    let mut hash = digest::Context::new(&digest::SHA256);
    let mut buffer = [0; 64 * 1024];
    let mut size_bytes = 0;
    loop {
        let n = file.read(&mut buffer)?;
        if n == 0 {
            break;
        }
        hash.update(&buffer[..n]);
        size_bytes += n as u64;
    }
    Ok(InstallerDigest {
        size_bytes,
        sha256: hash.finish().as_ref().to_vec(),
    })
}

pub fn verify_signature(key: &[u8], data: &[u8], signature: &[u8]) -> io::Result<()> {
    signature::UnparsedPublicKey::new(&signature::ECDSA_P256_SHA256_FIXED, key)
        .verify(data, signature)
        .map_err(|_| invalid())
}

pub fn signed_manifest(key: &[u8], bytes: &[u8]) -> io::Result<UpdateManifest> {
    if bytes.len() > 4096 {
        return Err(invalid());
    }
    let signed = SignedUpdate::decode(bytes).map_err(|_| invalid())?;
    verify_signature(key, &signed.manifest, &signed.signature)?;
    UpdateManifest::decode(signed.manifest.as_slice()).map_err(|_| invalid())
}

impl<R: Assets> Feed<R> {
    fn latest(&self) -> io::Result<UpdateManifest> {
        let mut bytes = Vec::new();
        self.root.open(INDEX)?.take(4097).read_to_end(&mut bytes)?;
        signed_manifest(&self.public_key, &bytes)
    }

    fn decide(&self, current: &str, staged: Option<StagedUpdate>) -> io::Result<Outcome> {
        UpdateCheck {
            package_id: PACKAGE.into(),
            installed_version: current.into(),
            latest: Some(self.latest()?),
            staged,
        }
        .decide()
        .outcome
        .ok_or_else(invalid)
    }

    pub fn check(&self, current: &str) -> io::Result<Option<UpdateManifest>> {
        match self.decide(current, None)? {
            Outcome::Available(offer) => Ok(Some(offer)),
            Outcome::Stopped(reason)
                if reason == StopReason::Current as i32 || reason == StopReason::Older as i32 =>
            {
                Ok(None)
            }
            _ => Err(invalid()),
        }
    }

    /// No execution here. Only return a local file after rechecking both
    /// the approved offer and the actual bytes read back from disk.
    pub fn stage(
        &self,
        current: &str,
        approved: UpdateManifest,
        cache: &Path,
    ) -> io::Result<PathBuf> {
        if self.check(current)?.as_ref() != Some(&approved) {
            return Err(invalid());
        }
        let size = approved.installer.as_ref().ok_or_else(invalid)?.size_bytes;
        fs::create_dir_all(cache)?;
        // Another window may already be holding a verified installer open.
        // Never trust its name or size alone, even after a successful check.
        let destination = cache.join(format!("DriftSetup-{}.exe", approved.version));
        if let Ok(mut existing) = File::open(&destination)
            && existing.metadata()?.len() == size
            && let Outcome::Verified(_) = self.decide(
                current,
                Some(StagedUpdate {
                    approved: Some(approved.clone()),
                    local: Some(measure(&mut existing)?),
                }),
            )?
        {
            return Ok(destination);
        }
        let mut temp = tempfile::NamedTempFile::new_in(cache)?;
        let mut source = self.root.open(SETUP)?.take(size.saturating_add(1));
        if io::copy(&mut source, &mut temp)? != size {
            return Err(invalid());
        }
        temp.flush()?;
        let staged = StagedUpdate {
            approved: Some(approved),
            local: Some(measure(&mut temp.reopen()?)?),
        };
        let Outcome::Verified(_) = self.decide(current, Some(staged))? else {
            return Err(invalid());
        };
        temp.persist(&destination)?;
        Ok(destination)
    }
}
