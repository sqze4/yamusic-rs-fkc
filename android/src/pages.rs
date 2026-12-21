//! Светлые страницы: стек живёт в UI-потоке, данные качаются в фоне.

use crate::{now, sys, App, Icons, PBlock, PCard, PPage, PRow, Pages, IMAGES};
use chrono::{Datelike, NaiveDate};
use serde_json::Value;
use slint::{Color, ComponentHandle, Image, Model, ModelRc, SharedString, VecModel};
use std::cell::RefCell;
use std::collections::{BTreeSet, HashMap};
use std::ops::Range;
use std::rc::Rc;
use std::sync::atomic::{AtomicI32, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use yamusic_core::api::landing::{self, LBlock, LCard};
use yamusic_core::api::{self, Api, Track};
use yamusic_core::config::log;
use yamusic_core::data::save::{list_dir, Naming};
use yamusic_core::fmt;
use yamusic_core::player::{After, Cmd, ListKind, Player, Shared, Source};

// Виды блоков, те же в pages.slint (global K).
const CARDS: i32 = 1;
const ARTISTS: i32 = 2;
const TRACKS: i32 = 3;
const PAIR: i32 = 4;
const PROMO: i32 = 5;
const VIBES: i32 = 6;
const WAVE: i32 = 7;
const CONCERTS: i32 = 8;
const SHORTCUTS: i32 = 9;
const LINK: i32 = 10;
const ABOUT: i32 = 11;
const TILES: i32 = 12;
const MIXES: i32 = 13;
const CHIPS: i32 = 14;
const SUGGEST: i32 = 15;
const ARTIST_HEAD: i32 = 16;
const LIST_HEAD: i32 = 17;
const PLAY: i32 = 18;
const BANNERS: i32 = 19;
const GRID: i32 = 20;
const TEXT: i32 = 21;
const LIKES_HEAD: i32 = 22;
const ROWS: i32 = 23;
const EMPTY: i32 = 24;
const HEADING: i32 = 25;
const ALBUM_HEAD: i32 = 26;
const NUMBERED: i32 = 27;
const RELEASES: i32 = 28;

const FEED: &str = "/concerts/feed";

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum Key {
    Home,
    Concerts,
    Collection,
    Search,
    Results(String),
    Landing(String, usize, String),
    Tag(String),
    Artist(String),
    ArtistTracks(String),
    ArtistAlbums(String),
    ArtistPlaylists(String),
    Similar(String),
    About(String),
    Album(String),
    Playlist(String, String),
    Likes,
    LikedArtists,
    Dislikes,
    Playlists,
    Albums,
    History,
    Block(String, String, String),
}

/// Что делают кнопки шапки: лайк, трейлер, слушать, поделиться.
#[derive(Clone, Debug, Default)]
enum Entity {
    #[default]
    None,
    Artist(String),
    Album(String),
    Playlist(String, String),
}

#[derive(Clone, Default)]
struct Block {
    kind: i32,
    title: String,
    subtitle: String,
    more: Option<Key>,
    artists: Vec<api::Named>,
    cards: Vec<LCard>,
    tabs: Vec<(String, Vec<LCard>)>,
    chip: usize,
    tracks: Arc<Vec<Track>>,
    pos: Vec<String>,
    image: Option<String>,
    text: String,
    bg: Option<[u8; 3]>,
    liked: bool,
    disliked: bool,
    /// Отмечать популярные треки молнией: в альбомах и плейлистах.
    best: bool,
    /// Выпуски подкаста: под названием дата.
    dates: bool,
}

impl Block {
    fn new(kind: i32, title: &str) -> Self {
        Block { kind, title: title.to_string(), ..Default::default() }
    }

    fn cards(kind: i32, title: &str, cards: Vec<LCard>) -> Self {
        Block { cards, ..Block::new(kind, title) }
    }

    fn tracks(title: &str, tracks: Vec<Track>) -> Self {
        Block { tracks: Arc::new(tracks), ..Block::new(TRACKS, title) }
    }

    fn more(mut self, key: Key) -> Self {
        self.more = Some(key);
        self
    }

    fn is_empty(&self) -> bool {
        matches!(self.kind, CARDS | ARTISTS | MIXES | PROMO | BANNERS | GRID | CONCERTS | PAIR | TILES | ROWS | SUGGEST | VIBES | RELEASES)
            && self.cards.is_empty()
            && self.tabs.iter().all(|t| t.1.is_empty())
            || matches!(self.kind, TRACKS | NUMBERED) && self.tracks.is_empty()
    }

    /// Карточки выбранной вкладки блока, если вкладки есть.
    fn shown_cards(&self) -> &[LCard] {
        match self.tabs.get(self.chip) {
            Some((_, c)) => c,
            None => &self.cards,
        }
    }
}

#[derive(Clone, Default)]
struct PageData {
    title: String,
    overlay: bool,
    has_search: bool,
    /// «Мои плейлисты» как есть, чтобы пересортировать вкладки без запроса.
    playlists: Vec<(String, Vec<api::Playlist>)>,
    head: Vec<Block>,
    /// Вкладки страницы («Популярное / История»): полоса вкладок встаёт после head.
    tabs: Vec<(String, Vec<Block>)>,
    tab: usize,
    search_defs: Vec<Vec<landing::BlockDef>>,
    entity: Entity,
}

impl PageData {
    fn new(title: &str, head: Vec<Block>) -> Self {
        PageData { title: title.to_string(), head: head.into_iter().filter(|b| !b.is_empty()).collect(), ..Default::default() }
    }

    fn visible(&self) -> Vec<&Block> {
        let mut out: Vec<&Block> = self.head.iter().collect();
        if let Some((_, blocks)) = self.tabs.get(self.tab) {
            out.extend(blocks.iter());
        }
        out
    }

    /// Треки, которые играет кнопка «Слушать».
    fn tracks(&self) -> &[Track] {
        let blocks = self.head.iter().chain(self.tabs.iter().flat_map(|t| &t.1));
        blocks.filter(|b| matches!(b.kind, TRACKS | NUMBERED)).map(|b| b.tracks.as_slice()).next().unwrap_or_default()
    }

    /// Играет трек с этой страницы, у исполнителя — его волна.
    fn estimated_bytes(&self) -> usize {
        let blocks = self.head.iter().chain(self.tabs.iter().flat_map(|(_, rows)| rows));
        blocks.map(|b| {
            let cards = b.cards.len() + b.tabs.iter().map(|(_, c)| c.len()).sum::<usize>();
            let tracks = b.tracks.len();
            std::mem::size_of::<Block>() + b.text.len()
                + cards * (std::mem::size_of::<LCard>() + 256)
                + tracks * (std::mem::size_of::<Track>() + 512)
        }).sum()
    }

    fn is_playing(&self, now: &Shared) -> bool {
        if now.track.is_none() { return false; }
        match &self.entity {
            Entity::Artist(id) => matches!(&now.source, Source::Seed { station, .. } if station.strip_prefix("artist:") == Some(id)),
            Entity::Playlist(owner, playlist) => matches!(&now.source, Source::List { kind: ListKind::Playlist, id, .. }
                if id.split_once(':') == Some((owner.as_str(), playlist.as_str()))),
            Entity::Album(album) => matches!(&now.source, Source::List { kind: ListKind::Album, id, .. } if id == album),
            Entity::None => now.track.as_ref().is_some_and(|now| self.tracks().iter().any(|t| t.id == now.id)),
        }
    }

    fn visible_block(&self, i: usize) -> Option<&Block> {
        self.head.get(i).or_else(|| self.tabs.get(self.tab)?.1.get(i - self.head.len()))
    }

    fn visible_mut(&mut self, i: usize) -> Option<&mut Block> {
        let n = self.head.len();
        if i < n {
            return self.head.get_mut(i);
        }
        let tab = self.tab;
        self.tabs.get_mut(tab).and_then(|(_, b)| b.get_mut(i - n))
    }
}

struct Entry {
    id: u64,
    key: Key,
    data: Option<Rc<PageData>>,
    error: String,
    scroll: f32,
    blocks: Rc<PageBlocks>,
}

/// Сколько треков в одной части списка: ListView создаёт только видимые части.
const PART_ROWS: usize = 12;
/// Сколько карточек в одной части сетки.
const PART_CARDS: usize = 12;

/// Блок на экране: блок страницы `block` и его треки или карточки сетки `rows`. Длинный список
/// режется на части, иначе «Мне нравится» на тысячи треков создаёт все строки сразу.
struct Part {
    block: usize,
    rows: Range<usize>,
    cached: RefCell<Option<PBlock>>,
    offset: ModelRc<f32>,
}

impl Part {
    fn new(block: usize, rows: Range<usize>) -> Self {
        Self { block, rows, cached: RefCell::default(), offset: ModelRc::from(Rc::new(VecModel::from(vec![0.0]))) }
    }
}

/// ListView запрашивает блоки по мере прокрутки. До первого запроса храним только диапазоны.
#[derive(Default)]
struct PageBlocks {
    data: RefCell<Option<Rc<PageData>>>,
    parts: Vec<Part>,
    loaded: RefCell<BTreeSet<usize>>,
    last_part: RefCell<Option<(usize, Instant)>>,
    playing_track: RefCell<Option<(String, bool)>>,
    icons: Icons,
    scale: f32,
    notify: slint::ModelNotify,
}

impl PageBlocks {
    fn new(data: Option<Rc<PageData>>, icons: Icons) -> Self {
        let visible = data.as_ref().map(|d| d.visible()).unwrap_or_default();
        let parts = visible.iter().enumerate().flat_map(|(i, b)| parts_of(i, b)).collect();
        Self { data: RefCell::new(data), parts, loaded: RefCell::default(), last_part: RefCell::default(), playing_track: RefCell::default(), icons, scale: 1.0, notify: Default::default() }
    }

    fn invalidate(&self, index: usize) {
        let old = self.parts[index].cached.take();
        if old.is_some() {
            self.notify.row_changed(index);
        }
    }
}

impl Model for PageBlocks {
    type Data = PBlock;

    fn row_count(&self) -> usize {
        self.parts.len()
    }

    fn row_data(&self, index: usize) -> Option<PBlock> {
        let part = self.parts.get(index)?;
        let mut cached = part.cached.borrow_mut();
        if cached.is_none() {
            let data = self.data.borrow();
            let block = data.as_ref()?.visible_block(part.block)?;
            let mut row = pblock(block, part.rows.clone(), &self.icons, self.scale);
            row.offset = part.offset.clone();
            *cached = Some(row);
        }
        cached.clone()
    }

    fn set_row_data(&self, index: usize, row: PBlock) {
        self.parts[index].cached.replace(Some(row));
        self.notify.row_changed(index);
    }

    fn model_tracker(&self) -> &dyn slint::ModelTracker {
        &self.notify
    }
}

fn parts_of(block: usize, b: &Block) -> Vec<Part> {
    let (n, step) = match b.kind {
        TRACKS | NUMBERED => (b.tracks.len(), PART_ROWS),
        GRID => (b.shown_cards().len(), PART_CARDS),
        _ => (b.tracks.len(), usize::MAX),
    };
    if n <= step {
        return vec![Part::new(block, 0..n)];
    }
    (0..n).step_by(step).map(|s| Part::new(block, s..(s + step).min(n))).collect()
}

/// На сколько частей от показанной остаются картинки. Часть сетки занимает почти весь экран.
fn keep_parts(kind: i32) -> usize {
    if kind == GRID { 2 } else if matches!(kind, TRACKS | NUMBERED) { 4 } else { 10 }
}

struct St {
    ui: slint::Weak<App>,
    api: Arc<Api>,
    player: Player,
    stack: Vec<Entry>,
    tab: i32,
    serial: u64,
    cache: HashMap<Key, Rc<PageData>>,
    recent: Vec<Key>,
    // Ноль — вкладка ещё не открыта. При открытии подписываем текущую страницу на результат.
    tab_requests: HashMap<Key, u64>,
    updated: HashMap<Key, (Instant, i32)>,
    search_timer: slint::Timer,
    /// Номер запроса поиска: устаревшие ответы не показываются.
    search_seq: u64,
    menu_track: Option<Track>,
    credits_id: Option<String>,
    pending_likes: BTreeSet<String>,
}

thread_local! {
    static ST: RefCell<Option<St>> = const { RefCell::new(None) };
}

fn with<R>(f: impl FnOnce(&mut St) -> R) -> Option<R> {
    ST.with(|s| s.borrow_mut().as_mut().map(f))
}

pub fn clear_session(ui: &App) {
    ST.with(|slot| { slot.borrow_mut().take(); });
    let pages = ui.global::<Pages>();
    pages.set_shown(false);
    pages.set_page(PPage::default());
    pages.set_query("".into());
    pages.set_menu_open(false);
    pages.set_viewer_open(false);
    pages.set_about_open(false);
    IMAGES.with(|images| images.cancel_pending());
}

pub fn trim_memory() {
    with(|s| {
        s.cache.clear();
        s.recent.clear();
        s.updated.clear();
        let hidden = s.stack.len().saturating_sub(1);
        for entry in s.stack.iter_mut().take(hidden) {
            entry.blocks = Rc::default();
        }
    });
}

pub fn start(ui: &App, api: Arc<Api>, player: Player) {
    ST.with(|s| {
        *s.borrow_mut() = Some(St {
            ui: ui.as_weak(),
            api,
            player,
            stack: Vec::new(),
            tab: 0,
            serial: 0,
            cache: HashMap::new(),
            recent: Vec::new(),
            tab_requests: HashMap::new(),
            updated: HashMap::new(),
            search_timer: slint::Timer::default(),
            search_seq: 0,
            menu_track: None,
            credits_id: None,
            pending_likes: BTreeSet::new(),
        })
    });
    // Сначала даём плееру начать загрузку. Картинки запрашиваются только при показе.
    for (delay, key) in [(300, Key::Collection), (450, Key::Home), (1200, Key::Concerts)] {
        let session = ST.with(|s| Arc::downgrade(&s.borrow().as_ref().unwrap().api));
        slint::Timer::single_shot(Duration::from_millis(delay), move || {
            with(|s| {
                if session.ptr_eq(&Arc::downgrade(&s.api)) && !s.cache.contains_key(&key) && !s.tab_requests.contains_key(&key) {
                    s.request(0, key);
                }
            });
        });
    }
    ui.on_tab_clicked(tab);
    let p = ui.global::<Pages>();
    p.on_back(back);
    p.on_save_offset(|model, x| {
        if model.row_count() == 1 { model.set_row_data(0, x); }
    });
    p.on_open_search(|| push(Key::Search));
    let keyboard_timer = slint::Timer::default();
    let weak = ui.as_weak();
    p.on_retry_keyboard(move || {
        let weak = weak.clone();
        keyboard_timer.start(slint::TimerMode::SingleShot, Duration::from_millis(250), move || {
            let Some(ui) = weak.upgrade() else { return };
            let pages = ui.global::<Pages>();
            if pages.get_shown() && pages.get_page().search {
                sys::retry_search_keyboard();
            }
        });
    });
    p.on_card(|b, i| {
        let (b, first) = part(b);
        card(b, first + i as usize);
    });
    p.on_track(|b, i| {
        let (b, first) = part(b);
        track(b, first + i as usize)
    });
    p.on_appeared(|b| {
        with(|s| s.load_part(b as usize));
    });
    p.on_more(|b| more(part(b).0));
    p.on_chip(|b, i| chip(part(b).0, i as usize));
    p.on_sort_picked(sort_picked);
    p.on_action(|b, n| action(part(b).0, n));
    p.on_search_edited(|t| search_edited(t.to_string(), Duration::from_millis(250)));
    p.on_search_submit(|t| search_edited(t.to_string(), Duration::ZERO));
    p.on_menu(|b, i| {
        let (b, first) = part(b);
        menu(b, first + i as usize)
    });
    p.on_menu_action(menu_action);
    p.on_about_current(|| {
        if let Some(t) = with(|s| s.player.state().track).flatten() {
            about(&t);
        }
    });
    p.on_pick(|i| pick(i as usize));
    p.on_pick_artist(|i| {
        if let Some(id) = ARTIST_IDS.with(|ids| ids.borrow().get(i as usize).cloned()) {
            open(&format!("artist:{id}"));
        }
    });
}

thread_local! {
    static ARTIST_IDS: RefCell<Vec<String>> = RefCell::default();
}

/// Одного исполнителя открывает сразу, из нескольких даёт выбрать в шторке.
pub fn open_artists(artists: &[api::Named]) {
    match artists {
        [] => {}
        [one] => open(&format!("artist:{}", one.id)),
        many => {
            let Some(ui) = crate::UI.get().and_then(|w| w.upgrade()) else { return };
            ARTIST_IDS.with(|ids| *ids.borrow_mut() = many.iter().map(|a| a.id.clone()).collect());
            let names: Vec<SharedString> = many.iter().map(|a| a.name.as_str().into()).collect();
            let pages = ui.global::<Pages>();
            pages.set_artist_names(ModelRc::new(VecModel::from(names)));
            pages.set_artists_open(true);
        }
    }
}

fn tab(t: i32) {
    with(|s| {
        let Some(ui) = s.ui.upgrade() else { return };
        if t == 0 {
            s.stack.clear();
            s.tab = 0;
            ui.set_tab(0);
            ui.global::<Pages>().set_shown(false);
            return;
        }
        if s.tab == t && s.stack.len() > 1 {
            s.stack.truncate(1);
            s.show();
            return;
        }
        s.tab = t;
        ui.set_tab(t);
        s.stack.clear();
        let key = match t {
            1 => Key::Home,
            2 => Key::Concerts,
            _ => Key::Collection,
        };
        s.open(key);
    });
}

fn push(key: Key) {
    with(|s| s.open(key));
}

fn back() {
    with(|s| {
        if let Some(ui) = s.ui.upgrade() {
            ui.invoke_refocus();
        }
        IMAGES.with(|images| images.cancel_pending());
        if s.stack.len() > 1 {
            s.stack.pop();
            s.show();
        } else {
            s.stack.clear();
            s.tab = 0;
            if let Some(ui) = s.ui.upgrade() {
                ui.set_tab(0);
                ui.global::<Pages>().set_shown(false);
            }
        }
    });
}

impl St {
    fn touch_cache(&mut self, key: &Key) {
        if matches!(key, Key::Home | Key::Collection | Key::Concerts | Key::Search) {
            return;
        }
        self.recent.retain(|k| k != key);
        self.recent.push(key.clone());
        // Не держим десятки крупных плейлистов одновременно.
        let mut bytes: usize = self.recent.iter().filter_map(|k| self.cache.get(k))
            .map(|page| page.estimated_bytes()).sum();
        while self.recent.len() > 12 || (bytes > 8 * 1024 * 1024 && self.recent.len() > 1) {
            bytes = bytes.saturating_sub(self.cache.get(&self.recent[0]).map_or(0, |p| p.estimated_bytes()));
            self.cache.remove(&self.recent.remove(0));
        }
    }

    fn open(&mut self, key: Key) {
        let Some(ui) = self.ui.upgrade() else { return };
        if let Some(top) = self.stack.last_mut() {
            top.scroll = ui.global::<Pages>().get_scroll();
            // В очереди могли остаться отменённые загрузки. Модель переиспользуем.
            top.blocks.loaded.borrow_mut().clear();
            top.blocks.last_part.replace(None);
        }
        let discard = self.stack.len().saturating_sub(2);
        for older in self.stack.iter_mut().take(discard) {
            older.blocks = Rc::default();
        }
        IMAGES.with(|images| images.cancel_pending());
        self.search_seq += 1;
        self.search_timer.stop();
        if key == Key::Search {
            ui.global::<Pages>().set_query("".into());
        }
        self.serial += 1;
        let id = self.serial;
        let cached = self.cache.get(&key).cloned();
        if cached.is_some() {
            self.touch_cache(&key);
        }
        let initial = cached.clone().or_else(|| {
            (key == Key::Home).then(|| Rc::new(PageData {
                has_search: true, ..PageData::new("Что послушать", vec![shortcuts()])
            }))
        });
        self.stack.push(Entry { id, key: key.clone(), data: initial, error: String::new(), scroll: 0.0, blocks: Rc::default() });
        self.show();
        if cached.is_some() && !matches!(key, Key::Collection | Key::Likes | Key::LikedArtists | Key::Dislikes | Key::Playlists | Key::Playlist(..) | Key::Albums | Key::History) {
            return;
        }
        if cached.is_some() && self.updated.get(&key).copied().is_some_and(|(at, revision)| {
            at.elapsed() < Duration::from_secs(30) && revision == self.player.state().likes_revision
        }) {
            return;
        }
        self.request(id, key);
    }

    fn request(&mut self, id: u64, key: Key) {
        let tab = matches!(key, Key::Likes | Key::Collection | Key::Concerts | Key::Home);
        if tab && self.tab_requests.insert(key.clone(), id).is_some() {
            return;
        }
        let revision = self.player.state().likes_revision;
        let (api, uid) = (self.api.clone(), now::uid());
        std::thread::spawn(move || {
            let res = fetch(&api, &uid, &key);
            let _ = slint::invoke_from_event_loop(move || {
                with(|s| {
                    if !Arc::ptr_eq(&s.api, &api) {
                        return;
                    }
                    let id = s.tab_requests.remove(&key).unwrap_or(id);
                    if matches!(key, Key::Collection | Key::Likes) && res.is_ok() {
                        s.updated.insert(key.clone(), (Instant::now(), revision));
                    }
                    s.loaded(id, key, res);
                });
            });
        });
    }

    fn loaded(&mut self, id: u64, key: Key, res: Result<PageData, String>) {
        let res = res.map(Rc::new);
        if let Ok(data) = &res {
            self.cache.insert(key.clone(), data.clone());
            self.touch_cache(&key);
        }
        let active = self.stack.last().is_some_and(|top| top.id == id);
        let Some(e) = self.stack.iter_mut().find(|e| e.id == id) else {
            return;
        };
        let scroll = self.ui.upgrade().map(|ui| ui.global::<Pages>().get_scroll()).unwrap_or_default();
        match res {
            Ok(d) => {
                if e.key == Key::Search && self.ui.upgrade().is_some_and(|ui| !ui.global::<Pages>().get_query().trim().is_empty()) {
                    return;
                }
                // Не заменяем список под пальцем. Свежие данные уже в кеше для следующего открытия.
                if e.data.is_some() && scroll.abs() > 0.5 && active {
                    return;
                }
                e.data = Some(d);
                e.error.clear();
            }
            Err(err) => {
                log(format!("страница {key:?}: {err}"));
                if e.data.is_some() && e.key != Key::Home { return; }
                e.error = format!("Не удалось загрузить: {err}");
            }
        }
        if self.stack.last().is_some_and(|e| e.id == id) {
            self.show();
        }
    }

    /// Показать верх стека: собрать модели и докачать картинки.
    fn show(&mut self) {
        let Some(ui) = self.ui.upgrade() else { return };
        let pages = ui.global::<Pages>();
        let is_root = self.stack.len() == 1 && self.tab != 0;
        let Some(e) = self.stack.last_mut() else {
            pages.set_shown(false);
            return;
        };
        // Лайк исполнителя знает только UI-поток.
        if let Some(d) = e.data.as_mut().filter(|d| matches!(d.entity, Entity::Artist(_))).map(Rc::make_mut) {
            if let (Entity::Artist(id), Some(h)) = (&d.entity, d.head.first_mut()) {
                if h.kind == ARTIST_HEAD {
                    h.liked = now::artist_liked(id);
                    h.disliked = now::artist_disliked(id);
                }
            }
        }
        let scale = ui.window().scale_factor();
        let reusable = e.blocks.scale == scale && e.blocks.data.borrow().as_ref()
            .zip(e.data.as_ref()).is_some_and(|(previous, current)| Rc::ptr_eq(previous, current));
        if !reusable {
            let mut blocks = PageBlocks::new(e.data.clone(), ui.get_icons());
            blocks.scale = scale;
            e.blocks = Rc::new(blocks);
        }
        let d = e.data.as_ref();
        let track_count = match d.map(|d| d.head.as_slice()) {
            Some([head, list]) if matches!(head.kind, LIST_HEAD | PLAY) && list.kind == TRACKS
                && list.title.is_empty() && d.is_some_and(|d| d.tabs.is_empty()) => list.tracks.len(),
            _ => 0,
        };
        pages.set_page(PPage {
            track_count: track_count as i32,
            part_size: PART_ROWS as i32,
            title: d.map(|d| d.title.clone()).unwrap_or_else(|| title_of(&e.key)).into(),
            overlay: d.is_some_and(|d| d.overlay),
            search: matches!(e.key, Key::Search),
            has_search: d.is_some_and(|d| d.has_search),
            has_sort: d.is_some_and(|d| !d.playlists.is_empty()),
            root: is_root,
            loading: e.data.is_none() && e.error.is_empty(),
            error: e.error.clone().into(),
            blocks: ModelRc::from(e.blocks.clone()),
        });
        pages.set_scroll(e.scroll);
        pages.set_shown(true);
        self.sync_here(&self.player.state());
    }

    /// Играет ли открытая страница: на кнопке «Слушать» тогда пауза.
    fn sync_here(&self, now: &Shared) {
        let Some(ui) = self.ui.upgrade() else { return };
        let here = self.top().is_some_and(|e| {
            let (Some(d), Some(track)) = (&e.data, &now.track) else { return false };
            if !matches!(d.entity, Entity::None) { return d.is_playing(now); }
            let mut cached = e.blocks.playing_track.borrow_mut();
            if let Some((id, playing)) = cached.as_ref() {
                if id == &track.id { return *playing; }
            }
            let playing = d.is_playing(now);
            *cached = Some((track.id.clone(), playing));
            playing
        });
        ui.global::<Pages>().set_here(here);
    }

    fn top(&self) -> Option<&Entry> {
        self.stack.last()
    }

    /// Блок страницы и сдвиг его треков для блока на экране.
    fn part(&self, shown: usize) -> (usize, usize) {
        self.top().and_then(|e| e.blocks.parts.get(shown)).map_or((shown, 0), |p| (p.block, p.rows.start))
    }

    /// Картинки части грузятся, когда она впервые попала на экран.
    fn load_part(&mut self, shown: usize) {
        let Some(ui) = self.ui.upgrade() else { return };
        let scale = ui.window().scale_factor();
        let Some(e) = self.stack.last() else { return };
        let Some(p) = e.blocks.parts.get(shown) else { return };
        let Some(block) = e.data.as_ref().and_then(|d| d.visible_block(p.block)) else { return };
        let mut ahead = Vec::new();
        if matches!(block.kind, TRACKS | NUMBERED) {
            let mut last = e.blocks.last_part.borrow_mut();
            if last.is_none_or(|(index, _)| index != shown) {
                let (previous, elapsed) = last.map(|(i, t)| (i, t.elapsed())).unwrap_or((shown, Duration::MAX));
                *last = Some((shown, Instant::now()));
                let count = if elapsed < Duration::from_millis(150) { 2 } else { 1 };
                for step in 1..=count {
                    let index = if shown >= previous { shown.checked_add(step) } else { shown.checked_sub(step) };
                    if let Some(index) = index.filter(|&i| e.blocks.parts.get(i).is_some_and(|other| other.block == p.block)) {
                        ahead.push(index);
                    }
                }
            }
        }
        let evicted = {
            let mut loaded = e.blocks.loaded.borrow_mut();
            if loaded.contains(&shown) && ahead.is_empty() { return; }
            let keep = keep_parts(block.kind);
            let evicted: Vec<_> = loaded.iter().copied().filter(|&i| {
                let pinned_header = i == 0 && matches!(block.kind, TRACKS | NUMBERED);
                !pinned_header && i.abs_diff(shown) > keep
            }).collect();
            for index in &evicted {
                loaded.remove(index);
            }
            evicted
        };
        for index in evicted {
            e.blocks.invalidate(index);
        }
        for index in std::iter::once(shown).chain(ahead) {
            if e.blocks.loaded.borrow_mut().insert(index) {
                load_block_images(&e.blocks, index, block, e.blocks.parts[index].rows.clone(), scale);
            }
        }
    }

    fn block(&self, b: usize) -> Option<Block> {
        self.top()?.data.as_ref()?.visible_block(b).cloned()
    }

    fn play(&self, tracks: Vec<Track>, start: usize, kind: ListKind, id: String, title: String) {
        if tracks.is_empty() {
            return;
        }
        self.player.send(Cmd::PlayList { source: Source::List { kind, id, title }, tracks, start, after: After::Wave(Source::Wave) });
        // На паузе трек иначе только встаёт текущим и ждёт второго нажатия (#124).
        self.player.send(Cmd::Resume);
    }

    /// Источник для плеера по открытой странице.
    fn list_source(&self) -> (ListKind, String, String) {
        let Some(e) = self.top() else { return (ListKind::Tracks, String::new(), String::new()) };
        let title = e.data.as_ref().map(|d| d.title.clone()).unwrap_or_default();
        match &e.key {
            Key::Album(id) => (ListKind::Album, id.clone(), title),
            Key::Playlist(u, k) => (ListKind::Playlist, format!("{u}:{k}"), title),
            Key::Artist(id) | Key::ArtistTracks(id) => (ListKind::Artist, id.clone(), title),
            Key::Likes => (ListKind::Likes, "likes".into(), "Мне нравится".into()),
            _ => (ListKind::Tracks, String::new(), title),
        }
    }

    fn rebuild_block(&mut self, b: usize) {
        let Some(ui) = self.ui.upgrade() else { return };
        let scale = ui.window().scale_factor();
        let Some(e) = self.stack.last() else { return };
        let Some(block) = e.data.as_ref().and_then(|d| d.visible_block(b)) else { return };
        e.blocks.data.replace(e.data.clone());
        for (shown, p) in e.blocks.parts.iter().enumerate().filter(|(_, p)| p.block == b) {
            e.blocks.invalidate(shown);
            if e.blocks.loaded.borrow().contains(&shown) {
                load_block_images(&e.blocks, shown, block, p.rows.clone(), scale);
            }
        }
    }
}

fn title_of(key: &Key) -> String {
    match key {
        Key::Home => "Что послушать".into(),
        Key::Concerts => "Концерты рядом".into(),
        Key::Collection => "Коллекция".into(),
        Key::ArtistTracks(_) => "Все треки".into(),
        Key::Likes => "Мне нравится".into(),
        Key::LikedArtists => "Любимые исполнители".into(),
        Key::Dislikes => "Ваши дизлайки".into(),
        Key::Playlists => "Плейлисты".into(),
        Key::Albums => "Альбомы".into(),
        Key::History => "История".into(),
        Key::Landing(_, _, t) | Key::Block(_, _, t) => t.clone(),
        _ => String::new(),
    }
}

// ---------- клики ----------

/// Блок страницы и сдвиг треков для номера блока на экране.
fn part(shown: i32) -> (usize, usize) {
    let shown = shown as usize;
    with(|s| s.part(shown)).unwrap_or((shown, 0))
}

fn card(b: usize, i: usize) {
    let target = with(|s| {
        let block = s.block(b)?;
        let c = block.shown_cards().get(i)?.clone();
        Some((c.target, c.title))
    })
    .flatten();
    if let Some((target, title)) = target {
        open_target(&target, &title);
    }
}

pub fn refresh_artist(id: &str) {
    with(|s| {
        s.updated.remove(&Key::Collection);
        if let Some(entry) = s.stack.last_mut().filter(|e| e.key == Key::Artist(id.to_owned())) {
            if let Some(head) = entry.data.as_mut().map(Rc::make_mut).and_then(|d| d.head.first_mut()) {
                head.liked = now::artist_liked(id);
                head.disliked = now::artist_disliked(id);
            }
            s.rebuild_block(0);
        }
    });
}

pub fn source_changed(now: &Shared) {
    with(|s| s.sync_here(now));
}

/// «Сегодня», «Вчера», «24 ноября», у прошлых лет с годом.
fn episode_day(day: NaiveDate, today: NaiveDate) -> String {
    if day == today {
        return "Сегодня".into();
    }
    if today.pred_opt() == Some(day) {
        return "Вчера".into();
    }
    let text = format!("{} {}", day.day(), fmt::MONTHS[day.month0() as usize]);
    if day.year() == today.year() { text } else { format!("{text} {} г.", day.year()) }
}

/// Текст вкладки «О подкасте», «О книге», «О сказке».
fn about_text(a: &api::Album, about: &api::AlbumAbout) -> String {
    let mut out = vec![about.description.clone()];
    let names = a.artist_list.iter().map(|x| x.name.as_str()).collect::<Vec<_>>();
    if !names.is_empty() {
        out.push(format!("{}: {}", if names.len() > 1 { "Чтецы" } else { "Чтец" }, names.join(", ")));
    }
    let labels = about.labels.iter().map(|l| l.1.as_str()).collect::<Vec<_>>();
    if !labels.is_empty() {
        let title = match (a.kind.as_str(), labels.len() > 1) {
            ("podcast", false) => "Издатель",
            ("podcast", true) => "Издатели",
            (_, false) => "Лейбл",
            (_, true) => "Лейблы",
        };
        out.push(format!("{title}: {}", labels.join(", ")));
    }
    if about.explicit {
        out.push("Возрастное ограничение: 18+".into());
    }
    out.retain(|s| !s.is_empty());
    out.join("\n\n")
}

/// Открыть страницу поверх волны или плеера: album:ID, artist:ID, playlists.
pub fn open(target: &str) {
    open_target(target, "");
}

fn open_target(target: &str, title: &str) {
    let (kind, arg) = target.split_once(':').unwrap_or((target, ""));
    let key = match kind {
        "album" => Key::Album(arg.into()),
        "playlist" => match arg.split_once(':') {
            Some((u, k)) => Key::Playlist(u.into(), k.into()),
            None => return,
        },
        "artist" => Key::Artist(arg.into()),
        "likes" => Key::Likes,
        "history" => Key::History,
        "playlists" => Key::Playlists,
        "albums" => Key::Albums,
        "landing" => {
            let mut p = arg.splitn(2, ':');
            let skel = p.next().unwrap_or("main").to_string();
            let tab = p.next().and_then(|t| t.parse().ok()).unwrap_or(0);
            Key::Landing(skel, tab, title.into())
        }
        "tag" => Key::Tag(arg.into()),
        "query" => {
            let q = arg;
            with(|s| {
                s.open(Key::Search);
                if let Some(ui) = s.ui.upgrade() {
                    ui.global::<Pages>().set_query(q.into());
                }
            });
            search_edited(q.to_string(), Duration::ZERO);
            return;
        }
        "station" => {
            with(|s| {
                s.player.send(Cmd::Wave(Source::Seed { station: arg.into(), header: "Моя волна".into(), title: title.into() }));
                s.player.send(Cmd::Resume);
            });
            return;
        }
        "url" => return sys::open_url(arg),
        "concert" => return sys::open_url(&format!("https://music.yandex.ru/concert/{arg}")),
        _ => return,
    };
    push(key);
}

fn track(b: usize, i: usize) {
    with(|s| {
        let Some(block) = s.block(b) else { return };
        let current = s.player.state().track.map(|t| t.id);
        if current.is_some() && block.tracks.get(i).map(|t| &t.id) == current.as_ref() {
            s.player.send(Cmd::PlayPause);
            return;
        }
        let (kind, id, title) = s.list_source();
        let title = if title.is_empty() { block.title.clone() } else { title };
        let player = s.player.clone();
        let tracks = block.tracks;
        if tracks.is_empty() { return; }
        player.send(Cmd::PlayShared { source: Source::List { kind, id, title }, tracks, start: i });
    });
}

fn menu(b: usize, i: usize) {
    with(|s| {
        let Some(t) = s.block(b).and_then(|b| b.tracks.get(i).cloned()) else { return };
        let Some(ui) = s.ui.upgrade() else { return };
        let pages = ui.global::<Pages>();
        let mut row = prow(&t, None, false);
        pages.set_menu_track(row.clone());
        pages.set_menu_liked(s.player.is_liked(&t.id));
        pages.set_menu_disliked(s.player.is_disliked(&t.id));
        pages.set_menu_open(true);
        if let Some(uri) = &t.cover {
            let px = ((80.0 * ui.window().scale_factor()).round() as u32).min(1000);
            let weak = s.ui.clone();
            IMAGES.with(|images| {
                images.get(&api::pic(uri, px), px, move |img| {
                    if let Some(ui) = weak.upgrade() {
                        let pages = ui.global::<Pages>();
                        if pages.get_menu_open() && pages.get_menu_track().id == row.id {
                            row.cover = img.clone();
                            pages.set_menu_track(row.clone());
                        }
                    }
                })
            });
        }
        s.menu_track = Some(t);
    });
}

fn menu_action(n: i32) {
    let Some((t, player, api)) = with(|s| s.menu_track.clone().map(|t| (t, s.player.clone(), s.api.clone()))).flatten() else { return };
    match n {
        0 => {
            player.send(Cmd::Wave(Source::Seed { station: format!("track:{}", t.id), header: "Моя волна по треку".into(), title: t.title.clone() }));
            player.send(Cmd::Resume);
        }
        1 => {
            let liked = !player.is_liked(&t.id);
            player.send(Cmd::LikeTrack(t, None));
            with(|s| {
                if let Some(ui) = s.ui.upgrade() {
                    ui.global::<Pages>().set_menu_liked(liked);
                }
            });
        }
        2 | 3 => player.send(Cmd::Enqueue { tracks: vec![t], next: n == 2 }),
        4 => sys::share(&crate::track_link(&t)),
        6 => {
            if let Some(a) = &t.album_id {
                open(&format!("album:{a}"));
            }
        }
        7 => open_artists(&t.artist_list),
        8 => player.send(Cmd::DislikeTrack(t, None)),
        9 => crate::download::start(api, std::path::Path::new(""), Naming::Plain, vec![t]),
        10 => about(&t),
        _ => {}
    }
}

/// Шторка «О треке»: шапка сразу, участники записи — когда придут.
pub fn about(t: &Track) {
    let Some((Some(ui), api)) = with(|s| {
        s.credits_id = Some(t.id.clone());
        (s.ui.upgrade(), s.api.clone())
    }) else { return };
    let pages = ui.global::<Pages>();
    let title = if t.version.is_empty() { t.title.clone() } else { format!("{} ({})", t.title, t.version) };
    pages.set_about_title(title.into());
    pages.set_about_artists(t.artists.clone().into());
    pages.set_about_roles(ModelRc::default());
    pages.set_about_names(ModelRc::default());
    pages.set_about_status("Загрузка…".into());
    pages.set_about_open(true);
    let id = t.id.clone();
    std::thread::spawn(move || {
        let res = api.track_credits(&id);
        let _ = slint::invoke_from_event_loop(move || {
            let Some(ui) = crate::UI.get().and_then(|w| w.upgrade()) else { return };
            let pages = ui.global::<Pages>();
            if !pages.get_about_open() || with(|s| Arc::ptr_eq(&api, &s.api) && s.credits_id.as_ref() == Some(&id)) != Some(true) {
                return;
            }
            match res {
                Ok(credits) if credits.is_empty() => pages.set_about_status("Нет данных об участниках записи".into()),
                Ok(credits) => {
                    let (roles, names): (Vec<SharedString>, Vec<SharedString>) = credits.into_iter().map(|(r, n)| (r.into(), n.into())).unzip();
                    pages.set_about_roles(ModelRc::new(VecModel::from(roles)));
                    pages.set_about_names(ModelRc::new(VecModel::from(names)));
                }
                Err(e) => pages.set_about_status(format!("Не удалось загрузить: {e}").into()),
            }
        });
    });
}

fn pick(i: usize) {
    let Some((t, api)) = with(|s| s.menu_track.clone().map(|t| (t, s.api.clone()))).flatten() else { return };
    let Some((uid, list)) = now::playlist(i) else { return };
    std::thread::spawn(move || match api.add_to_playlist(&uid, &list.kind, &[t]) {
        Ok(()) => {
            let _ = slint::invoke_from_event_loop(now::reload_playlists);
        }
        Err(e) => log(format!("добавить в плейлист: {e}")),
    });
}

fn more(b: usize) {
    if let Some(key) = with(|s| s.block(b).and_then(|b| b.more)).flatten() {
        push(key);
    }
}

/// Порядок «Моих плейлистов» из шторки «Сортировка»; живёт до закрытия приложения.
static PLAYLIST_SORT: AtomicI32 = AtomicI32::new(0);

fn sorted_playlists(tabs: &[(String, Vec<api::Playlist>)], sort: i32) -> Vec<(String, Vec<Block>)> {
    tabs.iter()
        .map(|(title, list)| {
            let mut list: Vec<&api::Playlist> = list.iter().collect();
            match sort {
                1 => list.sort_by(|a, b| b.modified.cmp(&a.modified)),
                2 => list.sort_by_cached_key(|p| p.title.to_lowercase()),
                _ => {}
            }
            let cards = list.into_iter().map(|p| lcard_from(&api::playlist_card(p))).collect();
            (title.clone(), vec![Block::cards(ROWS, "", cards)])
        })
        .collect()
}

fn sort_picked(sort: i32) {
    PLAYLIST_SORT.store(sort, Ordering::Relaxed);
    with(|s| {
        let Some(d) = s.stack.last_mut().and_then(|e| e.data.as_mut().map(Rc::make_mut)) else { return };
        if d.playlists.is_empty() {
            return;
        }
        d.tabs = sorted_playlists(&d.playlists, sort);
        s.show();
    });
}

fn chip(b: usize, i: usize) {
    with(|s| {
        let Some(e) = s.stack.last_mut() else { return };
        let Some(d) = e.data.as_mut().map(Rc::make_mut) else { return };
        let Some(block) = d.visible_mut(b) else { return };
        if block.kind == CHIPS {
            // Вкладки всей страницы: блоки ниже полосы меняются целиком.
            block.chip = i;
            d.tab = i;
            if let Some(defs) = d.search_defs.get_mut(i).filter(|defs| !defs.is_empty()) {
                let defs = defs.clone();
                let (api, id, seq) = (s.api.clone(), e.id, s.search_seq);
                std::thread::spawn(move || {
                    let rows = load_blocks(&api, &defs);
                    let _ = slint::invoke_from_event_loop(move || { with(|s| {
                        if !Arc::ptr_eq(&s.api, &api) || s.search_seq != seq { return; }
                        let Some(entry) = s.stack.last_mut().filter(|e| e.id == id) else { return };
                        let Some(page) = entry.data.as_mut().map(Rc::make_mut) else { return };
                        if let Some((_, blocks)) = page.tabs.get_mut(i) {
                            if !rows.is_empty() { page.search_defs[i].clear(); }
                            *blocks = rows;
                            let active = page.tab == i;
                            if let Some(data) = entry.data.clone() { s.cache.insert(Key::Search, data); }
                            if active { s.show(); }
                        }
                    }); });
                });
            }
            s.show();
            return;
        }
        block.chip = i;
        s.rebuild_block(b);
    });
}

fn action(b: usize, n: i32) {
    with(|s| {
        let Some(e) = s.top() else { return };
        let Some(d) = e.data.clone() else { return };
        let Some(block) = d.visible().get(b).map(|b| (*b).clone()) else { return };
        match (n, &d.entity) {
            // «Моя волна по исполнителю» и «Слушать» у исполнителя.
            (_, Entity::Album(id)) if block.kind == WAVE => {
                s.player.send(Cmd::Wave(Source::Seed { station: format!("album:{id}"), header: "Моя волна по альбому".into(), title: d.title.clone() }));
                s.player.send(Cmd::Resume);
            }
            (4, _) => {
                let Some(ui) = s.ui.upgrade() else { return };
                let pages = ui.global::<Pages>();
                let info = block.cards.first().cloned().unwrap_or_default();
                pages.set_viewer_title(block.title.clone().into());
                pages.set_viewer_artist(info.title.into());
                pages.set_viewer_year(info.subtitle.into());
                pages.set_viewer_bg(color(block.bg, Color::from_rgb_u8(0x55, 0x55, 0x55)));
                pages.set_viewer(Image::default());
                pages.set_viewer_open(true);
                if let Some(uri) = &block.image {
                    let weak = s.ui.clone();
                    IMAGES.with(|images| {
                        images.get(&api::pic(uri, 1000), 1000, move |img| {
                            if let Some(ui) = weak.upgrade() {
                                ui.global::<Pages>().set_viewer(img.clone());
                            }
                        })
                    });
                }
            }
            (5, Entity::Album(_)) if block.artists.len() > 1 => open_artists(&block.artists),
            (5, _) => {
                if let Some(key) = block.more.clone() {
                    s.open(key);
                }
            }
            (2, _) if d.is_playing(&s.player.state()) => s.player.send(Cmd::PlayPause),
            (_, Entity::Artist(id)) if block.kind == WAVE || n == 2 => {
                let name = d.title.clone();
                s.player.send(Cmd::Wave(Source::Seed { station: format!("artist:{id}"), header: "Моя волна по исполнителю".into(), title: name }));
                s.player.send(Cmd::Resume);
            }
            (0 | 3, Entity::Artist(id)) => {
                if n == 0 {
                    now::toggle_artist(id);
                } else {
                    now::toggle_artist_dislike(id);
                }
                let (liked, disliked) = (now::artist_liked(id), now::artist_disliked(id));
                if let Some(e) = s.stack.last_mut() {
                    if let Some(bl) = e.data.as_mut().map(Rc::make_mut).and_then(|d| d.visible_mut(b)) {
                        bl.liked = liked;
                        bl.disliked = disliked;
                    }
                }
                s.rebuild_block(b);
            }
            (1, Entity::Artist(id)) => {
                let (api, p) = (s.api.clone(), s.player.clone());
                let id = id.clone();
                std::thread::spawn(move || match api.trailer(&format!("artists/{id}")) {
                    Ok((title, tracks)) => {
                        p.send(Cmd::PlayList { source: Source::List { kind: ListKind::Artist, id, title }, tracks, start: 0, after: After::Wave(Source::Wave) });
                        p.send(Cmd::Resume);
                    }
                    Err(e) => log(format!("трейлер: {e}")),
                });
            }
            (2, _) => {
                let tracks: Vec<Track> = d.tracks().to_vec();
                let (kind, id, title) = s.list_source();
                s.play(tracks, 0, kind, id, title);
            }
            (0, Entity::Album(id)) | (0, Entity::Playlist(_, id)) => {
                let what = if matches!(d.entity, Entity::Album(_)) { "albums" } else { "playlists" };
                let key = match &d.entity {
                    Entity::Playlist(u, k) => format!("{u}:{k}"),
                    _ => id.clone(),
                };
                let remove = block.liked;
                let page = e.key.clone();
                let pending = format!("{what}/{key}");
                let (api, uid) = (s.api.clone(), now::uid());
                if uid.is_empty() || !s.pending_likes.insert(pending.clone()) { return; }
                std::thread::spawn(move || {
                    let result = api.like_entity(&uid, what, &key, remove);
                    let _ = slint::invoke_from_event_loop(move || {
                        with(|s| {
                            if !Arc::ptr_eq(&api, &s.api) { return; }
                            s.pending_likes.remove(&pending);
                            s.updated.remove(&Key::Collection);
                            let liked = if let Err(err) = result {
                                log(format!("лайк: {err}"));
                                crate::toast("Не удалось сохранить оценку");
                                remove
                            } else { !remove };
                            for data in s.cache.get_mut(&page).into_iter().chain(
                                s.stack.iter_mut().filter(|e| e.key == page).filter_map(|e| e.data.as_mut())
                            ) {
                                if let Some(head) = Rc::make_mut(data).head.first_mut() {
                                    head.liked = liked;
                                }
                            }
                            if s.top().is_some_and(|e| e.key == page) { s.rebuild_block(b); }
                        });
                    });
                });
                if let Some(e) = s.stack.last_mut() {
                    if let Some(bl) = e.data.as_mut().map(Rc::make_mut).and_then(|d| d.visible_mut(b)) {
                        bl.liked = !remove;
                    }
                }
                if let Some(e) = s.stack.last() {
                    if let Some(data) = &e.data {
                        s.cache.insert(e.key.clone(), data.clone());
                    }
                }
                s.updated.remove(&Key::Collection);
                s.rebuild_block(b);
            }
            (6, _) => {
                let tracks: Vec<Track> = d.tracks().to_vec();
                let artist = matches!(d.entity, Entity::Album(_)).then(|| d.head.first().map(|h| h.artists.iter().map(|a| a.name.as_str()).collect::<Vec<_>>().join(", ")).unwrap_or_default());
                let (folder, naming) = list_dir(artist.as_deref(), &d.title);
                crate::download::start(s.api.clone(), &folder, naming, tracks);
            }
            (3, Entity::Album(id)) => sys::share(&format!("https://music.yandex.ru/album/{id}")),
            (3, Entity::Playlist(u, k)) => sys::share(&format!("https://music.yandex.ru/users/{u}/playlists/{k}")),
            _ => {}
        }
    });
}

// ---------- поиск ----------

fn search_edited(text: String, delay: Duration) {
    with(|s| {
        s.search_seq += 1;
        let seq = s.search_seq;
        let text = text.trim().to_string();
        if text.is_empty() {
            s.search_timer.stop();
            if let Some(e) = s.stack.last_mut().filter(|e| e.key == Key::Search) {
                e.data = s.cache.get(&Key::Search).cloned();
                s.show();
            }
            return;
        }
        let api = s.api.clone();
        let run = move || {
            let (api, text) = (api.clone(), text.clone());
            std::thread::spawn(move || {
                let res = fetch(&api, "", &Key::Results(text));
                let _ = slint::invoke_from_event_loop(move || {
                    with(|s| {
                        if s.search_seq != seq || !Arc::ptr_eq(&s.api, &api) {
                            return;
                        }
                        let Some(e) = s.stack.last_mut().filter(|e| e.key == Key::Search) else { return };
                        match res {
                            Ok(d) => {
                                e.data = Some(Rc::new(d));
                                e.error.clear();
                            }
                            Err(err) => e.error = format!("Поиск не удался: {err}"),
                        }
                        e.scroll = 0.0;
                        s.show();
                    });
                });
            });
        };
        if delay.is_zero() {
            s.search_timer.stop();
            run();
        } else {
            s.search_timer.start(slint::TimerMode::SingleShot, delay, run);
        }
    });
}

// ---------- модели для Slint ----------

fn color(c: Option<[u8; 3]>, fallback: Color) -> Color {
    c.map_or(fallback, |[r, g, b]| Color::from_rgb_u8(r, g, b))
}

fn icon_for(name: &str, icons: &Icons) -> Image {
    match name {
        "chart" => icons.chart.clone(),
        "book" => icons.book.clone(),
        "kids" => icons.kids.clone(),
        "podcast" => icons.podcast.clone(),
        "clip" => icons.clip.clone(),
        "playlist" => icons.playlist.clone(),
        "album" => icons.album.clone(),
        _ => Image::default(),
    }
}

fn pcard(c: &LCard, icons: &Icons) -> PCard {
    let (month, day, weekday) = c.date.clone().unwrap_or_default();
    let icon = c.extra.strip_prefix("icon:").map(|n| icon_for(n, icons));
    PCard {
        title: c.title.clone().into(),
        subtitle: c.subtitle.clone().into(),
        sub2: if icon.is_some() { "icon".into() } else { c.sub2.clone().into() },
        cover: icon.unwrap_or_default(),
        cover2: Image::default(),
        round: c.round,
        explicit: c.explicit,
        bg: color(c.bg, Color::from_rgb_u8(0x33, 0x33, 0x33)),
        fg: color(c.fg, Color::from_rgb_u8(0xff, 0xff, 0xff)),
        month: month.into(),
        day: day.into(),
        weekday: weekday.into(),
    }
}

fn prow(t: &Track, pos: Option<&String>, best: bool) -> PRow {
    PRow {
        id: t.id.clone().into(),
        title: if t.version.is_empty() { t.title.clone() } else { format!("{} {}", t.title, t.version) }.into(),
        subtitle: t.artists.clone().into(),
        cover: Image::default(),
        explicit: t.explicit,
        pos: pos.cloned().unwrap_or_default().into(),
        best: best && t.best,
    }
}

/// Блок на экране с треками или карточками `rows`; у продолжения длинного списка нет заголовка.
fn pblock(b: &Block, rows: Range<usize>, icons: &Icons, scale: f32) -> PBlock {
    let first = rows.start;
    let (cards, rows) = if b.kind == GRID { (&b.shown_cards()[rows], 0..0) } else { (b.shown_cards(), rows) };
    let shown_cards = cards;
    let mut cards: Vec<PCard> = shown_cards.iter().map(|c| pcard(c, icons)).collect();
    let mut rows: Vec<PRow> = rows.map(|i| prow(&b.tracks[i], b.pos.get(i), b.best)).collect();
    // Заполняем модель до первого кадра. При появлении блока запросим только промахи.
    let mut image = Image::default();
    IMAGES.with(|images| {
        if let Some(uri) = &b.image {
            let size = header_px(b.kind, scale);
            image = images.cached(&api::pic(uri, size), size).unwrap_or_default();
        }
        let size = pixels(card_dp(b.kind), scale);
        for (c, card) in shown_cards.iter().zip(&mut cards) {
            for (slot, url) in card_urls(c, b.kind, size) {
                if let Some(img) = images.cached(&url, size) {
                    if slot == 0 { card.cover = img; } else { card.cover2 = img; }
                }
            }
        }
        let size = pixels(52.0, scale);
        for (i, row) in rows.iter_mut().enumerate() {
            if let Some(uri) = &b.tracks[first + i].cover {
                row.cover = images.cached(&api::pic(uri, size), size).unwrap_or_default();
            }
        }
    });
    if b.dates {
        let today = chrono::Local::now().date_naive();
        for (row, t) in rows.iter_mut().zip(&b.tracks[first..]) {
            row.subtitle = t.pub_date.map(|day| episode_day(day, today)).unwrap_or_default().into();
        }
    }
    // В альбоме оригинал подписывает только треки с другим составом исполнителей.
    if b.kind == NUMBERED {
        rows.iter_mut().filter(|r| r.subtitle.as_str() == b.subtitle).for_each(|r| r.subtitle = "".into());
    }
    let chips: Vec<SharedString> = b.tabs.iter().map(|t| SharedString::from(t.0.as_str())).collect();
    PBlock {
        offset: ModelRc::default(),
        kind: b.kind,
        title: if first == 0 { b.title.clone().into() } else { SharedString::default() },
        subtitle: b.subtitle.clone().into(),
        more: first == 0 && b.more.is_some(),
        cards: ModelRc::from(Rc::new(VecModel::from(cards))),
        rows: ModelRc::from(Rc::new(VecModel::from(rows))),
        chips: ModelRc::from(Rc::new(VecModel::from(chips))),
        chip: b.chip as i32,
        image,
        text: b.text.clone().into(),
        bg: color(b.bg, Color::from_rgb_u8(0x55, 0x55, 0x55)),
        liked: b.liked,
        disliked: b.disliked,
    }
}

/// Размер картинки в точках экрана для блока.
fn card_dp(kind: i32) -> f32 {
    match kind {
        MIXES => 96.0,
        PROMO | BANNERS | ABOUT | RELEASES => 400.0,
        WAVE => 56.0,
        CONCERTS | GRID => 200.0,
        PAIR | ROWS | TILES => 72.0,
        VIBES => 400.0,
        _ => 140.0,
    }
}

fn pixels(dp: f32, scale: f32) -> u32 {
    ((dp * scale).round() as u32).clamp(1, 1000)
}

fn header_px(kind: i32, scale: f32) -> u32 {
    pixels(if kind == LIKES_HEAD { 84.0 } else { 420.0 }, scale)
}

fn card_urls(c: &LCard, kind: i32, size: u32) -> impl Iterator<Item = (usize, String)> + '_ {
    let count = if c.extra.starts_with("icon:") { 0 } else if matches!(kind, PROMO | RELEASES) { 2 } else { 1 };
    c.covers.iter().filter(|u| !u.is_empty()).take(count).enumerate().map(move |(slot, uri)| {
        (slot, if kind == BANNERS { api::pic_wide(uri) } else { api::pic(uri, size) })
    })
}

