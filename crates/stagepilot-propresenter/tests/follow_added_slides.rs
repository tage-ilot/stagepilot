//! Slides someone adds to (or takes out of) a song in ProPresenter after StagePilot added it (AG-34). The numeric fixture of a real
//! song (70 cues) on made-up song files in which every slide has words of its own, so a test can count the cues that show another slide
//! than the one Playback meant. Every slide has a uuid of its own that stays with it, as ProPresenter keeps them.

use serde_json::Value;
use stagepilot_propresenter::follow::binding::{BindingStore, MemoryBindingStore};
use stagepilot_propresenter::follow::engine::{
    FollowState, Follower, Input, PlaybackNow, SongView, Timing,
};
use stagepilot_propresenter::follow::prepare::{Preparer, Readiness, SongInput, SongStatus};
use stagepilot_propresenter::follow::{LyricCue, Section};
use stagepilot_propresenter::link::api::fake::{entry_uuid, FakeApi, Loading, Trigger};
use stagepilot_propresenter::link::fake::FakeHost;
use stagepilot_propresenter::pro_file::synthetic::SyntheticSong;
use std::collections::BTreeSet;
use std::sync::Arc;

const FIXTURE: &str = include_str!("fixtures/oh-my-soul-lyric-cues.fixture.json");
/// The `Playback` arrangement of the fixture song, as positions in the file's groups.
const ARRANGEMENT: [usize; 23] = [
    0, 1, 2, 3, 4, 5, 6, 7, 4, 8, 5, 9, 10, 10, 11, 12, 13, 14, 8, 8, 15, 16, 17,
];
const FILE: &str = "Test Song.pro";

/// A slide: the number its uuid is made from, and its text (`None`: a background only).
type Slide = (u32, Option<String>);

/// A song file as a plain description that a test changes as a person would in ProPresenter.
#[derive(Clone)]
struct Layout {
    groups: Vec<(u32, String, Vec<Slide>)>,
    arrangement: Vec<usize>,
    next: u32,
}

fn fixture() -> (Vec<LyricCue>, Vec<Section>, Layout) {
    let v: Value = serde_json::from_str(FIXTURE).unwrap();
    let list = |name: &str| v[name].as_array().unwrap().clone();
    let cues = list("cues")
        .iter()
        .map(|c| LyricCue {
            time_s: c["time_s"].as_f64().unwrap(),
            slide: c["slide"].as_u64().unwrap() as u32,
        })
        .collect();
    let sections = list("sections")
        .iter()
        .map(|s| Section {
            name: s["name"].as_str().unwrap().to_string(),
            start: s["start_s"].as_f64().unwrap(),
            end: s["end_s"].as_f64().unwrap(),
        })
        .collect();
    let mut next = 0;
    let groups = list("file_groups")
        .iter()
        .enumerate()
        .map(|(g, group)| {
            let slides = (0..group["cues"].as_u64().unwrap())
                .map(|c| {
                    next += 1;
                    (next, (g != 0).then(|| format!("words g{g}c{c}")))
                })
                .collect();
            let name = group["name"].as_str().unwrap().to_string();
            (g as u32, name, slides)
        })
        .collect();
    let layout = Layout {
        groups,
        arrangement: ARRANGEMENT.to_vec(),
        next: 1000,
    };
    (cues, sections, layout)
}

impl Layout {
    /// Puts new slides into group `group` in front of its slide `before`.
    fn add(&self, group: usize, before: usize, texts: &[Option<&str>]) -> Self {
        let mut out = self.clone();
        for (i, text) in texts.iter().enumerate() {
            out.next += 1;
            let slide = (out.next, text.map(str::to_string));
            out.groups[group].2.insert(before + i, slide);
        }
        out
    }

    /// A new group in front of the others; `played`: the arrangement plays it first.
    fn add_group(&self, texts: &[Option<&str>], played: bool) -> Self {
        let mut out = self.clone();
        out.groups.insert(0, (900, "Welcome".into(), Vec::new()));
        for entry in &mut out.arrangement {
            *entry += 1;
        }
        if played {
            out.arrangement.insert(0, 0);
        }
        out.add(0, 0, texts)
    }

