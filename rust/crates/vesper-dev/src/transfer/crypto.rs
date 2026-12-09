//! Chunked Argon2id + AES-256-GCM streaming backup encryption (`VSPBENC1`),
//! byte-compatible with `server/internal/transfer/crypto.go`.
//!
//! Uses `argon2` for key derivation and a self-contained, zero-unsafe FIPS-197
//! AES-256 + NIST SP 800-38D GCM implementation so `vesper-dev` needs no extra
//! crate dependency.

use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

use argon2::{Algorithm, Argon2, Params, Version};
use rand::RngCore;
use rand::rngs::OsRng;

pub const ENCRYPTED_EXTENSION: &str = ".vesper.enc";
pub const BACKUP_PASSWORD_SCOPE: &str = "backup:password";

const ENCRYPTED_MAGIC: &[u8; 8] = b"VSPBENC1";
const HEADER_LEN: usize = 38;
const SALT_LEN: usize = 16;
const FRAME_HDR_LEN: usize = 5;
const GCM_TAG_LEN: usize = 16;

const DEFAULT_ARGON_MEMORY_KIB: u32 = 64 * 1024;
const DEFAULT_ARGON_TIME: u32 = 3;
const DEFAULT_ARGON_THREADS: u8 = 1;
const DEFAULT_CHUNK_SIZE: u32 = 64 * 1024;

const MIN_ARGON_MEMORY_KIB: u32 = 1024;
const MAX_ARGON_MEMORY_KIB: u32 = 512 * 1024;
const MIN_ARGON_TIME: u32 = 1;
const MAX_ARGON_TIME: u32 = 32;
const MIN_ARGON_THREADS: u8 = 1;
const MAX_ARGON_THREADS: u8 = 16;
const MIN_CHUNK_SIZE: u32 = 1024;
const MAX_CHUNK_SIZE: u32 = 4 * 1024 * 1024;

const CHUNK_FLAG_CONTINUE: u8 = 0x00;
const CHUNK_FLAG_FINAL: u8 = 0x01;

