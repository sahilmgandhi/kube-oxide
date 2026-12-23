use super::*;

pub(crate) fn sha1_hex(input: &[u8]) -> String {
    sha1_digest(input)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

pub(crate) fn sha1_digest(input: &[u8]) -> [u8; 20] {
    let mut h: [u32; 5] = [0x67452301, 0xEFCDAB89, 0x98BADCFE, 0x10325476, 0xC3D2E1F0];
    let bit_len = (input.len() as u64) * 8;
    let mut msg = input.to_vec();
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_be_bytes());
    for chunk in msg.chunks(64) {
        let mut w = [0u32; 80];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([
                chunk[i * 4],
                chunk[i * 4 + 1],
                chunk[i * 4 + 2],
                chunk[i * 4 + 3],
            ]);
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }
        let (mut a, mut b, mut c, mut d, mut e) = (h[0], h[1], h[2], h[3], h[4]);
        for (i, &wi) in w.iter().enumerate() {
            let (f, k) = match i {
                0..=19 => ((b & c) | ((!b) & d), 0x5A827999u32),
                20..=39 => (b ^ c ^ d, 0x6ED9EBA1),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8F1BBCDC),
                _ => (b ^ c ^ d, 0xCA62C1D6),
            };
            let tmp = a
                .rotate_left(5)
                .wrapping_add(f)
                .wrapping_add(e)
                .wrapping_add(k)
                .wrapping_add(wi);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = tmp;
        }
        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
    }
    let mut out = [0u8; 20];
    for (i, word) in h.iter().enumerate() {
        out[i * 4..i * 4 + 4].copy_from_slice(&word.to_be_bytes());
    }
    out
}

/// Apache apr1 MD5-crypt (`$apr1$salt$hash`), as produced by
/// `openssl passwd -apr1` / `htpasswd -m`. Salt is truncated to
/// 8 chars from the crypt alphabet.
pub(crate) fn apr1_hash(password: &str, salt: &str) -> String {
    const ITOA64: &[u8] = b"./0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz";
    let salt: String = salt
        .chars()
        .filter(|c| c.is_ascii() && ITOA64.contains(&(*c as u8)))
        .take(8)
        .collect();
    let pw = password.as_bytes();
    let mut ctx = Vec::new();
    ctx.extend_from_slice(pw);
    ctx.extend_from_slice(b"$apr1$");
    ctx.extend_from_slice(salt.as_bytes());
    let alt = md5_digest(&[pw, salt.as_bytes(), pw].concat());
    let mut remaining = pw.len();
    while remaining > 0 {
        let take = remaining.min(16);
        ctx.extend_from_slice(&alt[..take]);
        remaining -= take;
    }
    let mut i = pw.len();
    while i > 0 {
        ctx.push(if i % 2 == 1 { 0 } else { pw[0] });
        i >>= 1;
    }
    let mut digest = md5_digest(&ctx);
    for round in 0..1000 {
        let mut round_ctx = Vec::new();
        if round % 2 == 1 {
            round_ctx.extend_from_slice(pw);
        } else {
            round_ctx.extend_from_slice(&digest);
        }
        if round % 3 != 0 {
            round_ctx.extend_from_slice(salt.as_bytes());
        }
        if round % 7 != 0 {
            round_ctx.extend_from_slice(pw);
        }
        if round % 2 == 1 {
            round_ctx.extend_from_slice(&digest);
        } else {
            round_ctx.extend_from_slice(pw);
        }
        digest = md5_digest(&round_ctx);
    }
    let mut encoded = String::new();
    let mut to64 = |mut value: u32, count: usize| {
        for _ in 0..count {
            encoded.push(ITOA64[(value & 0x3f) as usize] as char);
            value >>= 6;
        }
    };
    for (a, b, c) in [(0, 6, 12), (1, 7, 13), (2, 8, 14), (3, 9, 15), (4, 10, 5)] {
        let value = ((digest[a] as u32) << 16) | ((digest[b] as u32) << 8) | digest[c] as u32;
        to64(value, 4);
    }
    to64(digest[11] as u32, 2);
    format!("$apr1${salt}${encoded}")
}

pub(crate) fn random_salt_chars(n: usize) -> Result<String> {
    const ITOA64: &[u8] = b"./0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz";
    Ok(random_bytes(n)?
        .iter()
        .map(|b| ITOA64[(*b % 64) as usize] as char)
        .collect())
}

