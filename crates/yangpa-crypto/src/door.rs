//! 크루 문(door): 멤버 기기들이 함께 띄우는 onion 키와, 문에서 내주는 봉인된 초대 링크.
//!
//! - 문 시드(32B)는 크루 상태에만 있고(상태 키로 암호화) 초대 링크에는 문 공개키만 들어갑니다.
//! - 문은 [`DOOR_SLOTS`]칸으로 나뉩니다. 칸 키는 문 키를 칸 번호로 곱한 것이라(Tor 키 블라인딩과 같은 방식) 공개키만
//!   가진 가입자도 칸 주소를 모두 계산하고, 칸 비밀키는 시드를 가진 멤버만 만듭니다. 같은 키를 여러 기기가 띄우면 Tor
//!   디렉터리에는 마지막으로 올린 기기의 설명서만 남으므로, 기기마다 다른 칸을 띄워 겹침을 줄입니다.
//! - 초대 링크 원문(토큰 포함)은 링크에만 있는 비밀로 봉인해 상태에 둡니다. 멤버는 찾기 값과 봉인된 덩어리만 넘겨줘
//!   토큰을 보지 못합니다(남의 초대로 사람을 들이지 못하게).

use curve25519_dalek::constants::ED25519_BASEPOINT_TABLE;
use curve25519_dalek::edwards::CompressedEdwardsY;
use curve25519_dalek::scalar::Scalar;
use sha2::{Digest, Sha512};
use zeroize::Zeroizing;

use crate::error::{CryptoError, Result};
use crate::kdf;

/// 문 칸 수. 가입자는 칸을 모두 한꺼번에 시도합니다.
pub const DOOR_SLOTS: u8 = 8;
/// 초대 링크 비밀(짧은 링크에 들어감) 길이.
pub const INVITE_SECRET_LEN: usize = 16;
/// 봉인된 링크를 찾는 값 길이.
pub const LOOKUP_LEN: usize = 16;

const SLOT_FACTOR: &str = "yangpa door slot factor v1";
const SLOT_PREFIX: &str = "yangpa door slot prefix v1";
const SEAL_SALT: &[u8] = b"yangpa invite seal v1";
const LOOKUP_CTX: &str = "yangpa invite lookup v1";

/// 시드의 ed25519 확장 키(스칼라, 서명 접두).
fn expand(seed: &[u8; 32]) -> (Scalar, Zeroizing<[u8; 32]>) {
    let h = Zeroizing::new(Sha512::digest(seed));
    let mut lo = Zeroizing::new([0u8; 32]);
    lo.copy_from_slice(&h[..32]);
    lo[0] &= 248;
    lo[31] &= 127;
    lo[31] |= 64;
    let mut prefix = Zeroizing::new([0u8; 32]);
    prefix.copy_from_slice(&h[32..]);
    (Scalar::from_bytes_mod_order(*lo), prefix)
}

/// 칸 번호의 곱셈 인자. 문 공개키를 넣어 크루마다 다르게 합니다.
fn factor(door: &[u8; 32], slot: u8) -> Scalar {
    let mut h = blake3::Hasher::new_derive_key(SLOT_FACTOR);
    h.update(door);
    h.update(&[slot]);
    let mut wide = [0u8; 64];
    h.finalize_xof().fill(&mut wide);
    Scalar::from_bytes_mod_order_wide(&wide)
}

/// 문 시드의 공개키(초대 링크에 넣는 값). ed25519 공개키와 같습니다.
pub fn door_public(seed: &[u8; 32]) -> [u8; 32] {
    let (a, _) = expand(seed);
    (&a * ED25519_BASEPOINT_TABLE).compress().to_bytes()
}

/// 칸의 onion 공개키. 문 공개키가 곡선 위의 올바른 점이 아니면 `None`.
pub fn slot_public(door: &[u8; 32], slot: u8) -> Option<[u8; 32]> {
    let a = CompressedEdwardsY(*door).decompress()?;
    if a.is_small_order() {
        return None;
    }
    Some((factor(door, slot) * a).compress().to_bytes())
}