#[derive(Debug, thiserror::Error)]
pub enum CryptoError {
    #[error("transfer: this backup is encrypted; provide a backup password")]
    PasswordRequired,
    #[error("transfer: incorrect backup password")]
    WrongPassword,
    #[error("transfer: encrypted backup is corrupt or truncated")]
    CorruptArchive,
    #[error("transfer: write on closed encrypt writer")]
    Closed,
    #[error("transfer: kdf error: {0}")]
    Kdf(String),
    #[error("transfer: io error: {0}")]
    Io(#[from] io::Error),
}

#[derive(Clone, Debug)]
struct StreamHeader {
    raw: [u8; HEADER_LEN],
    mem_kib: u32,
    time: u32,
    threads: u8,
    chunk_size: u32,
    salt: [u8; SALT_LEN],
}

/// Reports whether `prefix` begins with the `VSPBENC1` encrypted archive magic.
pub fn has_encrypted_magic(prefix: &[u8]) -> bool {
    prefix.len() >= ENCRYPTED_MAGIC.len() && &prefix[..ENCRYPTED_MAGIC.len()] == ENCRYPTED_MAGIC
}

/// Reports whether `path` is a regular file beginning with `VSPBENC1`.
pub fn is_encrypted_file(path: &Path) -> io::Result<bool> {
    let meta = fs::metadata(path)?;
    if meta.is_dir() {
        return Ok(false);
    }
    let mut f = File::open(path)?;
    let mut magic = [0u8; 8];
    match f.read_exact(&mut magic) {
        Ok(()) => Ok(has_encrypted_magic(&magic)),
        Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => Ok(false),
        Err(e) => Err(e),
    }
}

fn new_header(mem_kib: u32, time: u32, threads: u8, chunk_size: u32) -> StreamHeader {
    let mut salt = [0u8; SALT_LEN];
    OsRng.fill_bytes(&mut salt);
    let mut raw = [0u8; HEADER_LEN];
    raw[0..8].copy_from_slice(ENCRYPTED_MAGIC);
    raw[8..12].copy_from_slice(&mem_kib.to_be_bytes());
    raw[12..16].copy_from_slice(&time.to_be_bytes());
    raw[16] = threads;
    raw[17] = 0;
    raw[18..22].copy_from_slice(&chunk_size.to_be_bytes());
    raw[22..38].copy_from_slice(&salt);
    StreamHeader {
        raw,
        mem_kib,
        time,
        threads,
        chunk_size,
        salt,
    }
}

fn read_stream_header<R: Read>(r: &mut R) -> Result<StreamHeader, CryptoError> {
    let mut raw = [0u8; HEADER_LEN];
    r.read_exact(&mut raw)
        .map_err(|_| CryptoError::CorruptArchive)?;
    if !has_encrypted_magic(&raw) {
        return Err(CryptoError::CorruptArchive);
    }
    let mem_kib = u32::from_be_bytes([raw[8], raw[9], raw[10], raw[11]]);
    let time = u32::from_be_bytes([raw[12], raw[13], raw[14], raw[15]]);
    let threads = raw[16];
    let reserved = raw[17];
    let chunk_size = u32::from_be_bytes([raw[18], raw[19], raw[20], raw[21]]);
    let mut salt = [0u8; SALT_LEN];
    salt.copy_from_slice(&raw[22..38]);

    if reserved != 0
        || !(MIN_ARGON_MEMORY_KIB..=MAX_ARGON_MEMORY_KIB).contains(&mem_kib)
        || !(MIN_ARGON_TIME..=MAX_ARGON_TIME).contains(&time)
        || !(MIN_ARGON_THREADS..=MAX_ARGON_THREADS).contains(&threads)
        || !(MIN_CHUNK_SIZE..=MAX_CHUNK_SIZE).contains(&chunk_size)
    {
        return Err(CryptoError::CorruptArchive);
    }
    Ok(StreamHeader {
        raw,
        mem_kib,
        time,
        threads,
        chunk_size,
        salt,
    })
}

fn derive_stream_cipher(password: &str, h: &StreamHeader) -> Result<Aes256Gcm, CryptoError> {
    let params = Params::new(h.mem_kib, h.time, u32::from(h.threads), Some(32))
        .map_err(|e| CryptoError::Kdf(e.to_string()))?;
    let kdf = Argon2::new(Algorithm::Argon2id, Version::V0x13, params);
    let mut key = [0u8; 32];
    kdf.hash_password_into(password.as_bytes(), &h.salt, &mut key)
        .map_err(|e| CryptoError::Kdf(e.to_string()))?;
    let cipher = Aes256Gcm::new(&key);
    key.fill(0);
    Ok(cipher)
}

fn make_chunk_nonce(chunk_idx: u64, flags: u8) -> [u8; 12] {
    let mut nonce = [0u8; 12];
    nonce[0..8].copy_from_slice(&chunk_idx.to_be_bytes());
    nonce[11] = flags;
    nonce
}

/// Streams plaintext into a chunked Argon2id + AES-256-GCM envelope.
/// Callers must call [`EncryptWriter::finish`] to emit the authenticated final
/// chunk.
pub struct EncryptWriter<W: Write> {
    w: W,
    cipher: Aes256Gcm,
    hdr: [u8; HEADER_LEN],
    chunk_sz: usize,
    buf: Vec<u8>,
    chunk_idx: u64,
    closed: bool,
}

impl<W: Write> EncryptWriter<W> {
    /// Writes the encryption header to `w` and returns a streaming writer.
    pub fn new(w: W, password: &str) -> Result<Self, CryptoError> {
        Self::with_params(
            w,
            password,
            DEFAULT_ARGON_MEMORY_KIB,
            DEFAULT_ARGON_TIME,
            DEFAULT_ARGON_THREADS,
            DEFAULT_CHUNK_SIZE,
        )
    }

    pub(crate) fn with_params(
        mut w: W,
        password: &str,
        mem_kib: u32,
        time: u32,
        threads: u8,
        chunk_size: u32,
    ) -> Result<Self, CryptoError> {
        if password.is_empty() {
            return Err(CryptoError::PasswordRequired);
        }
        let h = new_header(mem_kib, time, threads, chunk_size);
        let cipher = derive_stream_cipher(password, &h)?;
        w.write_all(&h.raw)?;
        let chunk_sz = h.chunk_size as usize;
        Ok(Self {
            w,
            cipher,
            hdr: h.raw,
            chunk_sz,
            buf: Vec::with_capacity(chunk_sz),
            chunk_idx: 0,
            closed: false,
        })
    }

