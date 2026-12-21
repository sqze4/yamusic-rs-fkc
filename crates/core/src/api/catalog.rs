//! Каталог: альбомы, исполнители, чарт, поиск, лирика, сведения о треках и подкасты.

use reqwest::Method;
use serde_json::Value;
use std::collections::HashMap;
use std::sync::atomic::Ordering;
use std::sync::OnceLock;

use super::client::{now, sign, Api, CLASSIC};
use super::types::{
    album_card, album_tracks, artist_card, cards, parse_album, parse_artist, parse_credits, parse_lrc, parse_playlist, parse_track,
    plain_text, playlist_card, release_card, results, s, str_of, Album, Artist, ArtistFull, Card, ChartTrack, Lyrics, Res, Search,
    SearchLanding, Track, TrackInfo,
};

/// Названия жанров по id, для классического интерфейса.
static GENRES: OnceLock<HashMap<String, String>> = OnceLock::new();

/// «Альтернатива, Русский рэп»; незнакомые жанры пропускаются.
pub fn genre_names(ids: &[String]) -> String {
    let Some(all) = GENRES.get() else { return String::new() };
    ids.iter().filter_map(|id| all.get(id).map(String::as_str)).collect::<Vec<_>>().join(", ")
}

fn collect_genres(list: &Value, out: &mut HashMap<String, String>) {
    for g in list.as_array().into_iter().flatten() {
        let title = [str_of(g, "fullTitle"), str_of(g, "title")].into_iter().find(|s| !s.is_empty()).unwrap_or_default();
        out.insert(str_of(g, "id"), title);
        collect_genres(g.get("subGenres").unwrap_or(&Value::Null), out);
    }
}

fn collect_artist_tracks(mut fetch: impl FnMut(usize) -> Res<Value>) -> Res<Vec<Track>> {
    let mut tracks = Vec::new();
    let mut received = 0;
    let mut previous = None;
    for page in 0.. {
        let data = fetch(page)?;
        let Some(items) = data.get("tracks").and_then(Value::as_array) else { break };
        if items.is_empty() || previous.as_ref() == Some(items) {
            break;
        }
        received += items.len();
        tracks.extend(items.iter().filter_map(parse_track));
        let total = data.pointer("/pager/total").and_then(Value::as_u64);
        if total.map_or(items.len() < 100, |total| received as u64 >= total) {
            break;
        }
        previous = Some(items.clone());
    }
    Ok(tracks)
}

fn restored_tracks(artist: &str, mut tracks: Vec<Track>) -> Vec<Track> {
    if let Some(db) = crate::uncensored::catalog() {
        let mut seen: std::collections::HashSet<_> = tracks.iter().map(|t| t.id.clone()).collect();
        tracks.extend(db.artist_tracks(artist).filter(|t| seen.insert(t.id.clone())).cloned());
    }
    tracks
}

fn restored_albums(artist: &str, mut cards: Vec<Card>) -> Vec<Card> {
    if let Some(db) = crate::uncensored::catalog() {
        for release in db.releases(artist) {
            if let Some(album) = parse_album(&release) {
                let card = album_card(&album);
                if !cards.iter().any(|c| c.target == card.target) {
                    cards.push(card);
                }
            }
        }
        cards.sort_by_key(|c| std::cmp::Reverse(c.year.get(..4).and_then(|y| y.parse::<u32>().ok()).unwrap_or(0)));
    }
    cards
}

impl Api {
    /// Трейлер исполнителя, альбома или плейлиста: заголовок и несколько треков.
    pub fn trailer(&self, path: &str) -> Res<(String, Vec<Track>)> {
        let v = self.get_raw(&format!("/{path}/trailer"))?;
        let t = v.get("trailer").unwrap_or(&v);
        let title = t.get("title").and_then(|x| x.as_str()).unwrap_or("Трейлер").to_string();
        let tracks: Vec<Track> = t
            .get("tracks")
            .and_then(|a| a.as_array())
            .map(|a| a.iter().filter_map(parse_track).collect())
            .or_else(|| v.get("track").and_then(parse_track).map(|t| vec![t]))
            .unwrap_or_default();
        if tracks.is_empty() {
            return Err("трейлер недоступен".into());
        }
        Ok((title, tracks))
    }

