//! The two ways a phone and this host seal a message, as Happy's clients do.
//!
//! A **box** is for a public key, and carries the keys themselves while pairing. Everything
//! after that is AES-256-GCM under the machine key. The layouts are Happy's, so its server
//! and the libraries around it can be used; the tests hold values its TypeScript made.
//!
//! This host needs no more than this. The signature that makes an account and the key tree
//! under it are the phone's (`packages/happy-android/crypto` in `slopus/happy`).

use anyhow::{anyhow, Result};
use aws_lc_rs::aead::{Aad, LessSafeKey, Nonce, UnboundKey, AES_256_GCM, NONCE_LEN};
use aws_lc_rs::rand::{SecureRandom as _, SystemRandom};
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use base64::Engine as _;
use crypto_box::aead::Aead as _;
pub use crypto_box::{PublicKey, SecretKey};
use serde_json::Value;

pub type Key = [u8; 32];

/// The first byte of a wrapped key and of a sealed value, for the format it is in.
const VERSION: u8 = 0;
const PUBLIC: usize = 32;
const BOX_NONCE: usize = 24;

pub fn random<const N: usize>() -> Result<[u8; N]> {
    let mut out = [0; N];
    SystemRandom::new()
        .fill(&mut out)
        .map_err(|_| anyhow!("the system gave no random bytes"))?;
    Ok(out)
}

pub fn base64(bytes: &[u8]) -> String {
    STANDARD.encode(bytes)
}

pub fn base64url(bytes: &[u8]) -> String {
    URL_SAFE_NO_PAD.encode(bytes)
}

pub fn from_base64url(text: &str) -> Option<Vec<u8>> {
    URL_SAFE_NO_PAD.decode(text).ok()
}

pub fn from_base64(text: &str) -> Option<Vec<u8>> {
    STANDARD.decode(text).ok()
}

/// A box for `to`, from a key made for this one message:
/// its public half, the nonce, and the sealed bytes.
pub fn seal_box(data: &[u8], to: &PublicKey) -> Result<Vec<u8>> {
    seal_box_with(data, to, SecretKey::from(random::<32>()?), random()?)
}

fn seal_box_with(
    data: &[u8],
    to: &PublicKey,
    once: SecretKey,
    nonce: [u8; BOX_NONCE],
) -> Result<Vec<u8>> {
    let sealed = crypto_box::SalsaBox::new(to, &once)
        .encrypt(&nonce.into(), data)
        .map_err(|_| anyhow!("the message could not be sealed"))?;
    Ok([once.public_key().as_bytes(), &nonce[..], &sealed].concat())
}

pub fn open_box(bundle: &[u8], mine: &SecretKey) -> Option<Vec<u8>> {
    let (from, rest) = bundle.split_at_checked(PUBLIC)?;
    let (nonce, sealed) = rest.split_at_checked(BOX_NONCE)?;
    let nonce: [u8; BOX_NONCE] = nonce.try_into().ok()?;
    crypto_box::SalsaBox::new(&PublicKey::from_slice(from).ok()?, mine)
        .decrypt(&nonce.into(), sealed)
        .ok()
}

/// A machine's key as the relay keeps it, for the account whose public key is `to`.
pub fn wrap(key: &Key, to: &PublicKey) -> Result<String> {
    let mut out = vec![VERSION];
    out.extend(seal_box(key, to)?);
    Ok(base64(&out))
}

/// The version, the nonce, and the value as JSON with its tag, in base64.
pub fn seal(value: &Value, key: &Key) -> Result<String> {
    seal_with(value.to_string(), key, random()?)
}

fn seal_with(json: String, key: &Key, nonce: [u8; NONCE_LEN]) -> Result<String> {
    let mut sealed = json.into_bytes();
    cipher(key)?
        .seal_in_place_append_tag(
            Nonce::assume_unique_for_key(nonce),
            Aad::empty(),
            &mut sealed,
        )
        .map_err(|_| anyhow!("the message could not be sealed"))?;
    Ok(base64(&[&[VERSION], &nonce[..], &sealed].concat()))
}

pub fn open(sealed: &str, key: &Key) -> Option<Value> {
    let bytes = from_base64(sealed)?;
    let (&version, rest) = bytes.split_first()?;
    let (nonce, sealed) = rest.split_at_checked(NONCE_LEN)?;
    if version != VERSION {
        return None;
    }
    let mut sealed = sealed.to_vec();
    let nonce = Nonce::try_assume_unique_for_key(nonce).ok()?;
    let plain = cipher(key)
        .ok()?
        .open_in_place(nonce, Aad::empty(), &mut sealed)
        .ok()?;
    serde_json::from_slice(plain).ok()
}

