use super::Catalog;
use crate::api::{Artist, Search};

fn normalize(text: &str) -> String {
    text.to_lowercase()
        .replace('ё', "е")
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

#[derive(Default)]
pub(super) struct Keys {
    tracks: Vec<(String, String)>,
    artists: Vec<(String, String)>,
    albums: Vec<(String, String)>,
}

impl Keys {
    pub(super) fn build(local: &Search) -> Self {
        Self {
            tracks: local
                .tracks
                .iter()
                .map(|t| (normalize(&t.title), normalize(&t.artists)))
                .collect(),
            artists: local
                .artists
                .iter()
                .map(|a| (normalize(&a.name), String::new()))
                .collect(),
            albums: local
                .albums
                .iter()
                .map(|a| (normalize(&a.title), normalize(&a.artists)))
                .collect(),
        }
    }
}

fn merge<T: Clone>(
    rows: &mut Vec<T>,
    local: &[T],
    query: &str,
    keys: &[(String, String)],
    key: impl Fn(&T) -> &str,
) {
    let words: Vec<_> = query.split_whitespace().collect();
    let mut ranked = Vec::new();
    let short = query.chars().count() < 2;
    for (row, (name, artist)) in local.iter().zip(keys) {
        let id = key(row);
        let exact = name == query || artist == query;
        if !exact && (short || !words.iter().all(|w| name.contains(w) || artist.contains(w))) {
            continue;
        }
        ranked.push((
            if name == query {
                0
            } else if exact {
                1
            } else {
                2
            },
            id,
            row,
        ));
    }
    if ranked.is_empty() {
        return;
    }
    ranked.sort_by_key(|r| r.0);
    let mut server: std::collections::HashMap<_, _> = rows
        .iter()
        .enumerate()
        .map(|(i, row)| (key(row).to_owned(), i))
        .collect();
    let mut first = Vec::new();
    let mut extra = Vec::new();
    let mut promoted = std::collections::HashSet::new();
    for (rank, id, row) in ranked {
        let existing = server.remove(id);
        if rank < 2 {
            if let Some(i) = existing {
                promoted.insert(i);
            }
            first.push(existing.map_or(row, |i| &rows[i]).clone());
        } else if existing.is_none() && extra.len() < 30 {
            extra.push(row.clone());
        }
    }
    first.extend(
        rows.drain(..)
            .enumerate()
            .filter_map(|(i, row)| (!promoted.contains(&i)).then_some(row)),
    );
    first.extend(extra);
    *rows = first;
}

impl Catalog {
    pub(crate) fn artist(&self, id: &str) -> Option<&Artist> {
        self.local.artists.iter().find(|a| a.id == id)
    }

    pub(crate) fn merge_search(&self, text: &str, kind: &str, out: &mut Search) {
        let query = normalize(text);
        if query.is_empty() {
            return;
        }
        if matches!(kind, "all" | "artist") {
            merge(
                &mut out.artists,
                &self.local.artists,
                &query,
                &self.keys.artists,
                |v| &v.id,
            );
            for a in &mut out.artists {
                if let Some(local) = self.artist(&a.id) {
                    a.tracks = a.tracks.max(local.tracks);
                }
            }
        }
        if matches!(kind, "all" | "track") {
            merge(
                &mut out.tracks,
                &self.local.tracks,
                &query,
                &self.keys.tracks,
                |v| &v.id,
            );
        }
        if matches!(kind, "all" | "album") {
            merge(
                &mut out.albums,
                &self.local.albums,
                &query,
                &self.keys.albums,
                |v| &v.id,
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn deleted_artist_and_standalone_songs_are_searchable() {
        let db=crate::uncensored::parse(&json!({"sources":[{
            "tracksStorages":[{"urlTemplate":"raw.githubusercontent.com/fcensor-data/store/main/%%","trackIds":[600000001000047u64,600000001000093u64]}],
            "albums":{"2000000007":{"title":"Альбом","artists":[{"id":5330511,"name":"FACE"}],"volumes":[[{"id":"600000001000047"}]]}},
            "tracks":{"600000001000047":{"title":"РЫТЬ"},"600000001000093":{"title":"БУРГЕР","artists":[{"id":5330511,"name":"FACE"}]}}
        }]})).unwrap();
        let mut results = Search::default();
        for _ in 0..2 {
            db.merge_search("Face", "all", &mut results);
        }
        assert_eq!(results.artists.len(), 1);
        assert_eq!(results.artists[0].id, "5330511");
        assert_eq!(results.artists[0].tracks, 2);
        assert_eq!(results.albums.len(), 1);
        assert_eq!(results.tracks.len(), 2);
        assert_eq!(db.artist_tracks("5330511").count(), 2);
        let mut songs = Search::default();
        db.merge_search("face — бургер", "track", &mut songs);
        assert_eq!(songs.tracks.len(), 1);
        assert_eq!(songs.tracks[0].title, "БУРГЕР");
        assert!(songs.artists.is_empty());
    }

    #[test]
    fn exact_artist_search_has_no_page_limit() {
        let mut tracks = serde_json::Map::new();
        let ids: Vec<_> = (1..=64).collect();
        for n in &ids {
            tracks.insert(
                n.to_string(),
                json!({"title":format!("Song {n}"),"artists":[{"id":5330511,"name":"FACE"}]}),
            );
        }
        let db=crate::uncensored::parse(&json!({"sources":[{
            "tracksStorages":[{"urlTemplate":"raw.githubusercontent.com/fcensor-data/store/main/%%","trackIds":ids}],
            "tracks":tracks
        }]})).unwrap();
        let mut out = Search::default();
        out.tracks.push(db.local.tracks[0].clone());
        db.merge_search(" FACE ", "track", &mut out);
        assert_eq!(out.tracks.len(), 64);
        assert_eq!(db.artist_tracks("5330511").count(), 64);
        assert_eq!(db.artist("5330511").unwrap().tracks, 64);
    }
}
