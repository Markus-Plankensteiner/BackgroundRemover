//! Turns a downloaded model into its optimized version.
//!
//! The published models need more graphics memory than necessary or contain steps DirectML refuses. The app
//! downloads the original from its author and applies a small patch, which leaves the weights untouched.
//! Format: see tools/make_patch.py.

use anyhow::{Context, Result, bail, ensure};
use sha2::{Digest, Sha256};
use std::fs::File;
use std::io::{BufWriter, Read, Seek, SeekFrom, Write};
use std::path::Path;

/// Writes the optimized version of `source` to `target` and returns its size and SHA-256.
pub fn apply(source: &Path, patch: &[u8], target: &Path) -> Result<(u64, String)> {
    let steps = zstd::decode_all(patch).context("damaged patch")?;
    ensure!(steps.starts_with(b"BRP1"), "unknown patch format");
    let mut s = File::open(source)?;
    let mut t = BufWriter::with_capacity(1 << 20, File::create(target)?);
    let (mut hash, mut size, mut at) = (Sha256::new(), 0u64, 4);
    let mut buf = vec![0u8; 1 << 20];
    let number = |at: &mut usize| -> Result<u64> {
        let b = steps.get(*at..*at + 8).context("damaged patch")?;
        *at += 8;
        Ok(u64::from_le_bytes(b.try_into()?))
    };
    while at < steps.len() {
        at += 1;
        match steps[at - 1] {
            0 => {
                let (from, mut left) = (number(&mut at)?, number(&mut at)?);
                s.seek(SeekFrom::Start(from))?;
                size += left;
                while left > 0 {
                    let n = buf.len().min(left as usize);
                    s.read_exact(&mut buf[..n])?;
                    hash.update(&buf[..n]);
                    t.write_all(&buf[..n])?;
                    left -= n as u64;
                }
            }
            1 => {
                let n = number(&mut at)? as usize;
                let b = steps.get(at..at.saturating_add(n)).context("damaged patch")?;
                hash.update(b);
                t.write_all(b)?;
                at += n;
                size += n as u64;
            }
            k => bail!("unknown step {k} in the patch"),
        }
    }
    t.flush()?;
    Ok((size, hex(&hash.finalize())))
}

pub fn hex(b: &[u8]) -> String {
    b.iter().map(|b| format!("{b:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn copies_and_inserts() {
        let dir = std::env::temp_dir().join(format!("br_patch_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (a, b) = (dir.join("a"), dir.join("b"));
        std::fs::write(&a, b"hello wonderful world").unwrap();
        let mut p = b"BRP1".to_vec();
        for (from, n) in [(0u64, 6u64), (16, 5)] {
            p.push(0);
            p.extend(from.to_le_bytes());
            p.extend(n.to_le_bytes());
            if from == 0 {
                p.push(1);
                p.extend(4u64.to_le_bytes());
                p.extend(b"new ");
            }
        }
        let (size, sha) = apply(&a, &zstd::encode_all(&p[..], 3).unwrap(), &b).unwrap();
        let out = std::fs::read(&b).unwrap();
        assert_eq!(out, b"hello new world");
        assert_eq!((size, sha), (15, hex(&Sha256::digest(&out))));
        // A cut off patch is an error, never a wrong file that looks fine.
        assert!(apply(&a, &zstd::encode_all(&p[..p.len() - 3], 3).unwrap(), &b).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
