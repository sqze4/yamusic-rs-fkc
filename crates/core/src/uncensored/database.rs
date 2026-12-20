use super::{enabled, parse, Arc, Catalog, Mutex, Ordering, LIST};
use crate::config;
use reqwest::{
    blocking::Client,
    header::{ETAG, IF_NONE_MATCH},
    StatusCode,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    io::Read,
    path::Path,
    sync::{
        atomic::{AtomicBool, AtomicU64},
        Once,
    },
    time::{Duration, Instant},
};

const MAX: u64 = 32 * 1024 * 1024;
static REFRESH: Mutex<()> = Mutex::new(());
static ACTIVE: AtomicBool = AtomicBool::new(false);
static REV: AtomicU64 = AtomicU64::new(0);
static STATE: Mutex<State> = Mutex::new(State {
    data: None,
    next: None,
    message: String::new(),
});

#[derive(Serialize, Deserialize)]
struct Saved {
    etag: String,
    updated: i64,
    body: String,
}

struct Data {
    db: Arc<Catalog>,
    etag: String,
    updated: i64,
    version: String,
}
struct State {
    data: Option<Data>,
    next: Option<Instant>,
    message: String,
}

fn version(body: &str) -> String {
    format!("{:x}", Sha256::digest(body.as_bytes()))
}

impl Saved {
    fn decode(&self) -> Option<Data> {
        if self.body.len() > MAX as usize {
            return None;
        }
        let db = parse(&serde_json::from_str(&self.body).ok()?)?;
        if db.audio.is_empty() {
            return None;
        }
        Some(Data {
            db: Arc::new(db),
            etag: self.etag.clone(),
            updated: self.updated,
            version: version(&self.body),
        })
    }
    fn save(&self, path: &Path) -> std::io::Result<()> {
        let temp = path.with_extension("tmp");
        config::write_private(&temp, &serde_json::to_vec(self)?)?;
        std::fs::rename(temp, path)
    }
}

fn read(path: &Path) -> Option<Data> {
    let f = std::fs::File::open(path).ok()?;
    if f.metadata().ok()?.len() > MAX * 2 {
        return None;
    }
    serde_json::from_slice::<Saved>(&std::fs::read(path).ok()?)
        .ok()?
        .decode()
}

fn install(data: Data) {
    let mut state = STATE.lock().unwrap();
    let old = state.data.replace(data);
    REV.fetch_add(1, Ordering::Release);
    drop(state);
    drop(old);
}

fn update(path: &Path) -> Option<&'static str> {
    let (etag, old) = STATE
        .lock()
        .ok()?
        .data
        .as_ref()
        .map(|d| (d.etag.clone(), d.version.clone()))
        .unwrap_or_default();
    let mut req = Client::builder()
        .timeout(Duration::from_secs(8))
        .gzip(true)
        .build()
        .ok()?
        .get(LIST);
    if !etag.is_empty() && path.is_file() {
        req = req.header(IF_NONE_MATCH, etag);
    }
    let res = req.send().ok()?;
    if res.status() == StatusCode::NOT_MODIFIED && !old.is_empty() {
        return Some("База актуальна");
    }
    if res.status() != StatusCode::OK {
        return None;
    }
    let etag = res
        .headers()
        .get(ETAG)
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default()
        .to_owned();
    let mut body = String::new();
    res.take(MAX + 1).read_to_string(&mut body).ok()?;
    if body.len() > MAX as usize {
        return None;
    }
    if version(&body) == old && path.is_file() {
        return Some("База актуальна");
    }
    let saved = Saved {
        etag,
        body,
        updated: chrono::Utc::now().timestamp(),
    };
    let mut data = saved.decode()?;
    if !enabled() {
        return None;
    }
    // Сначала проверяем новую базу, затем атомарно заменяем сохранённую.
    let persisted = std::fs::create_dir_all(config::cache_dir())
        .and_then(|_| saved.save(path))
        .is_ok();
    if !persisted {
        data.etag.clear();
    }
    install(data);
    Some(if persisted {
        "База обновлена"
    } else {
        "Не удалось записать кэш"
    })
}

