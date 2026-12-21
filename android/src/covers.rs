//! Slint-кэш обложек поверх `yamusic_core::data::images::Loader`.

use slint::{Image, Rgba8Pixel, SharedPixelBuffer};
use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};
use std::rc::Rc;
use yamusic_core::data::images::{Ask, Loader};

/// Бюджет кэша обложек на телефоне.
fn budget() -> usize {
    static LIMIT: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
    *LIMIT.get_or_init(|| {
        let megabytes = crate::sys::with_env(|env, activity| {
            let name = env.new_string("activity")?;
            let manager = env.call_method(activity, "getSystemService", "(Ljava/lang/String;)Ljava/lang/Object;",
                &[jni::objects::JValue::Object(&name)])?.l()?;
            env.call_method(manager, "getMemoryClass", "()I", &[])?.i()
        }).unwrap_or(256);
        ((megabytes / 5).clamp(16, 64) as usize) << 20
    })
}

// Для одного URL используем ближайший больший размер декодирования.
fn decode_size(px: u32) -> u32 {
    [48, 64, 96, 128, 160, 192, 256, 320, 400, 512, 640, 800, 1000]
        .into_iter().find(|&n| n >= px).unwrap_or(px)
}

// Миниатюры могут занимать больше резерва, пока есть свободное место.
const THUMB_RESERVE: usize = 12 << 20;
const THUMB_BYTES: usize = 192 * 192 * 4;

type Waiter = Box<dyn FnOnce(&Image)>;

struct Entry {
    image: Image,
    bytes: usize,
    tick: u64,
}

#[derive(Default)]
struct Inner {
    cache: HashMap<String, Entry>,
    bytes: usize,
    tick: u64,
    thumbs: BTreeMap<u64, String>,
    large: BTreeMap<u64, String>,
    thumb_bytes: usize,
    waiting: HashMap<String, Vec<Waiter>>,
}

/// Кэш обложек в UI-потоке с бюджетом по байтам.
#[derive(Clone)]
pub struct Images {
    inner: Rc<RefCell<Inner>>,
    loader: Loader,
}

thread_local! {
    static CURRENT: RefCell<Option<Images>> = const { RefCell::new(None) };
}

impl Images {
    pub fn new() -> Images {
        let loader = Loader::new(|key, img| {
            // Копируем пиксели в потоке загрузчика, в UI создаём только Image.
            let buf = img.map(|img| SharedPixelBuffer::<Rgba8Pixel>::clone_from_slice(&img.pixels, img.width, img.height));
            let _ = slint::invoke_from_event_loop(move || {
                CURRENT.with(|c| {
                    if let Some(images) = c.borrow().as_ref() {
                        images.done(key, buf);
                    }
                });
            });
        });
        let images = Images { inner: Default::default(), loader };
        CURRENT.with(|c| *c.borrow_mut() = Some(images.clone()));
        images
    }

    /// `px` — сторона в физических пикселях. Колбэк вызывается сразу, если картинка уже в кэше.
    pub fn get(&self, url: &str, px: u32, f: impl FnOnce(&Image) + 'static) {
        self.request(url, px, Ask::Never, f)
    }

    /// То же, но запрос снимается `cancel_pending`, если до него не дошла очередь.
    pub fn get_cancellable(&self, url: &str, px: u32, f: impl FnOnce(&Image) + 'static) {
        self.request(url, px, Ask::Page, f)
    }

    pub fn cached(&self, url: &str, px: u32) -> Option<Image> {
        self.lookup(&format!("{url}#{}", decode_size(px)))
    }

    fn lookup(&self, key: &str) -> Option<Image> {
        let mut inner = self.inner.borrow_mut();
        inner.tick += 1;
        let tick = inner.tick;
        let e = inner.cache.get_mut(key)?;
        let old = std::mem::replace(&mut e.tick, tick);
        let image = e.image.clone();
        let order = if e.bytes <= THUMB_BYTES { &mut inner.thumbs } else { &mut inner.large };
        if let Some(key) = order.remove(&old) {
            order.insert(tick, key);
        }
        Some(image)
    }

    fn request(&self, url: &str, px: u32, ask: Ask, f: impl FnOnce(&Image) + 'static) {
        if url.trim_start_matches("https://").is_empty() {
            return;
        }
        let px = decode_size(px);
        let key = format!("{url}#{px}");
        if let Some(image) = self.lookup(&key) {
            f(&image);
            return;
        }
        let mut inner = self.inner.borrow_mut();
        let first = !inner.waiting.contains_key(&key);
        inner.waiting.entry(key.clone()).or_default().push(Box::new(f));
        drop(inner);
        if !first {
            self.loader.promote(&key, ask);
            return;
        }
        if let Some(old) = self.loader.enqueue(key, px, ask) {
            self.forget(&old);
        }
    }

    fn forget(&self, key: &str) {
        let waiters = self.inner.borrow_mut().waiting.remove(key);
        drop(waiters);
    }

    /// Убрать из очереди отменяемые запросы, которые ещё не начали качать.
    pub fn cancel_pending(&self) {
        for key in self.loader.cancel_pending() {
            self.forget(&key);
        }
    }

    pub fn clear(&self) {
        let mut inner = self.inner.borrow_mut();
        inner.cache.clear();
        inner.bytes = 0;
        inner.thumbs.clear();
        inner.large.clear();
        inner.thumb_bytes = 0;
    }

    fn evict(inner: &mut Inner, limit: usize) {
        while inner.bytes > limit && inner.cache.len() > 1 {
            let thumb = inner.large.is_empty() || (inner.thumb_bytes > THUMB_RESERVE
                && inner.thumbs.first_key_value().map(|(k, _)| k) < inner.large.first_key_value().map(|(k, _)| k));
            let oldest = if thumb { inner.thumbs.pop_first() } else { inner.large.pop_first() };
            let Some((_, key)) = oldest else { break };
            let Some(e) = inner.cache.remove(&key) else { continue };
            if thumb {
                inner.thumb_bytes -= e.bytes;
            }
            inner.bytes -= e.bytes;
        }
    }

    fn done(&self, key: String, buf: Option<SharedPixelBuffer<Rgba8Pixel>>) {
        let mut inner = self.inner.borrow_mut();
        let waiters = inner.waiting.remove(&key).unwrap_or_default();
        let Some(buf) = buf else { return };
        let bytes = buf.as_bytes().len();
        let image = Image::from_rgba8(buf);
        inner.tick += 1;
        let tick = inner.tick;
        if let Some(old) = inner.cache.remove(&key) {
            inner.bytes -= old.bytes;
            if old.bytes <= THUMB_BYTES {
                inner.thumbs.remove(&old.tick);
                inner.thumb_bytes -= old.bytes;
            } else {
                inner.large.remove(&old.tick);
            }
        }
        if bytes <= THUMB_BYTES {
            inner.thumb_bytes += bytes;
            inner.thumbs.insert(tick, key.clone());
        } else {
            inner.large.insert(tick, key.clone());
        }
        inner.bytes += bytes;
        inner.cache.insert(key, Entry { image: image.clone(), bytes, tick });
        Self::evict(&mut inner, budget());
        drop(inner);
        for w in waiters {
            w(&image);
        }
    }
}
