//! [`FakeApi`]: ProPresenter's HTTP API in memory, on top of a [`FakeHost`] (the files). It keeps the rules proven on a real
//! ProPresenter 19.0.1:
//!
//! * a library lists the `.pro` files of its folder as `<Song> - [ <Library> ]`;
//! * a file that was NOT there when the API started gets its id only when ProPresenter loads it: at once, after some reads, or
//!   only after the library was selected on screen ([`Loading`]);
//! * a playlist write replaces the whole list; a song item must carry the library entry's id twice and its display name
//!   without the suffix, else the WHOLE write is refused with 404 and nothing changes;
//! * the `arrangement_name` that is sent is ignored: a song reads back with the arrangement its file has selected.
//! * [`FakeApi::keep_chosen_arrangements`] switches on what ProPresenter 19.0.1 really does (measured 2026-12-25): an arrangement a person
//!   chose for a playlist entry (`Full`) is kept in the playlist, and `PUT /v1/playlist/{id}` RESETS every entry to the arrangement its
//!   `.pro` FILE has selected (a Songs file with none: blank, "Master"). [`FakeApi::refuse_put_for`] makes the PUT answer 404 for ONE
//!   file the GET still accepts (a copy ProPresenter has not registered); [`FakeApi::wire_screen`] lets the fake host's screen steps
//!   (move, remove, arrangement, Add to) change this playlist the way the real screen does, keeping arrangements and item ids.
//!
//! * following Playback: `GET /v1/playlist/{id}/{index}/trigger` makes the item's presentation the active one and shows its first
//!   slide; `GET /v1/presentation/active/{n}/trigger` shows slide `n`, counted in the arrangement the FILE has selected (a
//!   repeated group counts its slides again, so `n` is a FLAT position, never a raw cue index); `/v1/presentation/active`,
//!   `/v1/presentation/slide_index` and `/v1/playlist/active` read where it is. A test plays the operator with
//!   [`FakeApi::click_slide`] (a person clicked a slide) and [`FakeApi::open_presentation`] (a person opened another song).
//!
//! * a song of the Playback library is known by the uuid that is IN its file. [`FakeApi::keep_open_files`] switches on what
//!   ProPresenter 19 really does with it (measured 2026-12-29): a file it has listed stays in memory by its NAME until it restarts
//!   ([`FakeApi::restart`]), so a removed copy is still listed, and a new file with an old name is listed, played and numbered as the old
//!   one.
//!
//! Everything can be made to fail on purpose (`set_down`, `fail_put`, `corrupt_reads`, `fail_triggers`, `set_delay`).

use super::{
    ActivePlaylist, ApiError, FocusedItem, Layers, LibraryEntry, LibraryRef, LiveGroup,
    PlaylistRef, ProPresenterApi, SlidePosition,
};
use crate::link::fake::{FakeHost, RowStep};
use crate::link::{LinkError, RowSide, ScreenAdd, PLAYBACK_LIBRARY};
use crate::pro_file::Song;
use async_trait::async_trait;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// One trigger the fake was asked for (what a follower did to ProPresenter's screen), in order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Trigger {
    /// `GET /v1/playlist/{playlist}/{index}/trigger`.
    Item { playlist: String, index: usize },
    /// `GET /v1/presentation/active/{n}/trigger`.
    Slide(usize),
}

/// What is on ProPresenter's presentation layer.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Active {
    library: String,
    file: String,
    uuid: String,
    /// The playlist and item it was triggered from, when it was.
    from: Option<(String, usize)>,
    slide: usize,
}

/// When ProPresenter gives a newly placed file its id.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Loading {
    /// As soon as the library is read.
    Immediately,
    /// After the library listing was read this many times since the file was first seen.
    AfterReads(u32),
    /// Only once the library was selected on screen (`select_library`).
    AfterSelect,
}

type Corrupt = Arc<dyn Fn(&mut Vec<Value>) + Send + Sync>;

struct Playlist {
    uuid: String,
    name: String,
    folder: Option<String>,
    items: Vec<Value>,
}

struct State {
    playlists: Vec<Playlist>,
    /// Files that were there from the start (their ids are known at once).
    known: BTreeSet<(String, String)>,
    /// How many times the library listing was read since the file was first seen there.
    reads: BTreeMap<(String, String), u32>,
    loading: Loading,
    down: bool,
    fail_put: Option<ApiError>,
    corrupt: Option<Corrupt>,
    active_unreadable: bool,
    calls: Vec<String>,
    puts: Vec<Vec<Value>>,
    version: String,
    /// What `GET /v1/status/layers` says now (a camera input on, as on the real rig, nothing on screen).
    layers: Result<Layers, ApiError>,
    /// Answers that are given first, one per call, before `layers` is.
    layers_next: VecDeque<Result<Layers, ApiError>>,
    active: Option<Active>,
    triggers: Vec<Trigger>,
    clicks: Vec<usize>,
    fail_triggers: Option<ApiError>,
    ignore_items: bool,
    /// A playlist-item trigger is answered at once but the presentation is switched this long after (zero: at once).
    switch_delay: Duration,
    /// The switch that is on its way: when it happens and what is on screen then.
    switching: Option<(std::time::Instant, Active)>,
    /// A slide trigger is answered at once but the slide is shown this long after (zero: at once).
    slide_delay: Duration,
    /// Slide triggers are taken, but their answer never comes.
    lose_slide_answers: bool,
    delay: Duration,
    /// ProPresenter has not opened any file that was not there when the API started, until a person adds it by hand
    /// ([`FakeApi::add_by_hand`]) or opens it ([`FakeApi::open_in_library`]).
    unopened_copies: bool,
    /// An add to a playlist on screen does not open the file either.
    added_stay_unopened: bool,
    /// Every file made after the API started is LISTED with an empty id and its plain file name (until it is opened).
    no_id_copies: bool,
    opened: BTreeSet<(String, String)>,
    /// Files that were there from the start that ProPresenter has not opened either (404 for them, a playlist holding one is
    /// refused), as (library, file), until a person adds one by hand or on screen.
    unopened_files: BTreeSet<(String, String)>,
    /// The presentation ProPresenter's window shows, when it is not the one of the focused row.
    other_presentation_open: Option<String>,
    /// A playlist that holds a file ProPresenter answers 403 for is refused as a whole (404), as the rig showed (BUILD-22C).
    refuse_unauthorised: bool,
    /// ProPresenter 19.0.1: the arrangement chosen for a playlist entry is kept, and a playlist write resets it to the file's.
    keep_arrangements: bool,
    /// Files whose presence in a playlist write makes the whole write answer 404 although `GET /v1/presentation/{uuid}` is fine.
    put_refused: BTreeSet<(String, String)>,
    /// What changes on the outputs once a screen step has been made (a slide goes live, a layer comes on), when a test says.
    after_step: Option<(Option<Layers>, Option<usize>)>,
    /// Files ProPresenter answers 403 for (MultiTracks has not authorised them), as (library, file).
    forbidden: BTreeMap<(String, String), u32>,
    /// The next triggers that answer 403 (MultiTracks has not authorised the song yet).
    forbid_triggers: u32,
    /// Songs changed in ProPresenter and not saved: what it has open, as (library, file) -> the bytes a save would write.
    unsaved: BTreeMap<(String, String), Vec<u8>>,
    /// `GET /v1/presentation/{uuid}` gives no groups (404 on the rig for songs just added); the active presentation still does.
    groups_only_on_screen: bool,
    lists_removed: bool,
}