    fn change(&self, change: impl FnOnce(&mut Self)) -> Self {
        let mut out = self.clone();
        change(&mut out);
        out
    }

    fn bytes(&self) -> Vec<u8> {
        let mut song = SyntheticSong::new("Test Song").id(1001).seed(7);
        for (key, name, slides) in &self.groups {
            let slides: Vec<(u32, Option<&str>)> = slides
                .iter()
                .map(|(id, text)| (*id, text.as_deref()))
                .collect();
            song = song.group_with_cues(*key, name, &slides);
        }
        song.arrangement("Playback", &self.arrangement)
            .selected(0)
            .build()
    }

    /// What ProPresenter shows at each slide number.
    fn flat(&self) -> Vec<Option<String>> {
        self.arrangement
            .iter()
            .flat_map(|g| self.groups[*g].2.iter().map(|s| s.1.clone()))
            .collect()
    }

    fn raw(&self) -> Vec<Option<String>> {
        let slides = self.groups.iter().flat_map(|g| &g.2);
        slides.map(|s| s.1.clone()).collect()
    }
}

struct Rig {
    api: Arc<FakeApi>,
    host: Arc<FakeHost>,
    playlist: String,
    store: Arc<MemoryBindingStore>,
}

/// ProPresenter with this song in the `Sunday` playlist.
fn rig(song: &Layout, store: &Arc<MemoryBindingStore>) -> Rig {
    let host = Arc::new(FakeHost::new().with_library("Playback").with_file(
        "Playback",
        FILE,
        &song.bytes(),
    ));
    let api = Arc::new(FakeApi::new(host.clone(), Loading::Immediately));
    let uuid = entry_uuid("Playback", FILE);
    let item = FakeApi::presentation_item(&uuid, "Test Song", "Playback", 0.0);
    let playlist = api.add_playlist("Sunday", None, vec![item]);
    api.focus_playlist(&playlist, 0);
    Rig {
        api,
        host,
        playlist,
        store: store.clone(),
    }
}

impl Rig {
    /// The Presenter Link has just added the song.
    async fn added(&self) {
        let only: BTreeSet<String> = [FILE.to_string()].into();
        let kept = Preparer::new(self.store.clone())
            .remember_playlist(&*self.host, &*self.api, &self.playlist, &only)
            .await;
        assert_eq!(kept.unwrap(), 1);
    }

    async fn judge(&self) -> SongStatus {
        let (cues, sections, _) = fixture();
        self.judge_with(cues, sections).await
    }

    async fn judge_with(&self, cues: Vec<LyricCue>, sections: Vec<Section>) -> SongStatus {
        let input = SongInput {
            lyric_cue_type_id: None,
            key: "k".into(),
            title: "Test Song".into(),
            playback_song_id: Some(11),
            content_id: Some(1001),
            sections,
            original: Vec::new(),
            cues,
        };
        Preparer::new(self.store.clone())
            .prepare(&*self.host, &*self.api, &[input], true)
            .await
            .remove(0)
    }
}

/// `original` was added by StagePilot, then a person made `edited` of it.
async fn after_edit(original: &Layout, edited: &Layout) -> SongStatus {
    let store = Arc::new(MemoryBindingStore::default());
    rig(original, &store).added().await;
    rig(edited, &store).judge().await
}

/// A binding as an older StagePilot saved it: how many slides each group had, not which.
fn forget_slides(store: &MemoryBindingStore) {
    let mut old = store.all()[&1001].clone();
    let text = serde_json::to_value(&old).unwrap();
    let mut text = text.as_object().unwrap().clone();
    text.remove("slides");
    old = serde_json::from_value(Value::Object(text)).unwrap();
    store.remember(old).unwrap();
}

async fn after_edit_with_an_old_binding(original: &Layout, edited: &Layout) -> SongStatus {
    let store = Arc::new(MemoryBindingStore::default());
    rig(original, &store).added().await;
    forget_slides(&store);
    rig(edited, &store).judge().await
}