pub fn generation() -> u64 {
    REV.load(Ordering::Acquire)
}

pub fn status() -> (String, String) {
    let s = STATE.lock().unwrap();
    let label = if ACTIVE.load(Ordering::Relaxed) {
        "Проверка…"
    } else {
        &s.message
    };
    let Some(d) = &s.data else {
        return (label.to_string(), String::new());
    };
    let date = chrono::DateTime::from_timestamp(d.updated, 0)
        .map(|d| {
            d.with_timezone(&chrono::Local)
                .format("%d.%m.%Y %H:%M")
                .to_string()
        })
        .unwrap_or_default();
    (
        format!("{} · {} · {}", label, &d.version[..8], date),
        format!(
            "Аудио: {}   Альбомы: {}   Тексты: {}",
            d.db.audio.len(),
            d.db.albums.len(),
            d.db.lyrics.len()
        ),
    )
}

pub(super) fn snapshot() -> Option<Arc<Catalog>> {
    if !enabled() {
        return None;
    }
    STATE.lock().ok()?.data.as_ref().map(|d| d.db.clone())
}

fn due() -> bool {
    STATE
        .lock()
        .unwrap()
        .next
        .is_none_or(|t| Instant::now() >= t)
}

fn load_disk_once() {
    static DISK: Once = Once::new();
    DISK.call_once(|| {
        if let Some(data) = read(&config::cache_dir().join("fkc-list-v2.json")) {
            install(data);
        }
    });
}

fn refresh(force: bool) {
    let _guard = REFRESH.lock().unwrap();
    if !enabled() || (!force && !due()) {
        return;
    }
    ACTIVE.store(true, Ordering::Relaxed);
    let path = config::cache_dir().join("fkc-list-v2.json");
    load_disk_once();
    let result = update(&path);
    let mut s = STATE.lock().unwrap();
    s.next = Some(Instant::now() + Duration::from_secs(if result.is_some() { 600 } else { 60 }));
    s.message = result
        .unwrap_or(if s.data.is_some() {
            "Нет связи · сохранённая база"
        } else {
            "База недоступна"
        })
        .to_string();
    ACTIVE.store(false, Ordering::Relaxed);
}

pub fn check_now() {
    if enabled() && !ACTIVE.swap(true, Ordering::Relaxed) {
        std::thread::spawn(|| {
            refresh(true);
            ACTIVE.store(false, Ordering::Relaxed);
        });
    }
}

pub(super) fn start() {
    static TIMER: Once = Once::new();
    TIMER.call_once(|| {
        std::thread::spawn(|| loop {
            std::thread::sleep(Duration::from_secs(30));
            if enabled() && due() {
                refresh(false);
            }
        });
    });
    std::thread::spawn(|| refresh(false));
}

pub(crate) fn catalog() -> Option<Arc<Catalog>> {
    if !enabled() {
        return None;
    }
    load_disk_once();
    if let Some(db) = snapshot() {
        return Some(db);
    }
    if due() {
        refresh(false);
    }
    snapshot()
}

#[test]
fn disk_cache_validates_before_replacing() {
    let dir = std::env::temp_dir().join(format!("ym-fkc-test-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let path = dir.join("list.json");
    let mut saved=Saved{etag:"tag".into(),updated:123,body:r#"{"sources":[{"tracksStorages":[{"urlTemplate":"raw.githubusercontent.com/fcensor-data/store/%%","trackIds":[1]}]}]}"#.into()};
    let db = saved.decode().unwrap();
    saved.save(&path).unwrap();
    for invalid in ["not json", r#"{"sources":[]}"#] {
        saved.body = invalid.into();
        assert!(saved.decode().is_none());
    }
    let loaded = read(&path).unwrap();
    assert_eq!(loaded.version, db.version);
    assert_eq!(loaded.db.audio.len(), 1);
    std::fs::remove_file(path).unwrap();
    std::fs::remove_dir(dir).unwrap();
}
