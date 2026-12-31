//! **Reimport song** (AG-40): gets a song from MultiTracks once more to learn how Playback counts its slides
//! (`stagepilot_propresenter::follow::key`). The song, its row and every setting stay as they are; the imported file is only read.
//!
//! A job like an import, under the same guards and in the same one place. It runs in the server, so its state is with the song in
//! `GET /api/v1/propresenter-follow/status` whatever page is open.

use super::*;
use stagepilot_propresenter::follow::key::{KeyMiss, SongKey, IMPORT_LINES};
use stagepilot_propresenter::follow::prepare::{Judged, ReimportStatus, SongInput, SongStatus};
use stagepilot_propresenter::link::add_songs::KeyImport;
use stagepilot_propresenter::pro_file::Song;

pub(crate) const GETTING: &str = "Getting the song from MultiTracks";
/// The result of a job that went well is said this long (following itself says the rest).
const RESULT_KEPT: Duration = Duration::from_secs(30 * 60);
const OTHER_WORDS: &str = "MultiTracks’ version has other words than this song, so StagePilot cannot be sure which slide belongs to a cue. The song stays as it is.";
const NOTHING_FITS: &str = "MultiTracks’ versions of this song do not fit Playback’s cues either. The song stays as it is.";

/// The song a job looked at: with the same slides and the same numbers its answer is the same.
pub(super) struct Tried {
    judged: Arc<Judged>,
    numbers: Vec<u32>,
}

impl Tried {
    fn is(&self, status: &SongStatus, input: &SongInput) -> bool {
        status.judged.as_ref() == Some(&self.judged) && self.numbers == numbers(input)
    }
}

fn numbers(input: &SongInput) -> Vec<u32> {
    input.cues.iter().map(|c| c.slide).collect()
}

pub(super) enum Reimport {
    Running,
    Learned(Instant, String),
    /// No version of the song helps; the button would only do the same again.
    NoVersion(Tried, String),
    Failed(String),
}

impl AddSongsService {
    /// What the window shows of **Reimport song** next to this song.
    pub(crate) fn reimport_status(
        &self,
        status: &SongStatus,
        input: Option<&SongInput>,
    ) -> ReimportStatus {
        let mut out = ReimportStatus {
            offered: !status.worth_importing.is_empty(),
            running: false,
            text: None,
        };
        let Some((id, input)) = input.and_then(|i| Some((i.content_id?, i))) else {
            return out;
        };
        let followed = status.readiness.following().is_some();
        match self.lock().reimports.get(&id) {
            Some(Reimport::Running) => {
                out.offered = false;
                out.running = true;
                out.text = Some(GETTING.into());
            }
            Some(Reimport::Learned(at, text)) if followed && at.elapsed() < RESULT_KEPT => {
                out.text = Some(text.clone());
            }
            Some(Reimport::NoVersion(tried, text)) if tried.is(status, input) => {
                out.offered = false;
                out.text = Some(text.clone());
            }
            Some(Reimport::Failed(text)) if out.offered => out.text = Some(text.clone()),
            _ => {}
        }
        out
    }

    fn set_reimport(&self, content_id: u64, state: Reimport) {
        self.lock().reimports.insert(content_id, state);
    }
}

/// The one place for a job, given back whatever happens. A job that ends without a word is said to have stopped.
struct Place {
    rt: Rt,
    id: String,
    content_id: u64,
}

impl Place {
    fn take(rt: &Rt, content_id: u64) -> Option<Self> {
        let id = uuid::Uuid::new_v4().simple().to_string();
        rt.propresenter_add_songs.begin_job(&id).then(|| Self {
            rt: rt.clone(),
            id,
            content_id,
        })
    }
}

impl Drop for Place {
    fn drop(&mut self) {
        let service = &self.rt.propresenter_add_songs;
        let mut inner = service.lock();
        if let Some(state @ Reimport::Running) = inner.reimports.get_mut(&self.content_id) {
            *state = Reimport::Failed("The import stopped unexpectedly. Try it again.".into());
        }
        drop(inner);
        service.release(&self.id);
    }
}

/// `“A” and “B” are in ProPresenter's Songs library …`: said once, with the result.
fn left_behind(files: &[String]) -> String {
    let names: Vec<String> = files
        .iter()
        .map(|f| format!("“{}”", f.trim_end_matches(".pro")))
        .collect();
    match names.as_slice() {
        [] => String::new(),
        [one] => format!(
            " {one} is now in ProPresenter’s Songs library. StagePilot does not need it any more, so you can delete it."
        ),
        several => format!(
            " {} are now in ProPresenter’s Songs library. StagePilot does not need them any more, so you can delete them.",
            several.join(" and ")
        ),
    }
}

fn with_notes(text: &str, notes: &[String], files: &[String]) -> String {
    let notes: String = notes.iter().map(|n| format!(" {n}")).collect();
    format!("{text}{notes}{}", left_behind(files))
        .trim()
        .to_string()
}