/// How many cues show another slide than Playback meant (its number in `original`), and how many are left out.
fn wrong(status: &SongStatus, original: &Layout, edited: &Layout) -> (usize, usize) {
    let (cues, _, _) = fixture();
    let (meant, shown) = (original.raw(), edited.flat());
    let steps = &status.prepared.as_ref().expect("followed").schedule.steps;
    let wrong = steps.iter().filter(|step| {
        let named = cues.iter().filter(|c| c.time_s == step.time_s);
        !named
            .clone()
            .any(|c| shown[step.flat_index] == meant[c.slide as usize])
    });
    (wrong.count(), cues.len() - steps.len())
}

fn assert_right(status: &SongStatus, original: &Layout, edited: &Layout, label: &str) {
    assert!(
        status.prepared.is_some(),
        "{label}: {}",
        status.readiness.text()
    );
    assert_eq!(wrong(status, original, edited), (0, 0), "{label}");
}

const TEXT: Option<&str> = Some("Welcome to church");

// ---- 1. the slides that were added are known ----------------------------------------------------------------------------------

#[tokio::test]
async fn slides_added_in_front_of_the_lyrics_never_move_a_cue() {
    let (_, _, song) = fixture();
    let blanks = |n: usize| vec![None; n];
    let cases = [
        ("1 blank", song.add(0, 0, &blanks(1))),
        ("8 blanks", song.add(0, 0, &blanks(8))),
        ("9 blanks", song.add(0, 0, &blanks(9))),
        ("20 blanks", song.add(0, 1, &blanks(20))),
        ("text before the blank slide", song.add(0, 0, &[TEXT])),
        ("text after the blank slide", song.add(0, 1, &[TEXT])),
        ("a background, then text", song.add(0, 0, &[None, TEXT])),
        (
            "text at the start of the first lyric group",
            song.add(1, 0, &[TEXT]),
        ),
        ("text inside a lyric group", song.add(4, 2, &[TEXT, TEXT])),
        (
            "text at the end of the last group",
            song.add(17, 1, &[TEXT]),
        ),
        (
            "text everywhere",
            (0..18).fold(song.clone(), |s, g| s.add(g, 0, &[TEXT])),
        ),
        (
            "a new group nothing plays",
            song.add_group(&[TEXT, None], false),
        ),
        (
            "a new group played first",
            song.add_group(&[None, TEXT], true),
        ),
    ];
    for (label, edited) in cases {
        let status = after_edit(&song, &edited).await;
        assert_right(&status, &song, &edited, label);
        assert_eq!(status.readiness.code(), "cues_aligned", "{label}");
    }
}

#[tokio::test]
async fn slides_the_template_never_cues_do_not_use_up_the_room_for_added_ones() {
    let (_, _, song) = fixture();
    // Five lyric slides at the end that no cue names, as in a real song.
    let song = song.add(
        17,
        1,
        &[Some("t1"), Some("t2"), Some("t3"), Some("t4"), Some("t5")],
    );
    let edited = song.add(0, 0, &[None; 6]).add(0, 7, &[TEXT; 6]);
    let status = after_edit(&song, &edited).await;
    assert_right(&status, &song, &edited, "5 never cued and 12 added");
}

#[tokio::test]
async fn an_added_slide_stays_an_added_one_when_the_song_is_added_or_found_again() {
    let (_, _, song) = fixture();
    let edited = song.add(1, 0, &[TEXT]);
    let store = Arc::new(MemoryBindingStore::default());
    rig(&song, &store).added().await;
    let later = rig(&edited, &store);
    later.added().await;
    assert_right(&later.judge().await, &song, &edited, "added again");
    // The song is in another playlist now, so it is found in the active one.
    let mut moved = store.all()[&1001].clone();
    moved.playlist_id = "GONE".into();
    store.remember(moved).unwrap();
    assert_right(&later.judge().await, &song, &edited, "found again");
    assert_eq!(store.all()[&1001].playlist_id, later.playlist);
}

// ---- 2. when the ids cannot say ------------------------------------------------------------------------------------------------

