//! QA-only signing tool, compiled ONLY into the disposable lab copy of the
//! source tree by `New-LabBuild.ps1` (it is not part of the workspace and never
//! of a release). It signs lab documents with a throw-away key and prints
//! digests; the verification code in the application is unchanged.
use agent_usage_monitor_core::update::trust::{
    KeyId, SignatureFile, SignedKind, TrustChannel, signing_input,
};
use ed25519_dalek::{Signer, SigningKey};
use sha2::{Digest, Sha256};

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn seed(text: &str) -> SigningKey {
    let mut bytes = [0u8; 32];
    assert_eq!(text.len(), 64, "the seed is 64 hex digits");
    for (index, slot) in bytes.iter_mut().enumerate() {
        *slot = u8::from_str_radix(&text[index * 2..index * 2 + 2], 16).expect("hex seed");
    }
    SigningKey::from_bytes(&bytes)
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.iter().map(String::as_str).collect::<Vec<_>>().as_slice() {
        ["pub", seed_hex] => {
            let public = seed(seed_hex).verifying_key().to_bytes();
            println!("{}", hex(&public));
            println!("{}", KeyId::of_public_key(&public).as_str());
        }
        ["sign", kind, seed_hex, document, out] => {
            let kind = match *kind {
                "manifest" => SignedKind::Manifest,
                "status" => SignedKind::KeyStatus,
                other => panic!("unknown kind {other}"),
            };
            let key = seed(seed_hex);
            let bytes = std::fs::read(document).expect("read document");
            let signature = key.sign(&signing_input(kind, TrustChannel::Test, &bytes));
            let id = KeyId::of_public_key(&key.verifying_key().to_bytes());
            std::fs::write(out, SignatureFile::to_text(&id, &signature.to_bytes())).expect("write");
        }
        ["sha256", file] => {
            println!("{}", hex(&Sha256::digest(std::fs::read(file).expect("read"))));
        }
        _ => {
            eprintln!("usage: lab_tool pub <seed> | sign <manifest|status> <seed> <doc> <out> | sha256 <file>");
            std::process::exit(2);
        }
    }
}
