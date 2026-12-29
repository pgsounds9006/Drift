use drift_core::v1::{SignedUpdate, UpdateManifest};
use drift_update::{Feed, INDEX, PACKAGE, SETUP, measure};
use prost::Message;
use ring::{
    rand::SystemRandom,
    signature::{ECDSA_P256_SHA256_FIXED_SIGNING, EcdsaKeyPair, KeyPair},
};
use std::fs::{self, File};

#[test]
fn only_the_approved_signed_file_reaches_the_local_cache() {
    let rng = SystemRandom::new();
    let algorithm = &ECDSA_P256_SHA256_FIXED_SIGNING;
    let pkcs8 = EcdsaKeyPair::generate_pkcs8(algorithm, &rng).unwrap();
    let signer = EcdsaKeyPair::from_pkcs8(algorithm, pkcs8.as_ref(), &rng).unwrap();
    let root = tempfile::tempdir().unwrap();
    let feed = Feed {
        root: root.path().to_owned(),
        public_key: signer.public_key().as_ref().to_vec(),
    };
    let setup = feed.root.join(SETUP);
    let index = feed.root.join(INDEX);
    let cache = tempfile::tempdir().unwrap();
    let current = "0.1.0";
    let bytes = b"installer A";
    fs::write(&setup, bytes).unwrap();
    let manifest = UpdateManifest {
        format_version: 1,
        notes: vec![drift_core::v1::ReleaseNotes {
            language: "ko".into(),
            fixes: vec!["항목 선택".into()],
            ..Default::default()
        }],
        package_id: PACKAGE.into(),
        version: "0.2.0".into(),
        previous_notes: None,
        installer: Some(measure(&mut File::open(&setup).unwrap()).unwrap()),
    }
    .encode_to_vec();
    let mut signed = SignedUpdate {
        signature: signer.sign(&rng, &manifest).unwrap().as_ref().to_vec(),
        manifest,
    };
    fs::write(&index, signed.encode_to_vec()).unwrap();
    assert!(feed.check("0.2.0").unwrap().is_none());
    let offer = feed.check(current).unwrap().unwrap();
    assert_eq!(offer.notes[0].fixes, ["항목 선택"]);
    for bad in [&b"installer B"[..], b"short", b"installer A and more"] {
        fs::write(&setup, bad).unwrap();
        assert!(feed.stage(current, offer.clone(), cache.path()).is_err());
        assert_eq!(fs::read_dir(cache.path()).unwrap().count(), 0);
    }
    fs::write(&setup, bytes).unwrap();
    let local = feed.stage(current, offer.clone(), cache.path()).unwrap();
    assert_eq!(local.parent(), Some(cache.path()));
    fs::remove_file(&setup).unwrap();
    assert_eq!(
        feed.stage(current, offer.clone(), cache.path()).unwrap(),
        local
    );
    fs::write(&local, b"installer B").unwrap();
    assert!(feed.stage(current, offer.clone(), cache.path()).is_err());
    fs::write(&setup, bytes).unwrap();
    feed.stage(current, offer.clone(), cache.path()).unwrap();
    signed.signature[0] ^= 1;
    fs::write(&index, signed.encode_to_vec()).unwrap();
    assert!(feed.check(current).is_err());
    assert!(feed.stage(current, offer, cache.path()).is_err());
    assert_eq!(fs::read(local).unwrap(), bytes);
}