fn load_block_images(blocks: &Rc<PageBlocks>, bi: usize, b: &Block, shown_rows: Range<usize>, scale: f32) {
    let (shown_cards, shown_rows) = if b.kind == GRID { (&b.shown_cards()[shown_rows], 0..0) } else { (b.shown_cards(), shown_rows) };
    let Some(pb) = blocks.row_data(bi) else { return };

    IMAGES.with(|images| {
        if let Some(uri) = b.image.as_ref().filter(|_| pb.image.size().width == 0) {
            let size = header_px(b.kind, scale);
            let (m, url) = (Rc::downgrade(blocks), api::pic(uri, size));
            images.get_cancellable(&url, size, move |img| {
                let Some(m) = m.upgrade() else { return };
                if let Some(mut row) = m.row_data(bi) {
                    row.image = img.clone();
                    m.set_row_data(bi, row);
                }
            });
        }
        let cards = pb.cards.clone();
        let size = pixels(card_dp(b.kind), scale);
        for (i, c) in shown_cards.iter().enumerate() {
            let Some(card) = cards.row_data(i) else { continue };
            for (slot, url) in card_urls(c, b.kind, size) {
                let cover = if slot == 0 { &card.cover } else { &card.cover2 };
                if cover.size().width > 0 { continue; }
                let m = cards.clone();
                images.get_cancellable(&url, size, move |img| {
                    if let Some(mut row) = m.row_data(i) {
                        if slot == 0 {
                            row.cover = img.clone();
                        } else {
                            row.cover2 = img.clone();
                        }
                        m.set_row_data(i, row);
                    }
                });
            }
        }
        let rows = pb.rows.clone();
        let size = pixels(52.0, scale);
        for (i, t) in b.tracks[shown_rows].iter().enumerate() {
            let Some(uri) = &t.cover else { continue };
            if rows.row_data(i).is_some_and(|r| r.cover.size().width > 0) { continue; }
            let m = rows.clone();
            images.get_cancellable(&api::pic(uri, size), size, move |img| {
                if let Some(mut row) = m.row_data(i) {
                    row.cover = img.clone();
                    m.set_row_data(i, row);
                }
            });
        }
    });
}