    fn flush_chunk(&mut self, flags: u8) -> Result<(), CryptoError> {
        let nonce = make_chunk_nonce(self.chunk_idx, flags);
        let ct = self.cipher.seal(&nonce, &self.buf, &self.hdr);
        let mut frame_hdr = [0u8; FRAME_HDR_LEN];
        frame_hdr[0] = flags;
        frame_hdr[1..5].copy_from_slice(&(ct.len() as u32).to_be_bytes());
        self.w.write_all(&frame_hdr)?;
        self.w.write_all(&ct)?;
        self.buf.clear();
        self.chunk_idx += 1;
        Ok(())
    }

    /// Flushes any remaining plaintext (including an empty final chunk) with
    /// the final flag so truncation can be detected, and returns the inner writer.
    pub fn finish(mut self) -> Result<W, CryptoError> {
        if !self.closed {
            self.closed = true;
            self.flush_chunk(CHUNK_FLAG_FINAL)?;
            self.buf.fill(0);
        }
        Ok(self.w)
    }
}

impl<W: Write> Write for EncryptWriter<W> {
    fn write(&mut self, mut p: &[u8]) -> io::Result<usize> {
        if self.closed {
            return Err(io::Error::other(CryptoError::Closed.to_string()));
        }
        let total = p.len();
        while !p.is_empty() {
            let take = p.len().min(self.chunk_sz - self.buf.len());
            self.buf.extend_from_slice(&p[..take]);
            p = &p[take..];
            if self.buf.len() == self.chunk_sz {
                self.flush_chunk(CHUNK_FLAG_CONTINUE)
                    .map_err(|e| io::Error::other(e.to_string()))?;
            }
        }
        Ok(total)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.w.flush()
    }
}

/// Reads an encrypted `VSPBENC1` stream from `r` and writes plaintext to `w`.
pub fn decrypt_stream<R: Read, W: Write>(
    r: &mut R,
    w: &mut W,
    password: &str,
) -> Result<(), CryptoError> {
    let h = read_stream_header(r)?;
    if password.is_empty() {
        return Err(CryptoError::PasswordRequired);
    }
    decrypt_stream_with_header(r, w, password, &h)
}

fn decrypt_stream_with_header<R: Read, W: Write>(
    r: &mut R,
    w: &mut W,
    password: &str,
    h: &StreamHeader,
) -> Result<(), CryptoError> {
    let cipher = derive_stream_cipher(password, h)?;
    let overhead = GCM_TAG_LEN as u32;
    let max_ct = h.chunk_size + overhead;
    let mut ct_buf = vec![0u8; max_ct as usize];
    let mut frame_hdr = [0u8; FRAME_HDR_LEN];
    let mut chunk_idx = 0u64;

    loop {
        if r.read_exact(&mut frame_hdr).is_err() {
            return Err(CryptoError::CorruptArchive);
        }
        let flags = frame_hdr[0];
        if flags != CHUNK_FLAG_CONTINUE && flags != CHUNK_FLAG_FINAL {
            return Err(CryptoError::CorruptArchive);
        }
        let ct_len = u32::from_be_bytes([frame_hdr[1], frame_hdr[2], frame_hdr[3], frame_hdr[4]]);
        if ct_len < overhead || ct_len > max_ct {
            return Err(CryptoError::CorruptArchive);
        }
        let ct = &mut ct_buf[..ct_len as usize];
        if r.read_exact(ct).is_err() {
            return Err(CryptoError::CorruptArchive);
        }
        let nonce = make_chunk_nonce(chunk_idx, flags);
        let Some(pt) = cipher.open(&nonce, ct, &h.raw) else {
            return Err(if chunk_idx == 0 {
                CryptoError::WrongPassword
            } else {
                CryptoError::CorruptArchive
            });
        };
        if !pt.is_empty() {
            w.write_all(&pt)?;
        }
        if flags == CHUNK_FLAG_FINAL {
            let mut trailing = [0u8; 1];
            match r.read(&mut trailing) {
                Ok(0) => return Ok(()),
                Ok(_) | Err(_) => return Err(CryptoError::CorruptArchive),
            }
        }
        chunk_idx += 1;
    }
}

/// Decrypts `archive_path` to a `0600` temporary `.zip` file and returns its path.
pub fn decrypt_archive_to_temp(
    archive_path: &Path,
    password: &str,
) -> Result<PathBuf, CryptoError> {
    let mut f = File::open(archive_path)?;
    let h = read_stream_header(&mut f)?;
    if password.is_empty() {
        return Err(CryptoError::PasswordRequired);
    }
    let tmp_path =
        std::env::temp_dir().join(format!("vesper-decrypt-{}.zip", uuid::Uuid::new_v4()));
    let mut tmp = File::create(&tmp_path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&tmp_path, fs::Permissions::from_mode(0o600))?;
    }
    if let Err(err) = decrypt_stream_with_header(&mut f, &mut tmp, password, &h) {
        drop(tmp);
        let _ = fs::remove_file(&tmp_path);
        return Err(err);
    }
    tmp.flush()?;
    Ok(tmp_path)
}

