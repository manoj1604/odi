//! An ODI as a folder. `odi unpack app.odi` turns the file into a real folder
//! of the same name, so a plain `cd app.odi` goes in (any shell, nothing set
//! up); `odi pack app.odi` turns it back into the file, with the same digest
//! when nothing in it changed. Every command that takes a file takes the
//! folder too (it's packed for them, once per change, in odi's cache).
//!
//! The folder holds what the file holds (app/, static/, runtime/, meta/),
//! plus its manifest (odi.manifest.json) and any signatures
//! (odi.signatures.json), which aren't entries in the file.

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{anyhow, bail, Context, Result};
use odi_format::{digest_string, write_signed, Manifest, Reader, Signatures, TOP_LEVEL};
use sha2::{Digest as _, Sha256};

use crate::flags;
use crate::{walk, Step};

pub const MANIFEST: &str = "odi.manifest.json";
pub const SIGNATURES: &str = "odi.signatures.json";

/// Whether p is an unpacked ODI (a folder with its manifest).
pub fn is_folder(p: &Path) -> bool {
    p.is_dir() && p.join(MANIFEST).is_file()
}

/// The ODI file for a local path: p itself, or, for an unpacked folder, the
/// folder packed (kept in odi's cache until the folder changes).
pub fn local_file(p: &Path) -> Result<PathBuf> {
    if !p.is_dir() {
        return Ok(p.to_path_buf());
    }
    if !is_folder(p) {
        bail!("{} is a folder, not an ODI (no {MANIFEST} in it)", p.display());
    }
    let abs = fs::canonicalize(p)?;
    let place = hex::encode(Sha256::digest(abs.as_os_str().as_encoded_bytes()));
    let state = state_of(&abs)?;
    let dir = crate::run::cache_base()?.join("folders");
    fs::create_dir_all(&dir)?;
    let out = dir.join(format!("{}-{}.odi", &place[..16], &state[..16]));
    if out.is_file() {
        return Ok(out);
    }
    // (One packed copy per folder: the older ones go.)
    for e in fs::read_dir(&dir)?.flatten() {
        if e.file_name().to_string_lossy().starts_with(&place[..16]) {
            let _ = fs::remove_file(e.path());
        }
    }
    pack_to(&abs, &out)?;
    Ok(out)
}

/// What the folder holds, as a hash of every name, size, mode and time: it
/// changes when anything in it does.
fn state_of(dir: &Path) -> Result<String> {
    let mut h = Sha256::new();
    walk(dir, &mut |p, m| {
        let rel = crate::rel_slash(dir, p)?;
        let t = m.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).unwrap_or_default();
        h.update(format!("{rel}\0{}\0{:o}\0{}\0", m.len(), crate::mode_of(m), t.as_nanos()).as_bytes());
        Ok(Step::Continue)
    })?;
    Ok(hex::encode(h.finalize()))
}

/// What in the folder isn't part of the ODI (and would be lost packing it).
fn strays(dir: &Path) -> Result<Vec<String>> {
    let mut out = Vec::new();
    for e in fs::read_dir(dir)?.flatten() {
        let n = e.file_name().to_string_lossy().into_owned();
        let known = TOP_LEVEL.contains(&n.as_str()) && e.path().is_dir();
        if !known && n != MANIFEST && n != SIGNATURES && n != ".DS_Store" {
            out.push(n);
        }
    }
    out.sort();
    Ok(out)
}

/// Packs the folder into out (signatures that still match go with it);
/// returns the digest and how many signatures no longer matched.
fn pack_to(dir: &Path, out: &Path) -> Result<([u8; 32], usize)> {
    let stray = strays(dir)?;
    if !stray.is_empty() {
        bail!(
            "{}: {} isn't part of an ODI (only app/, static/, runtime/, meta/ and {MANIFEST} are): move it out first",
            dir.display(),
            stray.join(", ")
        );
    }
    let b = fs::read(dir.join(MANIFEST)).with_context(|| format!("{}", dir.join(MANIFEST).display()))?;
    let mut m: Manifest = serde_json::from_slice(&b).with_context(|| format!("{MANIFEST} in {}", dir.display()))?;
    let d = crate::pack(dir, &mut m, out)?;
    let sigs: Signatures = match fs::read(dir.join(SIGNATURES)) {
        Ok(b) => serde_json::from_slice(&b).with_context(|| format!("{SIGNATURES} in {}", dir.display()))?,
        Err(_) => Signatures::default(),
    };
    let all = sigs.signatures.len();
    let keep: Vec<_> = sigs.signatures.into_iter().filter(|s| s.check(&d).is_ok()).collect();
    let dropped = all - keep.len();
    if !keep.is_empty() {
        let rd = Reader::open(out)?;
        let tmp = sibling(out, "signing");
        let r = (|| -> Result<()> {
            let mut w = std::io::BufWriter::new(fs::File::create(&tmp)?);
            write_signed(&rd, &Signatures { signatures: keep }, &mut w)?;
            std::io::Write::flush(&mut w)?;
            Ok(())
        })();
        drop(rd);
        if let Err(e) = r {
            let _ = fs::remove_file(&tmp);
            return Err(e);
        }
        fs::rename(&tmp, out)?;
    }
    Ok((d, dropped))
}