// ---------- загрузка ----------

fn str_at<'a>(v: &'a Value, p: &str) -> &'a str {
    v.pointer(p).and_then(|x| x.as_str()).unwrap_or("")
}

fn lcard_from(c: &api::Card) -> LCard {
    LCard {
        title: c.title.clone(),
        subtitle: if c.year.is_empty() { c.subtitle.clone() } else { c.year.clone() },
        covers: c.covers.clone(),
        round: c.round,
        explicit: c.explicit,
        target: c.target.clone(),
        ..Default::default()
    }
}

/// Блок лендинга мобильного клиента → блок страницы.
fn landing_block(kind: &str, title: &str, more: bool, uri: &str, b: LBlock) -> Block {
    // В блоке только начало чарта подкастов, весь он — на `/chart/podcasts`.
    let uri = if kind == "PODCASTS_CHART_ALBUMS" { "/chart/podcasts" } else { uri };
    let more_key = more.then(|| Key::Block(kind.to_string(), uri.to_string(), title.to_string()));
    let mut out = match kind {
        "LIKES_AND_HISTORY" => Block::cards(PAIR, "", b.cards),
        "ALBUM_PROMO" | "SIMPLE_ALBUM_PROMO" => Block::cards(PROMO, title, b.cards),
        "SETS_BY_WAVES" | "WAVES" => {
            // Над названием волны её подпись: «Сет Моей волны под занятие».
            let header_on_top = |mut c: LCard| {
                c.subtitle = std::mem::take(&mut c.extra);
                c
            };
            let tabs = b.tabs.into_iter().map(|(t, _, c)| (t, c.into_iter().map(header_on_top).collect())).collect();
            Block { tabs, ..Block::new(VIBES, title) }
        }
        "IN_STYLE" => Block { tabs: b.tabs.into_iter().map(|(t, _, c)| (t, c)).collect(), ..Block::new(CARDS, title) },
        "NEW_RELEASES" | "EDITORIAL_NEW_RELEASES" => Block::cards(
            RELEASES,
            title,
            b.cards
                .into_iter()
                .map(|mut c| {
                    c.covers.reverse();
                    c
                })
                .collect(),
        ),
        "CONCERTS_PERSONAL" | "CONCERTS_TOP" | "VIEWED_CONCERTS" => Block::cards(CONCERTS, title, b.cards.into_iter().take(4).collect()),
        "SMART_OPEN_PLAYLIST" | "OPEN_PLAYLIST" | "NON_MUSIC_OPEN_PLAYLIST" => {
            let mut x = Block::tracks(title, b.tracks.into_iter().take(5).collect());
            if let Some(t) = b.target.as_ref().and_then(|t| t.strip_prefix("playlist:")).and_then(|t| t.split_once(':')) {
                x.more = Some(Key::Playlist(t.0.into(), t.1.into()));
            }
            return x;
        }
        "CHART_TRACKS" => {
            let pos = b.chart.iter().map(|(p, _)| p.to_string()).collect();
            // Блок лендинга отдаёт только топ-10, весь чарт — /landing3/chart, как на ПК.
            let more = Some(Key::Block(kind.to_string(), "/landing3/chart".into(), title.to_string()));
            return Block { pos, more, ..Block::tracks(title, b.tracks.into_iter().take(5).collect()) };
        }
        "NON_MUSIC_CATEGORY" => Block::cards(CARDS, title, b.cards.into_iter().take(20).collect()),
        "DONATIONS" | "EDITORIAL_ARTISTS" => Block::cards(ARTISTS, title, b.cards),
        "EDITORIAL_PROMOTIONS" => Block::cards(BANNERS, title, b.cards),
        "SPECIAL" => match b.banner {
            // Платное промо с пометкой «Реклама» не показываем.
            Some(bn) if !bn.ad => Block::cards(
                BANNERS,
                title,
                vec![LCard { title: bn.title, subtitle: bn.subtitle, covers: bn.image.into_iter().collect(), target: format!("url:{}", bn.url), ..Default::default() }],
            ),
            _ => Block::default(),
        },
        "MIXES" | "MIXES_MUSIC" | "MIXES_GRID" => Block::cards(MIXES, if title.is_empty() { "Подборки музыки" } else { title }, b.cards),
        "CLIPS" | "EDITORIAL_CLIPS" | "DYNAMIC_BANNER" | "STATIC_DIV" | "NON_MUSIC_BANNER" | "KIDS_EASY_LOGIN_PROMO" => Block::default(),
        "HISTORY" => Block::cards(ROWS, title, b.cards),
        _ => {
            if !b.tracks.is_empty() {
                Block::tracks(title, b.tracks)
            } else {
                let all_round = !b.cards.is_empty() && b.cards.iter().all(|c| c.round);
                Block::cards(if all_round { ARTISTS } else { CARDS }, title, b.cards)
            }
        }
    };
    if out.more.is_none() {
        out.more = more_key;
    }
    out
}

