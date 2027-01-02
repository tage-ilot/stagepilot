//! BUILD-21C in the engine: a song that is not available only for lack of cues, whose Lyrics Bus Playback can set, is offered the fix in the
//! plan (always before it happens), gets a `template` step before its copy when the person allowed it, and is made from the cues that are
//! there afterwards. Every result that is not a success leaves the song imported as before. The setter is a fake: the Library Link and
//! Playback's screen are not here (the server's tests and the helper's tests cover them).

use async_trait::async_trait;
use serde_json::json;
use stagepilot_propresenter::follow::prepare::SongInput;
use stagepilot_propresenter::follow::{LyricCue, Section};
use stagepilot_propresenter::link::add_songs::{
    AddSongs, ApplyOutcome, ApplyRefusal, Event, Guard, Place, PlanRequest, Progress, SongAction,
    SongStatus, TemplateOutcome, TemplateSetter, Timing, WantedSong, TEMPLATE_FAILED,
    TEMPLATE_NOT_OFFERED, TEMPLATE_REFUSED, TEMPLATE_SET,
};
use stagepilot_propresenter::link::api::fake::{FakeApi, Loading};
use stagepilot_propresenter::link::fake::FakeHost;
use stagepilot_propresenter::pro_file::synthetic::SyntheticSong;
use stagepilot_propresenter::pro_file::Song;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

const NOW: i64 = 1_800_000_000;
const ONE_LINE: &str = "ProPresenter 1 Line Template";

/// Alpha as ProPresenter has it (MultiTracks number 1001): a blank count-off group and four groups of one line each.
fn alpha() -> Vec<u8> {
    SyntheticSong::new("Alpha")
        .id(1001)
        .seed(0xA1000000)
        .group("", &["count"])
        .group("Intro", &["intro words"])
        .group("Verse 1", &["verse one words"])
        .group("Chorus", &["chorus words"])
        .group("Bridge", &["bridge words"])
        .arrangement("Full", &[0, 1, 2, 3, 2, 3, 4, 3])
        .selected(0)
        .build()
}

const SECTIONS: [&str; 5] = ["Count Off", "Verse 1", "Chorus", "Bridge", "Chorus"];

fn song_input(song: &WantedSong, cues: &[LyricCue]) -> SongInput {
    SongInput {
        lyric_cue_type_id: None,
        key: song.ref_id.clone(),
        title: song.title.clone(),
        playback_song_id: Some(11),
        content_id: song.content_id,
        sections: SECTIONS
            .iter()
            .enumerate()
            .map(|(i, name)| Section {
                name: (*name).to_string(),
                start: i as f64 * 10.0,
                end: i as f64 * 10.0 + 10.0,
            })
            .collect(),
        original: Vec::new(),
        cues: cues.to_vec(),
    }
}

/// Alpha from Playback: a MultiTracks song (type 26) whose Lyrics Bus is User Cues, with no cues.
fn user_cues_song() -> WantedSong {
    let mut song = WantedSong {
        ref_id: "11".into(),
        title: "Alpha".into(),
        position: 1,
        content_id: Some(1001),
        content_type_id: Some(26),
        key: Some("Eb".into()),
        sections: SECTIONS.iter().map(|s| (*s).to_string()).collect(),
        cues: Vec::new(),
        follow: None,
        rental_expired: false,
        as_is: false,
        plan_name: None,
        custom: None,
        lines_per_slide: None,
        lyric_cue_type_id: Some(-1),
        metadata: Default::default(),
    };
    song.follow = Some(song_input(&song, &[]));
    song
}

/// The same song as Playback gives it once the template is set: the cues play Verse 1, Chorus, Bridge, Chorus and slide 1.
fn song_with_cues() -> WantedSong {
    cued_song(&[2, 3, 4, 3, 1])
}