/// Sprig `bcrypt`: $2a$ at Go's DefaultCost (10), random salt.
/// A password over 72 bytes yields sprig's error string, not a
/// template error, matching upstream.
pub(crate) fn bcrypt_hash(password: &str) -> Result<String> {
    crate::util::fips_gate("bcrypt")?;
    // bcrypt is not compiled into FIPS builds at all (#112);
    // fips_gate above already returned the error there.
    #[cfg(not(feature = "ring"))]
    {
        let _ = password;
        bail!("error: bcrypt is not available in this build");
    }
    #[cfg(feature = "ring")]
    if password.len() > 72 {
        return Ok(
            "failed to encrypt string with bcrypt: crypto/bcrypt: password length exceeds 72 bytes"
                .into(),
        );
    }
    #[cfg(feature = "ring")]
    {
        let salt: [u8; 16] = random_bytes(16)?
            .try_into()
            .map_err(|_| anyhow::anyhow!("error: reading random bytes"))?;
        let parts = bcrypt::hash_with_salt(password, 10, salt)
            .map_err(|e| anyhow::anyhow!("error: bcrypt: {e}"))?;
        Ok(parts.format_for_version(bcrypt::Version::TwoA))
    }
}

/// HMAC-SHA256 (RFC 2104) over the in-tree SHA-256. In a FIPS
/// build the digest comes from aws-lc-rs via `crate::util`.
pub(crate) fn hmac_sha256(key: &[u8], message: &[u8]) -> [u8; 32] {
    let mut key_block = [0u8; 64];
    if key.len() > 64 {
        key_block[..32].copy_from_slice(&crate::util::sha256_digest(key));
    } else {
        key_block[..key.len()].copy_from_slice(key);
    }
    let inner: Vec<u8> = key_block
        .iter()
        .map(|b| b ^ 0x36)
        .chain(message.iter().copied())
        .collect();
    let outer: Vec<u8> = key_block
        .iter()
        .map(|b| b ^ 0x5c)
        .chain(crate::util::sha256_digest(&inner))
        .collect();
    crate::util::sha256_digest(&outer)
}

pub(crate) fn pbkdf2_hmac_sha256(password: &[u8], salt: &[u8], dk_len: usize) -> Vec<u8> {
    // scrypt only ever uses one PBKDF2 iteration.
    let mut out = Vec::with_capacity(dk_len);
    let mut block_index = 1u32;
    while out.len() < dk_len {
        let mut message = salt.to_vec();
        message.extend_from_slice(&block_index.to_be_bytes());
        out.extend_from_slice(&hmac_sha256(password, &message));
        block_index += 1;
    }
    out.truncate(dk_len);
    out
}

/// Salsa20/8 core (RFC 7914 section 8) on 16 words, in place.
pub(crate) fn salsa20_8(x: &mut [u32; 16]) {
    let original = *x;
    fn quarter_round(x: &mut [u32; 16], a: usize, b: usize, c: usize, d: usize) {
        x[b] ^= x[a].wrapping_add(x[d]).rotate_left(7);
        x[c] ^= x[b].wrapping_add(x[a]).rotate_left(9);
        x[d] ^= x[c].wrapping_add(x[b]).rotate_left(13);
        x[a] ^= x[d].wrapping_add(x[c]).rotate_left(18);
    }
    for _ in 0..4 {
        // Column rounds, then row rounds.
        quarter_round(x, 0, 4, 8, 12);
        quarter_round(x, 5, 9, 13, 1);
        quarter_round(x, 10, 14, 2, 6);
        quarter_round(x, 15, 3, 7, 11);
        quarter_round(x, 0, 1, 2, 3);
        quarter_round(x, 5, 6, 7, 4);
        quarter_round(x, 10, 11, 8, 9);
        quarter_round(x, 15, 12, 13, 14);
    }
    for (word, orig) in x.iter_mut().zip(original) {
        *word = word.wrapping_add(orig);
    }
}

/// scrypt BlockMix (RFC 7914 section 7) over `2r` 64-byte
/// blocks as words, into a caller-owned scratch buffer: ROMix
/// runs this 2N times per lane, so per-call allocation (or
/// byte-wise work) would dominate derivePassword.
pub(crate) fn block_mix(input: &[u32], output: &mut [u32], r: usize) {
    let mut x: [u32; 16] = input[(2 * r - 1) * 16..2 * r * 16].try_into().unwrap();
    for i in 0..2 * r {
        for (j, word) in x.iter_mut().enumerate() {
            *word ^= input[i * 16 + j];
        }
        salsa20_8(&mut x);
        // Even blocks first, then odd blocks.
        let slot = if i % 2 == 0 { i / 2 } else { r + i / 2 };
        output[slot * 16..slot * 16 + 16].copy_from_slice(&x);
    }
}