type SkeletonTabs = Vec<(String, Vec<landing::BlockDef>)>;

/// Скелет мобильного клиента: блоки над вкладками и блоки каждой вкладки.
fn skeleton(api: &Api, id: &str) -> Result<(Vec<landing::BlockDef>, SkeletonTabs), String> {
    let v = api.get_raw(&format!("/landing/skeleton/{id}?showWizard=false"))?;
    let sk = landing::parse_skeleton(&v, None);
    Ok((sk.head, sk.tabs.into_iter().map(|t| (t.title, t.blocks)).collect()))
}

/// Все блоки грузятся параллельно, порядок — как в скелете.
fn load_blocks(api: &Api, defs: &[landing::BlockDef]) -> Vec<Block> {
    let next = std::sync::atomic::AtomicUsize::new(0);
    let mut rows = std::thread::scope(|scope| {
        let workers: Vec<_> = (0..defs.len().min(4)).map(|_| scope.spawn(|| {
            let mut rows = Vec::new();
            loop {
                let index = next.fetch_add(1, Ordering::Relaxed);
                let Some(d) = defs.get(index) else { break };
                let Some(uri) = d.uri.as_deref() else { continue };
                match api.get_raw(uri) {
                    Ok(value) => {
                        let block = landing_block(&d.kind, &d.title, d.more, uri, landing::parse_block(&d.kind, &value));
                        if block.kind != 0 && !block.is_empty() { rows.push((index, block)); }
                    }
                    Err(e) => log(format!("блок {}: {e}", d.kind)),
                }
            }
            rows
        })).collect();
        workers.into_iter().flat_map(|job| job.join().unwrap_or_default()).collect::<Vec<_>>()
    });
    rows.sort_unstable_by_key(|(index, _)| *index);
    rows.into_iter().map(|(_, block)| block).collect()
}