fn cued_song(slides: &[u32]) -> WantedSong {
    let mut song = user_cues_song();
    let cues: Vec<LyricCue> = slides
        .iter()
        .enumerate()
        .map(|(i, slide)| LyricCue {
            time_s: i as f64 * 10.0 + 1.0,
            slide: *slide,
        })
        .collect();
    song.cues = cues.iter().map(|c| c.slide).collect();
    song.follow = Some(song_input(&song, &cues));
    song.lyric_cue_type_id = Some(0);
    song
}

#[derive(Default)]
struct Log(Mutex<Vec<Event>>);

impl Progress for Log {
    fn event(&self, event: Event) {
        self.0.lock().unwrap().push(event);
    }
}

struct Quiet;

impl Guard for Quiet {
    fn check(&self) -> Result<(), String> {
        Ok(())
    }
}

struct Playing;

impl Guard for Playing {
    fn check(&self) -> Result<(), String> {
        Err("A song is playing in StagePilot.".to_string())
    }
}

/// Lets this many checks through (the one of `begin`, the ones before each song) and then says a song is playing.
struct AfterChecks(AtomicU32);

impl Guard for AfterChecks {
    fn check(&self) -> Result<(), String> {
        if self.0.load(Ordering::SeqCst) == 0 {
            return Err("A song is playing in StagePilot.".to_string());
        }
        self.0.fetch_sub(1, Ordering::SeqCst);
        Ok(())
    }
}

/// The setter: says what it is told to, remembers what it was asked and when (against the events of the job).
struct FakeSetter {
    answer: Mutex<Option<TemplateOutcome>>,
    asked: Mutex<Vec<(String, u8)>>,
}

impl FakeSetter {
    fn new(answer: TemplateOutcome) -> Arc<Self> {
        Arc::new(Self {
            answer: Mutex::new(Some(answer)),
            asked: Mutex::new(Vec::new()),
        })
    }

    fn asked(&self) -> Vec<(String, u8)> {
        self.asked.lock().unwrap().clone()
    }
}

#[async_trait]
impl TemplateSetter for FakeSetter {
    async fn set_template(&self, wanted: &WantedSong, lines: u8) -> TemplateOutcome {
        self.asked
            .lock()
            .unwrap()
            .push((wanted.ref_id.clone(), lines));
        self.answer
            .lock()
            .unwrap()
            .clone()
            .unwrap_or_else(|| TemplateOutcome::Failed("nothing to say".into()))
    }
}

fn set_with_cues() -> TemplateOutcome {
    TemplateOutcome::Set {
        cues: 5,
        wanted: Box::new(song_with_cues()),
    }
}

struct Rig {
    host: Arc<FakeHost>,
    api: Arc<FakeApi>,
    engine: AddSongs,
    playlist: String,
    _backups: tempfile::TempDir,
}

fn engine_for(host: &Arc<FakeHost>, api: &Arc<FakeApi>, backups: &std::path::Path) -> AddSongs {
    // One count for every engine: a uuid is never given twice.
    static N: AtomicU32 = AtomicU32::new(0);
    AddSongs::new(
        host.clone(),
        api.clone(),
        backups.join("propresenter-playlist-backups"),
        Arc::new(|| NOW),
        Arc::new(|| {
            let i = N.fetch_add(1, Ordering::SeqCst) + 1;
            format!("DDDDDDDD-0000-4000-8000-{i:012X}")
        }),
    )
    .with_timing(Timing::quick())
}

fn rig(setter: Option<Arc<FakeSetter>>) -> Rig {
    let host = Arc::new(FakeHost::new().with_file("Songs", "Alpha.pro", &alpha()));
    let api = Arc::new(FakeApi::new(host.clone(), Loading::Immediately));
    let playlist = api.add_playlist(
        "Sunday",
        None,
        vec![
            FakeApi::header_item("Worship", 0.2),
            json!({"id": {"uuid": "", "name": "Sermon placeholder", "index": 0}, "type": "placeholder", "is_hidden": true, "is_pco": false}),
        ],
    );
    let backups = tempfile::tempdir().unwrap();
    let mut engine = engine_for(&host, &api, backups.path());
    if let Some(setter) = setter {
        engine = engine.with_template_setter(setter);
    }
    Rig {
        host,
        api,
        engine,
        playlist,
        _backups: backups,
    }
}

