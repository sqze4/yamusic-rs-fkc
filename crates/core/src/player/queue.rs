//! Чистая логика очереди воспроизведения: шаффл, повторы, история и фильтр треков 18+.

use std::collections::VecDeque;

use crate::api::Track;

use super::{After, Repeat, Source};

/// Перемешивание без лишних зависимостей (xorshift от времени).
pub fn shuffle<T>(v: &mut [T]) {
    let mut x = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(1)
        | 1;
    for i in (1..v.len()).rev() {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        v.swap(i, (x % (i as u64 + 1)) as usize);
    }
}

pub(super) struct ListPlay {
    pub deferred: VecDeque<Track>,
    pub all: Vec<Track>,
    pub after: After,
}

#[derive(Default)]
pub(super) struct QueueState {
    pub source: Source,
    pub list: Option<ListPlay>,
    pub queue: VecDeque<Track>,
    /// Сколько треков в начале очереди вернулось туда по «назад»: пропуск в волне их не сбрасывает.
    pub returned: usize,
    pub history: Vec<Track>,
    pub current: Option<Track>,
    pub repeat: Repeat,
    pub shuffle: bool,
}

const HISTORY_LIMIT: usize = 50;

impl QueueState {
    pub fn reset(&mut self) {
        self.queue.clear();
        self.returned = 0;
        self.history.clear();
        self.current = None;
        self.list = None;
        self.source = Source::Wave;
    }

    pub fn clear_queue(&mut self) {
        self.queue.clear();
        self.returned = 0;
    }

    pub fn set_source(&mut self, src: Source) {
        // Повтора списка в волне нет: при включении волны снимается только Repeat::All.
        if src.station().is_some() && self.repeat == Repeat::All {
            self.repeat = Repeat::Off;
        }
        self.source = src;
    }

    pub fn is_wave(&self) -> bool {
        self.list.is_none() && self.source.station().is_some()
    }

    pub fn trim_history(&mut self) {
        if self.history.len() > HISTORY_LIMIT {
            let n = self.history.len() - HISTORY_LIMIT;
            self.history.drain(..n);
        }
    }

    pub fn push_current_to_history(&mut self) {
        if let Some(cur) = self.current.take() {
            self.history.push(cur);
            self.trim_history();
        }
    }

    pub fn blocked_list(&self) -> bool {
        !crate::api::allow_explicit()
            && self.list.as_ref().is_some_and(|list| !list.all.is_empty() && list.all.iter().all(|t| t.explicit))
    }

    pub fn defer_explicit(&mut self) {
        if let Some(list) = &mut self.list {
            self.queue.retain(|track| {
                if track.explicit {
                    list.deferred.push_back(track.clone());
                }
                !track.explicit
            });
        }
    }

    pub fn prepare_play_list(&mut self, tracks: Vec<Track>, start: usize, after: After) {
        let start = start.min(tracks.len() - 1);
        let offset = self.queue.len();
        self.queue.reserve(tracks.len());
        self.queue.extend(tracks[start..].iter().chain(&tracks[..start]).cloned());
        if self.shuffle {
            shuffle(&mut self.queue.make_contiguous()[offset + 1..]);
        }
        self.list = Some(ListPlay { deferred: VecDeque::new(), all: tracks, after });
    }

    pub fn enqueue(&mut self, tracks: Vec<Track>, next: bool) {
        if next {
            for t in tracks.into_iter().rev() {
                self.queue.push_front(t);
            }
        } else {
            self.queue.extend(tracks);
        }
    }

    pub fn set_shuffle(&mut self, on: bool) -> bool {
        self.shuffle = on;
        if self.list.is_none() {
            return false;
        }
        if on {
            shuffle(self.queue.make_contiguous());
        } else if let (Some(l), Some(cur)) = (&self.list, &self.current) {
            let i = l.all.iter().position(|t| t.id == cur.id).map(|i| i + 1).unwrap_or(0);
            self.queue.clear();
            self.queue.extend(l.all[i..].iter().cloned());
        }
        true
    }

    pub fn jump(&mut self, i: usize) -> bool {
        if i >= self.queue.len() {
            return false;
        }
        if let Some(cur) = self.current.take() {
            self.history.push(cur);
        }
        let skip = i.saturating_sub(HISTORY_LIMIT);
        self.history.extend(self.queue.drain(..i).skip(skip));
        self.trim_history();
        true
    }

    pub fn merge_batch_tracks(&mut self, tracks: &[Track], replace: bool) {
        if replace {
            self.queue.clear();
            self.returned = 0;
        }
        let queued = |t: &Track| {
            self.queue.iter().any(|q| q.id == t.id) || (!replace && self.current.as_ref().is_some_and(|c| c.id == t.id))
        };
        let no_explicit = !crate::api::allow_explicit();
        let next: Vec<Track> = tracks.iter().filter(|t| !queued(t) && !(no_explicit && t.explicit)).cloned().collect();
        self.queue.extend(next);
    }