/// scrypt ROMix (RFC 7914 section 6).
pub(crate) fn ro_mix(block: &mut [u8], n: usize, r: usize) {
    let words = 32 * r;
    let mut x: Vec<u32> = block
        .as_chunks::<4>()
        .0
        .iter()
        .map(|c| u32::from_le_bytes(*c))
        .collect();
    let mut v = vec![0u32; n * words];
    let mut y = vec![0u32; words];
    for i in 0..n {
        v[i * words..(i + 1) * words].copy_from_slice(&x);
        block_mix(&x, &mut y, r);
        std::mem::swap(&mut x, &mut y);
    }
    for _ in 0..n {
        // Integerify: first 64 bits of the last 64-byte block, LE.
        let lo = x[(2 * r - 1) * 16] as u64;
        let hi = x[(2 * r - 1) * 16 + 1] as u64;
        let index = ((hi << 32 | lo) % n as u64) as usize;
        for (j, word) in x.iter_mut().enumerate() {
            *word ^= v[index * words + j];
        }
        block_mix(&x, &mut y, r);
        std::mem::swap(&mut x, &mut y);
    }
    for (chunk, word) in block.as_chunks_mut::<4>().0.iter_mut().zip(&x) {
        chunk.copy_from_slice(&word.to_le_bytes());
    }
}

/// scrypt KDF (RFC 7914), in-tree: no scrypt crate is in the
/// lockfile and derivePassword is its only caller. Parameters
/// are the caller's; Master Password uses N=32768, r=8, p=2.
pub(crate) fn scrypt(
    password: &[u8],
    salt: &[u8],
    n: usize,
    r: usize,
    p: usize,
    dk_len: usize,
) -> Vec<u8> {
    let block_len = 128 * r;
    let mut buffer = pbkdf2_hmac_sha256(password, salt, p * block_len);
    for lane in 0..p {
        ro_mix(&mut buffer[lane * block_len..(lane + 1) * block_len], n, r);
    }
    pbkdf2_hmac_sha256(password, &buffer, dk_len)
}

/// Sprig `derivePassword counter passwordType password user site`:
/// the Master Password algorithm (lyndir/MasterPassword, as
/// implemented by sprig). scrypt master key salted by user, then
/// an HMAC-SHA256 site seed rendered through the type's templates.
/// Verified against sprig's documented example:
/// derivePassword 1 "long" "password" "user" "example.com"
///   = "ZedaFaxcZaso9*"
pub(crate) fn derive_password(
    counter: u32,
    password_type: &str,
    password: &str,
    user: &str,
    site: &str,
) -> Result<String> {
    crate::util::fips_gate("derivePassword (scrypt)")?;
    const SCOPE: &[u8] = b"com.lyndir.masterpassword";
    let templates: &[&str] = match password_type {
        "maximum" => &["anoxxxxxxxxxxxxxxxxx", "axxxxxxxxxxxxxxxxxno"],
        "long" => &[
            "CvcvnoCvcvCvcv",
            "CvcvCvcvnoCvcv",
            "CvcvCvcvCvcvno",
            "CvccnoCvcvCvcv",
            "CvccCvcvnoCvcv",
            "CvccCvcvCvcvno",
            "CvcvnoCvccCvcv",
            "CvcvCvccnoCvcv",
            "CvcvCvccCvcvno",
            "CvcvnoCvcvCvcc",
            "CvcvCvcvnoCvcc",
            "CvcvCvcvCvccno",
            "CvccnoCvccCvcv",
            "CvccCvccnoCvcv",
            "CvccCvccCvcvno",
            "CvcvnoCvccCvcc",
            "CvcvCvccnoCvcc",
            "CvcvCvccCvccno",
            "CvccnoCvcvCvcc",
            "CvccCvcvnoCvcc",
            "CvccCvcvCvccno",
        ],
        "medium" => &["CvcnoCvc", "CvcCvcno"],
        "basic" => &["aaanaaan", "aannaaan", "aaannaaa"],
        "short" => &["Cvcn"],
        "pin" => &["nnnn"],
        "name" => &["cvccvvcv"],
        "phrase" => &[
            "cvcc cvc cvccvcv cvc",
            "cvc cvccvcvcv cvcv",
            "cv cvccv cvc cvcvccv",
        ],
        other => bail!("error: derivePassword: unknown password type {other:?}"),
    };
    if counter == 0 {
        bail!("error: derivePassword: counter must be at least 1");
    }
    let mut salt = SCOPE.to_vec();
    salt.extend_from_slice(&(user.len() as u32).to_be_bytes());
    salt.extend_from_slice(user.as_bytes());
    let master_key = scrypt(password.as_bytes(), &salt, 32768, 8, 2, 64);
    let mut seed_message = SCOPE.to_vec();
    seed_message.extend_from_slice(&(site.len() as u32).to_be_bytes());
    seed_message.extend_from_slice(site.as_bytes());
    seed_message.extend_from_slice(&counter.to_be_bytes());
    let seed = hmac_sha256(&master_key, &seed_message);
    Ok(render_master_password(&seed, templates))
}