    pub fn search_landing(&self) -> Res<SearchLanding> {
        let sug = self.get_raw("/search/suggestions/q2v").unwrap_or_default();
        let chart = self.get_raw("/landing/block/chart").unwrap_or_default();
        Ok(SearchLanding {
            suggestions: sug
                .get("items")
                .and_then(|i| i.as_array())
                .map(|a| a.iter().filter_map(|x| x.get("query")?.as_str().map(String::from)).collect())
                .unwrap_or_default(),
            mixes: cards(&self.get_raw("/landing/block/mixes/mixes_music")?),
            missed: cards(&self.get_raw("/landing/block/editorial/compilation/foreign").unwrap_or_default()),
            new_playlists: cards(&self.get_raw("/landing-blocks/new-playlists").unwrap_or_default()),
            chart: chart
                .pointer("/chart/tracks")
                .and_then(|t| t.as_array())
                .map(|a| {
                    a.iter()
                        .filter_map(|x| {
                            Some(ChartTrack {
                                track: parse_track(x.get("track")?)?,
                                position: x.pointer("/chart/position").and_then(|p| p.as_u64()).unwrap_or(0) as u32,
                                progress: x.pointer("/chart/progress").and_then(|p| p.as_str()).unwrap_or("same").to_string(),
                            })
                        })
                        .collect()
                })
                .unwrap_or_default(),
            history: cards(&self.get_raw("/landing-blocks/history").unwrap_or_default()),
        })
    }

    pub(crate) fn artist_info(&self, id: &str) -> Res<(Artist, Value)> {
        let db = crate::uncensored::catalog();
        let local = db.as_ref().and_then(|db| db.artist(id));
        let info = match self.get_raw(&format!("/artists/{id}/info")) {
            Ok(info) => info,
            Err(e) if local.is_none() => return Err(e),
            Err(_) => Value::Null,
        };
        let mut artist = info.get("artist").and_then(parse_artist).or_else(|| local.cloned()).ok_or("нет данных об исполнителе")?;
        if let Some(local) = local {
            if artist.tracks == 0 || artist.name.trim().is_empty() { artist.name.clone_from(&local.name); }
            artist.tracks = artist.tracks.max(local.tracks);
        }
        Ok((artist, info))
    }

    pub fn artist_full(&self, id: &str) -> Res<ArtistFull> {
        let (a, info) = self.artist_info(id)?;
        if info.get("artist").and_then(parse_artist).is_none() {
            let mut popular = restored_tracks(id, Vec::new());
            popular.truncate(if CLASSIC.load(Ordering::Relaxed) { 10 } else { 5 });
            return Ok(ArtistFull {
                id: a.id, name: a.name, cover: a.cover, popular,
                albums: restored_albums(id, Vec::new()), ..Default::default()
            });
        }
        let get = |path: &str| self.get_raw(&format!("/artists/{id}/{path}")).unwrap_or_default();
        let sections = [
            ["tracks", "familiar-you/info?withWaveInfo=true&withCollectionInfo=true"],
            ["blocks/artist-studio-albums", "blocks/artist-albums"],
            ["blocks/artist-playlists", "blocks/artist-compilations"],
            ["blocks/similar-artists", "blocks/artist-release"],
        ];
        #[cfg(not(target_os = "android"))]
        let data = sections.map(|pair| pair.map(get));
        #[cfg(target_os = "android")]
        let data = std::thread::scope(|scope| {
            let jobs = sections.map(|pair| scope.spawn(move || pair.map(get)));
            jobs.map(|job| job.join().unwrap_or_default())
        });
        let [[tracks, fam], [studio, albums], [playlists, compilations], [similar, release]] = data;
        // Сервер отдаёт альбомы вперемешку, у оригинала новые идут первыми (#52).
        let by_year = |mut v: Vec<Card>| {
            v.sort_by_key(|c| std::cmp::Reverse(c.year.get(..4).and_then(|y| y.parse::<u32>().ok()).unwrap_or(0)));
            v
        };
        Ok(ArtistFull {
            id: a.id.clone(),
            name: a.name.clone(),
            cover: a.cover.clone(),
            color: a.color,
            listeners: info.pointer("/stats/lastMonthListeners").and_then(|x| x.as_u64()),
            popular: {
                let limit = if CLASSIC.load(Ordering::Relaxed) { 10 } else { 5 };
                let rows = tracks["tracks"].as_array().into_iter().flatten().filter_map(parse_track).take(limit).collect::<Vec<_>>();
                if rows.len() < limit { restored_tracks(id, rows).into_iter().take(limit).collect() } else { rows }
            },
            familiar_tracks: fam.pointer("/collection/trackCount").and_then(|x| x.as_u64()).unwrap_or(0)
                + fam.pointer("/wave/trackCount").and_then(|x| x.as_u64()).unwrap_or(0),
            familiar_albums: fam.pointer("/collection/albumCount").and_then(|x| x.as_u64()).unwrap_or(0),
            studio: by_year(cards(&studio)),
            albums: restored_albums(id, by_year(cards(&albums))),
            playlists: cards(&playlists),
            compilations: cards(&compilations),
            similar: cards(&similar),
            release: release_card(&release),
        })
    }

