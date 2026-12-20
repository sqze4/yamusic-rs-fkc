//! Совместимость с list_v2.json проекта S4YN3X/F_ckCensor (assets/inject.js).
use reqwest::Url;
use serde_json::Value;
use std::collections::HashMap;

use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, Mutex,
};

const LIST: &str =
    "https://raw.githubusercontent.com/fcensor-data/FkCensorData/refs/heads/main/list_v2.json";
static ENABLED: AtomicBool = AtomicBool::new(false);
type Index = HashMap<String, String>;
#[derive(Default)]
pub(crate) struct Catalog {
    audio: Index,
    keys: search::Keys,
    lyrics: Index,
    pub(crate) local: crate::api::Search,
    tracks: HashMap<String, Value>,
    albums: HashMap<String, Value>,
    durations: HashMap<String, u64>,
    insertions: HashMap<String, Vec<String>>,
}
mod database;
pub(crate) use database::catalog;
use database::snapshot;
pub use database::{check_now, generation, status};

pub fn set_enabled(on: bool) {
    if ENABLED.swap(on, Ordering::Relaxed) != on && on {
        database::start();
    }
}

pub(crate) fn enabled() -> bool {
    ENABLED.load(Ordering::Relaxed)
}

fn compatible(rule: &str) -> bool {
    let rule = rule.trim();
    let version = rule
        .trim_start_matches(['>', '<', '=', '!', '^', '~'])
        .trim_start();
    let Ok(mut parts) = version
        .split('.')
        .map(str::parse::<u32>)
        .collect::<Result<Vec<_>, _>>()
    else {
        return false;
    };
    parts.resize(parts.len().max(3), 0);
    let mut actual = vec![0; parts.len()];
    actual[0] = 2;
    match rule[..rule.len() - version.len()].trim() {
        "" | ">=" => actual >= parts,
        ">" => actual > parts,
        "<=" => actual <= parts,
        "<" => actual < parts,
        "=" => actual == parts,
        "!=" => actual != parts,
        "^" | "~" => parts[0] == 2 && actual >= parts,
        _ => false,
    }
}

fn scalar(v: &Value) -> Option<String> {
    v.as_str()
        .map(str::to_owned)
        .or_else(|| v.as_u64().map(|n| n.to_string()))
}

fn address(raw: &str, template: Option<&str>, version: &Value) -> Option<String> {
    let path = if raw.contains("://") {
        raw.to_owned()
    } else {
        template?.replacen("%%", raw, 1)
    };
    let mut url = if path.contains("://") {
        Url::parse(&path)
    } else {
        Url::parse(&format!("https://{path}"))
    }
    .ok()?;
    // Список не должен направлять клиент на произвольные серверы.
    if url.scheme() != "https"
        || url.host_str() != Some("raw.githubusercontent.com")
        || !url
            .path()
            .to_ascii_lowercase()
            .starts_with("/fcensor-data/")
    {
        return None;
    }
    if let Some(v) = scalar(version).filter(|s| !s.is_empty()) {
        url.query_pairs_mut().append_pair("v", &v);
    }
    Some(url.to_string())
}

