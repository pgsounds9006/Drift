//! Each client chooses its own plugin cache. Only Drift's compiled-in
//! publisher keys can authorize a server, regardless of the install location.
use crate::peer::digest;
use ring::signature::{ECDSA_P256_SHA256_FIXED, UnparsedPublicKey};
use std::{
    fs::{File, OpenOptions},
    io::Read,
    os::windows::fs::{MetadataExt, OpenOptionsExt},
    path::{Component, Path, Prefix},
};
use windows::{
    Win32::{
        Storage::FileSystem::{
            FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ,
            GetDriveTypeW,
        },
        System::WindowsProgramming::DRIVE_FIXED,
    },
    core::HSTRING,
};

const SIGNERS: &str = include_str!("../plugin-signers.txt");
const DOMAIN: &[u8] = b"Drift.Plugin.Windows.x64.v1\0";
const MAX_IMAGE: u64 = 64 * 1024 * 1024;

fn local_image(path: &Path) -> bool {
    if !path.is_absolute() || path.file_name().is_none_or(|s| s != "drift-mcp.exe") {
        return false;
    }
    let Some(Component::Prefix(prefix)) = path.components().next() else {
        return false;
    };
    let (Prefix::Disk(letter) | Prefix::VerbatimDisk(letter)) = prefix.kind() else {
        return false;
    };
    let root = HSTRING::from(format!("{}:\\", char::from(letter)));
    // SAFETY: root is a live, NUL-terminated drive root.
    unsafe { GetDriveTypeW(&root) == DRIVE_FIXED }
}

fn open_regular(path: &Path, limit: u64) -> Option<File> {
    let file = OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ.0)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT.0)
        .open(path)
        .ok()?;
    let meta = file.metadata().ok()?;
    (meta.is_file()
        && meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0 == 0
        && (1..=limit).contains(&meta.len()))
    .then_some(file)
}

pub(super) fn verify(path: &Path) -> Option<File> {
    verify_with(path, SIGNERS)
}

fn verify_with(path: &Path, keys: &str) -> Option<File> {
    if !local_image(path) {
        return None;
    }
    let mut signature = [0u8; 64];
    open_regular(&path.with_extension("exe.sig"), 64)?
        .read_exact(&mut signature)
        .ok()?;
    let image = open_regular(path, MAX_IMAGE)?;
    let message = [DOMAIN, &digest(&image)?].concat();
    let trusted = keys.lines().any(|line| {
        let mut key = [0u8; 65];
        hex::decode_to_slice(line, &mut key).is_ok()
            && key[0] == 4
            && UnparsedPublicKey::new(&ECDSA_P256_SHA256_FIXED, key)
                .verify(&message, &signature)
                .is_ok()
    });
    trusted.then_some(image)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ring::{
        rand::SystemRandom,
        signature::{ECDSA_P256_SHA256_FIXED_SIGNING, EcdsaKeyPair, KeyPair},
    };
    use std::fs;

    #[test]
    #[ignore = "requires DRIFT_TEST_PLUGIN pointing to a signed plugin directory"]
    fn signed_distribution_authenticates_a_running_server() {
        use std::{
            io::Write,
            process::{Command, Stdio},
        };
        let dir = std::env::var_os("DRIFT_TEST_PLUGIN").expect("DRIFT_TEST_PLUGIN");
        let path = Path::new(&dir).join("bin").join("drift-mcp.exe");
        let _verified = verify(&path).expect("untrusted distribution");
        let mut server = Command::new(&path)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        let input = server.stdin.as_mut().unwrap();
        input.write_all(br#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25","clientInfo":{"name":"package-test","version":"1"},"capabilities":{}}}
{"jsonrpc":"2.0","method":"notifications/initialized"}
"#).unwrap();
        let accepted = crate::peer::Peer::plugin(server.id()).is_some();
        let status = server.wait().unwrap();
        assert!(accepted, "running process failed the host trust check");
        assert!(status.success(), "MCP initialization failed");
    }

    #[test]
    fn moving_a_signed_server_is_safe_but_replacing_its_image_or_signer_is_not() {
        let rng = SystemRandom::new();
        let new_key = || {
            let algorithm = &ECDSA_P256_SHA256_FIXED_SIGNING;
            let key = EcdsaKeyPair::generate_pkcs8(algorithm, &rng).unwrap();
            EcdsaKeyPair::from_pkcs8(algorithm, key.as_ref(), &rng).unwrap()
        };
        let first = new_key();
        let second = new_key();
        let own = hex::encode(second.public_key());
        let other = hex::encode(first.public_key());
        let keys = format!("{other}\n{own}\n");
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("drift-mcp.exe");
        fs::write(&path, b"server").unwrap();
        let hash = digest(&File::open(&path).unwrap()).unwrap();
        let signature = second.sign(&rng, &[DOMAIN, &hash].concat()).unwrap();
        let sig = path.with_extension("exe.sig");
        assert!(verify_with(&path, &keys).is_none());
        fs::write(&sig, signature.as_ref()).unwrap();
        assert!(verify_with(&path, &keys).is_some());
        assert!(verify_with(&path, &other).is_none());
        assert!(verify(&path).is_none());

        let dir = root.path().join("다른 캐시");
        fs::create_dir(&dir).unwrap();
        let moved = dir.join("drift-mcp.exe");
        fs::rename(path, &moved).unwrap();
        let moved_sig = moved.with_extension("exe.sig");
        fs::rename(sig, &moved_sig).unwrap();
        assert!(verify_with(&moved, &keys).is_some());
        fs::write(&moved_sig, second.sign(&rng, &hash).unwrap().as_ref()).unwrap();
        assert!(verify_with(&moved, &keys).is_none());
        fs::write(moved_sig, signature.as_ref()).unwrap();
        fs::write(&moved, b"modified").unwrap();
        assert!(verify_with(&moved, &keys).is_none());
    }
}