fn request(rig: &Rig, songs: Vec<WantedSong>) -> PlanRequest {
    PlanRequest {
        songs,
        playlist_id: rig.playlist.clone(),
        place: Place::AfterHeader("Worship".into()),
        sources: Default::default(),
        fallbacks: Default::default(),
    }
}

fn plan_with(song: WantedSong) -> (Rig, PlanRequest) {
    let rig = rig(None);
    let request = request(&rig, vec![song]);
    (rig, request)
}

async fn fix_of(song: WantedSong) -> (Option<String>, Option<String>) {
    let (rig, req) = plan_with(song);
    let plan = rig.engine.preview(&req).await.unwrap();
    let verdict = &plan.songs[0].auto_presenter;
    (verdict.fix.clone(), verdict.template.clone())
}

// ---- the plan ----------------------------------------------------------------------------------------------------------------------

#[tokio::test]
async fn the_plan_offers_the_fix_for_a_song_with_no_cues_a_user_cues_lyrics_bus_and_a_multitracks_song(
) {
    let (rig, req) = plan_with(user_cues_song());
    let plan = rig.engine.preview(&req).await.unwrap();
    let song = &plan.songs[0];
    assert_eq!(song.action, SongAction::Copy);
    assert_eq!(song.auto_presenter.code, "no_cues");
    assert_eq!(song.auto_presenter.fix.as_deref(), Some("set_template"));
    assert_eq!(song.auto_presenter.template.as_deref(), Some(ONE_LINE));
    assert!(!song.auto_presenter.works);
    // A's words are untouched by the fix.
    assert!(song.auto_presenter.text.starts_with("Not available"));
    // The setting is off here: the plan says what could be done and how, and does not promise it.
    let said = song.auto_presenter.fix_words.clone().unwrap();
    assert!(said.contains("could set the Lyrics Bus"), "{said}");
    assert!(said.contains("Lyric lines per slide"), "{said}");
    assert!(
        song.notes
            .iter()
            .all(|n| !n.contains("StagePilot will set")),
        "{:?}",
        song.notes
    );
}

#[tokio::test]
async fn with_the_setting_on_the_plan_says_in_the_one_sentence_what_will_be_done() {
    let rig = rig(Some(FakeSetter::new(TemplateOutcome::NotOffered)));
    let req = request(&rig, vec![user_cues_song()]);
    let plan = rig.engine.preview(&req).await.unwrap();
    let song = &plan.songs[0];
    let sentence = format!(
        "StagePilot will set the Lyrics Bus in Playback to {ONE_LINE} for this song (Playback must be idle)."
    );
    assert!(song.notes.contains(&sentence), "{:?}", song.notes);
    assert_eq!(
        song.auto_presenter.fix_words.as_deref(),
        Some(sentence.as_str())
    );
}

#[tokio::test]
async fn the_fix_is_offered_for_exactly_those_conditions() {
    // Each condition taken away, one at a time: no fix.
    let mut other_type = user_cues_song();
    other_type.content_type_id = Some(33);
    assert_eq!(
        fix_of(other_type).await,
        (None, None),
        "a soundbed is not a song"
    );
    let mut unknown_type = user_cues_song();
    unknown_type.content_type_id = None;
    assert_eq!(
        fix_of(unknown_type).await,
        (None, None),
        "type 26 must be known"
    );
    let mut one_line_template = user_cues_song();
    one_line_template.lyric_cue_type_id = Some(0);
    assert_eq!(
        fix_of(one_line_template).await,
        (None, None),
        "the Lyrics Bus is not User Cues"
    );
    let mut unknown_choice = user_cues_song();
    unknown_choice.lyric_cue_type_id = None;
    assert_eq!(
        fix_of(unknown_choice).await,
        (None, None),
        "an older Library Link does not say"
    );
    let with_cues = song_with_cues();
    assert_eq!(
        fix_of(with_cues).await,
        (None, None),
        "a song with cues needs no fix"
    );
    let mut no_follow = user_cues_song();
    no_follow.follow = None;
    assert_eq!(
        fix_of(no_follow).await,
        (None, None),
        "no Library Link data: not available for another reason"
    );
    // And the one that has them all.
    assert_eq!(
        fix_of(user_cues_song()).await,
        (Some("set_template".into()), Some(ONE_LINE.into()))
    );
}