fn parse(root: &Value) -> Option<Catalog> {
    let mut data = Catalog::default();
    for source in root["sources"].as_array()?.iter().rev() {
        let supported = match &source["supportedVersions"] {
            Value::Null => true,
            Value::String(s) => s.split('&').all(compatible),
            Value::Array(a) => a.iter().all(|v| v.as_str().is_some_and(compatible)),
            _ => false,
        };
        if !supported {
            continue;
        }
        for (field, map) in [("tracks", &mut data.tracks), ("albums", &mut data.albums)] {
            for (id, value) in source[field].as_object().into_iter().flatten() {
                if id.parse::<u64>().is_ok() && value.is_object() {
                    map.insert(id.clone(), value.clone());
                }
            }
        }
        for (artist, items) in source["artistsInsertions"]
            .as_object()
            .into_iter()
            .flatten()
        {
            for item in items["albums"].as_array().into_iter().flatten() {
                if let Some(id) = scalar(&item["releaseId"]) {
                    data.insertions.entry(artist.clone()).or_default().push(id);
                }
            }
        }
        for store in source["tracksStorages"].as_array().into_iter().flatten() {
            let template = store["urlTemplate"].as_str();
            for (id, item) in store["tracks"].as_object().into_iter().flatten() {
                let Some(raw) = scalar(item).or_else(|| scalar(&item["url"])) else {
                    continue;
                };
                if let Some(url) = address(&raw, template, &item["v"]) {
                    if let std::collections::hash_map::Entry::Vacant(slot) =
                        data.audio.entry(id.clone())
                    {
                        if let Some(ms) = item["durationMs"].as_u64() {
                            data.durations.insert(slot.key().clone(), ms);
                        }
                        slot.insert(url);
                    }
                }
            }
            for item in store["trackIds"].as_array().into_iter().flatten() {
                let Some(id) = scalar(item).or_else(|| scalar(&item["id"])) else {
                    continue;
                };
                if let Some(url) = address(&id, template, &item["v"]) {
                    if let std::collections::hash_map::Entry::Vacant(slot) = data.audio.entry(id) {
                        if let Some(ms) = item["durationMs"].as_u64() {
                            data.durations.insert(slot.key().clone(), ms);
                        }
                        slot.insert(url);
                    }
                }
            }
        }
    }
    for (id, track) in &data.tracks {
        if let Some(raw) = track.pointer("/__fckCensor/lyrics").and_then(Value::as_str) {
            let full = format!("https://{}", raw.trim_start_matches("https://"));
            if let Some(url) = address(&full, None, &Value::Null) {
                data.lyrics.insert(id.clone(), url);
            }
        }
    }
    data.prepare();
    data.keys = search::Keys::build(&data.local);
    Some(data)
}

pub(crate) fn lyrics_url(id: &str) -> Option<String> {
    catalog()?.lyrics.get(id.split(':').next()?).cloned()
}

pub(crate) fn lookup(id: &str) -> Option<String> {
    catalog()?.audio.get(id.split(':').next()?).cloned()
}

pub(crate) fn track(v: &Value) -> Option<Value> {
    snapshot()?.track(v)
}
pub(crate) fn album(v: &Value) -> Option<Value> {
    snapshot()?.album(v)
}

mod metadata;
mod search;

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn priorities_and_versions() {
        let base = "raw.githubusercontent.com/fcensor-data/FkCensorData_01/main/%%";
        let data = json!({"sources":[
            {"tracksStorages":[{"urlTemplate":base,"tracks":{"1":42}}]},
            {"supportedVersions":">=2 & <3","tracksStorages":[{"urlTemplate":base,
                "tracks":{"1":{"url":99,"v":3}},"trackIds":[1,2,{"id":3,"v":"a"}]}]},
            {"supportedVersions":[">2"],"tracksStorages":[{"urlTemplate":base,"trackIds":[4]}]}
        ]});
        let index = parse(&data).unwrap().audio;
        assert_eq!(index.len(), 3);
        assert!(index["1"].ends_with("/99?v=3"));
        assert!(index["2"].ends_with("/2"));
        assert!(index["3"].ends_with("/3?v=a"));
        assert!(address("https://localhost/a", None, &Value::Null).is_none());
    }
}

#[test]
fn restored_tracks_advertise_only_trusted_lyrics() {
    let db=parse(&serde_json::json!({"sources":[{"tracks":{
        "7":{"__fckCensor":{"lyrics":"raw.githubusercontent.com/fcensor-data/store/main/lyrics/7.lrc?v=4"}},
        "8":{"__fckCensor":{"lyrics":"https://localhost/a.lrc"}}
    }}]})).unwrap();
    let t = db
        .track(&serde_json::json!({"id":7,"title":"Test"}))
        .unwrap();
    assert!(crate::api::types::decode_track(&t).unwrap().lyrics);
    assert_eq!(t["lyricsInfo"]["hasAvailableSyncLyrics"], true);
    assert!(!db.lyrics.contains_key("8"));
}