/// The files ProPresenter has in memory: (library, file) -> the bytes they had when it opened them.
type Documents = BTreeMap<(String, String), Vec<u8>>;

pub struct FakeApi {
    host: Arc<FakeHost>,
    state: Mutex<State>,
    /// `None`: every file is read afresh.
    documents: Mutex<Option<Documents>>,
}

/// A uuid-shaped id made from a library and file name.
pub fn entry_uuid(library: &str, file: &str) -> String {
    let digest = Sha256::digest(format!("{library}/{file}").as_bytes());
    let hex = hex::encode_upper(&digest[..16]);
    format!(
        "{}-{}-{}-{}-{}",
        &hex[0..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..32]
    )
}

fn live_groups(song: &Song) -> Vec<LiveGroup> {
    song.groups
        .iter()
        .map(|g| LiveGroup {
            name: g.name.clone(),
            slides: g.cue_words(),
        })
        .collect()
}

impl FakeApi {
    /// The files that are in the host now are loaded; later ones load as `loading` says.
    pub fn new(host: Arc<FakeHost>, loading: Loading) -> Self {
        let mut known = BTreeSet::new();
        for library in host.library_names() {
            for (file, _) in host.files_of(&library) {
                known.insert((library.clone(), file));
            }
        }
        Self {
            host,
            documents: Mutex::new(None),
            state: Mutex::new(State {
                playlists: Vec::new(),
                known,
                reads: BTreeMap::new(),
                loading,
                down: false,
                fail_put: None,
                corrupt: None,
                active_unreadable: false,
                calls: Vec::new(),
                puts: Vec::new(),
                version: "ProPresenter 19.0.1 (API v1)".to_string(),
                layers: Ok(Layers {
                    video_input: true,
                    ..Layers::default()
                }),
                layers_next: VecDeque::new(),
                active: None,
                triggers: Vec::new(),
                clicks: Vec::new(),
                fail_triggers: None,
                ignore_items: false,
                switch_delay: Duration::ZERO,
                switching: None,
                slide_delay: Duration::ZERO,
                lose_slide_answers: false,
                delay: Duration::ZERO,
                unopened_copies: false,
                added_stay_unopened: false,
                no_id_copies: false,
                forbidden: BTreeMap::new(),
                forbid_triggers: 0,
                unsaved: BTreeMap::new(),
                groups_only_on_screen: false,
                lists_removed: false,
                opened: BTreeSet::new(),
                unopened_files: BTreeSet::new(),
                other_presentation_open: None,
                refuse_unauthorised: false,
                keep_arrangements: false,
                put_refused: BTreeSet::new(),
                after_step: None,
            }),
        }
    }

    /// From now on a file ProPresenter has listed stays in memory by its name, whatever happens to it in the folder. `lists_removed`:
    /// a file that is gone is still in its library list.
    pub fn keep_open_files(&self, lists_removed: bool) {
        self.lock().lists_removed = lists_removed;
        *self.documents.lock().unwrap_or_else(|p| p.into_inner()) = Some(Documents::new());
        let s = self.lock();
        self.entries(&s, None);
    }

    /// ProPresenter was closed and opened again: it reads its files afresh.
    pub fn restart(&self) {
        let mut documents = self.documents.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(open) = documents.as_mut() {
            open.clear();
        }
    }

    /// The files of a library as ProPresenter has them.
    fn files_open(&self, library: &str) -> Vec<(String, Vec<u8>)> {
        let mut files = self.host.files_of(library);
        if let Some(open) = &*self.documents.lock().unwrap_or_else(|p| p.into_inner()) {
            for ((l, name), bytes) in open {
                if l != library {
                    continue;
                }
                match files.iter_mut().find(|(f, _)| f == name) {
                    Some(file) => file.1.clone_from(bytes),
                    None => files.push((name.clone(), bytes.clone())),
                }
            }
        }
        files
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        let mut s = self.state.lock().unwrap_or_else(|p| p.into_inner());
        if s.switching
            .as_ref()
            .is_some_and(|(at, _)| *at <= std::time::Instant::now())
        {
            s.active = s.switching.take().map(|(_, a)| a);
        }
        s
    }

    /// A playlist with these items (as the API would show them), optionally inside a folder.
    pub fn add_playlist(&self, name: &str, folder: Option<&str>, items: Vec<Value>) -> String {
        let mut s = self.lock();
        // ProPresenter numbers the items of a playlist by their place in it.
        let items: Vec<Value> = items
            .into_iter()
            .enumerate()
            .map(|(index, mut item)| {
                item["id"]["index"] = json!(index);
                item
            })
            .collect();
        let uuid = format!("00000000-0000-4000-8000-{:012X}", s.playlists.len() + 1);
        s.playlists.push(Playlist {
            uuid: uuid.clone(),
            name: name.to_string(),
            folder: folder.map(str::to_string),
            items,
        });
        uuid
    }

    /// Nothing answers while it is down.
    pub fn set_down(&self, down: bool) {
        self.lock().down = down;
    }

    /// The next playlist writes fail with this error (and change nothing).
    pub fn fail_put(&self, error: Option<ApiError>) {
        self.lock().fail_put = error;
    }

    /// Every playlist read AFTER a playlist write passes its items through `f` first (what ProPresenter would show differently).
    pub fn corrupt_reads(&self, f: Option<Corrupt>) {
        self.lock().corrupt = f;
    }

    /// What `/v1/status/layers` says from now on.
    pub fn set_layers(&self, layers: Layers) {
        self.lock().layers = Ok(layers);
    }

    /// Asking which presentation is on screen fails from now on.
    pub fn set_active_unreadable(&self, on: bool) {
        self.lock().active_unreadable = on;
    }

