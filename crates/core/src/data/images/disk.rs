//! Сжатые обложки в каталоге кэша Android. Доступ только из потоков загрузчика.
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
#[cfg(target_os = "android")]
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, SystemTime};

#[cfg(target_os = "android")]
const LIMIT: u64 = 128 << 20;
const TTL: Duration = Duration::from_secs(7 * 86400);

pub(super) fn path(url: &str) -> PathBuf {
    crate::config::cache_dir()
        .join("covers-v1")
        .join(format!("{:x}", Sha256::digest(url)))
}

pub(super) fn read(file: &Path) -> Option<Vec<u8>> {
    let age = file.metadata().ok()?.modified().ok()?.elapsed().ok()?;
    (age < TTL).then(|| fs::read(file).ok()).flatten()
}

#[derive(Default)]
struct Index {
    files: BTreeMap<(SystemTime, PathBuf), u64>,
    bytes: u64,
}

impl Index {
    fn scan(dir: &Path) -> Self {
        let mut index = Self::default();
        if let Ok(entries) = fs::read_dir(dir) {
            for entry in entries.flatten() {
                let Ok(meta) = entry.metadata() else { continue };
                if !meta.is_file() {
                    continue;
                }
                let time = meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
                if time.elapsed().is_ok_and(|age| age >= TTL) || entry.path().extension().is_some()
                {
                    let _ = fs::remove_file(entry.path());
                    continue;
                }
                index.files.insert((time, entry.path()), meta.len());
                index.bytes += meta.len();
            }
        }
        index
    }

    fn put(&mut self, file: &Path, data: &[u8], limit: u64) -> std::io::Result<()> {
        let size = data.len() as u64;
        if size > limit {
            return Ok(());
        }
        let tmp = file.with_extension("tmp");
        fs::write(&tmp, data)?;
        fs::rename(tmp, file)?;
        self.files.retain(|(_, path), bytes| {
            if path != file {
                return true;
            }
            self.bytes -= *bytes;
            false
        });
        self.files
            .insert((SystemTime::now(), file.to_owned()), size);
        self.bytes += size;
        while self.bytes > limit {
            let Some(((_, old), len)) = self.files.pop_first() else {
                break;
            };
            let _ = fs::remove_file(old);
            self.bytes -= len;
        }
        Ok(())
    }
}

#[cfg(target_os = "android")]
pub(super) fn store(file: &Path, bytes: &[u8]) {
    static INDEX: OnceLock<Mutex<Index>> = OnceLock::new();
    let Some(dir) = file.parent() else { return };
    if fs::create_dir_all(dir).is_err() {
        return;
    }
    let index = INDEX.get_or_init(|| Mutex::new(Index::scan(dir)));
    if let Ok(mut index) = index.lock() {
        let _ = index.put(file, bytes, LIMIT);
    }
}

#[test]
fn restart_replace_and_evict() {
    assert_ne!(path("a"), path("b"));
    let dir = std::env::temp_dir().join(format!("ym-covers-{}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    let (a, b) = (dir.join("a"), dir.join("b"));
    Index::default().put(&a, b"old", 6).unwrap();
    let mut index = Index::scan(&dir);
    index.put(&a, b"new", 6).unwrap();
    assert_eq!(index.bytes, 3);
    assert_eq!(read(&a).unwrap(), b"new");
    index.put(&b, b"next", 6).unwrap();
    assert!(read(&a).is_none());
    assert_eq!(read(&b).unwrap(), b"next");
    fs::remove_dir_all(dir).unwrap();
}