// ---------------------------------------------------------------------------
// Self-contained FIPS-197 AES-256 + NIST SP 800-38D GCM (12-byte nonce, 16-byte tag)
// ---------------------------------------------------------------------------

const SBOX: [u8; 256] = [
    0x63, 0x7c, 0x77, 0x7b, 0xf2, 0x6b, 0x6f, 0xc5, 0x30, 0x01, 0x67, 0x2b, 0xfe, 0xd7, 0xab, 0x76,
    0xca, 0x82, 0xc9, 0x7d, 0xfa, 0x59, 0x47, 0xf0, 0xad, 0xd4, 0xa2, 0xaf, 0x9c, 0xa4, 0x72, 0xc0,
    0xb7, 0xfd, 0x93, 0x26, 0x36, 0x3f, 0xf7, 0xcc, 0x34, 0xa5, 0xe5, 0xf1, 0x71, 0xd8, 0x31, 0x15,
    0x04, 0xc7, 0x23, 0xc3, 0x18, 0x96, 0x05, 0x9a, 0x07, 0x12, 0x80, 0xe2, 0xeb, 0x27, 0xb2, 0x75,
    0x09, 0x83, 0x2c, 0x1a, 0x1b, 0x6e, 0x5a, 0xa0, 0x52, 0x3b, 0xd6, 0xb3, 0x29, 0xe3, 0x2f, 0x84,
    0x53, 0xd1, 0x00, 0xed, 0x20, 0xfc, 0xb1, 0x5b, 0x6a, 0xcb, 0xbe, 0x39, 0x4a, 0x4c, 0x58, 0xcf,
    0xd0, 0xef, 0xaa, 0xfb, 0x43, 0x4d, 0x33, 0x85, 0x45, 0xf9, 0x02, 0x7f, 0x50, 0x3c, 0x9f, 0xa8,
    0x51, 0xa3, 0x40, 0x8f, 0x92, 0x9d, 0x38, 0xf5, 0xbc, 0xb6, 0xda, 0x21, 0x10, 0xff, 0xf3, 0xd2,
    0xcd, 0x0c, 0x13, 0xec, 0x5f, 0x97, 0x44, 0x17, 0xc4, 0xa7, 0x7e, 0x3d, 0x64, 0x5d, 0x19, 0x73,
    0x60, 0x81, 0x4f, 0xdc, 0x22, 0x2a, 0x90, 0x88, 0x46, 0xee, 0xb8, 0x14, 0xde, 0x5e, 0x0b, 0xdb,
    0xe0, 0x32, 0x3a, 0x0a, 0x49, 0x06, 0x24, 0x5c, 0xc2, 0xd3, 0xac, 0x62, 0x91, 0x95, 0xe4, 0x79,
    0xe7, 0xc8, 0x37, 0x6d, 0x8d, 0xd5, 0x4e, 0xa9, 0x6c, 0x56, 0xf4, 0xea, 0x65, 0x7a, 0xae, 0x08,
    0xba, 0x78, 0x25, 0x2e, 0x1c, 0xa6, 0xb4, 0xc6, 0xe8, 0xdd, 0x74, 0x1f, 0x4b, 0xbd, 0x8b, 0x8a,
    0x70, 0x3e, 0xb5, 0x66, 0x48, 0x03, 0xf6, 0x0e, 0x61, 0x35, 0x57, 0xb9, 0x86, 0xc1, 0x1d, 0x9e,
    0xe1, 0xf8, 0x98, 0x11, 0x69, 0xd9, 0x8e, 0x94, 0x9b, 0x1e, 0x87, 0xe9, 0xce, 0x55, 0x28, 0xdf,
    0x8c, 0xa1, 0x89, 0x0d, 0xbf, 0xe6, 0x42, 0x68, 0x41, 0x99, 0x2d, 0x0f, 0xb0, 0x54, 0xbb, 0x16,
];