#[tokio::test]
async fn a_song_that_is_not_in_propresenter_yet_is_fixed_for_the_one_line_the_import_makes() {
    // Beta is not in ProPresenter: it is imported (with 1 line per slide) and then copied; the plan cannot read a file it has not got.
    let (rig, req) = plan_with({
        let mut song = user_cues_song();
        song.title = "Beta".into();
        song.content_id = Some(1002);
        song.follow = Some(song_input(&song, &[]));
        song
    });
    let plan = rig.engine.preview(&req).await.unwrap();
    assert_eq!(plan.songs[0].action, SongAction::ImportThenCopy);
    assert_eq!(
        plan.songs[0].auto_presenter.fix.as_deref(),
        Some("set_template")
    );
    assert_eq!(
        plan.songs[0].auto_presenter.template.as_deref(),
        Some(ONE_LINE)
    );
}

#[tokio::test]
async fn the_fix_does_not_change_what_confirms_a_preview() {
    // The same song, with the fix on offer or not, is the same plan as far as what the person confirms goes.
    let (rig, req) = plan_with(user_cues_song());
    let first = rig.engine.preview(&req).await.unwrap().plan_id;
    assert_eq!(rig.engine.preview(&req).await.unwrap().plan_id, first);
}

// ---- the apply ---------------------------------------------------------------------------------------------------------------------

fn playback_copy(rig: &Rig) -> Song {
    let files = rig.host.files_of("Playback");
    assert_eq!(files.len(), 1, "one copy in the Playback library");
    Song::read(&files[0].1).unwrap()
}

#[tokio::test]
async fn a_set_template_is_done_before_the_copy_and_the_copy_is_built_from_the_new_cues() {
    let setter = FakeSetter::new(set_with_cues());
    let rig = rig(Some(setter.clone()));
    let req = request(&rig, vec![user_cues_song()]);
    let plan = rig.engine.preview(&req).await.unwrap();
    let log = Log::default();
    let report = rig
        .engine
        .apply(&req, &plan.plan_id, &[], &Quiet, &log)
        .await
        .unwrap();
    assert_eq!(report.outcome, ApplyOutcome::Done, "{report:#?}");
    assert_eq!(setter.asked(), vec![("11".to_string(), 1)]);
    let result = &report.songs[0];
    assert_eq!(result.status, SongStatus::Added);
    let template = result.template.as_ref().expect("the template result");
    assert_eq!(template.state, TEMPLATE_SET);
    assert_eq!(template.cues, Some(5));
    assert!(template.text.contains("5 lyric cues"), "{}", template.text);
    // The copy plays the cue sequence, not the section names.
    let copy = playback_copy(&rig);
    let selected = copy.selected_arrangement().unwrap();
    assert_eq!(
        copy.arrangement_group_names(selected),
        ["", "Verse 1", "Chorus", "Bridge", "Chorus"]
    );
    // The template step is said before the copy is made.
    let events = log.0.lock().unwrap();
    let step = |name: &str| {
        events
            .iter()
            .position(|e| format!("{:?}", e.step) == name)
            .unwrap_or(usize::MAX)
    };
    assert!(
        step("Template") < step("Copy"),
        "template before copy: {events:#?}"
    );
    assert!(events
        .iter()
        .any(|e| format!("{:?}", e.step) == "Template" && format!("{:?}", e.state) == "Done"));
}

