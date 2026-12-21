//! Загрузка треков: скачивание, префетч следующего и запуск загруженного.

use std::thread;
use std::time::Instant;

use crate::api::{Api, Res, StreamUrl, Track};
use crate::audio::decode::Decoded;
use crate::audio::stream::Buf;
use crate::config::log;
use crate::player::{Audio, Cmd, Msg, PrefetchKey};

use super::Engine;

pub(super) fn load_track(api: &Api, t: &Track, quality: u8) -> Res<Audio> {
    if let Some(path) = crate::local_audio::path(&t.id) {
        match crate::local_audio::open(&path) {
            Ok(audio) => return Ok(audio),
            Err(_) => log(format!("трек {}: локальный файл недоступен", t.id)),
        }
    }
    if let Some(url) = crate::uncensored::lookup(&t.id) {
        match open_replacement(api, url) {
            Ok(audio) => return Ok(audio),
            Err(_) => log(format!("трек {}: замена недоступна, пробуем Яндекс", t.id)),
        }
    }
    let link = api.stream_url(&t.id, quality)?;
    if !link.expects_flac() {
        return open_track(api, t, link);
    }
    open_track(api, t, link).or_else(|e| {
        log(format!("трек {}: FLAC не открылся ({e}), играет mp3", t.id));
        open_track(api, t, api.mp3_url(&t.id, quality)?)
    })
}

fn open_replacement(api: &Api, url: String) -> Res<Audio> {
    let first = api.open_from(&url, 0)?;
    let again = api.clone();
    let buf = Buf::download(first, move |from| again.open_from(&url, from))?;
    let dec = Decoded::open_stream(buf.reader(), false)?;
    Ok((buf, dec, "F_ckCensor".into()))
}

fn open_track(api: &Api, t: &Track, link: StreamUrl) -> Res<Audio> {
    let expect_flac = link.expects_flac();
    let (first, format) = (api.open_from(&link.url, 0)?, link.format.clone());
    let (again, id) = (api.clone(), t.id.clone());
    let buf = Buf::download(first, move |from| again.open_from(&again.stream_again(&id, &link)?, from))?;
    let dec = Decoded::open_stream(buf.reader(), expect_flac).map_err(|e| format!("не удалось декодировать: {e}"))?;
    Ok((buf, dec, format))
}

impl Engine {
    pub(super) fn start_current(&mut self) {
        self.gen += 1;
        self.loaded = false;
        self.wave.listen = None;
        self.current_buf = None;
        let Some(t) = self.q.current.clone() else { return };
        self.wave.begin_listen(&self.q.source, &self.uid, &t, false, false);
        self.feedback("trackStarted", Some(&t), None);
        {
            let mut s = self.sh();
            s.stop_after_track = false;
            s.track_generation = self.gen;
            s.disliked = self.dislikes.lock().unwrap().contains(&t.id);
            s.track = Some(t.clone());
            s.position = 0.0;
            s.duration = t.duration_ms as f32 / 1000.0;
            s.loading = true;
        }
        if self.prefetch.as_ref().is_some_and(|(key, _)| key.matches(&t.id)) {
            let (_, b) = self.prefetch.take().unwrap();
            self.play_loaded(b);
            return;
        }
        if self.prefetching.as_ref().is_some_and(|key| key.matches(&t.id)) {
            return;
        }
        self.prefetching = None;
        self.prefetch = None;
        self.start_download();
    }

    pub(super) fn start_download(&mut self) {
        let (Some(api), Some(t)) = (self.api.clone(), self.q.current.clone()) else { return };
        let gen = self.gen;
        let tx = self.tx.clone();
        let quality = crate::api::QUALITY.load(std::sync::atomic::Ordering::Relaxed);
        thread::spawn(move || {
            let res = load_track(&api, &t, quality);
            let _ = tx.send(Msg::Audio { gen, res });
        });
    }