const RCON: [u8; 7] = [0x01, 0x02, 0x04, 0x08, 0x10, 0x20, 0x40];

pub(crate) struct Aes256Gcm {
    rk: [[u8; 16]; 15],
    h: u128,
}

impl Aes256Gcm {
    pub(crate) fn new(key: &[u8; 32]) -> Self {
        let mut w = [0u32; 60];
        for i in 0..8 {
            w[i] = u32::from_be_bytes([key[4 * i], key[4 * i + 1], key[4 * i + 2], key[4 * i + 3]]);
        }
        for i in 8..60 {
            let mut temp = w[i - 1];
            if i % 8 == 0 {
                temp = sub_word(temp.rotate_left(8)) ^ (u32::from(RCON[i / 8 - 1]) << 24);
            } else if i % 8 == 4 {
                temp = sub_word(temp);
            }
            w[i] = w[i - 8] ^ temp;
        }
        let mut rk = [[0u8; 16]; 15];
        for r in 0..15 {
            for c in 0..4 {
                rk[r][4 * c..4 * c + 4].copy_from_slice(&w[4 * r + c].to_be_bytes());
            }
        }
        let mut me = Self { rk, h: 0 };
        let h_block = me.encrypt_block([0u8; 16]);
        me.h = u128::from_be_bytes(h_block);
        me
    }

    fn encrypt_block(&self, mut s: [u8; 16]) -> [u8; 16] {
        xor_block(&mut s, &self.rk[0]);
        for round in 1..14 {
            for b in &mut s {
                *b = SBOX[*b as usize];
            }
            shift_rows(&mut s);
            mix_columns(&mut s);
            xor_block(&mut s, &self.rk[round]);
        }
        for b in &mut s {
            *b = SBOX[*b as usize];
        }
        shift_rows(&mut s);
        xor_block(&mut s, &self.rk[14]);
        s
    }

    pub(crate) fn seal(&self, nonce: &[u8; 12], plaintext: &[u8], aad: &[u8]) -> Vec<u8> {
        let mut j0 = [0u8; 16];
        j0[..12].copy_from_slice(nonce);
        j0[15] = 1;

        let mut ct = vec![0u8; plaintext.len() + GCM_TAG_LEN];
        self.gctr(j0, plaintext, &mut ct[..plaintext.len()]);
        let tag = self.compute_tag(j0, aad, &ct[..plaintext.len()]);
        ct[plaintext.len()..].copy_from_slice(&tag);
        ct
    }

    pub(crate) fn open(&self, nonce: &[u8; 12], ciphertext: &[u8], aad: &[u8]) -> Option<Vec<u8>> {
        if ciphertext.len() < GCM_TAG_LEN {
            return None;
        }
        let (ct, tag) = ciphertext.split_at(ciphertext.len() - GCM_TAG_LEN);
        let mut j0 = [0u8; 16];
        j0[..12].copy_from_slice(nonce);
        j0[15] = 1;

        let expected = self.compute_tag(j0, aad, ct);
        let mut diff = 0u8;
        for i in 0..GCM_TAG_LEN {
            diff |= expected[i] ^ tag[i];
        }
        if diff != 0 {
            return None;
        }
        let mut pt = vec![0u8; ct.len()];
        self.gctr(j0, ct, &mut pt);
        Some(pt)
    }