#[tokio::test]
async fn slides_with_new_ids_are_known_by_their_words() {
    let (_, _, song) = fixture();
    let renew = |layout: &Layout| {
        layout.change(|s| {
            for slide in s.groups.iter_mut().flat_map(|g| &mut g.2) {
                slide.0 += 50_000;
            }
        })
    };
    let edited = renew(&song.add(1, 0, &[TEXT]).add(4, 2, &[TEXT]));
    assert_right(&after_edit(&song, &edited).await, &song, &edited, "renewed");
    // One word was corrected as well: its place still says which slide it is.
    let mut meant = song.clone();
    meant.groups[2].2[1].1 = Some("corrected".into());
    let edited = renew(&meant.add(1, 0, &[TEXT]));
    assert_right(
        &after_edit(&song, &edited).await,
        &meant,
        &edited,
        "corrected",
    );
    // With an added slide next to it nothing says which of the two is the lyric.
    let edited = renew(&meant.add(2, 0, &[TEXT]));
    let status = after_edit(&song, &edited).await;
    assert!(status.prepared.is_none(), "{}", status.readiness.text());
}

#[tokio::test]
async fn an_old_binding_settles_what_it_can_and_refuses_the_rest_in_plain_words() {
    let (_, _, song) = fixture();
    for (label, edited) in [
        ("blanks", song.add(0, 0, &[None; 3]).add(5, 1, &[None])),
        ("12 blanks", song.add(0, 0, &[None; 12])),
        ("text after the blank slide", song.add(0, 1, &[TEXT])),
        ("a background, then text", song.add(0, 0, &[None, TEXT])),
        (
            "a new group nothing plays",
            song.add_group(&[TEXT, None], false),
        ),
        (
            "a new group played first",
            song.add_group(&[TEXT, None], true),
        ),
    ] {
        let status = after_edit_with_an_old_binding(&song, &edited).await;
        assert_right(&status, &song, &edited, label);
    }
    for (label, edited) in [
        ("text in the first lyric group", song.add(1, 0, &[TEXT])),
        ("text in the last group", song.add(17, 0, &[TEXT])),
        (
            "a lyric slide taken out",
            song.change(|s| drop(s.groups[4].2.remove(1))),
        ),
    ] {
        let status = after_edit_with_an_old_binding(&song, &edited).await;
        assert!(status.prepared.is_none(), "{label}");
        assert_eq!(status.readiness.code(), "cues_unusable", "{label}");
        assert_eq!(
            status.readiness.text(),
            "Not available: the cues cannot be placed (slides were changed in ProPresenter and StagePilot cannot tell which are the lyrics)"
        );
        let advice = status.advice().unwrap();
        assert!(advice.contains("the song's first group"), "{advice}");
    }
}

#[tokio::test]
async fn an_old_binding_learns_the_slides_only_from_a_file_that_was_not_changed() {
    let (_, _, song) = fixture();
    let edited = song.add(1, 0, &[TEXT]);
    let store = Arc::new(MemoryBindingStore::default());
    rig(&song, &store).added().await;
    let first = store.all()[&1001].clone();
    // The file was changed before the new version saw it: nothing is learned from it, however often it is read or added again.
    forget_slides(&store);
    let old = store.all()[&1001].clone();
    let later = rig(&edited, &store);
    for _ in 0..2 {
        assert!(later.judge().await.prepared.is_none());
        later.added().await;
        assert_eq!(store.all()[&1001], old);
    }
    // The file as it was: the slides are remembered now, and the same change is no problem any more.
    assert!(rig(&song, &store).judge().await.prepared.is_some());
    assert_eq!(store.all()[&1001], first);
    let status = later.judge().await;
    assert_right(&status, &song, &edited, "learned in time");
}