fn shortcut(title: &str, icon: &str, target: &str, bg: [u8; 3], fg: [u8; 3]) -> LCard {
    LCard { title: title.into(), extra: format!("icon:{icon}"), target: target.into(), bg: Some(bg), fg: Some(fg), ..Default::default() }
}

pub fn tracks_word(n: u64) -> String {
    fmt::tracks_word(n)
}

fn parallel<A: Send, B>(first: impl FnOnce() -> A + Send, second: impl FnOnce() -> B) -> (A, B) {
    std::thread::scope(|scope| {
        let job = scope.spawn(first);
        let result = second();
        (job.join().unwrap(), result)
    })
}

fn shortcuts() -> Block {
    Block::cards(
        SHORTCUTS,
        "",
        vec![
            shortcut("Тренды", "chart", "landing:main:1", [0xff, 0x2d, 0x7a], [0xff, 0x8a, 0x3d]),
            shortcut("Книги", "book", "landing:non_music:0", [0x2b, 0x8c, 0xff], [0x7a, 0xd3, 0xff]),
            shortcut("Детям", "kids", "landing:kids:0", [0xff, 0x8a, 0x00], [0xff, 0xd0, 0x3d]),
            shortcut("Подкасты", "podcast", "landing:non_music:1", [0x1f, 0xb5, 0x4a], [0x9b, 0xe8, 0x5a]),
        ],
    )
}

