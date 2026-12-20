//! Пользовательские файлы не отправляются в API. Храним только пути.
use crate::{
    audio::{decode::Decoded, stream::Buf},
    config,
};
use std::{
    collections::BTreeMap,
    io,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, OnceLock},
};

pub(crate) const LABEL: &str = "Локальный";
type Paths = BTreeMap<String, PathBuf>;
static PATHS: OnceLock<Mutex<Result<Paths, String>>> = OnceLock::new();

fn read(path: &Path) -> Result<Paths, String> {
    match std::fs::read(path) {
        Ok(bytes) => {
            serde_json::from_slice(&bytes).map_err(|e| format!("Ошибка чтения подмен: {e}"))
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Paths::new()),
        Err(e) => Err(e.to_string()),
    }
}

fn paths() -> &'static Mutex<Result<Paths, String>> {
    PATHS.get_or_init(|| Mutex::new(read(&config::dir().join("local-audio.json"))))
}

pub fn path(id: &str) -> Option<PathBuf> {
    paths().lock().ok()?.as_ref().ok()?.get(id).cloned()
}

pub(crate) fn open(file: &Path) -> Result<(Arc<Buf>, Decoded, String), String> {
    let buf = Buf::local(file).map_err(|e| e.to_string())?;
    let audio = Decoded::open(buf.reader())?;
    Ok((buf, audio, LABEL.into()))
}

fn save(file: &Path, entries: &Paths) -> Result<(), String> {
    let temp = file.with_extension("tmp");
    let bytes = serde_json::to_vec(entries).map_err(|e| e.to_string())?;
    config::write_private(&temp, &bytes)
        .and_then(|_| std::fs::rename(&temp, file))
        .map_err(|e| e.to_string())
}

pub fn set(id: String, file: Option<PathBuf>) -> Result<(), String> {
    if let Some(p) = &file {
        let (_, mut decoder, _) =
            open(p).map_err(|_| "Не удалось открыть аудио. Выберите MP3, FLAC или M4A")?;
        decoder.next().ok_or("В файле нет звука")?;
    }
    let dir = config::dir();
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let mut locked = paths().lock().unwrap();
    let entries = locked.as_mut().map_err(|e| e.clone())?;
    let mut next = entries.clone();
    if let Some(p) = file {
        next.insert(id, p);
    } else {
        next.remove(&id);
    }
    save(&dir.join("local-audio.json"), &next)?;
    *entries = next;
    Ok(())
}

#[test]
fn local_playback_and_persistence() {
    let p = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/silence.mp3");
    let (buf, mut audio, _) = open(&p).unwrap();
    assert!(buf.done() && audio.next().is_some());
    assert!(open(Path::new(env!("CARGO_MANIFEST_DIR"))).is_err());
    let dir = std::env::temp_dir().join(format!("ym-local-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let file = dir.join("paths.json");
    let entries = Paths::from([("7".into(), p)]);
    save(&file, &entries).unwrap();
    assert_eq!(read(&file).unwrap(), entries);
    save(&file, &Paths::new()).unwrap();
    assert!(read(&file).unwrap().is_empty());
    std::fs::remove_file(file).unwrap();
    std::fs::remove_dir(dir).unwrap();
}