#[tokio::test]
async fn a_song_first_seen_with_an_added_text_slide_shows_every_other_lyric_right() {
    let (_, _, song) = fixture();
    let found = |edited: Layout| async move {
        let store = Arc::new(MemoryBindingStore::default());
        (rig(&edited, &store).judge().await, edited)
    };
    let (status, edited) = found(song.add(0, 1, &[TEXT])).await;
    assert_right(&status, &song, &edited, "every section says the same");
    let (status, edited) = found(song.add(1, 0, &[TEXT])).await;
    // Which slide of that group is the added one is not known: it may show for a moment before the lyric it stands next to. No other
    // cue shows another slide than Playback meant.
    let (cues, _, _) = fixture();
    let (meant, shown) = (song.raw(), edited.flat());
    let steps = &status.prepared.as_ref().expect("followed").schedule.steps;
    let other: Vec<u32> = cues
        .iter()
        .filter(|c| {
            !steps
                .iter()
                .any(|s| s.time_s == c.time_s && shown[s.flat_index] == meant[c.slide as usize])
        })
        .map(|c| c.slide)
        .collect();
    assert!(other.len() <= 1, "{other:?}");
}

// ---- 3. the arrangement ----------------------------------------------------------------------------------------------------------

#[tokio::test]
async fn another_order_of_the_lyrics_is_still_refused_with_and_without_a_new_group() {
    let (_, _, song) = fixture();
    let front = song.add_group(&[TEXT], true);
    for edited in [
        song.change(|s| s.arrangement.swap(2, 3)),
        front.change(|s| s.arrangement.swap(3, 4)),
        front.change(|s| s.arrangement.truncate(20)),
        front.change(|s| s.arrangement.push(5)),
    ] {
        let status = after_edit(&song, &edited).await;
        assert_eq!(status.readiness, Readiness::ArrangementChanged);
        let status = after_edit_with_an_old_binding(&song, &edited).await;
        assert_eq!(status.readiness, Readiness::ArrangementChanged);
    }
}

// ---- 4. lyric slides taken out, doubled, moved ---------------------------------------------------------------------------------

#[tokio::test]
async fn a_lyric_slide_that_was_taken_out_is_left_out_and_said_and_no_other_cue_moves() {
    let (cues, _, song) = fixture();
    // The second slide of the second group (Playback's slide 4).
    let edited = song.change(|s| drop(s.groups[2].2.remove(1)));
    let status = after_edit(&song, &edited).await;
    let times = cues.iter().filter(|c| c.slide == 4).count();
    assert!(times > 0);
    assert_eq!(wrong(&status, &song, &edited), (0, times));
    assert_eq!(status.readiness.code(), "cues_skipping");
    let text = status.readiness.text();
    assert!(
        text.ends_with("(1 lyric slide is no longer in the song: the slide before stays up)"),
        "{text}"
    );
    // Most of them gone is another song.
    let edited = song.change(|s| s.groups[1..].iter_mut().for_each(|g| g.2.truncate(1)));
    let status = after_edit(&song, &edited).await;
    assert!(status.prepared.is_none(), "{}", status.readiness.text());
}

#[tokio::test]
async fn doubled_moved_and_corrected_lyric_slides_show_the_words_playback_means() {
    let (_, _, song) = fixture();
    let words = |g: usize, i: usize| song.groups[g].2[i].1.clone();
    let cases = [
        ("doubled", song.add(4, 1, &[words(4, 0).as_deref()])),
        (
            "doubled in another group",
            song.add(0, 1, &[words(4, 0).as_deref()]),
        ),
        (
            "moved in its group",
            song.change(|s| s.groups[4].2.swap(0, 2)),
        ),
        (
            "moved to the next group",
            song.change(|s| {
                let slide = s.groups[2].2.remove(3);
                s.groups[3].2.insert(0, slide);
            }),
        ),
        (
            "cut and pasted with a new id",
            song.change(|s| {
                let (_, text) = s.groups[4].2.remove(0);
                s.groups[4].2.push((7000, text));
            }),
        ),
    ];
    for (label, edited) in cases {
        let status = after_edit(&song, &edited).await;
        assert_right(&status, &song, &edited, label);
    }
    let mut corrected = song.clone();
    corrected.groups[4].2[1].1 = Some("other words".into());
    let edited = corrected.add(4, 0, &[TEXT]);
    let status = after_edit(&song, &edited).await;
    assert_right(&status, &corrected, &edited, "corrected");
}