fn fetch(api: &Api, uid: &str, key: &Key) -> Result<PageData, String> {
    let mut d = match key {
        Key::Home => {
            let (_, tabs) = skeleton(api, "main")?;
            let defs = tabs.into_iter().next().map(|t| t.1).unwrap_or_default();
            let mut head = vec![shortcuts()];
            head.extend(load_blocks(api, &defs));
            PageData { has_search: true, ..PageData::new("Что послушать", head) }
        }
        Key::Landing(skel, tab, title) => {
            let (mut defs, tabs) = skeleton(api, skel)?;
            if let Some((_, blocks)) = tabs.get(*tab).or(tabs.first()) {
                defs.extend_from_slice(blocks);
            }
            let head = load_blocks(api, &defs);
            PageData { has_search: true, ..PageData::new(title, head) }
        }
        Key::Tag(id) => {
            let (title, cards) = api.tag_playlists(id)?;
            PageData::new(&title, vec![Block::cards(GRID, "", cards.iter().map(lcard_from).collect())])
        }
        Key::Concerts => {
            let v = api.get_raw(FEED)?;
            let b = landing::parse_block("CONCERTS_PERSONAL", &v);
            PageData { has_search: true, ..PageData::new("Концерты рядом", vec![Block::cards(CONCERTS, "Концерты для вас", b.cards)]) }
        }
        Key::Collection => collection(api)?,
        Key::Search => {
            let (sug, layout) = parallel(|| api.get_raw("/search/suggestions/q2v").unwrap_or_default(), || skeleton(api, "Search"));
            let suggest: Vec<LCard> = sug
                .get("items")
                .and_then(|i| i.as_array())
                .into_iter()
                .flatten()
                .filter_map(|x| x.get("query")?.as_str())
                .map(|q| LCard { title: q.into(), target: format!("query:{q}"), ..Default::default() })
                .collect();
            let (_, tabs) = layout?;
            let mut d = PageData::new("", vec![Block::cards(SUGGEST, "", suggest)]);
            let titles: Vec<(String, Vec<LCard>)> = tabs.iter().map(|t| (t.0.clone(), Vec::new())).collect();
            d.head.push(Block { tabs: titles, ..Block::new(CHIPS, "") });
            for (index, (title, defs)) in tabs.into_iter().enumerate() {
                if index == 0 {
                    d.tabs.push((title, load_blocks(api, &defs)));
                    d.search_defs.push(Vec::new());
                } else {
                    d.tabs.push((title, Vec::new()));
                    d.search_defs.push(defs);
                }
            }
            d
        }
        Key::Results(q) => search(api, q)?,
        Key::Artist(id) => artist(api, id)?,
        Key::ArtistTracks(id) => PageData::new("Все треки", vec![Block::new(PLAY, ""), Block::tracks("", api.artist_tracks(id)?)]),
        Key::ArtistAlbums(id) => {
            let cards = api.artist_albums(id, "direct-albums")?.iter().map(lcard_from).collect();
            PageData::new("Альбомы", vec![Block::cards(GRID, "", cards)])
        }
        Key::ArtistPlaylists(id) => {
            let v = api.get_raw(&format!("/artists/{id}/blocks/artist-playlists"))?;
            PageData::new("Плейлисты", vec![Block::cards(GRID, "", landing::parse_block("", &v).cards)])
        }
        Key::Similar(id) => {
            let cards = api.similar_artists(id)?.iter().map(lcard_from).collect();
            PageData::new("Похожие исполнители", vec![Block::cards(GRID, "", cards)])
        }
        Key::About(id) => {
            let v = api.get_raw(&format!("/artists/{id}/brief-info"))?;
            let text = str_at(&v, "/artist/description/text").to_string();
            let text = if text.is_empty() { "Описания пока нет.".to_string() } else { text };
            PageData::new("Об исполнителе", vec![Block { text, ..Block::new(TEXT, "") }])
        }
        Key::Album(id) => {
            let (result, favorites) = parallel(|| api.album(id), || api.liked_album_ids(uid));
            let (a, tracks) = result?;
            let year = a.year.map(|y| y.to_string()).unwrap_or_default();
            let sub = [a.artists.clone(), year.clone()].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" · ");
            let bg = tracks.iter().find_map(|t| t.color);
            // Карточка шапки несёт аватар исполнителя, а для просмотра обложки — исполнителей и год.
            let avatar = LCard { title: a.artists.clone(), subtitle: year, covers: a.artist_cover.iter().cloned().collect(), ..Default::default() };
            let liked = favorites.is_ok_and(|ids| ids.contains(&a.id));
            let head = Block {
                subtitle: sub,
                image: a.cover.clone(),
                text: likes_text(a.likes),
                liked,
                bg,
                cards: vec![avatar],
                more: a.artist_list.first().map(|ar| Key::Artist(ar.id.clone())),
                artists: a.artist_list.clone(),
                ..Block::new(ALBUM_HEAD, &a.title)
            };
            let pos = (1..=tracks.len()).map(|n| n.to_string()).collect();
            let podcast = a.kind == "podcast";
            let episodes = if podcast { fmt::plural(tracks.len() as u64, "выпуск", "выпуска", "выпусков") } else { "Оглавление".into() };
            let list = Block { kind: NUMBERED, pos, subtitle: a.artists.clone(), best: true, dates: podcast, ..Block::tracks("", tracks) };
            let cover = LCard { covers: a.cover.iter().cloned().collect(), ..Default::default() };
            let wave = Block { subtitle: a.title.clone(), bg, cards: vec![cover], ..Block::new(WAVE, "Моя волна по альбому") };
            let mut d = PageData { overlay: true, has_search: true, entity: Entity::Album(a.id.clone()), ..PageData::new(&a.title, vec![head]) };
            match &a.about {
                Some(about) => {
                    let title = match a.kind.as_str() {
                        "podcast" => "О подкасте",
                        "audiobook" => "О книге",
                        _ => "О сказке",
                    };
                    let text = Block { text: about_text(&a, about), ..Block::new(TEXT, "") };
                    let tabs = vec![(episodes, vec![list, wave]), (title.to_string(), vec![text])];
                    d.head.push(Block { tabs: tabs.iter().map(|t| (t.0.clone(), Vec::new())).collect(), ..Block::new(CHIPS, "") });
                    d.tabs = tabs;
                }
                None => d.head.extend([list, wave].into_iter().filter(|b| !b.is_empty())),
            }
            d
        }
        Key::Playlist(u, k) => {
            let (result, favorites) = parallel(|| api.playlist(u, k), || api.liked_playlist_keys(uid));
            let (p, tracks) = result?;
            let sub = [p.owner.clone(), tracks_word(tracks.len() as u64)].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" · ");
            let liked = favorites.is_ok_and(|keys| keys.contains(&format!("playlist:{u}:{k}")));
            let head = Block { subtitle: sub, image: p.covers.first().cloned(), text: likes_text(p.likes), liked, ..Block::new(LIST_HEAD, &p.title) };
            PageData { entity: Entity::Playlist(p.uid.clone(), p.kind.clone()), ..PageData::new(&p.title, vec![head, Block { best: true, ..Block::tracks("", tracks) }]) }
        }
        Key::Likes => {
            let tracks = api.liked_tracks(uid)?;
            PageData::new("Мне нравится", vec![Block::new(PLAY, ""), Block::tracks("", tracks)])
        }
        Key::LikedArtists => {
            let cards = api
                .liked_artists(uid)?
                .into_iter()
                .map(|a| LCard { title: a.name, covers: a.cover.into_iter().collect(), round: true, target: format!("artist:{}", a.id), ..Default::default() })
                .collect();
            PageData::new("Любимые исполнители", vec![Block::cards(GRID, "", cards)])
        }
        Key::Dislikes => {
            let v = api.get_raw(&format!("/users/{uid}/dislikes/tracks"))?;
            let ids: Vec<String> = v
                .pointer("/library/tracks")
                .and_then(|t| t.as_array())
                .into_iter()
                .flatten()
                .filter_map(|t| t.get("id").map(|id| id.as_str().map(String::from).unwrap_or_else(|| id.to_string())))
                .take(300)
                .collect();
            let tracks = if ids.is_empty() { Vec::new() } else { api.tracks(&ids)? };
            let artists = api
                .disliked_artists(uid)?
                .into_iter()
                .map(|a| LCard { title: a.name, covers: a.cover.into_iter().collect(), round: true, target: format!("artist:{}", a.id), ..Default::default() })
                .collect();
            let or_empty = |b: Block| if b.is_empty() { Block { text: "Здесь пока пусто".into(), ..Block::new(EMPTY, "") } } else { b };
            let tabs = vec![
                ("Треки".to_string(), vec![or_empty(Block::tracks("", tracks))]),
                ("Исполнители".to_string(), vec![or_empty(Block::cards(GRID, "", artists))]),
            ];
            let mut d = PageData::new("Ваши дизлайки", vec![]);
            d.head.push(Block { tabs: tabs.iter().map(|t| (t.0.clone(), Vec::new())).collect(), ..Block::new(CHIPS, "") });
            d.tabs = tabs;
            d
        }
        Key::Playlists => {
            let playlists = api.collection_playlists()?;
            let mut d = PageData::new("Плейлисты", vec![]);
            d.head.push(Block { tabs: playlists.iter().map(|t| (t.0.clone(), Vec::new())).collect(), ..Block::new(CHIPS, "") });
            d.tabs = sorted_playlists(&playlists, PLAYLIST_SORT.load(Ordering::Relaxed));
            d.playlists = playlists;
            d
        }
        Key::Albums => {
            let tabs: Vec<(String, Vec<LCard>)> = api.collection_tabs("albums-liked-and-albums-presaved")?.into_iter().map(|(t, c)| (t, c.iter().map(lcard_from).collect())).collect();
            let mut d = PageData::new("Альбомы", vec![]);
            d.head.push(Block { tabs: tabs.iter().map(|t| (t.0.clone(), Vec::new())).collect(), ..Block::new(CHIPS, "") });
            d.tabs = tabs.into_iter().map(|(t, c)| (t, vec![Block::cards(GRID, "", c)])).collect();
            d
        }
        Key::History => {
            let days = api::history::load(api)?;
            let blocks = days
                .iter()
                .map(|day| {
                    let cards = day
                        .groups
                        .iter()
                        .map(|g| LCard { title: g.title.clone(), subtitle: g.subtitle.clone(), covers: g.cover.iter().cloned().collect(), target: g.target.clone(), ..Default::default() })
                        .collect();
                    Block::cards(ROWS, &day.date, cards)
                })
                .collect();
            PageData::new("История", blocks)
        }
        Key::Block(kind, uri, title) => {
            // В блоке лендинга первые восемь карточек, весь список — в его `entities`.
            let full = uri
                .strip_prefix("/landing/block/")
                .and_then(|rest| rest.rsplit('/').next())
                .and_then(|id| landing::block_entities(api, kind, id).ok())
                .filter(|b| !b.cards.is_empty());
            let b = match full {
                Some(b) => b,
                None => landing::parse_block(kind, &api.get_raw(uri)?),
            };
            let block = if !b.tracks.is_empty() {
                Block { pos: b.chart.iter().map(|(p, _)| p.to_string()).collect(), ..Block::tracks("", b.tracks) }
            } else if kind.contains("CONCERT") {
                Block::cards(CONCERTS, "", b.cards)
            } else {
                let mut cards = b.cards;
                if kind.contains("NEW_RELEASES") {
                    cards.iter_mut().for_each(|c| c.covers.reverse());
                }
                Block::cards(GRID, "", cards)
            };
            PageData::new(title, vec![block])
        }
    };
    if d.head.is_empty() && d.tabs.is_empty() {
        d.head.push(Block { text: "Здесь пока пусто".into(), ..Block::new(EMPTY, "") });
    }
    Ok(d)
}