    /// Nothing is the active presentation any more.
    pub fn clear_active(&self) {
        self.lock().active = None;
    }

    /// The presentation of a library file is the active one (on screen) from now on. `false` when ProPresenter does not list the file.
    pub fn set_active_file(&self, library: &str, stem: &str) -> bool {
        let file = format!("{stem}.pro");
        let mut s = self.lock();
        let Some(uuid) = self
            .entries(&s, Some(library))
            .into_iter()
            .find(|(_, f, id)| *f == file && id.is_some())
            .and_then(|(_, _, id)| id)
        else {
            return false;
        };
        s.active = Some(Active {
            library: library.to_string(),
            file,
            uuid,
            from: None,
            slide: 0,
        });
        true
    }

    /// `/v1/status/layers` answers, from now on, with something that is not the expected shape.
    pub fn set_layers_unreadable(&self) {
        self.lock().layers = Err(ApiError::Unreadable);
    }

    /// The next calls to `/v1/status/layers` answer with these, one each, before the standing answer is used again.
    pub fn queue_layers(&self, answers: Vec<Result<Layers, ApiError>>) {
        self.lock().layers_next.extend(answers);
    }

    pub fn set_loading(&self, loading: Loading) {
        self.lock().loading = loading;
    }

    pub fn calls(&self) -> Vec<String> {
        self.lock().calls.clone()
    }

    /// Every list of items written, in order.
    pub fn puts(&self) -> Vec<Vec<Value>> {
        self.lock().puts.clone()
    }

    /// The items of a playlist as stored (not as read).
    pub fn stored(&self, playlist_uuid: &str) -> Vec<Value> {
        self.lock()
            .playlists
            .iter()
            .find(|p| p.uuid == playlist_uuid)
            .map(|p| p.items.clone())
            .unwrap_or_default()
    }

    /// A presentation item as the API shows one.
    pub fn presentation_item(uuid: &str, name: &str, arrangement: &str, duration: f64) -> Value {
        json!({
            "id": {"uuid": uuid, "name": name, "index": 0},
            "type": "presentation", "is_hidden": false, "is_pco": false,
            "presentation_info": {"presentation_uuid": uuid, "arrangement_name": arrangement},
            "duration": duration
        })
    }

    pub fn header_item(name: &str, color: f64) -> Value {
        json!({
            "id": {"uuid": "", "name": name, "index": 0},
            "type": "header", "is_hidden": false, "is_pco": false,
            "header_color": {"red": color, "green": 0.5, "blue": 0.25, "alpha": 1.0}
        })
    }

    /// Every library entry now: (library, file, id when loaded).
    fn entries(
        &self,
        s: &State,
        library_filter: Option<&str>,
    ) -> Vec<(String, String, Option<String>)> {
        let mut out = Vec::new();
        for library in self.host.library_names() {
            if library_filter.is_some_and(|f| f != library) {
                continue;
            }
            let selected = self.host.selected().contains(&library);
            let folder = self.host.files_of(&library);
            for (file, bytes) in self.files_open(&library) {
                if !s.lists_removed && !folder.iter().any(|(f, _)| *f == file) {
                    continue;
                }
                let key = (library.clone(), file.clone());
                let loaded = s.known.contains(&key)
                    || match s.loading {
                        Loading::Immediately => true,
                        Loading::AfterReads(n) => s.reads.get(&key).copied().unwrap_or(0) > n,
                        Loading::AfterSelect => selected,
                    };
                let uuid = loaded.then(|| Self::uuid_of(&library, &file, &bytes));
                if loaded && library == PLAYBACK_LIBRARY {
                    let mut documents = self.documents.lock().unwrap_or_else(|p| p.into_inner());
                    if let Some(open) = documents.as_mut() {
                        open.entry(key).or_insert(bytes);
                    }
                }
                out.push((library.clone(), file, uuid));
            }
        }
        out
    }

    /// What ProPresenter knows a file by: the uuid in it for a song of the Playback library, else one made from its name.
    fn uuid_of(library: &str, file: &str, bytes: &[u8]) -> String {
        (library == PLAYBACK_LIBRARY)
            .then(|| crate::pro_file::presentation_uuid(bytes))
            .flatten()
            .unwrap_or_else(|| entry_uuid(library, file))
    }

    fn arrangement_of(&self, library: &str, file: &str) -> String {
        self.files_open(library)
            .into_iter()
            .find(|(f, _)| f == file)
            .and_then(|(_, bytes)| Song::read(&bytes).ok())
            .and_then(|song| song.selected_arrangement().map(|a| a.name.clone()))
            .unwrap_or_default()
    }