/// A name next to p for work in progress: p.WHAT-PID.
pub fn sibling(p: &Path, what: &str) -> PathBuf {
    let mut s = p.as_os_str().to_owned();
    s.push(format!(".{what}-{}", std::process::id()));
    PathBuf::from(s)
}

/// odi pack app.odi, for a folder named NAME.odi and no -o: the folder
/// becomes the file again, in its place.
pub fn pack_in_place(dir: &Path) -> Result<()> {
    let tmp = sibling(dir, "packing");
    let (d, dropped) = match pack_to(dir, &tmp) {
        Ok(r) => r,
        Err(e) => {
            let _ = fs::remove_file(&tmp);
            return Err(e);
        }
    };
    fs::remove_dir_all(dir).with_context(|| format!("removing the folder {}", dir.display()))?;
    fs::rename(&tmp, dir)?;
    println!("{} {}", dir.display(), digest_string(&d));
    if dropped > 0 {
        eprintln!("odi: note: {dropped} signature(s) no longer match what's in it, so they were left out");
    }
    Ok(())
}

/// Unpacks file into dir (an unpacked ODI, replaced), and removes file: a new
/// build where the old one was unpacked.
pub fn into_folder(file: &Path, dir: &Path) -> Result<()> {
    let stray = strays(dir)?;
    if !stray.is_empty() {
        let _ = fs::remove_file(file);
        bail!("{}: {} isn't part of an ODI and would be lost: move it out first", dir.display(), stray.join(", "));
    }
    let rd = Reader::open(file)?;
    let tmp = sibling(dir, "unpacking");
    if let Err(e) = fill(&rd, &tmp) {
        let _ = fs::remove_dir_all(&tmp);
        return Err(e);
    }
    drop(rd);
    fs::remove_dir_all(dir).with_context(|| format!("replacing the folder {}", dir.display()))?;
    fs::rename(&tmp, dir)?;
    fs::remove_file(file)?;
    Ok(())
}

/// Writes rd's files, manifest and signatures into dir (new).
fn fill(rd: &Reader, dir: &Path) -> Result<()> {
    let manifest: serde_json::Value = serde_json::from_slice(&rd.manifest_json).context("its manifest")?;
    let sigs = Signatures { signatures: rd.signatures.clone() };
    crate::extract(rd, dir)?;
    fs::write(dir.join(MANIFEST), serde_json::to_string_pretty(&manifest)? + "\n")?;
    if !sigs.signatures.is_empty() {
        fs::write(dir.join(SIGNATURES), serde_json::to_string_pretty(&sigs)? + "\n")?;
    }
    Ok(())
}

pub fn cmd_unpack(args: &[String]) -> Result<()> {
    const U: &str = "odi unpack FILE|NAMESPACE/NAME[:TAG]";
    let (_, pos) = flags::parse(&[] as &[flags::Spec], args, U)?;
    let [src] = pos.as_slice() else { bail!("usage: {U}") };
    let p = Path::new(src);
    if is_folder(p) {
        bail!("{src} is already a folder: cd {src} (odi pack {src} makes it one file again)");
    }
    // A file: becomes a folder in its place. A name on the hub: a folder
    // here, named after it.
    let (rd, out, replace) = if p.is_file() {
        let rd = Reader::open(p).with_context(|| src.clone())?;
        (rd, p.to_path_buf(), true)
    } else if p.exists() {
        bail!("{src} isn't an ODI file");
    } else {
        let (rd, _) = crate::hub::open_any(src)?;
        let out = PathBuf::from(format!("{}.odi", rd.manifest.name));
        if out.exists() {
            bail!("{} is already here", out.display());
        }
        (rd, out, false)
    };
    if !rd.manifest.parts.is_empty() {
        bail!("{src} is a set: its parts aren't inside it, so it can't be one folder");
    }
    let tmp = sibling(&out, "unpacking");
    if let Err(e) = fill(&rd, &tmp) {
        let _ = fs::remove_dir_all(&tmp);
        return Err(e);
    }
    drop(rd);
    if replace {
        fs::remove_file(&out)?;
    }
    fs::rename(&tmp, &out).map_err(|e| anyhow!("{}: {e}", out.display()))?;
    let n = out.display();
    println!("{n} is a folder now: cd {n}  (odi pack {n} makes it one file again)");
    Ok(())
}
