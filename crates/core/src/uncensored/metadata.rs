use super::{address, scalar, Catalog};
use serde_json::{json, Value};

fn id(v: &Value) -> Option<String> {
    scalar(v).or_else(|| scalar(&v["id"]))
}

fn apply(out: &mut Value, meta: &Value) {
    for key in ["title", "version", "releaseDate", "type", "contentWarning"] {
        if meta[key].is_string() {
            out[key] = meta[key].clone();
        }
    }
    for key in ["year", "durationMs"] {
        if meta[key].is_u64() {
            out[key] = meta[key].clone();
        }
    }
    if let Some(uri) = meta["coverUri"].as_str() {
        let full = format!("https://{}", uri.trim_start_matches("https://"));
        if let Some(url) = address(&full, None, &Value::Null) {
            out["coverUri"] = json!(url);
        } else if full.starts_with("https://avatars.yandex.net/")
            || full.starts_with("https://avatars.mds.yandex.net/")
        {
            out["coverUri"] = json!(full);
        }
    }
    if let Some(artists) = meta["artists"].as_array() {
        let clean: Vec<_> = artists
            .iter()
            .filter_map(|a| {
                let aid = id(a)?;
                aid.parse::<u64>().ok()?;
                Some(json!({"id":aid,"name":a["name"].as_str()?}))
            })
            .collect();
        if !clean.is_empty() {
            out["artists"] = json!(clean);
        }
    }
}