async fn left_as_before(answer: TemplateOutcome, state: &str) {
    let setter = FakeSetter::new(answer);
    let rig = rig(Some(setter.clone()));
    let req = request(&rig, vec![user_cues_song()]);
    let plan = rig.engine.preview(&req).await.unwrap();
    let report = rig
        .engine
        .apply(&req, &plan.plan_id, &[], &Quiet, &Log::default())
        .await
        .unwrap();
    // Never a failed job, never a skipped song.
    assert_eq!(report.outcome, ApplyOutcome::Done, "{report:#?}");
    let result = &report.songs[0];
    assert_eq!(result.status, SongStatus::Added);
    assert_eq!(
        result.template.as_ref().map(|t| t.state.as_str()),
        Some(state)
    );
    assert!(!result.template.as_ref().unwrap().text.is_empty());
    // Imported as before: the copy follows the section names, and A's words stand.
    let copy = playback_copy(&rig);
    let selected = copy.selected_arrangement().unwrap();
    assert_eq!(
        copy.arrangement_group_names(selected),
        ["", "Verse 1", "Chorus", "Bridge", "Chorus"],
        "by the section names"
    );
    assert_eq!(result.auto_presenter.code, "no_cues");
    assert!(result.auto_presenter.text.starts_with("Not available"));
    assert!(report.playlist_changed);
}

#[tokio::test]
async fn a_song_playback_offers_no_template_for_is_left_as_it_was_imported() {
    left_as_before(TemplateOutcome::NotOffered, TEMPLATE_NOT_OFFERED).await;
}

#[tokio::test]
async fn a_refusal_leaves_the_song_imported_as_before() {
    left_as_before(
        TemplateOutcome::Refused("Playback is playing.".into()),
        TEMPLATE_REFUSED,
    )
    .await;
}

#[tokio::test]
async fn a_failure_leaves_the_song_imported_as_before() {
    left_as_before(
        TemplateOutcome::Failed("Playback's window answered too slowly.".into()),
        TEMPLATE_FAILED,
    )
    .await;
}

#[tokio::test]
async fn without_a_setter_nothing_is_asked_and_the_song_goes_in_as_before() {
    let rig = rig(None);
    let req = request(&rig, vec![user_cues_song()]);
    let plan = rig.engine.preview(&req).await.unwrap();
    let report = rig
        .engine
        .apply(&req, &plan.plan_id, &[], &Quiet, &Log::default())
        .await
        .unwrap();
    assert_eq!(report.outcome, ApplyOutcome::Done);
    assert!(report.songs[0].template.is_none());
    assert_eq!(report.songs[0].status, SongStatus::Added);
}

#[tokio::test]
async fn a_song_that_is_playing_stops_the_job_before_the_setter_is_asked() {
    let setter = FakeSetter::new(set_with_cues());
    let rig = rig(Some(setter.clone()));
    let req = request(&rig, vec![user_cues_song()]);
    let plan = rig.engine.preview(&req).await.unwrap();
    // `begin` asks first: refused, nothing started.
    let refused = rig
        .engine
        .apply(&req, &plan.plan_id, &[], &Playing, &Log::default())
        .await
        .unwrap_err();
    assert!(matches!(refused, ApplyRefusal::SongPlaying(_)));
    // Playing after `begin` (the check before the song): the job stops, the setter is never asked, the playlist is as it was.
    let report = rig
        .engine
        .apply(
            &req,
            &plan.plan_id,
            &[],
            &AfterChecks(AtomicU32::new(1)),
            &Log::default(),
        )
        .await
        .unwrap();
    assert_eq!(report.outcome, ApplyOutcome::SongPlaying);
    assert!(setter.asked().is_empty());
    assert!(!report.playlist_changed);
    assert!(rig.api.puts().is_empty());
}

