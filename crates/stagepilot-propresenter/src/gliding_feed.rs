//! Local-only feed for the stage helper; never enumerates songs or calls the
//! per-UUID presentation route. Lyrics remain in memory and on the helper pipe.
use crate::gliding_setup::read_limited;
use crate::link::api::{parse_slide_position, ApiError, HttpApi};
use crate::pro_file::{cue_chords, Song};
use serde::Serialize;
use serde_json::Value;
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, SystemTime},
};
use tokio::{task::JoinHandle, time::timeout};

#[path = "gliding_keys.rs"]
mod keys;
#[path = "gliding_order.rs"]
mod order;
use order::{strip, Follower};

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct Line {
    pub id: String,
    pub text: String,
    pub chords: Vec<(usize, String)>,
}
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct Picture {
    pub song: String,
    pub at: usize,
    pub dark: bool,
    pub lines: Vec<Line>,
}
impl Picture {
    pub fn blank(song: &str) -> Self {
        Self {
            song: song.into(),
            at: 0,
            dark: true,
            lines: vec![Line {
                id: song.into(),
                text: String::new(),
                chords: vec![],
            }],
        }
    }
}

struct Playing {
    pid: String,
    path: PathBuf,
    stamp: SystemTime,
    looked: f64,
    loaded: f64,
    order: Follower,
    words: HashMap<String, String>,
    chords: HashMap<String, Vec<(usize, String)>>,
    keys: (Option<u32>, Option<u32>),
    /// The order of every arrangement by its name; "" is the one selected in the file.
    named: HashMap<String, Vec<String>>,
    arranged: Option<String>,
}

/// More slides than any arrangement plays: a damaged file must not grow without end.
const MAX_PLAYED: usize = 20_000;

impl Playing {
    fn read(root: &Path, p: &Value, t: f64) -> Option<Self> {
        let pid = p.get("id")?.get("uuid")?.as_str()?.to_ascii_uppercase();
        let path = Path::new(p.get("presentation_path")?.as_str()?);
        let path = if path.is_absolute() {
            path.to_owned()
        } else {
            root.join(path)
        };
        if path.extension().and_then(|e| e.to_str()) != Some("pro")
            || path
                .components()
                .any(|p| matches!(p, std::path::Component::ParentDir))
        {
            return None;
        }
        let stamp = path.metadata().ok()?.modified().ok()?;
        let data = read_limited(&path).ok()?;
        let song = Song::read(&data).ok()?;
        if !song.uuid.eq_ignore_ascii_case(&pid) {
            return None;
        }
        let mut words = HashMap::new();
        let mut plain = Vec::new();
        for (i, group) in p.get("groups")?.as_array()?.iter().enumerate() {
            let cues = &song.groups.get(i)?.cue_ids;
            let slides = group.get("slides")?.as_array()?;
            if cues.len() != slides.len() {
                return None;
            }
            for (id, slide) in cues.iter().zip(slides) {
                let id = id.to_ascii_uppercase();
                plain.push(id.clone());
                words.insert(
                    id,
                    slide
                        .get("text")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_owned(),
                );
            }
        }
        if p.get("groups")?.as_array()?.len() != song.groups.len() || plain.is_empty() {
            return None;
        }
        let mut arrangements: Vec<_> = song.arrangements.iter().collect();
        arrangements.sort_by_key(|a| {
            !song
                .selected
                .as_ref()
                .is_some_and(|u| u.eq_ignore_ascii_case(&a.uuid))
        });
        let group = |id: &String| song.groups.iter().find(|g| g.uuid.eq_ignore_ascii_case(id));
        let played = arrangements
            .iter()
            .flat_map(|a| &a.group_ids)
            .filter_map(group)
            .try_fold(0usize, |n, g| {
                Some(n + g.cue_ids.len()).filter(|n| *n <= MAX_PLAYED)
            });
        played?;
        let mut named = HashMap::new();
        let mut orders: Vec<Vec<String>> = arrangements
            .into_iter()
            .map(|a| {
                let order = a
                    .group_ids
                    .iter()
                    .filter_map(group)
                    .flat_map(|g| g.cue_ids.iter().map(|c| c.to_ascii_uppercase()))
                    .collect::<Vec<_>>();
                named.entry(a.name.clone()).or_insert_with(|| order.clone());
                order
            })
            .filter(|v| !v.is_empty())
            .collect();
        if !orders.contains(&plain) {
            if song.selected.is_some() {
                orders.push(plain);
            } else {
                orders.insert(0, plain);
            }
        }
        named.insert(String::new(), orders[0].clone());
        Some(Self {
            named,
            arranged: None,
            pid,
            path,
            stamp,
            looked: t,
            loaded: t,
            order: Follower::new(orders),
            words,
            chords: cue_chords(&data)?,
            keys: (
                song.music.original.map(|k| k.key),
                song.music.user.map(|k| k.key),
            ),
        })
    }