/// Render a Master Password site seed through a template set.
pub(crate) fn render_master_password(seed: &[u8; 32], templates: &[&str]) -> String {
    let template = templates[seed[0] as usize % templates.len()];
    let class = |c: char| -> &'static str {
        match c {
            'V' => "AEIOU",
            'C' => "BCDFGHJKLMNPQRSTVWXYZ",
            'v' => "aeiou",
            'c' => "bcdfghjklmnpqrstvwxyz",
            'A' => "AEIOUBCDFGHJKLMNPQRSTVWXYZ",
            'a' => "AEIOUaeiouBCDFGHJKLMNPQRSTVWXYZbcdfghjklmnpqrstvwxyz",
            'n' => "0123456789",
            'o' => "@&%?,=[]_:-+*$#!'^~;()/.",
            'x' => {
                "AEIOUaeiouBCDFGHJKLMNPQRSTVWXYZbcdfghjklmnpqrstvwxyz0123456789@&%?,=[]_:-+*$#!'^~;()/."
            }
            _ => " ",
        }
    };
    template
        .chars()
        .enumerate()
        .map(|(i, c)| {
            let chars = class(c).as_bytes();
            chars[seed[i + 1] as usize % chars.len()] as char
        })
        .collect()
}

/// Template set for a password type (test helper surface).
#[cfg(test)]
#[allow(dead_code)] // exercised by the non-FIPS scrypt test
pub(crate) fn master_password_templates(password_type: &str) -> &'static [&'static str] {
    match password_type {
        "maximum" => &["anoxxxxxxxxxxxxxxxxx", "axxxxxxxxxxxxxxxxxno"],
        "medium" => &["CvcnoCvc", "CvcCvcno"],
        "basic" => &["aaanaaan", "aannaaan", "aaannaaa"],
        "short" => &["Cvcn"],
        "pin" => &["nnnn"],
        "name" => &["cvccvvcv"],
        "phrase" => &[
            "cvcc cvc cvccvcv cvc",
            "cvc cvccvcvcv cvcv",
            "cv cvccv cvc cvcvccv",
        ],
        _ => &["CvcvnoCvcvCvcv"],
    }
}

/// Sprig `htpasswd username password [algorithm]`: bcrypt by
/// default (upstream sprig/Helm behavior), `sha` for the Apache
/// `{SHA}` form, and `apr1` for Apache MD5-crypt. An invalid
/// username or algorithm yields sprig-style error strings.
pub(crate) fn htpasswd_entry(username: &str, password: &str, algorithm: &str) -> Result<String> {
    // bcrypt/sha1/apr1-md5: none has a FIPS-approved form.
    crate::util::fips_gate("htpasswd")?;
    if username.contains(':') {
        return Ok(format!("invalid username: {username}"));
    }
    // Sprig returns the bcrypt error string itself, not
    // `username:<error>` (#97).
    if matches!(algorithm, "" | "bcrypt") && password.len() > 72 {
        return bcrypt_hash(password);
    }
    let hash = match algorithm {
        "" | "bcrypt" => bcrypt_hash(password)?,
        "sha" => format!("{{SHA}}{}", b64_encode(&sha1_digest(password.as_bytes()))),
        "apr1" => apr1_hash(password, &random_salt_chars(8)?),
        other => return Ok(format!("invalid hash algorithm: {other}")),
    };
    Ok(format!("{username}:{hash}"))
}