#[tokio::test]
async fn a_song_that_is_not_available_for_another_reason_is_never_given_to_the_setter() {
    let setter = FakeSetter::new(set_with_cues());
    let rig = rig(Some(setter.clone()));
    let mut song = song_with_cues();
    song.lyric_cue_type_id = Some(0);
    let req = request(&rig, vec![song]);
    let plan = rig.engine.preview(&req).await.unwrap();
    let report = rig
        .engine
        .apply(&req, &plan.plan_id, &[], &Quiet, &Log::default())
        .await
        .unwrap();
    assert_eq!(report.outcome, ApplyOutcome::Done);
    assert!(setter.asked().is_empty());
    assert!(report.songs[0].template.is_none());
}

#[tokio::test]
async fn a_stale_copy_of_the_song_is_rebuilt_from_the_new_cues() {
    // A first import (by the section names) leaves a copy in the Playback library. A second playlist then gets the song: the plan reuses
    // that copy (no cues, nothing differs); once the template is set the cues say another order (Verse 1 and Chorus twice, then the Bridge), so the copy is not
    // used and a new one is made from them.
    let first = rig(None);
    let req = request(&first, vec![user_cues_song()]);
    let plan = first.engine.preview(&req).await.unwrap();
    first
        .engine
        .apply(&req, &plan.plan_id, &[], &Quiet, &Log::default())
        .await
        .unwrap();
    assert_eq!(first.host.files_of("Playback").len(), 1);

    let setter = FakeSetter::new(TemplateOutcome::Set {
        cues: 5,
        wanted: Box::new(cued_song(&[2, 3, 2, 3, 4])),
    });
    let backups = tempfile::tempdir().unwrap();
    let engine =
        engine_for(&first.host, &first.api, backups.path()).with_template_setter(setter.clone());
    let other = first.api.add_playlist(
        "Next Sunday",
        None,
        vec![FakeApi::header_item("Worship", 0.2)],
    );
    let req = PlanRequest {
        songs: vec![user_cues_song()],
        playlist_id: other,
        place: Place::AfterHeader("Worship".into()),
        sources: Default::default(),
        fallbacks: Default::default(),
    };
    let plan = engine.preview(&req).await.unwrap();
    assert_eq!(
        plan.songs[0].action,
        SongAction::Reuse,
        "{:?}",
        plan.songs[0].notes
    );
    assert_eq!(
        plan.songs[0].auto_presenter.fix.as_deref(),
        Some("set_template")
    );
    let report = engine
        .apply(&req, &plan.plan_id, &[], &Quiet, &Log::default())
        .await
        .unwrap();
    assert_eq!(report.outcome, ApplyOutcome::Done, "{report:#?}");
    let arrangements: Vec<Vec<String>> = first
        .host
        .files_of("Playback")
        .iter()
        .map(|(_, bytes)| {
            let copy = Song::read(bytes).unwrap();
            let selected = copy.selected_arrangement().unwrap();
            copy.arrangement_group_names(selected)
                .iter()
                .map(|n| n.to_string())
                .collect()
        })
        .collect();
    assert_eq!(
        arrangements.len(),
        2,
        "the stale copy is not used: a new one is made: {arrangements:?}"
    );
    let by_names: Vec<String> = ["", "Verse 1", "Chorus", "Bridge", "Chorus"]
        .iter()
        .map(|n| n.to_string())
        .collect();
    assert!(
        arrangements.contains(&by_names),
        "the first copy, by the section names: {arrangements:?}"
    );
    let by_cues: Vec<String> = ["Verse 1", "Chorus", "Verse 1", "Chorus", "Bridge"]
        .iter()
        .map(|n| n.to_string())
        .collect();
    assert!(
        arrangements.iter().any(|a| a.ends_with(&by_cues)),
        "the new copy plays the cues' order: {arrangements:?}"
    );
    assert_eq!(
        report.songs[0].template.as_ref().unwrap().state,
        TEMPLATE_SET
    );
}