    fn picture(&self, notation: u64) -> Option<Picture> {
        let pos = self.order.known_at()?;
        let (lines, place) = strip(self.order.order().iter().map(|c| {
            Line {
                id: c.clone(),
                text: self.words.get(c).cloned().unwrap_or_default(),
                chords: self
                    .chords
                    .get(c)
                    .into_iter()
                    .flatten()
                    .map(|(i, s)| (*i, keys::shift(s, self.keys.0, self.keys.1, notation)))
                    .collect(),
            }
        }));
        Some(Picture {
            song: self.pid.clone(),
            at: place[pos],
            dark: false,
            lines,
        })
    }
}

/// The playlist row on screen.
#[derive(Clone)]
struct Row {
    item: uuid::Uuid,
    pid: String,
    arrangement: String,
}

async fn active_row(api: &HttpApi, known: Option<Row>) -> Option<Row> {
    let active = api.get("/v1/playlist/active").await.ok()?;
    let id = |key: &str| {
        let id = active
            .get("presentation")?
            .get(key)?
            .get("uuid")?
            .as_str()?;
        uuid::Uuid::parse_str(id).ok()
    };
    let (playlist, item) = (id("playlist")?, id("item")?);
    if known.as_ref().is_some_and(|r| r.item == item) {
        return known;
    }
    let list = api.get(&format!("/v1/playlist/{playlist}")).await.ok()?;
    let row = list.get("items")?.as_array()?.iter().find(|i| {
        i.get("id")
            .and_then(|i| i.get("uuid"))
            .and_then(Value::as_str)
            .and_then(|u| uuid::Uuid::parse_str(u).ok())
            == Some(item)
    })?;
    let info = row.get("presentation_info")?;
    let word = |key: &str| Some(info.get(key)?.as_str()?.to_owned());
    Some(Row {
        item,
        pid: word("presentation_uuid")?,
        arrangement: word("arrangement_name")?,
    })
}

#[derive(Default)]
struct Loose {
    serial: u64,
    lines: Vec<Line>,
    current: Option<Line>,
    next: Option<Line>,
    since: f64,
}
impl Loose {
    fn picture(&mut self, cur: Line, next: Line, t: f64) -> Picture {
        if self.next.as_ref() != Some(&next) {
            self.next = Some(next.clone());
            self.since = t;
        }
        if self.current.as_ref() != Some(&cur) {
            if self.lines.len() < 2 || self.lines.last() != Some(&cur) {
                self.serial += 1;
                self.lines = vec![cur.clone()];
            }
            self.current = Some(cur.clone());
        }
        if t - self.since > 0.45 {
            if self.lines.last() == Some(&cur) && next != cur {
                self.lines.push(next);
            } else if self.lines.len() > 1 && self.lines.get(self.lines.len() - 2) == Some(&cur) {
                self.lines.pop();
                self.lines.push(next);
            }
        }
        // Slides without an identifiable arrangement should not accumulate without bound.
        if self.lines.len() > 32 {
            self.lines.drain(..16);
            self.serial += 1;
        }
        Picture {
            song: format!("loose-{}", self.serial),
            at: self.lines.iter().rposition(|l| l == &cur).unwrap_or(0),
            dark: false,
            lines: self.lines.clone(),
        }
    }
}