    /// Всё содержимое блока лендинга: первая страница, 100 карточек.
    pub fn block_entities(&self, id: &str) -> Res<Vec<Card>> {
        Ok(cards(&self.get_raw(&format!("/landing/block/{id}/entities?page=0&pageSize=100"))?))
    }

    /// Подкатегория подкастов (`/non-music/category/<id>/albums`): название и подкасты.
    pub fn nonmusic_category(&self, id: &str) -> Res<(String, Vec<Card>)> {
        let v = self.get_raw(&format!("/non-music/category/{id}/albums"))?;
        let ids: Vec<String> = v.get("albums").and_then(|a| a.as_array()).into_iter().flatten().filter_map(|x| s(Some(x))).collect();
        let mut cards = Vec::with_capacity(ids.len());
        for chunk in ids.chunks(100) {
            let v = self.get("/albums", &[("album-ids", &chunk.join(","))])?;
            cards.extend(v.as_array().into_iter().flatten().filter_map(parse_album).map(|a| album_card(&a)));
        }
        Ok((str_of(&v, "title"), cards))
    }

    /// «Моя полка» (`/collection/shelf` оригинала): недавно прослушанное и отложенное.
    pub fn bookshelf(&self) -> Res<Vec<(String, Vec<Card>)>> {
        ["recently-played", "liked"]
            .iter()
            .map(|part| {
                let v = self.get_raw(&format!("/non-music/bookshelf/{part}"))?;
                let cards = v
                    .get("entities")
                    .and_then(|e| e.as_array())
                    .into_iter()
                    .flatten()
                    .filter_map(|e| parse_album(e.get("album")?))
                    .map(|a| album_card(&a))
                    .collect();
                Ok((str_of(&v, "title"), cards))
            })
            .collect()
    }

    /// «Новые выпуски» с полки: выпуски из блоков `non-music/new-episodes`.
    pub fn new_episodes(&self) -> Res<(String, Vec<Track>)> {
        let v = self.get_raw("/non-music/new-episodes")?;
        let tracks = v
            .get("blocks")
            .and_then(|b| b.as_array())
            .into_iter()
            .flatten()
            .filter_map(|b| b.get("entities")?.as_array())
            .flatten()
            .filter_map(|e| parse_track(e.get("track")?))
            .collect();
        Ok((str_of(&v, "title"), tracks))
    }

