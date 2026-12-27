use super::*;

/// Sprig `encryptAES`/`decryptAES` (#151): AES-256-CBC, PKCS#7
/// padding, random IV prepended, base64 output. The password is
/// copied into a zeroed 32-byte key (truncated/padded), exactly
/// like Sprig. Default builds use the RustCrypto aes/cbc
/// crates; FIPS builds use aws-lc-rs cipher so no non-validated
/// AES links there.
fn aes_key(password: &str) -> [u8; 32] {
    let mut key = [0u8; 32];
    let bytes = password.as_bytes();
    key[..bytes.len().min(32)].copy_from_slice(&bytes[..bytes.len().min(32)]);
    key
}

#[cfg(feature = "ring")]
fn aes256_cbc(key: &[u8; 32], iv: &[u8; 16], data: &[u8], encrypt: bool) -> Result<Vec<u8>> {
    use aes::Aes256;
    use cbc::cipher::{BlockDecryptMut, BlockEncryptMut, KeyIvInit, block_padding::Pkcs7};
    if encrypt {
        let mut buf = vec![0u8; data.len() + 16];
        buf[..data.len()].copy_from_slice(data);
        let out = cbc::Encryptor::<Aes256>::new(key.into(), iv.into())
            .encrypt_padded_mut::<Pkcs7>(&mut buf, data.len())
            .map_err(|_| anyhow::anyhow!("error: encryptAES: encryption failed"))?;
        Ok(out.to_vec())
    } else {
        let mut buf = data.to_vec();
        let out = cbc::Decryptor::<Aes256>::new(key.into(), iv.into())
            .decrypt_padded_mut::<Pkcs7>(&mut buf)
            .map_err(|_| anyhow::anyhow!("error: decryptAES: invalid padding or key"))?;
        Ok(out.to_vec())
    }
}

#[cfg(feature = "fips")]
fn aes256_cbc(key: &[u8; 32], iv: &[u8; 16], data: &[u8], encrypt: bool) -> Result<Vec<u8>> {
    use aws_lc_rs::cipher::{
        AES_256, DecryptingKey, DecryptionContext, EncryptingKey, EncryptionContext,
        UnboundCipherKey,
    };
    use aws_lc_rs::iv::{FixedLength, IV_LEN_128_BIT};
    let mut buf = data.to_vec();
    if encrypt {
        let pad = 16 - buf.len() % 16;
        buf.extend(std::iter::repeat_n(pad as u8, pad));
        let unbound = UnboundCipherKey::new(&AES_256, key)
            .map_err(|_| anyhow::anyhow!("error: encryptAES: invalid key"))?;
        let key = EncryptingKey::cbc(unbound)
            .map_err(|_| anyhow::anyhow!("error: encryptAES: cipher unavailable"))?;
        key.less_safe_encrypt(
            &mut buf,
            EncryptionContext::Iv128(FixedLength::<IV_LEN_128_BIT>::from(iv)),
        )
        .map_err(|_| anyhow::anyhow!("error: encryptAES: encryption failed"))?;
        Ok(buf)
    } else {
        let unbound = UnboundCipherKey::new(&AES_256, key)
            .map_err(|_| anyhow::anyhow!("error: decryptAES: invalid key"))?;
        let key = DecryptingKey::cbc(unbound)
            .map_err(|_| anyhow::anyhow!("error: decryptAES: cipher unavailable"))?;
        let plain = key
            .decrypt(
                &mut buf,
                DecryptionContext::Iv128(FixedLength::<IV_LEN_128_BIT>::from(iv)),
            )
            .map_err(|_| anyhow::anyhow!("error: decryptAES: decryption failed"))?
            .to_vec();
        let pad = plain.last().copied().unwrap_or(0) as usize;
        if pad == 0
            || pad > 16
            || pad > plain.len()
            || plain[plain.len() - pad..]
                .iter()
                .any(|b| *b as usize != pad)
        {
            bail!("error: decryptAES: invalid padding or key");
        }
        Ok(plain[..plain.len() - pad].to_vec())
    }
}

#[cfg(not(any(feature = "ring", feature = "fips")))]
fn aes256_cbc(_key: &[u8; 32], _iv: &[u8; 16], _data: &[u8], _encrypt: bool) -> Result<Vec<u8>> {
    bail!("error: AES requires the ring or fips feature")
}

pub(crate) fn encrypt_aes(password: &str, plaintext: &str) -> Result<String> {
    if plaintext.is_empty() {
        return Ok(String::new());
    }
    let iv: [u8; 16] = random_bytes(16)?
        .try_into()
        .map_err(|_| anyhow::anyhow!("error: reading random bytes"))?;
    let ciphertext = aes256_cbc(&aes_key(password), &iv, plaintext.as_bytes(), true)?;
    let mut out = iv.to_vec();
    out.extend(ciphertext);
    Ok(b64_encode(&out))
}

pub(crate) fn decrypt_aes(password: &str, encoded: &str) -> Result<String> {
    if encoded.is_empty() {
        return Ok(String::new());
    }
    let decoded = strict_b64_decode(encoded)
        .ok_or_else(|| anyhow::anyhow!("error: decryptAES: invalid base64"))?;
    if decoded.len() < 32 || !(decoded.len() - 16).is_multiple_of(16) {
        bail!("error: decryptAES: ciphertext too short");
    }
    let (iv, ciphertext) = decoded.split_at(16);
    let iv: [u8; 16] = iv.try_into().unwrap();
    let plain = aes256_cbc(&aes_key(password), &iv, ciphertext, false)?;
    Ok(String::from_utf8_lossy(&plain).to_string())
}