/// Starts the job for a song the window offered it for. `Err`: why not, with nothing done.
pub(crate) async fn start(rt: &Rt, status: &SongStatus, input: &SongInput) -> Result<(), Json> {
    let (Some(content_id), Some(judged)) = (input.content_id, status.judged.clone()) else {
        return Err(not_offered(status));
    };
    let Some(place) = Place::take(rt, content_id) else {
        return Err(coded(
            409,
            "busy",
            "StagePilot is already adding songs. Wait until it has finished.",
        ));
    };
    if !rt
        .propresenter_add_songs
        .reimport_status(status, Some(input))
        .offered
    {
        return Err(not_offered(status));
    }
    if song_is_playing(rt) {
        return Err(coded(409, "song_playing", PLAYING_WORDS));
    }
    let engine = engine(rt, false).await?;
    // ProPresenter's Search shows the song under Playback's title, which a plan song paired by hand does not have.
    let plan = library_plan(rt).await.ok();
    let own = |s: &&LibrarySong| s.content_id == Some(content_id);
    let title = plan.as_ref().and_then(|plan| {
        let songs = plan.songs.iter().filter_map(|s| s.library.as_ref());
        songs.chain(&plan.playback_only).find(own)
    });
    let job = Job {
        engine,
        title: title.map_or_else(|| input.title.clone(), |song| song.title.clone()),
        judged,
        input: input.clone(),
        content_id,
        worth: status.worth_importing.clone(),
    };
    // A key file of an earlier import may be the one: then nothing is asked of the screen.
    for (_, bytes) in job.engine.key_files(content_id).await {
        if let Some(key) = job.key(None, &bytes).filter(|key| job.fits(key).is_ok()) {
            let state = job.learn(rt, key, "").await;
            rt.propresenter_add_songs.set_reimport(content_id, state);
            return Ok(());
        }
    }
    if let Some(why) = job.engine.screen_blocker().await {
        return Err(coded(409, "screen", &why));
    }
    rt.propresenter_add_songs
        .set_reimport(content_id, Reimport::Running);
    let rt = rt.clone();
    tokio::spawn(async move {
        let state = job.run(&rt, &place.id).await;
        rt.propresenter_add_songs.set_reimport(content_id, state);
        drop(place);
    });
    Ok(())
}

pub(crate) fn not_offered(status: &SongStatus) -> Json {
    let why = if status.readiness.following().is_some() {
        "Auto-Presenter follows this song already.".to_string()
    } else {
        format!(
            "Getting this song again does not help. {}.",
            status.readiness.text()
        )
    };
    coded(409, "not_offered", &why)
}

struct Job {
    engine: AddSongs,
    title: String,
    judged: Arc<Judged>,
    input: SongInput,
    content_id: u64,
    worth: Vec<u8>,
}

impl Job {
    /// The key an imported file holds. A file that was there before says by its slides how many lines it was imported with.
    fn key(&self, lines: Option<u8>, bytes: &[u8]) -> Option<SongKey> {
        let song = Song::read(bytes).ok()?;
        let most = song.groups.iter().flat_map(|g| &g.cue_lines).max()?;
        let lines = lines.or_else(|| {
            IMPORT_LINES
                .into_iter()
                .find(|lines| usize::from(*lines) >= *most)
        })?;
        Some(SongKey::from_song(self.content_id, lines, &song))
    }

    fn fits(&self, key: &SongKey) -> Result<(), KeyMiss> {
        self.judged.fits(key, &self.input)
    }

    async fn run(&self, rt: &Rt, id: &str) -> Reimport {
        let guard = PlayingGuard(rt.clone(), By::Person);
        let progress = JobProgress {
            rt: rt.clone(),
            id: id.to_string(),
        };
        let bindings = rt.propresenter_follow.bindings();
        let playlist = bindings
            .get(&self.content_id)
            .map(|b| b.playlist_id.as_str());
        let (mut files, mut notes) = (Vec::new(), Vec::new());
        let mut text = NOTHING_FITS;
        for lines in &self.worth {
            let imported = self
                .engine
                .import_key(
                    self.content_id,
                    &self.title,
                    *lines,
                    playlist,
                    &guard,
                    &progress,
                )
                .await;
            match imported {
                KeyImport::NotPossible => {}
                KeyImport::Stopped { why, file } => {
                    files.extend(file);
                    return Reimport::Failed(with_notes(&why, &notes, &files));
                }
                KeyImport::Made {
                    file,
                    bytes,
                    notes: seen,
                } => {
                    files.push(file);
                    notes.extend(seen);
                    let Some(key) = self.key(Some(*lines), &bytes) else {
                        continue;
                    };
                    match self.fits(&key) {
                        Ok(()) => {
                            let said = with_notes("", &notes, &files);
                            return self.learn(rt, key, &said).await;
                        }
                        // Another number of lines has the same words.
                        Err(KeyMiss::Words) => {
                            text = OTHER_WORDS;
                            break;
                        }
                        Err(_) => {}
                    }
                }
            }
        }
        let tried = Tried {
            judged: self.judged.clone(),
            numbers: numbers(&self.input),
        };
        Reimport::NoVersion(tried, with_notes(text, &notes, &files))
    }

    /// Keeps the key and has the songs worked out again, so that the song is followed when the job says it is.
    async fn learn(&self, rt: &Rt, key: SongKey, said: &str) -> Reimport {
        let lines = key.lines;
        if let Err(why) = rt.propresenter_follow.learn(rt, key).await {
            tracing::warn!(error = %why, "song_key_not_saved");
            return Reimport::Failed(with_notes(
                "StagePilot could not save what it learned. Try it again.",
                &[said.to_string()],
                &[],
            ));
        }
        tracing::info!(content_id = self.content_id, lines, "song_key_learned");
        if rt.propresenter_follow.follows(self.content_id) {
            Reimport::Learned(Instant::now(), said.to_string())
        } else {
            Reimport::Failed(with_notes(
                "The song or its cues changed while it was imported. Try it again.",
                &[said.to_string()],
                &[],
            ))
        }
    }
}