    /// Подборка (`/tag/autumn`): название тега и его плейлисты.
    pub fn tag_playlists(&self, id: &str) -> Res<(String, Vec<Card>)> {
        let v = self.get_raw(&format!("/tags/{id}/playlist-ids"))?;
        let title = v.pointer("/tag/name").and_then(|t| t.as_str()).unwrap_or("").to_string();
        let ids: Vec<String> = v
            .get("ids")
            .and_then(|i| i.as_array())
            .into_iter()
            .flatten()
            .filter_map(|x| Some(format!("{}:{}", s(x.get("uid"))?, s(x.get("kind"))?)))
            .collect();
        if ids.is_empty() {
            return Ok((title, Vec::new()));
        }
        let v = self.get_raw(&format!("/playlists?resumeStream=false&playlistIds={}", ids.join(",")))?;
        let cards = v
            .get("playlists")
            .and_then(|p| p.as_array())
            .into_iter()
            .flatten()
            .filter_map(|x| Some(Card { likes: x.get("likesCount").and_then(|l| l.as_u64()), ..playlist_card(&parse_playlist(x)?) }))
            .collect();
        Ok((title, cards))
    }

    /// Пост (`/post/ID`, FeedPromoPage оригинала): заголовок, описание и его плейлисты, альбомы или исполнители.
    pub fn promotion(&self, id: &str) -> Res<(String, String, Vec<Card>)> {
        let v = self.get_raw(&format!("/feed/promotions/{id}"))?;
        let kind = str_of(&v, "promotionType");
        let items = v.get(&kind).and_then(Value::as_array).cloned().unwrap_or_default();
        let cards = items.iter().filter_map(|item| promotion_card(&kind, item)).collect();
        Ok((str_of(&v, "title"), str_of(&v, "description"), cards))
    }

    /// Все альбомы исполнителя: discography-albums, direct-albums или also-albums.
    pub fn artist_albums(&self, id: &str, path: &str) -> Res<Vec<Card>> {
        let _ = crate::uncensored::catalog();
        let response = self.get_raw(&format!("/artists/{id}/{path}?page=0&page-size=200&sort-by=year"));
        let v = match response {
            Ok(v) => v,
            Err(e) if path == "direct-albums" => {
                let cards = restored_albums(id, Vec::new());
                return if cards.is_empty() { Err(e) } else { Ok(cards) };
            }
            Err(e) => return Err(e),
        };
        let cards = v.get("albums").and_then(Value::as_array).into_iter().flatten().filter_map(parse_album).map(|a| album_card(&a)).collect();
        Ok(if path == "direct-albums" { restored_albums(id, cards) } else { cards })
    }

    pub fn label_albums(&self, id: &str, limit: usize, by_popularity: bool) -> Res<Vec<Card>> {
        let page_size = limit.to_string();
        let sort = if by_popularity { "rating" } else { "year" };
        let v = self.get(&format!("/labels/{id}/albums"), &[("page", "0"), ("pageSize", &page_size), ("sortBy", sort), ("sortOrder", "desc")])?;
        Ok(v.get("albums").and_then(Value::as_array).into_iter().flatten().filter_map(parse_album).map(|a| album_card(&a)).collect())
    }

    pub fn label_artists(&self, id: &str, limit: usize) -> Res<Vec<Card>> {
        let page_size = limit.to_string();
        let v = self.get(&format!("/labels/{id}/artists"), &[("page", "0"), ("pageSize", &page_size)])?;
        Ok(v.get("artists").and_then(Value::as_array).into_iter().flatten().filter_map(parse_artist).map(|a| artist_card(&a)).collect())
    }

    pub fn similar_artists(&self, id: &str) -> Res<Vec<Card>> {
        let v = self.get_raw(&format!("/artists/{id}/similar"))?;
        Ok(v.get("similarArtists")
            .and_then(|a| a.as_array())
            .map(|a| a.iter().filter_map(parse_artist).map(|a| artist_card(&a)).collect())
            .unwrap_or_default())
    }

    /// Похожие треки, как в блоке под плеером телефона.
    #[cfg_attr(not(target_os = "android"), allow(dead_code))]
    pub fn similar_tracks(&self, track_id: &str) -> Res<Vec<Track>> {
        let v = self.get(&format!("/tracks/{track_id}/similar"), &[])?;
        Ok(v.get("similarTracks").and_then(|a| a.as_array()).map(|a| a.iter().filter_map(parse_track).collect()).unwrap_or_default())
    }

