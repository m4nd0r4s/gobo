//! The files a game reads (scripts, UI documents, scenes, the input map, fonts), from the disk or
//! from a *pack* mounted in memory.
//!
//! A browser has no disk: a web export (`prism export --target web`) packs the game's text files
//! into one blob that the binary embeds, and mounts it at startup with [`mount_pack`]. Every reader
//! of Gobo goes through [`read`], [`read_to_string`], [`is_file`], [`is_dir`] and [`list_files`]:
//! with a pack mounted they answer from it (a path not in the pack falls back to the disk, which on
//! the web fails as before); without one they are `std::fs`.
//!
//! Paths in a pack are relative and use `/` (`scripts/game.gobo`, `assets/ui/menu.ui.ron`); a path
//! asked for is normalised the same way (a leading `./` or `/` is dropped), so a game whose root is
//! `""` on the web finds `scripts/` and `assets/`. Writes ([`write`]) go to the pack when one is
//! mounted (they last until the page is closed).
//!
//! The pack format ([`encode_pack`]): `b"GOBOPACK"`, a `u32` count, then per file a `u32` path
//! length, the UTF-8 path, a `u32` data length and the bytes (little endian).

use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{OnceLock, RwLock};

const MAGIC: &[u8; 8] = b"GOBOPACK";

/// The files of a pack: path to bytes.
type Files = BTreeMap<String, Vec<u8>>;

fn pack() -> &'static RwLock<Option<Files>> {
    static PACK: OnceLock<RwLock<Option<Files>>> = OnceLock::new();
    PACK.get_or_init(|| RwLock::new(None))
}

/// The key of a path in the pack: `/`-separated, without a leading `./` or `/`.
fn key(path: &Path) -> String {
    let s = path.to_string_lossy().replace('\\', "/");
    let mut s = s.as_str();
    loop {
        if let Some(r) = s.strip_prefix("./") {
            s = r;
        } else if let Some(r) = s.strip_prefix('/') {
            s = r;
        } else {
            break;
        }
    }
    s.trim_end_matches('/').to_string()
}

/// Encode files (`(relative path, bytes)`) as a pack.
pub fn encode_pack<'a>(files: impl IntoIterator<Item = (&'a str, &'a [u8])>) -> Vec<u8> {
    let files: Vec<_> = files.into_iter().collect();
    let mut out = MAGIC.to_vec();
    out.extend((files.len() as u32).to_le_bytes());
    for (p, d) in files {
        let p = key(Path::new(p));
        out.extend((p.len() as u32).to_le_bytes());
        out.extend(p.as_bytes());
        out.extend((d.len() as u32).to_le_bytes());
        out.extend(d);
    }
    out
}

/// Decode a pack into `path -> bytes`.
pub fn decode_pack(bytes: &[u8]) -> Result<BTreeMap<String, Vec<u8>>, String> {
    let bad = || "not a Gobo pack (truncated or wrong magic)".to_string();
    if bytes.len() < 12 || &bytes[..8] != MAGIC {
        return Err(bad());
    }
    let mut at = 8usize;
    let u32_at = |at: &mut usize| -> Result<usize, String> {
        let b = bytes.get(*at..*at + 4).ok_or_else(bad)?;
        *at += 4;
        Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as usize)
    };
    let n = u32_at(&mut at)?;
    let mut out = BTreeMap::new();
    for _ in 0..n {
        let pl = u32_at(&mut at)?;
        let p = bytes.get(at..at + pl).ok_or_else(bad)?;
        at += pl;
        let dl = u32_at(&mut at)?;
        let d = bytes.get(at..at + dl).ok_or_else(bad)?;
        at += dl;
        out.insert(String::from_utf8_lossy(p).into_owned(), d.to_vec());
    }
    Ok(out)
}

/// Mount a pack: from now on the readers answer from it first. An empty blob mounts nothing.
/// Returns the number of files.
pub fn mount_pack(bytes: &[u8]) -> Result<usize, String> {
    if bytes.is_empty() {
        return Ok(0);
    }
    let files = decode_pack(bytes)?;
    let n = files.len();
    *pack().write().unwrap_or_else(|e| e.into_inner()) = Some(files);
    Ok(n)
}

/// Whether a pack is mounted.
pub fn is_mounted() -> bool {
    pack().read().map(|p| p.is_some()).unwrap_or(false)
}

/// Unmount the pack (tests).
pub fn unmount() {
    *pack().write().unwrap_or_else(|e| e.into_inner()) = None;
}