#[derive(Default)]
pub struct Feed {
    song: Option<Playing>,
    loose: Loose,
    picture: Option<Picture>,
    lookup_after: f64,
    clear_since: Option<f64>,
    /// This file, as it was then, does not say what ProPresenter plays.
    distrusted: Option<(PathBuf, SystemTime)>,
    /// All files that were given up. After another song they get a new chance, but show nothing until
    /// ProPresenter agrees with them.
    doubted: HashMap<PathBuf, SystemTime>,
    /// The file being read, and whether it is the song already on screen. Kept over a poll that ran out
    /// of time, so that there is never a second one.
    loading: Option<(bool, JoinHandle<Option<Playing>>)>,
    row: Option<Row>,
    /// Asked beside the pictures: a slow answer must not hold up a line. With the time it was asked.
    row_task: Option<(f64, JoinHandle<Option<Row>>)>,
    row_after: f64,
    row_asked: Option<f64>,
    pub notation: u64,
}
impl Feed {
    fn ask_row(&mut self, api: &Arc<HttpApi>, t: f64) {
        if self.row_task.is_none() && t >= self.row_after {
            self.row_after = t + 1.;
            let (api, known) = (api.clone(), self.row.clone());
            let task = tokio::spawn(async move { active_row(&api, known).await });
            self.row_task = Some((t, task));
        }
    }
    async fn take_row(&mut self, wait: u64) {
        let Some((asked, task)) = &mut self.row_task else {
            return;
        };
        if let Ok(row) = timeout(Duration::from_millis(wait), task).await {
            self.row_asked = Some(*asked);
            self.row_task = None;
            self.row = row.ok().flatten();
        }
    }

    /// The same picture with the chords spelled for another layout.
    pub fn spelled(&self, p: &Picture, notation: u64) -> Picture {
        self.song
            .as_ref()
            .filter(|s| notation != self.notation && s.pid == p.song)
            .and_then(|s| s.picture(notation))
            .map_or_else(
                || p.clone(),
                |own| Picture {
                    dark: p.dark,
                    ..own
                },
            )
    }