    fn up(&self, call: String) -> Result<std::sync::MutexGuard<'_, State>, ApiError> {
        let mut s = self.lock();
        s.calls.push(call);
        if s.down {
            return Err(ApiError::NoAnswer("it is not there".into()));
        }
        Ok(s)
    }

    // ---- following Playback ----------------------------------------------------------------------------------------

    /// Every trigger asked for, in order.
    pub fn triggers(&self) -> Vec<Trigger> {
        self.lock().triggers.clone()
    }

    /// The slide numbers of the `Slide` triggers asked for, in order.
    pub fn slides_triggered(&self) -> Vec<usize> {
        self.lock()
            .triggers
            .iter()
            .filter_map(|t| match t {
                Trigger::Slide(n) => Some(*n),
                Trigger::Item { .. } => None,
            })
            .collect()
    }

    /// How many `Item` triggers were asked for.
    pub fn item_triggers(&self) -> usize {
        self.lock()
            .triggers
            .iter()
            .filter(|t| matches!(t, Trigger::Item { .. }))
            .count()
    }

    /// The calls that are part of following (reads and triggers), not the playlist work of the Presenter Link.
    pub fn follow_calls(&self) -> Vec<String> {
        const NAMES: [&str; 5] = [
            "trigger_item",
            "trigger_slide",
            "active_presentation",
            "slide_position",
            "active_playlist",
        ];
        self.lock()
            .calls
            .iter()
            .filter(|c| NAMES.iter().any(|n| c.starts_with(n)))
            .cloned()
            .collect()
    }

    /// Forgets the calls and triggers so far.
    pub fn clear_calls(&self) {
        let mut s = self.lock();
        s.calls.clear();
        s.triggers.clear();
        s.clicks.clear();
    }

    /// Every trigger fails with this error from now on (`None`: they work again). The call is still logged.
    pub fn fail_triggers(&self, error: Option<ApiError>) {
        self.lock().fail_triggers = error;
    }

    /// A playlist-item trigger is accepted but changes nothing on screen (ProPresenter did not take it).
    pub fn ignore_item_triggers(&self, ignore: bool) {
        self.lock().ignore_items = ignore;
    }

    /// A playlist-item trigger is answered at once, but the presentation only becomes the active one this long later (what a real
    /// ProPresenter does: about 100 ms).
    pub fn switch_items_after(&self, delay: Duration) {
        self.lock().switch_delay = delay;
    }

    /// ... and the same for a slide trigger.
    pub fn switch_slides_after(&self, delay: Duration) {
        self.lock().slide_delay = delay;
    }

    /// Slide triggers show their slide, but the answer is lost on the way (a time-out).
    pub fn lose_slide_answers(&self, on: bool) {
        self.lock().lose_slide_answers = on;
    }

    /// A click on a row does not open its presentation: the window goes on showing this one.
    pub fn keep_presentation_open(&self, uuid: Option<&str>) {
        self.lock().other_presentation_open = uuid.map(str::to_string);
    }

    /// Every following call waits this long before it answers (a slow ProPresenter).
    pub fn set_delay(&self, delay: Duration) {
        self.lock().delay = delay;
    }

    /// Every file made after the API started is listed with an id in its library, but `GET /v1/presentation/{uuid}` answers 404
    /// for it and a playlist that holds it is refused as a whole, until a person registers it (what a real ProPresenter 19.0.1
    /// does with a copy it has not opened).
    pub fn set_unopened_copies(&self, on: bool) {
        self.lock().unopened_copies = on;
    }

    /// `GET /v1/presentation/{uuid}` keeps answering 404 for a copy that was added to a playlist on screen, as the rig did (2026-12-30).
    pub fn keep_added_copies_unopened(&self, on: bool) {
        self.lock().added_stay_unopened = on;
    }

    /// Every file made after the API started is listed in its library with an EMPTY id and its plain file name (no
    /// ` - [ Library ]`), as the real ProPresenter 19.0.1 lists a copy it has not opened. Adding the file to a playlist on screen
    /// ([`Self::add_with_arrangement`]) opens it: from then on it is listed with its id and the library tag.
    pub fn set_no_id_copies(&self, on: bool) {
        self.lock().no_id_copies = on;
    }

    /// A file that was there from the start is listed with its id but ProPresenter has not opened it: `GET /v1/presentation/{uuid}`
    /// answers 404 and a playlist that holds it is refused, until a person (or the screen) adds it to a playlist.
    pub fn unopen(&self, library: &str, stem: &str) {
        self.lock()
            .unopened_files
            .insert((library.to_string(), format!("{stem}.pro")));
    }

    /// ProPresenter 19.0.1's real arrangement rules (see the module docs): what a person chose stays, a playlist write resets it.
    pub fn keep_chosen_arrangements(&self, on: bool) {
        self.lock().keep_arrangements = on;
    }

    /// A playlist write that holds this file (`Alpha (1)`, without `.pro`) answers 404 and writes nothing, although the GET of the
    /// presentation answers fine (the rig: most Playback copies, also after a person opens them).
    pub fn refuse_put_for(&self, library: &str, stem: &str) {
        self.lock()
            .put_refused
            .insert((library.to_string(), format!("{stem}.pro")));
    }

    /// A playlist that holds a file this API answers 403 for is refused as a whole (404).
    pub fn set_refuse_unauthorised(&self, on: bool) {
        self.lock().refuse_unauthorised = on;
    }

    /// `GET /v1/presentation/{uuid}` answers 403 for this file (`Alpha`, without `.pro`): MultiTracks has not authorised it.
    pub fn forbid_presentation(&self, library: &str, stem: &str) {
        self.forbid_presentation_times(library, stem, u32::MAX);
    }

    /// ... only for the next `times` asks (MultiTracks authorises it a moment later), then it answers as any other file.
    pub fn forbid_presentation_times(&self, library: &str, stem: &str, times: u32) {
        self.lock()
            .forbidden
            .insert((library.to_string(), format!("{stem}.pro")), times);
    }

    /// The next `times` triggers (an item or a slide) answer 403, then they work.
    pub fn forbid_triggers(&self, times: u32) {
        self.lock().forbid_triggers = times;
    }

    /// Takes one of the 403s that are left for a trigger.
    fn take_trigger_403(s: &mut State) -> bool {
        if s.forbid_triggers == 0 {
            return false;
        }
        if s.forbid_triggers != u32::MAX {
            s.forbid_triggers -= 1;
        }
        true
    }

    /// A person opened the file (`Alpha (1)`, without `.pro`) in the library: ProPresenter knows it now.
    pub fn open_in_library(&self, library: &str, stem: &str) {
        self.lock()
            .opened
            .insert((library.to_string(), format!("{stem}.pro")));
    }

    /// A person chose Add to > the playlist for the file (`Alpha (1)`, without `.pro`) in ProPresenter: it is one more item at
    /// the end of the playlist, and ProPresenter knows the file from now on. `false` when the file or the playlist is not there.
    pub fn add_by_hand(&self, playlist_uuid: &str, library: &str, stem: &str) -> bool {
        self.add_with_arrangement(playlist_uuid, library, stem, "Default")
    }

    /// Like [`Self::add_by_hand`] with the arrangement the item reads with: ProPresenter's own Add to uses the one the file has selected.
    pub fn add_with_arrangement(
        &self,
        playlist_uuid: &str,
        library: &str,
        stem: &str,
        arrangement: &str,
    ) -> bool {
        let file = format!("{stem}.pro");
        let mut s = self.lock();
        let uuid = match self
            .entries(&s, Some(library))
            .into_iter()
            .find(|(_, f, id)| *f == file && id.is_some())
        {
            Some((_, _, Some(uuid))) => uuid,
            _ => return false,
        };
        let Some(at) = s.playlists.iter().position(|p| p.uuid == playlist_uuid) else {
            return false;
        };
        if !s.added_stay_unopened {
            s.opened.insert((library.to_string(), file));
        }
        let items = &mut s.playlists[at].items;
        let mut item = Self::presentation_item(&uuid, stem, arrangement, 0.0);
        item["id"]["index"] = json!(items.len());
        items.push(item);
        true
    }

    /// A person dragged the row named `item` in the playlist panel to sit right after the row named `after` (`None`: to the top).
    /// `false` when the playlist or either row is not there.
    pub fn move_after(&self, playlist_uuid: &str, item: &str, after: Option<&str>) -> bool {
        let mut s = self.lock();
        let Some(at) = s.playlists.iter().position(|p| p.uuid == playlist_uuid) else {
            return false;
        };
        let items = &mut s.playlists[at].items;
        let name = |i: &Value| i["id"]["name"].as_str().unwrap_or_default().to_string();
        let Some(from) = items.iter().position(|i| name(i) == item) else {
            return false;
        };
        let moved = items.remove(from);
        let to = match after {
            None => 0,
            Some(after) => match items.iter().position(|i| name(i) == after) {
                Some(p) => p + 1,
                None => {
                    items.insert(from, moved);
                    return false;
                }
            },
        };
        items.insert(to, moved);
        for (index, item) in items.iter_mut().enumerate() {
            item["id"]["index"] = json!(index);
        }
        true
    }

    // ---- ProPresenter's own screen acting on a playlist (what the fake host's screen steps do) ---------------------------

    /// Makes the fake host's screen steps change THIS API's playlists the way ProPresenter's screen does: a move, a remove and a chosen
    /// arrangement keep every other entry as it is (arrangement and item id too), and an Add to puts the file at the END of the playlist
    /// with the arrangement its file has selected. Like the real script, a step does nothing (and says so) unless the playlist's rows in
    /// order are exactly the names the step was given, and it works for every file, also those a playlist write is refused for.
    pub fn wire_screen(self: &Arc<Self>) {
        let weak = Arc::downgrade(self);
        let rows = weak.clone();
        self.host.on_row_step(move |step| match rows.upgrade() {
            Some(api) => api.screen_step(step),
            None => Err(LinkError::NoAnswer),
        });
        let adds = weak;
        self.host
            .on_screen_add(move |request| match adds.upgrade() {
                Some(api) => api.screen_add_to(request),
                None => Err(LinkError::NoAnswer),
            });
    }

    /// After every screen step the layers become `layers` and the active slide `slide` (what an operator does while a job runs).
    pub fn change_after_screen_steps(&self, layers: Option<Layers>, slide: Option<usize>) {
        self.lock().after_step = Some((layers, slide));
    }

    fn apply_after_step(&self) {
        let after = self.lock().after_step;
        if let Some((layers, slide)) = after {
            if let Some(layers) = layers {
                self.lock().layers = Ok(layers);
            }
            if let Some(slide) = slide {
                self.click_slide(slide);
            }
        }
    }

    fn screen_rows_error() -> LinkError {
        LinkError::Screen {
            step: "check the rows on screen".into(),
            message: "The rows of the playlist on screen are not the playlist's rows in order, so nothing was done.".into(),
        }
    }

    /// One row step on this API's playlists, as the screen does it (see [`Self::wire_screen`]).
    pub fn screen_step(&self, step: &RowStep) -> Result<Option<String>, LinkError> {
        let mut s = self.lock();
        let (row, _) = match step {
            RowStep::Move(m) => (&m.row, ()),
            RowStep::Remove(r) | RowStep::Arrange(r, _) => (r, ()),
        };
        let Some(at) = s.playlists.iter().position(|p| p.name == row.playlist) else {
            return Err(LinkError::Screen {
                step: "find the playlist".into(),
                message: "The playlist is not on screen.".into(),
            });
        };
        let names: Vec<String> = s.playlists[at]
            .items
            .iter()
            .map(|i| i["id"]["name"].as_str().unwrap_or_default().to_string())
            .collect();
        if names != row.rows {
            return Err(Self::screen_rows_error());
        }
        let from = row.position as usize;
        match step {
            RowStep::Move(m) => {
                let target = m.target as usize;
                let items = &mut s.playlists[at].items;
                let moved = items.remove(from);
                // The target's place after the row was lifted out.
                let target_now = if target > from { target - 1 } else { target };
                let to = match m.side {
                    RowSide::Before => target_now,
                    RowSide::After => target_now + 1,
                };
                items.insert(to, moved);
            }
            RowStep::Remove(_) => {
                s.playlists[at].items.remove(from);
            }
            RowStep::Arrange(_, arrangement) => {
                let uuid = s.playlists[at].items[from]["id"]["uuid"]
                    .as_str()
                    .unwrap_or_default()
                    .to_string();
                let Some((library, file)) = self.song_by_uuid(&s, &uuid) else {
                    return Err(LinkError::Screen {
                        step: "choose the arrangement".into(),
                        message: "The row has no Arrangement list.".into(),
                    });
                };
                let known: Vec<String> = self
                    .host
                    .files_of(&library)
                    .into_iter()
                    .find(|(f, _)| *f == file)
                    .and_then(|(_, bytes)| Song::read(&bytes).ok())
                    .map(|song| song.arrangements.iter().map(|a| a.name.clone()).collect())
                    .unwrap_or_default();
                // `Master` is always there and reads back as a blank arrangement name.
                let chosen = if arrangement == "Master" {
                    String::new()
                } else if known.contains(arrangement) {
                    arrangement.clone()
                } else {
                    return Err(LinkError::Screen {
                        step: "choose the arrangement".into(),
                        message: format!(
                            "The menu has no entry \"{arrangement}\" in the Arrangement list, so nothing was pressed."
                        ),
                    });
                };
                s.playlists[at].items[from]["presentation_info"]["arrangement_name"] =
                    json!(chosen);
            }
        }
        for (index, item) in s.playlists[at].items.iter_mut().enumerate() {
            item["id"]["index"] = json!(index);
        }
        drop(s);
        self.apply_after_step();
        Ok(None)
    }

    /// Add to > the playlist, then (when the request names an item to go after) the drag that puts the row right after it.
    fn screen_add_to(&self, request: &ScreenAdd) -> Result<(), LinkError> {
        let mut s = self.lock();
        let file = format!("{}.pro", request.item);
        let Some(at) = s.playlists.iter().position(|p| p.name == request.playlist) else {
            return Err(LinkError::Screen {
                step: "choose the playlist".into(),
                message: "The playlist is not in the Add to list.".into(),
            });
        };
        if !self
            .host
            .files_of(&request.library)
            .iter()
            .any(|(f, _)| *f == file)
        {
            return Err(LinkError::Screen {
                step: "find the song's row".into(),
                message: "The song's row is not in the list on screen.".into(),
            });
        }
        let arrangement = self.arrangement_of(&request.library, &file);
        let uuid = self
            .files_open(&request.library)
            .iter()
            .find(|(f, _)| *f == file)
            .map_or_else(String::new, |(_, bytes)| {
                Self::uuid_of(&request.library, &file, bytes)
            });
        s.opened.insert((request.library.clone(), file));
        let mut item = Self::presentation_item(&uuid, &request.item, &arrangement, 0.0);
        let items = &mut s.playlists[at].items;
        item["id"]["index"] = json!(items.len());
        items.push(item);
        if let Some(after) = &request.after {
            let name = |i: &Value| i["id"]["name"].as_str().unwrap_or_default().to_string();
            let last = items.len() - 1;
            if let Some(place) = items[..last].iter().rposition(|i| name(i) == *after) {
                let moved = items.remove(last);
                items.insert(place + 1, moved);
            }
        }
        for (index, item) in items.iter_mut().enumerate() {
            item["id"]["index"] = json!(index);
        }
        drop(s);
        self.apply_after_step();
        Ok(())
    }

    fn is_unopened(&self, s: &State, library: &str, file: &str) -> bool {
        let key = (library.to_string(), file.to_string());
        (s.unopened_copies && !s.known.contains(&key) && !s.opened.contains(&key))
            || (s.unopened_files.contains(&key) && !s.opened.contains(&key))
    }

    /// A person clicked slide `n` of the active presentation in ProPresenter. Nothing is logged as a trigger.
    pub fn click_slide(&self, n: usize) {
        let mut s = self.lock();
        s.clicks.push(n);
        if let Some(active) = s.active.as_mut() {
            active.slide = n;
        }
    }

    /// A person opened another song (its file's name, without `.pro`) in ProPresenter: it is the active presentation, on its
    /// first slide. `false` when no such file is in any library.
    pub fn open_presentation(&self, name: &str) -> bool {
        let mut s = self.lock();
        let found = self
            .entries(&s, None)
            .into_iter()
            .find(|(_, file, uuid)| uuid.is_some() && file.strip_suffix(".pro") == Some(name));
        let Some((library, file, Some(uuid))) = found else {
            return false;
        };
        s.active = Some(Active {
            library,
            file,
            uuid,
            from: None,
            slide: 0,
        });
        true
    }

    /// The active presentation's uuid and its slide now, as the fake holds them.
    pub fn on_screen(&self) -> Option<(String, usize)> {
        self.lock()
            .active
            .as_ref()
            .map(|a| (a.uuid.clone(), a.slide))
    }

    /// The file (without `.pro`) of the active presentation.
    pub fn active_file(&self) -> Option<String> {
        self.lock()
            .active
            .as_ref()
            .map(|a| a.file.strip_suffix(".pro").unwrap_or(&a.file).to_string())
    }

    /// The RAW cue index (file order, whatever the arrangement) of the slide on screen: what a trigger of a flat number really
    /// showed.
    pub fn raw_on_screen(&self) -> Option<usize> {
        let s = self.lock();
        let active = s.active.as_ref()?;
        let song = self.open_song(&s, &active.library, &active.file)?;
        self.flat_raws(&song).get(active.slide).copied()
    }

    /// The words of the slide on screen (letters and digits only, lower case).
    pub fn words_on_screen(&self) -> Option<String> {
        let raw = self.raw_on_screen()?;
        let s = self.lock();
        let active = s.active.as_ref()?;
        let song = self.open_song(&s, &active.library, &active.file)?;
        song.groups.iter().flat_map(|g| g.cue_words()).nth(raw)
    }

    /// Makes `item_index` of the playlist the playlist ProPresenter last triggered (as if a person had clicked it), without
    /// touching what is on screen.
    pub fn focus_playlist(&self, playlist_uuid: &str, item_index: usize) {
        let mut s = self.lock();
        let uuid = s
            .playlists
            .iter()
            .find(|p| p.uuid == playlist_uuid)
            .and_then(|p| p.items.get(item_index))
            .and_then(|i| i["id"]["uuid"].as_str().map(str::to_string));
        let found = uuid.and_then(|u| self.song_by_uuid(&s, &u).map(|(l, f)| (l, f, u)));
        if let Some((library, file, uuid)) = found {
            s.active = Some(Active {
                library,
                file,
                uuid,
                from: Some((playlist_uuid.to_string(), item_index)),
                slide: 0,
            });
        }
    }

    /// The slide numbers ProPresenter has for a file in the arrangement the FILE has selected: for each, the raw cue index.
    /// With no arrangement selected, the groups once each in file order.
    fn flat_raws(&self, song: &Song) -> Vec<usize> {
        let mut starts = Vec::new();
        let mut total = 0;
        for group in &song.groups {
            starts.push(total);
            total += group.cue_ids.len();
        }
        let order: Vec<usize> = match song.selected_arrangement() {
            Some(arrangement) => arrangement
                .group_ids
                .iter()
                .filter_map(|id| {
                    song.groups
                        .iter()
                        .position(|g| g.uuid.eq_ignore_ascii_case(id))
                })
                .collect(),
            None => (0..song.groups.len()).collect(),
        };
        order
            .into_iter()
            .flat_map(|g| starts[g]..starts[g] + song.groups[g].cue_ids.len())
            .collect()
    }

    /// The groups of a presentation are only given for the one on screen from now on.
    pub fn give_groups_only_on_screen(&self) {
        self.lock().groups_only_on_screen = true;
    }

    /// A person changes a song in ProPresenter and does not save it: the file stays as it is, ProPresenter shows and numbers this.
    pub fn edit_without_saving(&self, library: &str, stem: &str, bytes: &[u8]) {
        self.lock()
            .unsaved
            .insert((library.into(), format!("{stem}.pro")), bytes.to_vec());
    }

    /// The song as ProPresenter has it open.
    fn open_song(&self, s: &State, library: &str, file: &str) -> Option<Song> {
        let open = s.unsaved.get(&(library.to_string(), file.to_string()));
        let bytes = open.cloned().or_else(|| {
            let files = self.files_open(library);
            files.into_iter().find(|(f, _)| f == file).map(|f| f.1)
        })?;
        Song::read(&bytes).ok()
    }

    async fn pause(&self) {
        let delay = self.lock().delay;
        if !delay.is_zero() {
            tokio::time::sleep(delay).await;
        }
    }

    fn song_by_uuid(&self, s: &State, wanted: &str) -> Option<(String, String)> {
        self.entries(s, None)
            .into_iter()
            .find(|(_, _, uuid)| uuid.as_deref() == Some(wanted))
            .map(|(library, file, _)| (library, file))
    }
}