/// 칸의 onion 비밀키(확장 ed25519: 스칼라 32B + 서명 접두 32B). [`slot_public`]과 짝입니다.
pub fn slot_secret(seed: &[u8; 32], slot: u8) -> Zeroizing<[u8; 64]> {
    let door = door_public(seed);
    let (a, prefix) = expand(seed);
    let mut out = Zeroizing::new([0u8; 64]);
    out[..32].copy_from_slice((factor(&door, slot) * a).as_bytes());
    let mut h = blake3::Hasher::new_derive_key(SLOT_PREFIX);
    h.update(prefix.as_ref());
    h.update(&[slot]);
    out[32..].copy_from_slice(h.finalize().as_bytes());
    out
}

/// 봉인된 링크를 찾는 값(멤버가 보는 값, 비밀로는 되돌릴 수 없음).
pub fn invite_lookup(secret: &[u8; INVITE_SECRET_LEN]) -> [u8; LOOKUP_LEN] {
    let full = blake3::derive_key(LOOKUP_CTX, secret);
    let mut out = [0u8; LOOKUP_LEN];
    out.copy_from_slice(&full[..LOOKUP_LEN]);
    out
}

/// 초대 링크 원문을 링크 비밀로 봉인합니다. 찾기 값을 연관 데이터로 묶어 다른 칸에 옮겨 붙이지 못하게 합니다.
pub fn seal_invite(secret: &[u8; INVITE_SECRET_LEN], link: &str) -> Vec<u8> {
    let key = kdf::derive(secret, SEAL_SALT, b"key");
    crate::aead::seal(&key, &invite_lookup(secret), link.as_bytes())
}

/// [`seal_invite`]의 반대. 비밀이 다르거나 덩어리가 바뀌었으면 오류.
pub fn open_invite(secret: &[u8; INVITE_SECRET_LEN], sealed: &[u8]) -> Result<String> {
    let key = kdf::derive(secret, SEAL_SALT, b"key");
    let plain = crate::aead::open(&key, &invite_lookup(secret), sealed)?;
    String::from_utf8(plain.to_vec()).map_err(|_| CryptoError::Decrypt)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ed25519_dalek::SigningKey;

    #[test]
    fn door_public_is_the_ed25519_key_of_the_seed() {
        let seed = [7u8; 32];
        let vk = SigningKey::from_bytes(&seed).verifying_key();
        assert_eq!(door_public(&seed), vk.to_bytes());
    }

    #[test]
    fn slot_secret_matches_the_public_slot() {
        let seed = [3u8; 32];
        let door = door_public(&seed);
        let mut seen = std::collections::HashSet::new();
        for slot in 0..DOOR_SLOTS {
            let public = slot_public(&door, slot).expect("올바른 점");
            assert!(seen.insert(public), "칸마다 다른 주소");
            // Arti(`ExpandedKeypair::from_secret_key_bytes`)처럼 비밀 스칼라에서 공개키를 계산해 맞춰 봅니다.
            let secret = slot_secret(&seed, slot);
            let mut lo = [0u8; 32];
            lo.copy_from_slice(&secret[..32]);
            let derived = (&Scalar::from_bytes_mod_order(lo) * ED25519_BASEPOINT_TABLE).compress();
            assert_eq!(derived.to_bytes(), public);
        }
        assert_ne!(door_public(&[4u8; 32]), door, "시드마다 다른 문");
        // 곡선 위의 점이 아닌 값은 거절합니다.
        let mut bad = door;
        bad[31] ^= 0x7f;
        let _ = slot_public(&bad, 0);
        assert!(slot_public(&[0u8; 32], 0).is_none(), "작은 위수의 점");
    }

    #[test]
    fn invite_seal_opens_only_with_its_secret() {
        let s = [9u8; INVITE_SECRET_LEN];
        let sealed = seal_invite(&s, "yangpa://invite/abc");
        assert_eq!(open_invite(&s, &sealed).unwrap(), "yangpa://invite/abc");
        assert!(open_invite(&[8u8; INVITE_SECRET_LEN], &sealed).is_err());
        let mut bad = sealed.clone();
        *bad.last_mut().unwrap() ^= 1;
        assert!(open_invite(&s, &bad).is_err());
        assert_ne!(invite_lookup(&s), invite_lookup(&[8u8; INVITE_SECRET_LEN]));
    }
}