/// «3 часа», «40 минут» — как подпись исполнителя в коллекции оригинала.
fn listened(seconds: u64) -> String {
    let word = |n: u64, forms: [&str; 3]| {
        let (m10, m100) = (n % 10, n % 100);
        let f = if m10 == 1 && m100 != 11 {
            forms[0]
        } else if (2..=4).contains(&m10) && !(12..=14).contains(&m100) {
            forms[1]
        } else {
            forms[2]
        };
        format!("{n} {f}")
    };
    if seconds >= 3600 {
        word(seconds / 3600, ["час", "часа", "часов"])
    } else {
        word((seconds / 60).max(1), ["минута", "минуты", "минут"])
    }
}

fn likes_text(n: u64) -> String {
    if n == 0 {
        String::new()
    } else {
        fmt::group_digits(n)
    }
}

fn collection(api: &Api) -> Result<PageData, String> {
    let (preview, sk) = std::thread::scope(|scope| {
        let cover = scope.spawn(|| api.get_raw("/landing/skeleton/collection?showWizard=false").unwrap_or_default());
        (api.collection_preview(8), cover.join().unwrap())
    });
    let c = preview?;
    let heart = sk
        .pointer("/blocks/0/data/tabs/0/blocks")
        .and_then(|b| b.as_array())
        .and_then(|a| a.iter().find(|b| b.get("type").and_then(|t| t.as_str()) == Some("COLLECTION_FAVOURITE_PLAYLIST")))
        .and_then(|b| b.pointer("/data/cover/uri"))
        .and_then(|u| u.as_str())
        .map(String::from);
    let likes = Block { subtitle: tracks_word(c.likes_count), image: heart, more: Some(Key::Likes), ..Block::new(LIKES_HEAD, "Мне нравится") };
    let preview = Block::tracks("", c.likes_preview.into_iter().take(3).collect());
    let first_names = |names: Vec<String>| names.into_iter().take(3).collect::<Vec<_>>().join(", ");
    let pls: Vec<_> = c.playlist_tabs.first().map(|t| t.1.clone()).unwrap_or_default();
    let als: Vec<_> = c.album_tabs.first().map(|t| t.1.clone()).unwrap_or_default();
    let tiles = vec![
        LCard {
            title: "Плейлисты".into(),
            subtitle: first_names(pls.iter().map(|p| p.title.clone()).collect()),
            covers: pls.first().and_then(|p| p.covers.first().cloned()).into_iter().collect(),
            target: "playlists".into(),
            ..Default::default()
        },
        LCard {
            title: "Альбомы".into(),
            subtitle: first_names(als.iter().map(|a| a.title.clone()).collect()),
            covers: als.first().and_then(|a| a.cover.clone()).into_iter().collect(),
            target: "albums".into(),
            ..Default::default()
        },
        LCard { title: "Клипы".into(), extra: "icon:clip".into(), ..Default::default() },
        LCard { title: "Книги".into(), extra: "icon:book".into(), target: "landing:non_music:0".into(), ..Default::default() },
        LCard { title: "Подкасты".into(), extra: "icon:podcast".into(), target: "landing:non_music:1".into(), ..Default::default() },
        LCard { title: "Детям".into(), extra: "icon:kids".into(), target: "landing:kids:0".into(), ..Default::default() },
    ];
    let mut head = vec![likes, preview];
    if !c.top_artists.is_empty() {
        let cards = c
            .top_artists
            .iter()
            .map(|t| LCard {
                title: t.artist.name.clone(),
                subtitle: format!("{} · {}", t.position, listened(t.seconds)),
                covers: t.artist.cover.iter().cloned().collect(),
                round: true,
                target: format!("artist:{}", t.artist.id),
                ..Default::default()
            })
            .collect();
        head.push(Block::cards(ARTISTS, "Любимые исполнители", cards).more(Key::LikedArtists));
    }
    head.push(Block::cards(TILES, "Ещё у вас в Коллекции", tiles));
    head.push(Block::new(HEADING, "Ваши дизлайки").more(Key::Dislikes));
    Ok(PageData { has_search: true, ..PageData::new("Коллекция", head) })
}