fn from_pack<T>(path: &Path, f: impl FnOnce(&BTreeMap<String, Vec<u8>>, &str) -> T) -> Option<T> {
    let g = pack().read().ok()?;
    let files = g.as_ref()?;
    Some(f(files, &key(path)))
}

/// The bytes of a file.
pub fn read(path: &Path) -> io::Result<Vec<u8>> {
    match from_pack(path, |f, k| f.get(k).cloned()) {
        Some(Some(d)) => return Ok(d),
        // the web has no disk: a file not in the pack is not found (not "unsupported")
        Some(None) if cfg!(target_arch = "wasm32") => {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                format!("{} is not in the pack", path.display()),
            ));
        }
        _ => {}
    }
    std::fs::read(path)
}

/// The text of a file.
pub fn read_to_string(path: &Path) -> io::Result<String> {
    let d = read(path)?;
    String::from_utf8(d).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
}

/// Whether `path` is a file (in the pack, or on disk).
pub fn is_file(path: &Path) -> bool {
    from_pack(path, |f, k| f.contains_key(k)).unwrap_or(false) || path.is_file()
}

/// Whether `path` is a folder (a prefix of a packed file, or a folder on disk).
pub fn is_dir(path: &Path) -> bool {
    from_pack(path, |f, k| {
        let pre = if k.is_empty() {
            String::new()
        } else {
            format!("{k}/")
        };
        f.keys().any(|p| p.starts_with(&pre))
    })
    .unwrap_or(false)
        || path.is_dir()
}

/// Every file under `dir` (recursively), sorted: from the pack when it has files there, else
/// from the disk (folders whose name starts with `.`, `target` and `node_modules` are skipped).
pub fn list_files(dir: &Path) -> io::Result<Vec<PathBuf>> {
    if let Some(found) = from_pack(dir, |f, k| {
        let pre = if k.is_empty() {
            String::new()
        } else {
            format!("{k}/")
        };
        f.keys()
            .filter(|p| p.starts_with(&pre))
            .map(|p| dir.join(&p[pre.len()..]))
            .collect::<Vec<_>>()
    }) && !found.is_empty()
    {
        return Ok(found);
    }
    let mut out = Vec::new();
    walk(dir, 0, &mut out)?;
    out.sort();
    Ok(out)
}

fn walk(dir: &Path, depth: u32, out: &mut Vec<PathBuf>) -> io::Result<()> {
    if depth > 12 {
        return Ok(());
    }
    for e in std::fs::read_dir(dir)? {
        let p = e?.path();
        let name = p
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        if name.starts_with('.') || name == "target" || name == "node_modules" {
            continue;
        }
        if p.is_dir() {
            walk(&p, depth + 1, out)?;
        } else {
            out.push(p);
        }
    }
    Ok(())
}

/// Write a file: into the pack when one is mounted (kept in memory), else to the disk.
pub fn write(path: &Path, data: &[u8]) -> io::Result<()> {
    {
        let mut g = pack().write().unwrap_or_else(|e| e.into_inner());
        if let Some(files) = g.as_mut() {
            files.insert(key(path), data.to_vec());
            return Ok(());
        }
    }
    if let Some(dir) = path.parent()
        && !dir.as_os_str().is_empty()
    {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(path, data)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pack_round_trip_and_reads() {
        let blob = encode_pack([
            ("scripts/game.gobo", b"fn main() {}".as_slice()),
            ("./assets/ui/menu.ui.ron", b"()".as_slice()),
        ]);
        let files = decode_pack(&blob).unwrap();
        assert_eq!(files.len(), 2);
        assert!(files.contains_key("assets/ui/menu.ui.ron"));
        assert!(decode_pack(b"nope").is_err());

        assert_eq!(mount_pack(&blob).unwrap(), 2);
        assert_eq!(
            read_to_string(Path::new("scripts/game.gobo")).unwrap(),
            "fn main() {}"
        );
        assert_eq!(
            read_to_string(Path::new("/scripts/game.gobo")).unwrap(),
            "fn main() {}"
        );
        assert!(is_file(Path::new("assets/ui/menu.ui.ron")));
        assert!(is_dir(Path::new("assets")));
        assert!(is_dir(Path::new("scripts")));
        assert!(!is_dir(Path::new("nope_dir_x")));
        let l = list_files(Path::new("scripts")).unwrap();
        assert_eq!(l, vec![PathBuf::from("scripts/game.gobo")]);
        write(Path::new("save/slot.ron"), b"(a: 1)").unwrap();
        assert_eq!(read(Path::new("save/slot.ron")).unwrap(), b"(a: 1)");
        unmount();
        assert!(!is_mounted());
    }
}