#[async_trait]
impl ProPresenterApi for FakeApi {
    async fn version(&self) -> Result<String, ApiError> {
        let s = self.up("version".into())?;
        Ok(s.version.clone())
    }

    async fn playlists(&self) -> Result<Vec<PlaylistRef>, ApiError> {
        let s = self.up("playlists".into())?;
        Ok(s.playlists
            .iter()
            .map(|p| PlaylistRef {
                uuid: p.uuid.clone(),
                name: p.name.clone(),
                folder: p.folder.clone(),
            })
            .collect())
    }

    async fn playlist(&self, id: &str) -> Result<Value, ApiError> {
        super::plain_id(id)?;
        let s = self.up(format!("playlist({id})"))?;
        let playlist = s
            .playlists
            .iter()
            .find(|p| p.uuid == id)
            .ok_or(ApiError::NotFound)?;
        let mut items = playlist.items.clone();
        for item in &mut items {
            if item
                .get("type")
                .and_then(Value::as_str)
                .unwrap_or("presentation")
                != "presentation"
            {
                continue;
            }
            let uuid = item["id"]["uuid"].as_str().unwrap_or_default().to_string();
            if s.keep_arrangements {
                // The arrangement a person chose is kept in the playlist, as ProPresenter 19.0.1 keeps it.
                continue;
            }
            if let Some((library, file)) = self.song_by_uuid(&s, &uuid) {
                // The arrangement is the one the file itself has selected, whatever was sent.
                item["presentation_info"] = json!({
                    "presentation_uuid": uuid,
                    "arrangement_name": self.arrangement_of(&library, &file)
                });
            }
        }
        // Only what ProPresenter shows after a write differs; what was there before is read as it was.
        if let (Some(corrupt), false) = (&s.corrupt, s.puts.is_empty()) {
            corrupt(&mut items);
        }
        Ok(
            json!({"id": {"uuid": playlist.uuid, "name": playlist.name, "index": 0}, "items": items}),
        )
    }