fn search(api: &Api, q: &str) -> Result<PageData, String> {
    let r = api.search(q, "all")?;
    let artists = r.artists.iter().map(|a| LCard { title: a.name.clone(), covers: a.cover.iter().cloned().collect(), round: true, target: format!("artist:{}", a.id), ..Default::default() }).collect();
    let albums = r.albums.iter().map(|a| lcard_from(&api::album_card(a))).collect();
    let playlists = r.playlists.iter().map(|p| lcard_from(&api::playlist_card(p))).collect();
    let mut head = vec![Block::tracks("Треки", r.tracks.into_iter().take(10).collect()), Block::cards(ARTISTS, "Исполнители", artists), Block::cards(CARDS, "Альбомы", albums), Block::cards(CARDS, "Плейлисты", playlists)];
    head.retain(|b| !b.is_empty());
    if head.is_empty() {
        head.push(Block { text: format!("По запросу «{q}» ничего не нашлось"), ..Block::new(EMPTY, "") });
    }
    Ok(PageData { head, ..Default::default() })
}

fn artist(api: &Api, id: &str) -> Result<PageData, String> {
    let (artist, brief) = parallel(|| api.artist_full(id), || api.get_raw(&format!("/artists/{id}/brief-info")).unwrap_or_default());
    let a = artist?;
    let likes = brief.pointer("/artist/likesCount").and_then(|x| x.as_u64()).unwrap_or(0);
    let about = str_at(&brief, "/artist/description/text").to_string();
    let photo = a.cover.clone();
    let head = Block {
        subtitle: a.listeners.map(|n| format!("{} за месяц", fmt::group_digits(n))).unwrap_or_default(),
        image: photo.clone(),
        bg: a.color,
        text: likes_text(likes),
        liked: false,
        ..Block::new(ARTIST_HEAD, &a.name)
    };
    let mut blocks = vec![
        head,
        Block::tracks("Популярные треки", a.popular.clone()).more(Key::ArtistTracks(id.into())),
        Block { subtitle: a.name.clone(), ..Block::new(WAVE, "Моя волна по артисту") },
    ];
    let albums: Vec<LCard> = if a.albums.is_empty() { &a.studio } else { &a.albums }.iter().map(lcard_from).collect();
    blocks.push(Block::cards(CARDS, "Популярные альбомы", albums).more(Key::ArtistAlbums(id.into())));
    if let Some(r) = &a.release {
        blocks.push(Block::cards(CARDS, "Новый релиз", vec![lcard_from(r)]));
    }
    if !a.playlists.is_empty() {
        blocks.push(Block { subtitle: a.name.clone(), ..Block::new(LINK, "Плейлисты, где встречается") }.more(Key::ArtistPlaylists(id.into())));
    }
    if !about.is_empty() {
        blocks.push(Block { image: photo, ..Block::new(ABOUT, "Об исполнителе") }.more(Key::About(id.into())));
    }
    if !a.compilations.is_empty() {
        blocks.push(Block::cards(CARDS, "Сборники", a.compilations.iter().map(lcard_from).collect()));
    }
    blocks.push(Block::cards(ARTISTS, "Похожие исполнители", a.similar.iter().map(lcard_from).collect()).more(Key::Similar(id.into())));
    Ok(PageData { overlay: true, has_search: true, entity: Entity::Artist(id.into()), ..PageData::new(&a.name, blocks) })
}

#[cfg(test)]
#[test]
fn playlist_header_toggles_only_its_own_queue() {
    let track = api::parse_track(&serde_json::json!({"id": 7, "title": "track"})).unwrap();
    let mut page = PageData::new("Плейлист", vec![Block::tracks("", vec![track.clone()])]);
    page.entity = Entity::Playlist("10".into(), "2".into());
    let mut now = Shared::default();
    now.track = Some(track);
    for (kind, id, expected) in [
        (ListKind::Playlist, "10:2", true),
        (ListKind::Playlist, "11:2", false),
        (ListKind::Album, "10:2", false),
    ] {
        now.source = Source::List { kind, id: id.into(), title: page.title.clone() };
        assert_eq!(page.is_playing(&now), expected);
    }
}

#[test]
fn playlist_rows_are_built_on_demand() {
    let tracks = (0..=PART_ROWS * 2)
        .map(|id| api::parse_track(&serde_json::json!({"id": id, "title": "track"})).unwrap())
        .collect();
    let page = Rc::new(PageData::new("", vec![Block::tracks("Треки", tracks)]));
    let model = PageBlocks::new(Some(page), Icons::default());
    assert_eq!(model.row_count(), 3);
    assert!(model.parts.iter().all(|p| p.cached.borrow().is_none()));
    let mid = model.row_data(1).unwrap();
    assert_eq!(mid.rows.row_count(), PART_ROWS);
    assert_eq!(mid.rows.row_data(0).unwrap().id.as_str(), PART_ROWS.to_string());
    assert!(mid.title.is_empty());
    assert!(model.parts[0].cached.borrow().is_none());
    model.invalidate(1);
    assert!(model.parts[1].cached.borrow().is_none());
    assert_eq!(model.row_data(1).unwrap().rows.row_data(0).unwrap().id, mid.rows.row_data(0).unwrap().id);
    assert_eq!(model.row_data(0).unwrap().title.as_str(), "Треки");
    assert_eq!(model.row_data(2).unwrap().rows.row_count(), 1);
    assert!(model.row_data(3).is_none());
}

#[test]
fn switching_tabs_keeps_cached_page_intact() {
    let mut page = PageData::new("", vec![Block::new(CHIPS, "head")]);
    page.tabs = vec![("a".into(), vec![Block::new(PLAY, "A")]), ("b".into(), vec![Block::new(PLAY, "B")])];
    let cached = Rc::new(page);
    let mut active = cached.clone();
    Rc::make_mut(&mut active).tab = 1;
    let model = PageBlocks::new(Some(active), Icons::default());
    assert_eq!(model.row_data(0).unwrap().title.as_str(), "head");
    assert_eq!(model.row_data(1).unwrap().title.as_str(), "B");
    assert_eq!(cached.visible_block(1).unwrap().title, "A");
}