    fn gctr(&self, j0: [u8; 16], input: &[u8], output: &mut [u8]) {
        let mut ctr = j0;
        for (in_chunk, out_chunk) in input.chunks(16).zip(output.chunks_mut(16)) {
            inc32(&mut ctr);
            let ks = self.encrypt_block(ctr);
            for i in 0..in_chunk.len() {
                out_chunk[i] = in_chunk[i] ^ ks[i];
            }
        }
    }

    fn compute_tag(&self, j0: [u8; 16], aad: &[u8], ct: &[u8]) -> [u8; 16] {
        let mut y = 0u128;
        for chunk in aad.chunks(16) {
            let mut blk = [0u8; 16];
            blk[..chunk.len()].copy_from_slice(chunk);
            y = gf128_mul(y ^ u128::from_be_bytes(blk), self.h);
        }
        for chunk in ct.chunks(16) {
            let mut blk = [0u8; 16];
            blk[..chunk.len()].copy_from_slice(chunk);
            y = gf128_mul(y ^ u128::from_be_bytes(blk), self.h);
        }
        let mut len_blk = [0u8; 16];
        len_blk[..8].copy_from_slice(&((aad.len() as u64) * 8).to_be_bytes());
        len_blk[8..].copy_from_slice(&((ct.len() as u64) * 8).to_be_bytes());
        y = gf128_mul(y ^ u128::from_be_bytes(len_blk), self.h);

        let e_j0 = u128::from_be_bytes(self.encrypt_block(j0));
        (y ^ e_j0).to_be_bytes()
    }
}

fn sub_word(w: u32) -> u32 {
    let b = w.to_be_bytes();
    u32::from_be_bytes([
        SBOX[b[0] as usize],
        SBOX[b[1] as usize],
        SBOX[b[2] as usize],
        SBOX[b[3] as usize],
    ])
}

fn xor_block(s: &mut [u8; 16], rk: &[u8; 16]) {
    for i in 0..16 {
        s[i] ^= rk[i];
    }
}

fn shift_rows(s: &mut [u8; 16]) {
    let t = *s;
    s[1] = t[5];
    s[5] = t[9];
    s[9] = t[13];
    s[13] = t[1];
    s[2] = t[10];
    s[6] = t[14];
    s[10] = t[2];
    s[14] = t[6];
    s[3] = t[15];
    s[7] = t[3];
    s[11] = t[7];
    s[15] = t[11];
}

fn xtime(a: u8) -> u8 {
    (a << 1) ^ if (a & 0x80) != 0 { 0x1b } else { 0 }
}

fn mix_columns(s: &mut [u8; 16]) {
    for c in 0..4 {
        let i = 4 * c;
        let (a0, a1, a2, a3) = (s[i], s[i + 1], s[i + 2], s[i + 3]);
        let t = a0 ^ a1 ^ a2 ^ a3;
        s[i] ^= t ^ xtime(a0 ^ a1);
        s[i + 1] ^= t ^ xtime(a1 ^ a2);
        s[i + 2] ^= t ^ xtime(a2 ^ a3);
        s[i + 3] ^= t ^ xtime(a3 ^ a0);
    }
}

fn inc32(ctr: &mut [u8; 16]) {
    let v = u32::from_be_bytes([ctr[12], ctr[13], ctr[14], ctr[15]]).wrapping_add(1);
    ctr[12..16].copy_from_slice(&v.to_be_bytes());
}

/// Multiplication in GF(2^128) with polynomial x^128 + x^7 + x^2 + x + 1
/// (NIST SP 800-38D Algorithm 1).
fn gf128_mul(x: u128, mut v: u128) -> u128 {
    const R: u128 = 0xe100_0000_0000_0000_0000_0000_0000_0000;
    let mut z = 0u128;
    for i in 0..128 {
        if ((x >> (127 - i)) & 1) != 0 {
            z ^= v;
        }
        let lsb = (v & 1) != 0;
        v >>= 1;
        if lsb {
            v ^= R;
        }
    }
    z
}