#[tokio::test]
async fn a_two_line_slide_split_in_two_shows_both_halves_in_turn() {
    let two = |g: usize, i: usize| Some(format!("a{g}{i}\nb{g}{i}"));
    let mut song = Layout {
        groups: vec![(0, String::new(), vec![(1, None)])],
        arrangement: vec![0, 1, 2],
        next: 1000,
    };
    for g in 1..3 {
        let slides = (0..4).map(|i| ((g * 10 + i) as u32, two(g, i))).collect();
        song.groups.push((g as u32, format!("Verse {g}"), slides));
    }
    let edited = song.change(|s| {
        s.groups[1].2[1].1 = Some("a11".into());
        s.groups[1].2.insert(2, (99, Some("b11".into())));
    });
    let section = |name: &str, start: f64| Section {
        name: name.into(),
        start,
        end: start + 20.0,
    };
    let sections = vec![
        section("Count Off", 0.0),
        section("Verse 1", 20.0),
        section("Verse 2", 40.0),
    ];
    let cues = (1..9)
        .map(|n| LyricCue {
            time_s: 15.0 + 5.0 * f64::from(n),
            slide: n,
        })
        .collect();
    let store = Arc::new(MemoryBindingStore::default());
    rig(&song, &store).added().await;
    let status = rig(&edited, &store).judge_with(cues, sections).await;
    let schedule = &status.prepared.as_ref().expect("followed").schedule;
    let shown: Vec<(f64, usize)> = schedule
        .steps
        .iter()
        .map(|s| (s.time_s, s.flat_index))
        .collect();
    let (first, half) = ((20.0, 1), (27.5, 3));
    assert_eq!(shown[..4], [first, (25.0, 2), half, (30.0, 4)]);
    assert_eq!(shown.last(), Some(&(55.0, 9)));
}

// ---- 6. what ProPresenter has open and has not saved ------------------------------------------------------------------------------

#[tokio::test]
async fn a_change_that_is_not_saved_yet_is_followed_by_what_propresenter_has_open() {
    let (_, _, song) = fixture();
    for (label, open) in [
        ("text in the first group", song.add(0, 1, &[TEXT])),
        ("text in a lyric group", song.add(4, 1, &[TEXT])),
        ("a moved slide", song.change(|s| s.groups[4].2.swap(0, 2))),
    ] {
        let store = Arc::new(MemoryBindingStore::default());
        let now = rig(&song, &store);
        now.added().await;
        now.api
            .edit_without_saving("Playback", "Test Song", &open.bytes());
        let status = now.judge().await;
        assert_right(&status, &song, &open, label);
        assert_eq!(status.readiness.code(), "cues_aligned", "{label}");
    }
}

/// AG-36: ProPresenter answers 404 for a song that was just added; the presentation on screen it does tell.
#[tokio::test]
async fn a_change_that_is_not_saved_yet_is_seen_for_the_song_on_screen_when_its_id_is_not_answered()
{
    let (_, _, song) = fixture();
    let open = song.add(4, 1, &[TEXT]);
    let store = Arc::new(MemoryBindingStore::default());
    let now = rig(&song, &store);
    now.added().await;
    now.api.give_groups_only_on_screen();
    now.api
        .edit_without_saving("Playback", "Test Song", &open.bytes());
    let status = now.judge().await;
    assert_right(&status, &song, &open, "on screen");
    // Another song is on screen, or none: the file is all there is.
    now.api.clear_active();
    let status = now.judge().await;
    assert_eq!(status.readiness, Readiness::Cues);
}

#[tokio::test]
async fn a_group_that_is_not_saved_yet_is_said_and_an_answer_without_slides_changes_nothing() {
    let (_, _, song) = fixture();
    let store = Arc::new(MemoryBindingStore::default());
    let now = rig(&song, &store);
    now.added().await;
    // ProPresenter does not say whether the arrangement plays the new group, so the slide numbers are not known.
    let open = song.add_group(&[TEXT], true);
    now.api
        .edit_without_saving("Playback", "Test Song", &open.bytes());
    let status = now.judge().await;
    assert!(status.prepared.is_none());
    assert_eq!(
        status.readiness.text(),
        "Not available: the cues cannot be placed (the song was changed in ProPresenter and is not saved yet)"
    );
    assert!(status
        .advice()
        .unwrap()
        .starts_with("Save the song in ProPresenter"));
    // Saved: followed.
    assert_right(&rig(&open, &store).judge().await, &song, &open, "saved");
    // ProPresenter does not answer for the song (403): the file is all there is, and it is followed as before.
    let now = rig(&song, &store);
    now.api.forbid_presentation("Playback", "Test Song");
    let status = now.judge().await;
    assert_eq!(status.readiness, Readiness::Cues);
    assert!(status.not_authorised);
}

