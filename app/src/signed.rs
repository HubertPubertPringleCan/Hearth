//! Signatures on updates. Every release is signed on its maker's own computer with `ssh-keygen`
//! (`tools/publish.sh`), with a key GitHub never sees. The public halves are built into Hearth, so
//! somebody who takes over the GitHub account still can't make Hearth install anything.

use base64::Engine;

/// The keys updates may be signed with.
const KEYS: &str = include_str!("../release-keys.pub");
/// What the signature is for: one made with the same key for something else doesn't count.
const PURPOSE: &str = "hearth-update";

/// The keys built into this copy.
pub fn keys() -> Vec<[u8; 32]> {
    read_keys(KEYS)
}

fn decode(b64: &str) -> Option<Vec<u8>> {
    base64::engine::general_purpose::STANDARD.decode(b64).ok()
}

/// Lines like `ssh-ed25519 AAAA… name`. Anything else is skipped.
pub fn read_keys(text: &str) -> Vec<[u8; 32]> {
    text.lines()
        .filter_map(|l| l.trim().strip_prefix("ssh-ed25519 "))
        .filter_map(|l| key_in(&decode(l.split_whitespace().next()?)?))
        .collect()
}

/// The first length-prefixed piece of `b`, and the rest.
fn piece(b: &[u8]) -> Option<(&[u8], &[u8])> {
    let (n, rest) = b.split_first_chunk::<4>()?;
    rest.split_at_checked(u32::from_be_bytes(*n) as usize)
}

fn key_in(blob: &[u8]) -> Option<[u8; 32]> {
    let (kind, rest) = piece(blob)?;
    let (key, rest) = piece(rest)?;
    (kind == b"ssh-ed25519" && rest.is_empty()).then(|| key.try_into().ok())?
}

/// `signature` (as `ssh-keygen -Y sign -n hearth-update` writes it) is one of `message` made
/// with one of `keys`.
pub fn good(message: &[u8], signature: &str, keys: &[[u8; 32]]) -> bool {
    check(message, signature, keys).is_some()
}

fn check(message: &[u8], signature: &str, keys: &[[u8; 32]]) -> Option<()> {
    use sha2::{Digest, Sha256, Sha512};
    let body = signature.trim().strip_prefix("-----BEGIN SSH SIGNATURE-----")?.strip_suffix("-----END SSH SIGNATURE-----")?;
    let blob = decode(&body.split_whitespace().collect::<String>())?;
    let rest = blob.strip_prefix(b"SSHSIG\0\0\0\x01")?;
    let (key, rest) = piece(rest)?;
    let (purpose, rest) = piece(rest)?;
    let (reserved, rest) = piece(rest)?;
    let (hash, rest) = piece(rest)?;
    let (sig, rest) = piece(rest)?;
    let (kind, sig) = piece(sig)?;
    let (sig, end) = piece(sig)?;
    let key = key_in(key)?;
    if !keys.contains(&key) || purpose != PURPOSE.as_bytes() || !reserved.is_empty() || kind != b"ssh-ed25519" || !rest.is_empty() || !end.is_empty() {
        return None;
    }
    let digest = match hash {
        b"sha512" => Sha512::digest(message).to_vec(),
        b"sha256" => Sha256::digest(message).to_vec(),
        _ => return None,
    };
    let mut signed = b"SSHSIG".to_vec();
    for part in [purpose, reserved, hash, &digest] {
        signed.extend_from_slice(&(part.len() as u32).to_be_bytes());
        signed.extend_from_slice(part);
    }
    ring::signature::UnparsedPublicKey::new(&ring::signature::ED25519, key).verify(&signed, sig).ok()
}