    /// Исполнитель и сколько человек слушали его за месяц.
    #[cfg_attr(not(target_os = "android"), allow(dead_code))]
    pub fn artist_brief(&self, id: &str) -> Res<(Artist, Option<u64>)> {
        let info = self.get_raw(&format!("/artists/{id}/brief-info"))?;
        let a = info.get("artist").and_then(parse_artist).ok_or("нет данных об исполнителе")?;
        Ok((a, info.pointer("/stats/lastMonthListeners").and_then(|x| x.as_u64())))
    }

    pub fn tracks(&self, ids: &[String]) -> Res<Vec<Track>> {
        let _ = crate::uncensored::catalog();
        let mut out = Vec::with_capacity(ids.len());
        for chunk in ids.chunks(250) {
            let v = self.send(self.req(Method::POST, "/tracks").form(&[("track-ids", chunk.join(","))]))?;
            if let Some(a) = v.as_array() {
                out.extend(a.iter().filter_map(parse_track));
            }
        }
        Ok(out)
    }

    pub fn search(&self, text: &str, kind: &str) -> Res<Search> {
        let db = crate::uncensored::catalog();
        let response = self.get("/search", &[("text", text), ("type", kind), ("page", "0"), ("nocorrect", "false")]);
        let v = response.as_ref().unwrap_or(&Value::Null);
        let mut out = Search {
            tracks: results(v, "tracks", parse_track),
            artists: results(v, "artists", parse_artist),
            albums: results(v, "albums", parse_album),
            playlists: results(v, "playlists", parse_playlist),
        };
        if let Some(db) = db {
            db.merge_search(text, kind, &mut out);
        }
        if out.tracks.is_empty() && out.artists.is_empty() && out.albums.is_empty() {
            response?;
        }
        Ok(out)
    }