    pub(super) fn prefetch_next(&mut self) {
        let near_end = {
            let s = self.shared.lock().unwrap();
            s.duration > 0.0 && s.duration - s.position <= 45.0
        };
        if !near_end {
            return;
        }
        let Some(next) = self.q.queue.front().cloned() else { return };
        let have = self.prefetch.as_ref().is_some_and(|(key, _)| key.matches(&next.id));
        if have || self.prefetching.as_ref().is_some_and(|key| key.matches(&next.id)) {
            return;
        }
        let Some(api) = self.api.clone() else { return };
        let key = PrefetchKey::current(&next.id);
        self.prefetch_request = self.prefetch_request.wrapping_add(1);
        let request = self.prefetch_request;
        self.prefetching = Some(key.clone());
        let tx = self.tx.clone();
        thread::spawn(move || {
            let res = load_track(&api, &next, key.quality);
            let _ = tx.send(Msg::Prefetch { request, key, res });
        });
    }

    pub(super) fn play_loaded(&mut self, (buf, src, format): Audio) {
        let Some(t) = self.q.current.clone() else { return };
        if !self.ensure_audio() {
            self.error("Не найдено аудиоустройство");
            self.sh().loading = false;
            return;
        }
        if format == crate::local_audio::LABEL {
            if let Some(duration) = rodio::Source::total_duration(&src).filter(|d| !d.is_zero()) {
                self.sh().duration = duration.as_secs_f32();
            }
        }
        let fade_in = std::mem::take(&mut self.fade_in);
        let src = self.source(src, fade_in);
        let vol = self.gain();
        let paused = self.paused;
        if let Some(sink) = self.sink() {
            sink.clear();
            sink.set_volume(vol);
            sink.append(src);
            if paused {
                sink.pause()
            } else {
                sink.play()
            }
        }
        self.current_buf = Some(buf);
        self.sh().format = format;
        self.loaded = true;
        self.held_pos = None;
        self.sh().loading = false;
        if let Some(l) = self.wave.listen.as_mut().filter(|_| !paused) {
            l.go();
        }
        self.wave.remember_wave(&self.q.source, &self.uid, &t, &self.bg);
        self.progress_at = Instant::now();
        let resume = self.resume_at.take().filter(|(id, pos)| *id == t.id && *pos > 1.0).map(|(_, pos)| pos);
        if let Some(pos) = resume.or_else(|| self.progress_of(&t)) {
            self.cmd(Cmd::Seek(pos));
        }
        self.publish_soon();
        self.prefetch_next();
    }

    pub(super) fn on_load_error(&mut self, e: String) {
        self.errors_in_row += 1;
        let name = self.q.current.as_ref().map(|t| t.title.clone()).unwrap_or_default();
        self.error(format!("«{name}» не загрузился: {e}"));
        self.wave.listen = None;
        if self.errors_in_row < 5 {
            self.q.current = None;
            self.stop_audio();
            self.play_from_queue();
        } else {
            self.sh().loading = false;
        }
    }
}

#[test]
fn replacement_decodes_without_yandex_headers() {
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;

    let server = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let base = format!("http://{}", server.local_addr().unwrap());
    let api = Api::local_server(base.clone());
    let worker = thread::spawn(move || {
        let (mut client, _) = server.accept().unwrap();
        for line in BufReader::new(&client).lines() {
            let line = line.unwrap();
            if line.is_empty() { break; }
            assert!(!line.to_ascii_lowercase().starts_with("authorization:"));
        }
        let audio = include_bytes!("../../../tests/fixtures/silence.mp3");
        write!(client, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", audio.len()).unwrap();
        client.write_all(audio).unwrap();
    });
    let (_, mut decoder, label) = open_replacement(&api, format!("{base}/tracks/7")).unwrap();
    assert_eq!(label, "F_ckCensor");
    assert!(decoder.next().is_some());
    worker.join().unwrap();
}