impl Catalog {
    pub(super) fn prepare(&mut self) {
        for (aid, album) in &mut self.albums {
            let ids: Vec<_> = album["volumes"]
                .as_array()
                .into_iter()
                .flatten()
                .flat_map(|vol| vol.as_array().into_iter().flatten())
                .filter_map(id)
                .collect();
            if !ids.is_empty() {
                if album["type"].is_null() {
                    album["type"] = json!(if ids.len() == 1 { "single" } else { "album" });
                }
                if !album["artists"].as_array().is_some_and(|a| !a.is_empty()) {
                    let mut counts = std::collections::BTreeMap::new();
                    for tid in &ids {
                        if let Some(a) = self
                            .tracks
                            .get(tid)
                            .and_then(|t| t["artists"].as_array())
                            .filter(|a| !a.is_empty())
                        {
                            let entry = counts
                                .entry(a.iter().filter_map(id).collect::<Vec<_>>())
                                .or_insert((0, a));
                            entry.0 += 1;
                        }
                    }
                    if let Some((_, a)) = counts.values().max_by_key(|e| e.0) {
                        album["artists"] = json!(a);
                    }
                }
                if ids.len() == 1 {
                    if let Some(t) = self.tracks.get(&ids[0]) {
                        for key in ["title", "coverUri"] {
                            if t[key].is_string() {
                                album[key] = t[key].clone();
                            }
                        }
                    }
                }
            }
            if album.pointer("/__fckCensor/insertionIndex") != Some(&Value::Null) {
                for artist in album["artists"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(id)
                {
                    self.insertions.entry(artist).or_default().push(aid.clone());
                }
            }
        }
        for ids in self.insertions.values_mut() {
            ids.sort();
            ids.dedup();
        }
        self.local = self.search_index();
    }

    pub(super) fn album(&self, v: &Value) -> Option<Value> {
        if !v.is_object() {
            return None;
        }
        let meta = self.albums.get(&id(v)?)?;
        let mut out = v.clone();
        apply(&mut out, meta);
        Some(out)
    }

    pub(super) fn track(&self, v: &Value) -> Option<Value> {
        if !v.is_object() {
            return None;
        }
        let tid = id(v)?;
        let audio = self.audio.contains_key(&tid);
        let meta = self.tracks.get(&tid);
        let parent = v
            .pointer("/albums/0")
            .filter(|v| v.is_object())
            .and_then(id)
            .and_then(|aid| self.albums.get(&aid));
        if !audio && meta.is_none() && parent.is_none() {
            return None;
        }
        if !audio && v.get("error").is_some() {
            return None;
        }
        let mut out = v.clone();
        if let Some(a) = parent {
            let album = &mut out["albums"][0];
            apply(album, a);
            if a["coverUri"].is_string() && album["coverUri"].is_string() {
                out["coverUri"] = album["coverUri"].clone();
            }
        }
        if let Some(t) = meta {
            apply(&mut out, t);
        }
        if let Some(url) = self.lyrics.get(&tid) {
            let sync = url
                .split('?')
                .next()
                .unwrap_or_default()
                .to_ascii_lowercase()
                .ends_with(".lrc");
            out["lyricsInfo"] =
                json!({"hasAvailableTextLyrics":true,"hasAvailableSyncLyrics":sync});
        }
        if audio {
            out["available"] = json!(true);
            out.as_object_mut()?.remove("error");
            if let Some(ms) = self.durations.get(&tid) {
                out["durationMs"] = json!(ms);
            }
        }
        Some(out)
    }

    pub(crate) fn releases(&self, artist: &str) -> Vec<Value> {
        self.insertions
            .get(artist)
            .into_iter()
            .flatten()
            .filter_map(|aid| self.album(&json!({"id":aid})))
            .filter(|a| a["title"].is_string())
            .collect()
    }

    fn search_index(&self) -> crate::api::Search {
        use crate::api::{
            types::{decode_album, decode_track},
            Artist, Search,
        };
        use std::collections::BTreeMap;
        let mut index = Search::default();
        let mut parents = BTreeMap::new();
        let mut artists = BTreeMap::new();
        let mut albums: Vec<_> = self.albums.iter().collect();
        albums.sort_by_key(|(id, _)| *id);
        for (aid, raw) in albums {
            let Some(release) = self.album(&json!({"id":aid})) else {
                continue;
            };
            for tid in raw["volumes"]
                .as_array()
                .into_iter()
                .flatten()
                .flat_map(|v| v.as_array().into_iter().flatten())
                .filter_map(id)
            {
                parents.entry(tid).or_insert_with(|| release.clone());
            }
            if let Some(album) = decode_album(&release) {
                index.albums.push(album);
            }
        }
        let mut ids: Vec<_> = self.audio.keys().collect();
        ids.sort();
        for tid in ids {
            let mut row = json!({"id":tid});
            if let Some(album) = parents.get(tid) {
                row["artists"] = album["artists"].clone();
                row["coverUri"] = album["coverUri"].clone();
                row["albums"] = json!([album]);
            }
            let Some(track) = self.track(&row).as_ref().and_then(decode_track) else {
                continue;
            };
            for a in &track.artist_list {
                if a.id.is_empty() || a.name.is_empty() {
                    continue;
                }
                let artist = artists.entry(a.id.clone()).or_insert_with(|| Artist {
                    id: a.id.clone(),
                    name: a.name.clone(),
                    cover: a.cover.clone(),
                    color: None,
                    tracks: 0,
                    genres: vec![],
                });
                artist.tracks += 1;
            }
            index.tracks.push(track);
        }
        index.artists = artists.into_values().collect();
        index
    }

    pub(crate) fn artist_tracks<'a>(
        &'a self,
        artist: &'a str,
    ) -> impl Iterator<Item = &'a crate::api::Track> {
        self.local.tracks.iter().filter(move |t| {
            t.artist_list.iter().any(|a| a.id == artist)
                && self
                    .tracks
                    .get(&t.id)
                    .and_then(|v| v.pointer("/__fckCensor/insertionIndex"))
                    != Some(&Value::Null)
        })
    }

    pub(crate) fn restore(
        &self,
        aid: &str,
        mut album: Value,
        fetch: impl FnOnce(&[String]) -> Vec<Value>,
    ) -> Value {
        let Some(meta) = self.albums.get(aid) else {
            return album;
        };
        if !album.is_object() {
            album = json!({"id":aid});
        }
        album["id"] = json!(aid);
        apply(&mut album, meta);
        let Some(vols) = meta["volumes"].as_array() else {
            return album;
        };
        let original = album["volumes"]
            .as_array()
            .into_iter()
            .flatten()
            .flat_map(|v| v.as_array().into_iter().flatten());
        let mut known: std::collections::HashMap<_, _> =
            original.filter_map(|v| Some((id(v)?, v.clone()))).collect();
        let wanted: Vec<Vec<_>> = vols
            .iter()
            .map(|vol| {
                vol.as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(id)
                    .filter(|s| s.parse::<u64>().is_ok())
                    .collect()
            })
            .collect();
        let missing: Vec<_> = wanted
            .iter()
            .flatten()
            .filter(|tid| {
                !known.contains_key(*tid)
                    && !(self.audio.contains_key(*tid)
                        && self
                            .tracks
                            .get(*tid)
                            .is_some_and(|t| t["title"].is_string()))
            })
            .filter(|tid| tid.parse::<u64>().unwrap_or_default() < 600000000000000)
            .cloned()
            .collect();
        if !missing.is_empty() {
            for t in fetch(&missing) {
                if let Some(key) = id(&t) {
                    known.insert(key, t);
                }
            }
        }
        let mut header = json!({"id":aid});
        apply(&mut header, &album);
        let mut rebuilt = Vec::new();
        for vol in &wanted {
            let mut list = Vec::new();
            for tid in vol {
                let mut t = match known.get(tid) {
                    Some(t) => t.clone(),
                    None if self.audio.contains_key(tid) => json!({"id":tid}),
                    _ => continue,
                };
                if !t.is_object() {
                    continue;
                }
                t["albums"] = json!([header]);
                if t["artists"].is_null() {
                    t["artists"] = album["artists"].clone();
                }
                if t["coverUri"].is_null() {
                    t["coverUri"] = album["coverUri"].clone();
                }
                if let Some(patched) = self.track(&t) {
                    t = patched;
                }
                if t["title"].is_string() && t["available"] != false {
                    list.push(t);
                }
            }
            rebuilt.push(list);
        }
        // Неполная база не должна убирать доступные песни из каталога.
        if rebuilt.iter().any(|v| !v.is_empty()) {
            let seen: std::collections::HashSet<_> =
                rebuilt.iter().flatten().filter_map(id).collect();
            for t in album["volumes"]
                .as_array()
                .into_iter()
                .flatten()
                .flat_map(|v| v.as_array().into_iter().flatten())
            {
                if id(t).is_some_and(|key| !seen.contains(&key)) {
                    rebuilt.last_mut().unwrap().push(t.clone());
                }
            }
            album["volumes"] = json!(rebuilt);
        }
        album
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::uncensored::parse;

    fn fixture() -> Catalog {
        parse(&json!({"sources":[{
            "tracksStorages":[{"urlTemplate":"raw.githubusercontent.com/fcensor-data/store/main/%%","trackIds":[{"id":600000001000032u64,"durationMs":123456},2]}],
            "tracks":{"600000001000032":{"title":"Первый","artists":[{"name":"Имя","id":9}]},"2":{"title":"Второй"},"3":{"title":"Без аудио"}},
            "albums":{"7":{"title":"Релиз","coverUri":"raw.githubusercontent.com/fcensor-data/store/main/cover.png","volumes":[[{"id":"600000001000032"}],[2,4]]}},
            "artistsInsertions":{"9":{"albums":[{"releaseId":7}]}}
        }]})).unwrap()
    }

    #[test]
    fn deleted_tracks_require_audio() {
        let db = fixture();
        let t = db
            .track(&json!({"id":2,"title":"Старая","available":false,"error":"removed"}))
            .unwrap();
        assert_eq!(t["title"], "Второй");
        assert_eq!(t["available"], true);
        assert!(t.get("error").is_none());
        let t = db.track(&json!({"id":3,"available":false})).unwrap();
        assert_eq!(t["available"], false);
    }

    #[test]
    fn missing_album_restores_discs_and_duration() {
        let db = fixture();
        let album = db.restore("7", Value::Null, |ids| {
            assert_eq!(ids, ["4"]);
            vec![json!({"id":4,"title":"Из каталога"})]
        });
        assert_eq!(album["volumes"][0][0]["durationMs"], 123456);
        assert_eq!(album["volumes"][1][0]["title"], "Второй");
        assert_eq!(album["volumes"][1][1]["title"], "Из каталога");
        let t = crate::api::parse_track(&album["volumes"][0][0]).unwrap();
        assert_eq!(t.album_id.as_deref(), Some("7"));
        assert_eq!(t.artists, "Имя");
        assert_eq!(
            t.cover_url(200).unwrap(),
            "https://raw.githubusercontent.com/fcensor-data/store/main/cover.png"
        );
        assert_eq!(db.releases("9").len(), 1);
        assert_eq!(db.artist_tracks("9").count(), 2);
    }

    #[test]
    fn partial_catalog_preserves_server_tracks() {
        let db = fixture();
        let out = db.restore(
            "7",
            json!({"volumes":[[{"id":8,"title":"Обычный"},{"id":2,"title":"Старый"}]]}),
            |_| vec![],
        );
        assert_eq!(out["volumes"][1][1]["id"], 8);
        assert_eq!(out["volumes"][1].as_array().unwrap().len(), 2);
        let mut row = json!({"coverUri":"old"});
        apply(&mut row, &json!({"coverUri":"https://localhost/a"}));
        assert_eq!(row["coverUri"], "old");
    }
}