    /// Подсказки поиска: лучший результат и варианты запроса.
    pub fn search_suggest(&self, part: &str) -> Res<(Option<Card>, Vec<String>)> {
        let v = self.get("/search/suggest", &[("part", part)])?;
        let best = v.get("best").and_then(|b| {
            let item = b.get("result")?;
            Some(match b.get("type")?.as_str()? {
                "artist" => Card { subtitle: "исполнитель".into(), ..artist_card(&parse_artist(item)?) },
                "album" | "podcast" => Card { subtitle: "альбом".into(), ..album_card(&parse_album(item)?) },
                "playlist" => Card { subtitle: "плейлист".into(), ..playlist_card(&parse_playlist(item)?) },
                "track" => {
                    let t = parse_track(item)?;
                    Card {
                        title: t.title,
                        subtitle: "трек".into(),
                        covers: t.cover.into_iter().collect(),
                        target: super::target::album(&t.album_id?),
                        ..Default::default()
                    }
                }
                _ => return None,
            })
        });
        let texts = v.get("suggestions").and_then(|s| s.as_array()).map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect());
        Ok((best, texts.unwrap_or_default()))
    }

    /// Страница классического интерфейса: десктопному клиенту блоки приходят урезанными.
    pub fn classic_landing(&self, path: &str) -> Res<Value> {
        self.get(path, &[])
    }

    /// Названия жанров; загружаются один раз за запуск.
    pub fn load_genres(&self) -> Res<()> {
        if GENRES.get().is_none() {
            let mut out = HashMap::new();
            collect_genres(&self.get("/genres", &[])?, &mut out);
            let _ = GENRES.set(out);
        }
        Ok(())
    }

    /// «Знакомое вам» у исполнителя: сначала треки из коллекции, потом слышанные в Моей волне.
    pub fn artist_familiar(&self, id: &str) -> Res<Vec<Track>> {
        let v = self.get_raw(&format!("/artists/{id}/familiar-you?waveTracksLimit=100&collectionTracksLimit=100&collectionAlbumsLimit=20"))?;
        let mut seen = std::collections::HashSet::new();
        let tracks = ["/collection/tracks", "/wave/tracks"]
            .iter()
            .filter_map(|p| v.pointer(p).and_then(|t| t.as_array()))
            .flatten()
            .filter_map(|x| parse_track(x.get("track").unwrap_or(x)))
            .filter(|t| seen.insert(t.id.clone()))
            .collect();
        Ok(tracks)
    }

    pub fn artist_tracks(&self, id: &str) -> Res<Vec<Track>> {
        let _ = crate::uncensored::catalog();
        let result = collect_artist_tracks(|page| self.get_raw(&format!("/artists/{id}/tracks?page={page}&page-size=100")));
        match result {
            Ok(tracks) => Ok(restored_tracks(id, tracks)),
            Err(e) => {
                let local = restored_tracks(id, Vec::new());
                if local.is_empty() { Err(e) } else { Ok(local) }
            }
        }
    }

    pub fn album(&self, id: &str) -> Res<(Album, Vec<Track>)> {
        let response = self.get(&format!("/albums/{id}/with-tracks"), &[]);
        let v = if let Some(db) = crate::uncensored::catalog() {
            let v = db.restore(id, response.as_ref().ok().cloned().unwrap_or_default(), |ids| {
                let mut found = Vec::new();
                for chunk in ids.chunks(250) {
                    let req = self.req(Method::POST, "/tracks").form(&[("track-ids", chunk.join(","))]);
                    if let Ok(Value::Array(rows)) = self.send(req) {
                        found.extend(rows);
                    }
                }
                found
            });
            if !v["title"].is_string() || (response.is_err() && album_tracks(&v).is_empty()) {
                response?
            } else {
                v
            }
        } else {
            response?
        };
        let album = parse_album(&v).ok_or("нет данных об альбоме")?;
        Ok((album, album_tracks(&v)))
    }

    fn original_lyrics(&self, track_id: &str) -> Option<Lyrics> {
        use std::io::Read;
        let url = crate::uncensored::lyrics_url(track_id)?;
        let response = self.http.get(&url).timeout(std::time::Duration::from_secs(5))
            .send().ok()?.error_for_status().ok()?;
        let mut text = String::new();
        response.take(1024 * 1024 + 1).read_to_string(&mut text).ok()?;
        if text.len() > 1024 * 1024 || !crate::uncensored::enabled() { return None; }
        replacement_lyrics(&url, &text)
    }

    pub fn lyrics(&self, track_id: &str) -> Res<Lyrics> {
        if let Some(lyrics) = self.original_lyrics(track_id) {
            return Ok(lyrics);
        }
        let mut out = Lyrics::default();
        for format in ["LRC", "TEXT"] {
            let ts = now().as_secs().to_string();
            let sg = sign(&format!("{track_id}{ts}"))?;
            let v = match self.get(&format!("/tracks/{track_id}/lyrics"), &[("format", format), ("timeStamp", &ts), ("sign", &sg)]) {
                Ok(v) => v,
                // Синхронного текста нет у многих треков — тогда берётся обычный.
                Err(_) if format == "LRC" => continue,
                // 404 — у трека нет текста вообще: это не ошибка, показываем пустой.
                Err(e) if e.starts_with("HTTP 404") => return Ok(out),
                Err(e) => return Err(e),
            };
            let url = v.get("downloadUrl").and_then(|u| u.as_str()).ok_or("нет ссылки на текст")?;
            let (status, text) = self.send_text(self.http.get(url))?;
            if !status.is_success() {
                return Err(format!("текст: HTTP {status}"));
            }
            out.writers = v
                .get("writers")
                .and_then(|w| w.as_array())
                .map(|w| w.iter().filter_map(|x| x.as_str()).collect::<Vec<_>>().join(", "))
                .unwrap_or_default();
            out.source = v.pointer("/major/prettyName").and_then(|m| m.as_str()).unwrap_or("").to_string();
            if format == "LRC" {
                out.synced = parse_lrc(&text);
                if !out.synced.is_empty() {
                    return Ok(out);
                }
            } else {
                out.text = text.lines().map(|l| l.trim_end().to_string()).collect();
            }
        }
        Ok(out)
    }

    /// Участники записи для окна «О треке».
    pub fn track_credits(&self, id: &str) -> Res<Vec<(String, String)>> {
        Ok(parse_credits(&self.get(&format!("/tracks/{id}/credits"), &[])?))
    }

    /// `tracks/{id}:{albumId}/full-info`: описание и альбом выпуска или главы.
    pub fn track_full_info(&self, id: &str, album: Option<&str>) -> Res<TrackInfo> {
        let path = match album {
            Some(a) => format!("/tracks/{id}:{a}/full-info"),
            None => format!("/tracks/{id}/full-info"),
        };
        let v = self.get(&path, &[])?;
        let t = v.get("track").unwrap_or(&v);
        let album = t.pointer("/albums/0");
        Ok(TrackInfo {
            short_description: str_of(t, "shortDescription"),
            album_id: album.and_then(|a| s(a.get("id"))),
            album_title: album.map(|a| str_of(a, "title")).unwrap_or_default(),
        })
    }

    /// Описание выпуска (`tracks/{id}/supplement`), текстом.
    pub fn track_supplement(&self, id: &str) -> Res<String> {
        let v = self.get(&format!("/tracks/{id}/supplement"), &[])?;
        Ok(plain_text(&str_of(&v, "description")))
    }
}