    /// Убирает несыгранные треки волны при пропуске, сохраняя возвращённые по «назад» и ручные.
    pub fn retain_wave_refresh(&mut self) {
        let back: Vec<Track> = self.queue.drain(..self.returned.min(self.queue.len())).collect();
        self.queue.retain(|t| t.batch_id.is_empty());
        for t in back.into_iter().rev() {
            self.queue.push_front(t);
        }
    }

    /// Фильтрация очереди при смене переключателя «Треки 18+».
    pub fn apply_explicit_filter(&mut self, allow: bool, wave: bool, skip_current: bool) {
        if wave {
            self.queue.retain(|t| t.batch_id.is_empty());
        }
        if !allow {
            if self.blocked_list() {
                if skip_current {
                    self.queue.push_front(self.current.as_ref().unwrap().clone());
                }
                self.defer_explicit();
            } else {
                self.queue.retain(|t| !t.explicit);
            }
        }
    }

    /// Берёт следующий трек из очереди. Возвращает `Some(Source)`, если список перешёл в волну.
    pub fn pop_next(&mut self) -> (Option<Track>, Option<Source>) {
        let blocked_list = self.blocked_list();
        if blocked_list {
            self.defer_explicit();
        } else if crate::api::allow_explicit() {
            if let Some(list) = &mut self.list {
                self.queue.append(&mut list.deferred);
            }
        } else {
            self.queue.retain(|t| !t.explicit);
        }
        let mut wave_after = None;
        if self.queue.is_empty() && self.list.is_some() && !blocked_list {
            match (&self.list, self.repeat) {
                (Some(l), Repeat::All) => {
                    self.queue.extend(l.all.iter().cloned());
                }
                _ => {
                    if let Some(l) = self.list.take() {
                        match l.after {
                            After::Loop => {
                                self.queue.extend(l.all.iter().cloned());
                                if self.shuffle {
                                    shuffle(self.queue.make_contiguous());
                                }
                                self.list = Some(l);
                            }
                            After::Wave(src) => wave_after = Some(src),
                        }
                    }
                }
            }
        }
        if !crate::api::allow_explicit() {
            self.queue.retain(|t| !t.explicit);
        }
        self.returned = self.returned.saturating_sub(1);
        (self.queue.pop_front(), wave_after)
    }

    /// Берёт предыдущий трек из истории, возвращая текущий в начало очереди.
    pub fn pop_prev(&mut self) -> Option<Track> {
        if !crate::api::allow_explicit() {
            self.history.retain(|t| !t.explicit);
        }
        let p = self.history.pop()?;
        if let Some(c) = self.current.take() {
            self.queue.push_front(c);
            self.returned += 1;
        }
        Some(p)
    }

    pub fn upcoming(&self, limit: usize) -> Vec<Track> {
        self.queue.iter().take(limit).cloned().collect()
    }

    pub fn find_in_wave(&self, track_id: &str) -> Option<Track> {
        self.current
            .iter()
            .chain(self.queue.iter())
            .chain(self.history.iter())
            .find(|w| w.id == track_id && !w.batch_id.is_empty())
            .cloned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tracks(n: usize) -> Vec<Track> {
        (0..n).map(|id| crate::api::parse_track(&serde_json::json!({"id": id.to_string(), "title": "test"})).unwrap()).collect()
    }

    #[test]
    fn playlist_wraps_and_restores_order() {
        let mut q = QueueState::default();
        q.enqueue(tracks(1), false);
        q.prepare_play_list(tracks(4), 2, After::Loop);
        assert_eq!(q.queue.iter().map(|t| t.id.as_str()).collect::<Vec<_>>(), ["0", "2", "3", "0", "1"]);
        q.queue.pop_front();
        q.current = q.queue.pop_front();
        assert!(q.set_shuffle(true));
        assert_eq!(q.queue.len(), 3);
        assert!(q.set_shuffle(false));
        assert_eq!(q.queue.len(), 1);
        assert_eq!(q.queue[0].id, "3");
    }

    #[test]
    fn jump_keeps_recent_history() {
        let mut q = QueueState::default();
        q.enqueue(tracks(103), false);
        q.current = q.queue.pop_front();
        assert!(q.jump(2));
        assert_eq!(q.history[0].id, "0");
        assert!(q.jump(99));
        assert_eq!(q.history.len(), 50);
        assert_eq!(q.history[0].id, "52");
        assert_eq!(q.history[49].id, "101");
        assert_eq!(q.queue[0].id, "102");
    }

    #[test]
    fn shuffle_preserves_prefix_and_selected_track() {
        let mut q = QueueState { shuffle: true, ..Default::default() };
        q.enqueue(tracks(2), false);
        q.prepare_play_list(tracks(5), 3, After::Loop);
        let mut ids = q.queue.iter().map(|t| t.id.as_str()).collect::<Vec<_>>();
        assert_eq!(&ids[..3], ["0", "1", "3"]);
        ids[3..].sort_unstable();
        assert_eq!(&ids[3..], ["0", "1", "2", "4"]);
    }
}