    pub async fn poll(&mut self, api: &Arc<HttpApi>, root: &Path, t: f64) -> Option<Picture> {
        match self.sample(api, root, t).await {
            Ok(Some(p)) => {
                self.picture = Some(p.clone());
                Some(p)
            }
            Err(ApiError::NoAnswer(why)) if why == "the connection failed" => {
                self.song = None;
                self.picture = None;
                self.loose = Loose::default();
                self.lookup_after = 0.;
                self.clear_since = None;
                Some(Picture::blank("closed"))
            }
            _ => None,
        }
    }
    async fn sample(
        &mut self,
        api: &Arc<HttpApi>,
        root: &Path,
        t: f64,
    ) -> Result<Option<Picture>, ApiError> {
        let layers = api.get("/v1/status/layers").await?;
        let slide = layers
            .get("slide")
            .and_then(Value::as_bool)
            .ok_or(ApiError::Unreadable)?;
        if !slide {
            let since = *self.clear_since.get_or_insert(t);
            if t - since < 0.06 {
                return Ok(None);
            }
            let mut p = self
                .picture
                .clone()
                .unwrap_or_else(|| Picture::blank("clear"));
            p.dark = true;
            return Ok(Some(p));
        }
        self.clear_since = None;
        let (slide, index) = tokio::join!(
            api.get("/v1/status/slide"),
            api.get("/v1/presentation/slide_index")
        );
        let slide = slide?;
        let index = index.ok().as_ref().and_then(parse_slide_position);
        let line = |role| {
            let v = slide.get(role);
            Line {
                id: v
                    .and_then(|v| v.get("uuid"))
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_ascii_uppercase(),
                text: v
                    .and_then(|v| v.get("text"))
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned(),
                chords: vec![],
            }
        };
        let (cur, next) = (line("current"), line("next"));
        if cur.id.is_empty() {
            return Ok(None);
        }
        let need = self
            .song
            .as_ref()
            .is_none_or(|s| !s.order.contains(&cur.id));
        let edited = self
            .song
            .as_mut()
            .filter(|s| !need && t - s.looked >= 2.)
            .is_some_and(|s| {
                s.looked = t;
                s.path.metadata().and_then(|m| m.modified()).ok() != Some(s.stamp)
            });
        if (need || edited) && t >= self.lookup_after && self.loading.is_none() {
            self.lookup_after = t + 0.3;
            if need {
                // Another song: what is known or being asked about the row is about the last one.
                if let Some((_, task)) = self.row_task.take() {
                    task.abort();
                }
                self.row_after = t;
                self.ask_row(api, t);
            }
            if let Some(p) = api
                .get("/v1/presentation/active")
                .await
                .ok()
                .and_then(|v| v.get("presentation").cloned())
            {
                let same = self.song.as_ref().is_some_and(|s| {
                    p.get("id")
                        .and_then(|v| v.get("uuid"))
                        .and_then(Value::as_str)
                        .is_some_and(|u| u.eq_ignore_ascii_case(&s.pid))
                });
                if !same || edited {
                    let base = root.to_owned();
                    let task = tokio::task::spawn_blocking(move || Playing::read(&base, &p, t));
                    self.loading = Some((same, task));
                }
            }
        }
        if let Some((same, task)) = &mut self.loading {
            if let Ok(loaded) = timeout(Duration::from_millis(250), task).await {
                let same = *same;
                self.loading = None;
                let new = loaded.ok().flatten().filter(|s| {
                    s.order.contains(&cur.id)
                        && self
                            .distrusted
                            .as_ref()
                            .is_none_or(|(path, stamp)| (path, stamp) != (&s.path, &s.stamp))
                });
                if let Some(s) = new {
                    if self.distrusted.as_ref().is_some_and(|(p, _)| *p != s.path) {
                        self.distrusted = None;
                    }
                    self.song = Some(s);
                } else {
                    self.lookup_after = t + 5.;
                    if !same {
                        self.song = None;
                    }
                }
            }
        }
        self.ask_row(api, t);
        self.take_row(0).await;
        if let Some(s) = self.song.as_mut().filter(|s| s.order.contains(&cur.id)) {
            if !cur.text.is_empty() {
                s.words.insert(cur.id.clone(), cur.text);
            }
            let i = index
                .as_ref()
                .filter(|i| i.presentation_uuid.eq_ignore_ascii_case(&s.pid))
                .map(|i| i.index);
            let arrange = |s: &mut Playing, row: &Option<Row>| {
                let row = row
                    .as_ref()
                    .filter(|r| r.pid.eq_ignore_ascii_case(&s.pid))
                    .map(|r| r.arrangement.clone());
                if row.is_some() && row != s.arranged {
                    if let Some(order) = row.as_ref().and_then(|r| s.named.get(r)) {
                        s.order.prefer(order);
                    }
                    s.arranged = row;
                }
            };
            arrange(s, &self.row);
            let before = s.order.pos;
            s.order.report(&cur.id, i, t, &next.id);
            let jumped = before
                .zip(s.order.pos)
                .is_some_and(|(a, b)| a.abs_diff(b) > 1);
            if jumped || s.order.ambiguous() && s.order.disputed(&next.id) {
                self.row_after = self.row_after.min(t + 0.1); // perhaps the same song in another row
            }
            // A new song with more than one way on: a moment for the row to say which, instead of a guess.
            if s.arranged.is_none()
                && s.order.ambiguous()
                && self.row_asked.is_none_or(|asked| asked < s.loaded)
                && t < s.loaded + 0.3
            {
                self.take_row(100).await;
                if self.row_task.is_some() {
                    return Ok(None);
                }
            }
            let Some(s) = self.song.as_mut() else {
                return Ok(None);
            };
            arrange(s, &self.row);
            s.order.report(&cur.id, i, t, &next.id);
            let wrong = s
                .order
                .contradicted(&next.id, t)
                .is_some_and(|c| s.words.get(c).is_none_or(|w| w.trim() != next.text.trim()));
            let doubted = self.doubted.get(&s.path) == Some(&s.stamp);
            let agrees = s.order.agrees(&next.id, t);
            if doubted && agrees {
                self.doubted.remove(&s.path);
            }
            if !wrong && (!doubted || agrees) {
                return Ok(s.picture(self.notation));
            }
            // Show what ProPresenter says instead of what the file says, until the file changes.
            let cur = Line {
                text: s.words.get(&cur.id).cloned().unwrap_or_default(),
                ..cur
            };
            if wrong {
                if self.doubted.len() > 200 {
                    self.doubted.clear();
                }
                self.doubted.insert(s.path.clone(), s.stamp);
                self.distrusted = Some((s.path.clone(), s.stamp));
                self.song = None;
                self.lookup_after = t + 5.;
            }
            Ok(Some(self.loose.picture(cur, next, t)))
        } else {
            Ok(Some(self.loose.picture(cur, next, t)))
        }
    }
}

#[cfg(test)]
#[path = "gliding_feed_tests.rs"]
mod tests;