/// Карточка из списка поста: `{"playlist": …}`, `{"album": …}` или `{"artist": …}`.
// Десктопному клиенту элементы приходят без обёртки `{"album": …}`, мобильному — с ней.
fn promotion_card(kind: &str, item: &Value) -> Option<Card> {
    match kind {
        "playlists" => Some(playlist_card(&parse_playlist(item.get("playlist").unwrap_or(item))?)),
        "albums" => Some(album_card(&parse_album(item.get("album").unwrap_or(item))?)),
        _ => Some(artist_card(&parse_artist(item.get("artist").unwrap_or(item))?)),
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn artist_catalog_keeps_server_order_beyond_ten_pages() {
        let tracks = collect_artist_tracks(|page| {
            let first = page * 100;
            let tracks: Vec<_> = (first..(first + 100).min(1002))
                .map(|i| serde_json::json!({"id": 2000 - i, "title": "Track"}))
                .collect();
            Ok(serde_json::json!({"tracks": tracks, "pager": {"total": 1002}}))
        })
        .unwrap();
        assert_eq!(tracks.len(), 1002);
        assert!(tracks.iter().enumerate().all(|(i, t)| t.id == (2000 - i).to_string()));
    }

    #[test]
    fn promotion_items_with_and_without_wrapper() {
        let album = serde_json::json!({"id": 45032928, "title": "HYPNOTIZE", "artists": [{"id": 8735506, "name": "Fobos Hailey"}]});
        let flat = promotion_card("albums", &album).unwrap();
        let wrapped = promotion_card("albums", &serde_json::json!({"album": album})).unwrap();
        assert_eq!((flat.title.as_str(), wrapped.title.as_str()), ("HYPNOTIZE", "HYPNOTIZE"));
    }
}

fn replacement_lyrics(url: &str, body: &str) -> Option<Lyrics> {
    let text = body.trim_start_matches('\u{feff}').trim();
    if text.is_empty() || text.starts_with('<') || text.contains('\0') { return None; }
    let mut lyrics = Lyrics { source: "F_ckCensor".into(), ..Default::default() };
    if url.split('?').next()?.to_ascii_lowercase().ends_with(".lrc") {
        lyrics.synced = parse_lrc(text);
        if lyrics.synced.is_empty() || lyrics.synced.iter().any(|l| !l.from.is_finite() || l.from < 0.0) {
            return None;
        }
    } else {
        lyrics.text = text.lines().map(str::to_owned).collect();
    }
    Some(lyrics)
}

#[test]
fn original_text_and_timestamps() {
    let lyrics = replacement_lyrics("a.lrc?v=2", "\u{feff}[00:01.50]один\r\n[00:04.25]два").unwrap();
    assert_eq!(lyrics.synced[0].from, 1.5);
    assert_eq!(lyrics.synced[0].to, Some(4.25));
    assert_eq!(replacement_lyrics("a.txt", "текст").unwrap().text, ["текст"]);
    assert!(replacement_lyrics("a.lrc", "ошибка").is_none());
    assert!(replacement_lyrics("a.txt", "<html>").is_none());
}