    async fn create_playlist(&self, name: &str) -> Result<String, ApiError> {
        drop(self.up(format!("create_playlist({name})"))?);
        Ok(self.add_playlist(name, None, vec![]))
    }

    async fn put_playlist(&self, id: &str, items: &[Value]) -> Result<(), ApiError> {
        super::plain_id(id)?;
        let mut s = self.up(format!("put_playlist({id},{})", items.len()))?;
        if let Some(error) = s.fail_put.clone() {
            return Err(error);
        }
        if !s.playlists.iter().any(|p| p.uuid == id) {
            return Err(ApiError::NotFound);
        }
        for item in items {
            let kind = item
                .get("type")
                .and_then(Value::as_str)
                .unwrap_or("presentation");
            if matches!(kind, "header" | "placeholder") || kind != "presentation" {
                continue;
            }
            let uuid = item["id"]["uuid"].as_str().unwrap_or_default();
            let Some((library, file)) = self.song_by_uuid(&s, uuid) else {
                return Err(ApiError::NotFound);
            };
            if self.is_unopened(&s, &library, &file) {
                return Err(ApiError::NotFound);
            }
            if s.refuse_unauthorised
                && s.forbidden
                    .get(&(library.clone(), file.clone()))
                    .is_some_and(|left| *left > 0)
            {
                return Err(ApiError::NotFound);
            }
            let shown = file.strip_suffix(".pro").unwrap_or(&file);
            if item["presentation_info"]["presentation_uuid"].as_str() != Some(uuid)
                || item["id"]["name"].as_str() != Some(shown)
            {
                return Err(ApiError::NotFound);
            }
            if s.put_refused.contains(&(library.clone(), file.clone())) {
                return Err(ApiError::NotFound);
            }
        }
        s.puts.push(items.to_vec());
        let keep = s.keep_arrangements;
        let stored: Vec<Value> = items
            .iter()
            .enumerate()
            .map(|(index, item)| {
                let mut item = item.clone();
                item["id"]["index"] = json!(index);
                if keep
                    && item
                        .get("type")
                        .and_then(Value::as_str)
                        .unwrap_or("presentation")
                        == "presentation"
                {
                    // ProPresenter 19.0.1 ignores the arrangement that is sent: the entry gets the one its file has selected.
                    let uuid = item["id"]["uuid"].as_str().unwrap_or_default().to_string();
                    if let Some((library, file)) = self.song_by_uuid(&s, &uuid) {
                        item["presentation_info"] = json!({
                            "presentation_uuid": uuid,
                            "arrangement_name": self.arrangement_of(&library, &file)
                        });
                    }
                }
                item
            })
            .collect();
        if let Some(playlist) = s.playlists.iter_mut().find(|p| p.uuid == id) {
            playlist.items = stored;
        }
        Ok(())
    }