// ---- 7. the start -------------------------------------------------------------------------------------------------------------------

/// Plays from the top to `until` in steps of 0.1 s; `each` is told the position before every step.
async fn play(
    rig: &Rig,
    status: &SongStatus,
    until: f64,
    mut each: impl FnMut(f64, &FakeApi),
) -> Follower {
    let view = SongView {
        key: status.key.clone(),
        title: status.title.clone(),
        readiness_text: status.readiness.text(),
        prepared: status.prepared.clone(),
    };
    let mut follower = Follower::new(Timing::default());
    rig.api.clear_calls();
    for tick in 0..=(until * 10.0).round() as u32 {
        let position = f64::from(tick) / 10.0;
        each(position, &rig.api);
        let input = Input {
            now: 100.0 + position,
            enabled: true,
            offset_ms: 0,
            playback: Some(PlaybackNow::new(position, true)),
            song: Some(&view),
        };
        follower.step(&*rig.api, &input).await;
    }
    follower
}

#[tokio::test]
async fn play_shows_slide_1_whatever_it_is_and_then_nothing_until_the_first_lyric() {
    let (cues, _, song) = fixture();
    let edited = song.add_group(&[TEXT, None], true).add(1, 1, &[TEXT]);
    let store = Arc::new(MemoryBindingStore::default());
    rig(&song, &store).added().await;
    let now = rig(&edited, &store);
    let status = now.judge().await;
    let first = cues[0].time_s;
    play(&now, &status, first - 0.2, |_, _| {}).await;
    assert_eq!(now.api.triggers().len(), 1);
    assert!(matches!(
        now.api.triggers()[0],
        Trigger::Item { index: 0, .. }
    ));
    assert_eq!(
        now.api.on_screen().unwrap().1,
        0,
        "slide #1 of the arrangement"
    );
    play(&now, &status, first + 0.2, |_, _| {}).await;
    // Welcome (2 slides) and the opening group (2 slides) are in front of the first lyric slide.
    assert_eq!(now.api.slides_triggered(), [4]);
}

#[tokio::test]
async fn a_macro_slide_that_changes_the_slide_itself_does_not_hold_the_song_past_its_first_lyric() {
    let (mut cues, mut sections, song) = fixture();
    // The lyrics start inside the first section, so no new section ends a hold there.
    let first = cues[0].time_s;
    sections[0].end = sections[1].end;
    sections.remove(1);
    cues.retain(|c| c.time_s < 60.0);
    let edited = song.add(0, 0, &[None, None, None]);
    let store = Arc::new(MemoryBindingStore::default());
    rig(&edited, &store).added().await;
    // Long before the first lyric, step by step, and in the very moment it is due.
    for moments in [vec![1.0], vec![1.0, 1.5, 2.0], vec![first - 0.05]] {
        let now = rig(&edited, &store);
        let mut status = now.judge().await;
        let mut prepared = (**status.prepared.as_ref().unwrap()).clone();
        for step in &mut prepared.schedule.steps {
            step.playback_section = step.playback_section.saturating_sub(1);
        }
        status.prepared = Some(Arc::new(prepared));
        let mut left = moments.clone();
        let mut slide = 0;
        let follower = play(&now, &status, first + 0.3, |position, api| {
            if left.first().is_some_and(|at| *at <= position) {
                left.remove(0);
                slide += 1;
                api.click_slide(slide);
            }
        })
        .await;
        assert_eq!(now.api.slides_triggered(), [4], "{moments:?}");
        assert_eq!(follower.handle().status().state, FollowState::Following);
    }
}