/// "Less safe" is the library's word for a caller that picks the nonce: here 96 random bits for
/// each message, which is what the other side does.
fn cipher(key: &Key) -> Result<LessSafeKey> {
    let key =
        UnboundKey::new(&AES_256_GCM, key).map_err(|_| anyhow!("the key has a wrong length"))?;
    Ok(LessSafeKey::new(key))
}

#[cfg(test)]
mod tests {
    //! The values are from `happy-ts-vectors.json` in `slopus/happy` at `d304b41` (MIT),
    //! which its own TypeScript made.
    use super::*;

    fn hex(text: &str) -> Vec<u8> {
        (0..text.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&text[i..i + 2], 16).unwrap())
            .collect()
    }

    fn fixed<const N: usize>(text: &str) -> [u8; N] {
        hex(text).try_into().unwrap()
    }

    #[test]
    fn a_box_is_the_one_happys_typescript_makes() {
        let mine = SecretKey::from(fixed(
            "7c7463509697cc679e02469ddf8b5efa6f1cd6c96879dcc31c4ab2081622a0d8",
        ));
        let to = PublicKey::from(fixed::<32>(
            "f14a896ebe88952b40488eccc66c6037c6a13306a7edf98dd7abe09d3a4e316f",
        ));
        assert_eq!(mine.public_key(), to);
        let once = SecretKey::from(fixed(
            "9b3df1d8d2d2fc9e116a8a0bda825f7d26c750974ce3d9dca8ac16b1fa737c1d",
        ));
        let nonce = fixed("f1146ee5d8b9e3cccf308f3b99e5a0534192c1832d79a7f4");
        let data = hex("b04e681689606f6d99fd4dcceda85a9c11cae284e2be8f3ec9bb50e9e94fae03");
        let bundle = hex(
            "b920b5812a12cc96072faa7c221bf160eca9edcde2b8558a9a78a6e4241ce705\
             f1146ee5d8b9e3cccf308f3b99e5a0534192c1832d79a7f4\
             6b3d7eee5580680040f691c3918ee07a0da9d6761741b0a6c67796ecd39b9994\
             5d157c487dbd6b13cee604d2e547188f",
        );
        assert_eq!(seal_box_with(&data, &to, once, nonce).unwrap(), bundle);
        assert_eq!(open_box(&bundle, &mine).unwrap(), data);

        for cut in [0, 31, 40, 56, bundle.len() - 1] {
            assert_eq!(open_box(&bundle[..cut], &mine), None, "{cut} bytes");
        }
        let other = SecretKey::from([7; 32]);
        assert_eq!(open_box(&bundle, &other), None);
    }

    #[test]
    fn a_wrapped_key_opens_for_its_account_and_says_its_format() {
        let account = SecretKey::from([9; 32]);
        let wrapped = from_base64(&wrap(&[3; 32], &account.public_key()).unwrap()).unwrap();
        assert_eq!(wrapped[0], 0);
        assert_eq!(open_box(&wrapped[1..], &account).unwrap(), [3; 32]);
    }

    #[test]
    fn a_sealed_value_is_the_one_happys_typescript_makes() {
        let key = fixed("dfed661a3a69da4515b7f455f4c6b2c2bd8d971a2140c94e321a17152405daf5");
        let nonce = fixed("e824f78c10592e1de2fef2bc");
        let json = r#"{"role":"session","content":{"id":"msg_01","time":1739347230000,"role":"agent","ev":{"t":"text","text":"Hello, 世界! 🌍 \"quoted\" \\ back\nslash"}}}"#;
        let sealed = "AOgk94wQWS4d4v7yvE15w7ljVh07HE1tBNZiAM8CpKn6NSW5O6qlg9EG45wbTPyKo7UWwn0bbd0xIVyjOFRhriYmqw84kG88GGU0DyPJqxOxC1s8xW3fRC+NjMjBmaf0ZAlvMU2MIkoxYnnkYBQZdO1pBOji6CZQfXBtb6YSI+Ux2xVtVKhtpF8G4VUFOI9UM9sgMYIEK1PANDXMK/RtGXau22aDTUx9IbUlmqa31jsU1jVuSFU=";
        assert_eq!(seal_with(json.into(), &key, nonce).unwrap(), sealed);
        let value: Value = serde_json::from_str(json).unwrap();
        assert_eq!(open(sealed, &key).unwrap(), value);

        assert_eq!(open(sealed, &[1; 32]), None);
        assert_eq!(open("", &key), None);
        assert_eq!(open("AAAA", &key), None);
        // Another format, and one changed bit.
        let mut bytes = from_base64(sealed).unwrap();
        bytes[0] = 1;
        assert_eq!(open(&base64(&bytes), &key), None);
        bytes[0] = 0;
        bytes[40] ^= 1;
        assert_eq!(open(&base64(&bytes), &key), None);
    }
}