    async fn libraries(&self) -> Result<Vec<LibraryRef>, ApiError> {
        let _s = self.up("libraries".into())?;
        Ok(self
            .host
            .library_names()
            .into_iter()
            .map(|name| LibraryRef {
                uuid: entry_uuid("library", &name),
                name,
            })
            .collect())
    }

    async fn library(&self, id: &str) -> Result<Vec<LibraryEntry>, ApiError> {
        super::plain_id(id)?;
        let mut s = self.up(format!("library({id})"))?;
        let name = self
            .host
            .library_names()
            .into_iter()
            .find(|name| entry_uuid("library", name) == id)
            .ok_or(ApiError::NotFound)?;
        for (file, _) in self.host.files_of(&name) {
            *s.reads.entry((name.clone(), file)).or_insert(0) += 1;
        }
        Ok(self
            .entries(&s, Some(&name))
            .into_iter()
            .map(|(library, file, uuid)| {
                let key = (library.clone(), file.clone());
                let stem = file.strip_suffix(".pro").unwrap_or(&file).to_string();
                let opens_on_select = matches!(s.loading, Loading::AfterSelect)
                    && self.host.selected().contains(&library);
                if s.no_id_copies
                    && !s.known.contains(&key)
                    && !s.opened.contains(&key)
                    && !opens_on_select
                {
                    return LibraryEntry {
                        uuid: Some(String::new()),
                        name: stem,
                    };
                }
                LibraryEntry {
                    uuid,
                    name: format!("{stem} - [ {library} ]"),
                }
            })
            .collect())
    }

    async fn layers(&self) -> Result<Layers, ApiError> {
        let mut s = self.up("layers".into())?;
        match s.layers_next.pop_front() {
            Some(answer) => answer,
            None => s.layers.clone(),
        }
    }

    async fn active_playlist(&self) -> Result<Option<ActivePlaylist>, ApiError> {
        self.pause().await;
        let s = self.up("active_playlist".into())?;
        let Some((playlist_uuid, item_index)) = s.active.as_ref().and_then(|a| a.from.clone())
        else {
            return Ok(None);
        };
        let Some(playlist) = s.playlists.iter().find(|p| p.uuid == playlist_uuid) else {
            return Ok(None);
        };
        let item_uuid = playlist
            .items
            .get(item_index)
            .and_then(|i| i["id"]["uuid"].as_str())
            .unwrap_or_default()
            .to_string();
        Ok(Some(ActivePlaylist {
            playlist_uuid,
            playlist_name: playlist.name.clone(),
            item_uuid,
            item_index,
        }))
    }

    /// The row the fake host says was clicked last and took (see `FakeHost::focused_row`), found in the playlist as it is now.
    async fn focused_item(&self) -> Result<Option<FocusedItem>, ApiError> {
        let row = self.host.focused_row();
        let s = self.up("focused_item".into())?;
        let Some(row) = row else {
            return Ok(None);
        };
        let Some(playlist) = s.playlists.iter().find(|p| p.name == row.playlist) else {
            return Ok(None);
        };
        let Some((index, _)) = playlist
            .items
            .iter()
            .enumerate()
            .find(|(_, i)| i["id"]["name"].as_str() == Some(row.item.as_str()))
        else {
            return Ok(None);
        };
        Ok(Some(FocusedItem {
            playlist_uuid: playlist.uuid.clone(),
            playlist_name: playlist.name.clone(),
            item_name: row.item,
            item_index: index,
        }))
    }

    /// The presentation of the focused row, unless a test says that the window still shows another one.
    async fn focused_presentation(&self) -> Result<Option<String>, ApiError> {
        let Some(focused) = self.focused_item().await? else {
            return Ok(None);
        };
        let s = self.lock();
        if let Some(other) = &s.other_presentation_open {
            return Ok(Some(other.clone()));
        }
        Ok(s.playlists
            .iter()
            .find(|p| p.uuid == focused.playlist_uuid)
            .and_then(|p| {
                p.items[focused.item_index]["presentation_info"]["presentation_uuid"].as_str()
            })
            .map(str::to_string))
    }

    async fn trigger_playlist_item(&self, playlist_id: &str, index: usize) -> Result<(), ApiError> {
        super::plain_id(playlist_id)?;
        self.pause().await;
        let mut s = self.up(format!("trigger_item({playlist_id},{index})"))?;
        s.triggers.push(Trigger::Item {
            playlist: playlist_id.to_string(),
            index,
        });
        if Self::take_trigger_403(&mut s) {
            return Err(ApiError::Status(403));
        }
        if let Some(error) = s.fail_triggers.clone() {
            return Err(error);
        }
        let playlist = s
            .playlists
            .iter()
            .find(|p| p.uuid == playlist_id)
            .ok_or(ApiError::NotFound)?;
        let item = playlist.items.get(index).ok_or(ApiError::NotFound)?;
        let uuid = item["id"]["uuid"].as_str().unwrap_or_default().to_string();
        let (library, file) = self.song_by_uuid(&s, &uuid).ok_or(ApiError::NotFound)?;
        if s.ignore_items {
            return Ok(());
        }
        let shown = Active {
            library,
            file,
            uuid,
            from: Some((playlist_id.to_string(), index)),
            slide: 0,
        };
        if s.switch_delay.is_zero() {
            s.switching = None;
            s.active = Some(shown);
        } else {
            s.switching = Some((std::time::Instant::now() + s.switch_delay, shown));
        }
        Ok(())
    }

    async fn trigger_slide(&self, index: usize) -> Result<(), ApiError> {
        self.pause().await;
        let mut s = self.up(format!("trigger_slide({index})"))?;
        s.triggers.push(Trigger::Slide(index));
        if Self::take_trigger_403(&mut s) {
            return Err(ApiError::Status(403));
        }
        if let Some(error) = s.fail_triggers.clone() {
            return Err(error);
        }
        let (library, file) = match s.active.as_ref() {
            Some(a) => (a.library.clone(), a.file.clone()),
            None => return Err(ApiError::NotFound),
        };
        let total = self
            .open_song(&s, &library, &file)
            .map_or(0, |song| self.flat_raws(&song).len());
        if index >= total {
            return Err(ApiError::NotFound);
        }
        if s.slide_delay.is_zero() {
            if let Some(active) = s.active.as_mut() {
                active.slide = index;
            }
        } else if let Some(mut shown) = s.active.clone() {
            shown.slide = index;
            s.switching = Some((std::time::Instant::now() + s.slide_delay, shown));
        }
        if s.lose_slide_answers {
            return Err(ApiError::NoAnswer("no answer in time".into()));
        }
        Ok(())
    }

    async fn active_presentation_identity(
        &self,
    ) -> Result<Option<super::ActivePresentation>, ApiError> {
        self.pause().await;
        let s = self.up("active_presentation".into())?;
        if s.active_unreadable {
            return Err(ApiError::Unreadable);
        }
        Ok(s.active.as_ref().map(|a| super::ActivePresentation {
            uuid: a.uuid.clone(),
            name: a.file.strip_suffix(".pro").unwrap_or(&a.file).to_string(),
        }))
    }

    async fn presentation_opened(&self, uuid: &str) -> Result<bool, ApiError> {
        super::plain_id(uuid)?;
        let s = self.up(format!("presentation({uuid})"))?;
        Ok(match self.song_by_uuid(&s, uuid) {
            Some((library, file)) => {
                let mut s = s;
                if let Some(left) = s.forbidden.get_mut(&(library.clone(), file.clone())) {
                    if *left > 0 {
                        if *left != u32::MAX {
                            *left -= 1;
                        }
                        return Err(ApiError::Status(403));
                    }
                }
                !self.is_unopened(&s, &library, &file)
            }
            None => false,
        })
    }

    async fn presentation_groups(&self, uuid: &str) -> Result<Option<Vec<LiveGroup>>, ApiError> {
        if !self.presentation_opened(uuid).await? {
            return Ok(None);
        }
        let s = self.lock();
        if s.groups_only_on_screen {
            return Ok(None);
        }
        let song = self
            .song_by_uuid(&s, uuid)
            .and_then(|(library, file)| self.open_song(&s, &library, &file));
        Ok(song.map(|song| live_groups(&song)))
    }

    async fn active_presentation_groups(
        &self,
    ) -> Result<Option<(String, Vec<LiveGroup>)>, ApiError> {
        self.pause().await;
        let s = self.up("active_presentation_groups".into())?;
        let Some(active) = s.active.as_ref() else {
            return Ok(None);
        };
        let song = self.open_song(&s, &active.library, &active.file);
        Ok(song.map(|song| (active.uuid.clone(), live_groups(&song))))
    }

    async fn slide_position(&self) -> Result<Option<SlidePosition>, ApiError> {
        self.pause().await;
        let s = self.up("slide_position".into())?;
        Ok(s.active.as_ref().map(|a| SlidePosition {
            presentation_uuid: a.uuid.clone(),
            presentation_name: a.file.strip_suffix(".pro").unwrap_or(&a.file).to_string(),
            index: a.slide,
        }))
    }
}
