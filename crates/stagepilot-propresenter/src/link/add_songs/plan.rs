//! The preview: what would be done, decided from what ProPresenter has now. Reads only.

use super::apply::{listing_of, Listing};
use super::{
    guesses_of, AddSongs, ChosenBy, Fallback, MappingLine, Place, Plan, PlanRequest, PlaylistPlan,
    SongAction, SongPlan, WantedSong, MAX_SONGS,
};
use crate::follow::prepare::{assess_keyed, AutoPresenterVerdict, Readiness};
use crate::follow::{CueProblem, SongMap};
use crate::link::api::{ApiError, LibraryEntry, PlaylistRef};
use crate::link::{HostInfo, IndexEntry, LibraryFile, LinkError, PLAYBACK_LIBRARY, SONGS_LIBRARY};
use crate::pro_file::{
    build_copy_cued, parse_key, resolve_cued, unmapped_names, CopyRequest, How, Mapped, Song,
};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet, HashSet};

/// The longest file name made (without `.pro`).
const MAX_NAME: usize = 80;
/// Files of one song that are opened to look for a copy that already plays the right sections.
const MAX_COPIES_LOOKED_AT: usize = 8;
/// Files of one song in `Songs` that are opened.
const MAX_SOURCES_LOOKED_AT: usize = 6;

/// Why no plan could be made.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PlanError {
    /// The ProPresenter computer's files could not be read.
    Host(LinkError),
    /// ProPresenter's API did not answer as needed.
    Api(ApiError),
    /// No playlist with that id.
    PlaylistNotFound,
    /// No song was chosen.
    NoSongs,
    /// More songs than one change takes.
    TooMany,
}

impl PlanError {
    pub fn words(&self) -> String {
        match self {
            Self::Host(e) => e.words(),
            Self::Api(e) => e.words(),
            Self::PlaylistNotFound => {
                "ProPresenter has no playlist with that id. Pick the playlist again.".into()
            }
            Self::NoSongs => "Choose at least one song.".into(),
            Self::TooMany => format!("Choose at most {MAX_SONGS} songs at a time."),
        }
    }
}

impl std::fmt::Display for PlanError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.words())
    }
}

impl std::error::Error for PlanError {}

/// A name as it may be used for a file: no dots, slashes or control characters, spaces collapsed, at most [`MAX_NAME`] letters.
pub fn clean_name(text: &str) -> String {
    let kept: String = text
        .chars()
        .filter(|c| !matches!(c, '.' | '/' | '\\') && !c.is_control())
        .collect();
    let collapsed = kept.split_whitespace().collect::<Vec<_>>().join(" ");
    collapsed
        .chars()
        .take(MAX_NAME)
        .collect::<String>()
        .trim()
        .to_string()
}

/// `<base> (n)`, at most [`MAX_NAME`] letters (the base is cut, never the number).
pub fn copy_file_name(base: &str, n: u32) -> String {
    let suffix = format!(" ({n})");
    let room = MAX_NAME.saturating_sub(suffix.chars().count());
    let cut: String = clean_name(base).chars().take(room).collect();
    format!("{}{suffix}", cut.trim_end())
}

/// `Song (3)` is `Song`: a copy of a copy is numbered from the song, not from the copy.
pub(super) fn strip_copy_suffix(stem: &str) -> &str {
    if let Some(open) = stem.rfind(" (") {
        let tail = &stem[open + 2..];
        if let Some(digits) = tail.strip_suffix(')') {
            if !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()) {
                return stem[..open].trim_end();
            }
        }
    }
    stem
}

/// Whether a name is one [`copy_file_name`] makes: `Song (3)`.
pub(super) fn is_numbered(name: &str) -> bool {
    strip_copy_suffix(name) != name
}

pub(super) fn stem(file: &str) -> &str {
    file.strip_suffix(".pro").unwrap_or(file)
}

pub(super) fn lower(name: &str) -> String {
    name.trim().to_lowercase()
}

/// A title or a file name to compare: lower case, trimmed, single spaces.
pub(super) fn same_key(text: &str) -> String {
    text.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

/// A file as `choices` lists it and as a pick writes it: `Songs / Firm Foundation.pro`.
pub(super) fn file_label(library: &str, file: &str) -> String {
    format!("{library} / {file}")
}

/// Where the person's pick is among the candidates (written as `choices` lists them); `None` when nothing was picked or the
/// pick is none of them.
pub(super) fn picked_index(pick: Option<&String>, labels: &[String]) -> Option<usize> {
    let pick = pick?;
    labels.iter().position(|l| l == pick)
}

/// The title rule: the one candidate whose file name (without `.pro`) is the song's title. `None` when none or more than one is.
pub(super) fn title_index(title: &str, files: &[&str]) -> Option<usize> {
    let wanted = same_key(title);
    if wanted.is_empty() {
        return None;
    }
    let mut hits = files
        .iter()
        .enumerate()
        .filter(|(_, f)| same_key(stem(f)) == wanted)
        .map(|(i, _)| i);
    let first = hits.next()?;
    hits.next().is_none().then_some(first)
}

/// The one plain line that says a file was used without the person having to ask for it.
pub(super) fn used_note(by: ChosenBy, file: &str, playback_title: bool) -> String {
    let name = stem(file);
    match by {
        ChosenBy::Pick => format!("Used \"{name}\": the file you picked."),
        ChosenBy::Title if playback_title => {
            format!("Used \"{name}\": its name matches the Playback title.")
        }
        ChosenBy::Title => format!("Used \"{name}\": its name matches the title."),
    }
}

/// The name `claim_copy_name` would give, without taking it.
///
/// One more than the highest number that is known for the song, not the lowest free one: a free number below it can be a copy that was
/// removed while ProPresenter still has it in memory, and StagePilot remembers only a song's latest copy.
pub(super) fn peek_copy_name(base: &str, taken: &BTreeSet<String>) -> String {
    let highest = taken
        .iter()
        .filter_map(|name| {
            let n = name.strip_suffix(')')?.rsplit_once(" (")?.1.parse().ok()?;
            (lower(&copy_file_name(base, n)) == *name).then_some(n)
        })
        .max()
        .unwrap_or(0u32);
    let mut n = highest.saturating_add(1);
    loop {
        let name = copy_file_name(base, n);
        if !taken.contains(&lower(&name)) {
            return name;
        }
        n = n.checked_add(1).unwrap_or(1);
    }
}

pub(super) fn claim_copy_name_pub(base: &str, taken: &mut BTreeSet<String>) -> String {
    claim_copy_name(base, taken)
}

/// The name of the next copy of `base` (see `peek_copy_name`); the name is taken then.
fn claim_copy_name(base: &str, taken: &mut BTreeSet<String>) -> String {
    let name = peek_copy_name(base, taken);
    taken.insert(lower(&name));
    name
}

// ---- the playlist's items ---------------------------------------------------------------------------------------------

pub(crate) fn item_kind(item: &Value) -> &str {
    item.get("type")
        .and_then(Value::as_str)
        .unwrap_or("presentation")
}

pub(crate) fn item_name(item: &Value) -> String {
    item["id"]["name"].as_str().unwrap_or_default().to_string()
}

pub(crate) fn items_of(playlist: &Value) -> Vec<Value> {
    playlist
        .get("items")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default()
}

/// Where in `items` the new songs go: for `End` after the last item; for a header, before the next header after it (or the end).
pub(crate) fn insert_position(items: &[Value], place: &Place) -> Result<usize, String> {
    match place {
        Place::End => Ok(items.len()),
        Place::AfterHeader(name) => {
            let wanted = lower(name);
            let headers: Vec<usize> = items
                .iter()
                .enumerate()
                .filter(|(_, item)| {
                    item_kind(item) == "header" && lower(&item_name(item)) == wanted
                })
                .map(|(i, _)| i)
                .collect();
            match headers.as_slice() {
                [] => Err(format!(
                    "This playlist has no header named \"{}\". Pick another place.",
                    name.trim()
                )),
                [only] => Ok(items
                    .iter()
                    .enumerate()
                    .skip(only + 1)
                    .find(|(_, item)| item_kind(item) == "header")
                    .map_or(items.len(), |(i, _)| i)),
                _ => Err(format!(
                    "More than one header in this playlist is named \"{}\". Pick another place.",
                    name.trim()
                )),
            }
        }
    }
}

fn place_words(place: &Place) -> String {
    match place {
        Place::End => "at the end of the playlist".to_string(),
        Place::AfterHeader(name) => format!(
            "at the end of the section under the header \"{}\"",
            name.trim()
        ),
    }
}

/// Every uuid an item stands for.
pub(crate) fn item_uuids(items: &[Value]) -> HashSet<String> {
    let mut out = HashSet::new();
    for item in items {
        for uuid in [
            item["id"]["uuid"].as_str(),
            item["presentation_info"]["presentation_uuid"].as_str(),
        ]
        .into_iter()
        .flatten()
        .filter(|u| !u.is_empty())
        {
            out.insert(uuid.to_ascii_uppercase());
        }
    }
    out
}

fn items_hash(items: &[Value]) -> String {
    let mut digest = Sha256::new();
    for item in items {
        digest.update(item_kind(item).as_bytes());
        digest.update([0]);
        digest.update(item_name(item).as_bytes());
        digest.update([0]);
        digest.update(item["id"]["uuid"].as_str().unwrap_or_default().as_bytes());
        digest.update([0]);
        digest.update(
            item.get("duration")
                .map(Value::to_string)
                .unwrap_or_default()
                .as_bytes(),
        );
        digest.update([1]);
    }
    hex::encode(digest.finalize())[..16].to_string()
}

// ---- what is known ----------------------------------------------------------------------------------------------------

pub(crate) struct World {
    pub info: HostInfo,
    /// Every song file but the ones that are only a key ([`super::key_import`]): no song is ever made from one.
    pub index: Vec<IndexEntry>,
    /// The names of those, which are taken all the same.
    pub keys: Vec<String>,
    /// The files of the Playback library with their times.
    pub playback: Vec<LibraryFile>,
    pub playlist: PlaylistRef,
    /// How many playlists ProPresenter lists under this playlist's name (1: the name is its own). ProPresenter's API cannot delete a
    /// playlist, so a test's leftovers make this more than 1; its screen finds a playlist by name only.
    pub same_name: usize,
    pub playlist_json: Value,
    /// The Playback library as ProPresenter lists it (when it lists it).
    pub entries: Vec<LibraryEntry>,
    /// The Songs library as ProPresenter lists it: read only when a song is asked for by its title alone.
    pub songs: Vec<LibraryEntry>,
    pub version: Option<String>,
}

impl AddSongs {
    pub(crate) async fn world(&self, playlist_id: &str) -> Result<World, PlanError> {
        let info = self.host.info().await.map_err(PlanError::Host)?;
        let (index, keys) = self.songs_index().await.map_err(PlanError::Host)?;
        let playback = if info.libraries.iter().any(|l| l == PLAYBACK_LIBRARY) {
            self.host
                .list_library(PLAYBACK_LIBRARY)
                .await
                .map_err(PlanError::Host)?
        } else {
            Vec::new()
        };
        let playlists = self.api.playlists().await.map_err(PlanError::Api)?;
        let playlist = playlists
            .iter()
            .find(|p| p.uuid.eq_ignore_ascii_case(playlist_id))
            .cloned()
            .ok_or(PlanError::PlaylistNotFound)?;
        let same_name = playlists
            .iter()
            .filter(|p| p.name.trim().eq_ignore_ascii_case(playlist.name.trim()))
            .count();
        let playlist_json = self
            .api
            .playlist(&playlist.uuid)
            .await
            .map_err(|e| match e {
                ApiError::NotFound => PlanError::PlaylistNotFound,
                other => PlanError::Api(other),
            })?;
        let version = self.api.version().await.ok();
        let entries = self.playback_entries().await.unwrap_or_default();
        Ok(World {
            info,
            index,
            keys,
            playback,
            playlist,
            same_name,
            playlist_json,
            entries,
            songs: Vec::new(),
            version,
        })
    }

    /// The Playback library as ProPresenter lists it now.
    pub(crate) async fn playback_entries(&self) -> Result<Vec<LibraryEntry>, ApiError> {
        self.library_entries(PLAYBACK_LIBRARY).await
    }

    /// A library as ProPresenter lists it now (empty when ProPresenter has no library of that name).
    pub(crate) async fn library_entries(&self, name: &str) -> Result<Vec<LibraryEntry>, ApiError> {
        let libraries = self.api.libraries().await?;
        match libraries.iter().find(|l| l.name == name) {
            Some(library) => self.api.library(&library.uuid).await,
            None => Ok(Vec::new()),
        }
    }

    pub(super) async fn song_of(&self, library: &str, file: &str) -> Option<Song> {
        self.song_with_bytes(library, file)
            .await
            .map(|(song, _)| song)
    }

    pub(super) async fn song_with_bytes(
        &self,
        library: &str,
        file: &str,
    ) -> Option<(Song, Vec<u8>)> {
        let bytes = self.host.read_file(library, file).await.ok()?;
        let song = Song::read(&bytes).ok()?;
        Some((song, bytes))
    }

    /// The preview. Reads ProPresenter's files and API; writes nothing.
    pub async fn preview(&self, request: &PlanRequest) -> Result<Plan, PlanError> {
        if request.songs.is_empty() {
            return Err(PlanError::NoSongs);
        }
        if request.songs.len() > MAX_SONGS {
            return Err(PlanError::TooMany);
        }
        let mut world = self.world(&request.playlist_id).await?;
        if request
            .songs
            .iter()
            .any(|w| w.as_is || (w.custom.is_none() && w.sections.is_empty()))
        {
            world.songs = self
                .library_entries(SONGS_LIBRARY)
                .await
                .unwrap_or_default();
        }
        let items = items_of(&world.playlist_json);
        let in_playlist = item_uuids(&items);
        // Names already used by any file, in any library, plus the ones this plan claims; and the names of copies that are gone, which
        // ProPresenter may still have in memory.
        let mut taken: BTreeSet<String> =
            world.index.iter().map(|e| lower(stem(&e.file))).collect();
        taken.extend(world.keys.iter().map(|file| lower(stem(file))));
        taken.extend(self.used_copy_names(&world.entries));
        let mut songs: Vec<SongPlan> = Vec::new();
        let mut ordered: Vec<&WantedSong> = request.songs.iter().collect();
        ordered.sort_by_key(|w| w.position);
        for wanted in ordered {
            songs.push(
                self.plan_song(
                    wanted,
                    &world,
                    &mut taken,
                    &in_playlist,
                    &request.sources,
                    &request.fallbacks,
                )
                .await,
            );
        }
        let (insert_at, blocked) = match insert_position(&items, &request.place) {
            Ok(at) => (at, None),
            Err(why) => (items.len(), Some(why)),
        };
        let stuck = songs.iter().filter(|s| s.action.is_stuck()).count();
        let needs_choice = songs
            .iter()
            .filter(|s| s.action == SongAction::NeedsFallback)
            .count();
        let to_add = songs
            .iter()
            .filter(|s| {
                !s.action.is_stuck()
                    && s.action != SongAction::NeedsFallback
                    && s.action != SongAction::NotASong
                    && !s.already_in_playlist
            })
            .count();
        // What a screen step needs, asked only when a song will use the screen (or would have, had the screen been usable).
        // BUILD-22E: a copy needs the screen too (ProPresenter loads a new file when its library is selected on screen, and a copy it
        // lists but has not opened goes into the playlist through the screen), so the person is told BEFORE pressing Add that the
        // screen is locked, not by a job that fails. A reused copy that ProPresenter has loaded needs none.
        let preflight = if songs.iter().any(|s| {
            !s.already_in_playlist
                && match s.action {
                    SongAction::ImportThenCopy | SongAction::NeedsFallback | SongAction::Copy => {
                        true
                    }
                    SongAction::Reuse => s.file.as_deref().is_some_and(|stem| {
                        !matches!(
                            super::apply::listing_of(&world.entries, PLAYBACK_LIBRARY, stem),
                            super::apply::Listing::Id(_)
                        )
                    }),
                    _ => false,
                }
        }) {
            // Only a song typed into ProPresenter's Search needs a clear screen.
            let typed = songs.iter().any(|s| {
                !s.already_in_playlist
                    && matches!(
                        s.action,
                        SongAction::ImportThenCopy | SongAction::NeedsFallback
                    )
            });
            Some(self.preflight(typed).await)
        } else {
            None
        };
        let mut warnings = Vec::new();
        let already = songs.iter().filter(|s| s.already_in_playlist).count();
        if already > 0 {
            warnings.push(format!(
                "{already} of these songs are already in the playlist and will not be added again."
            ));
        }
        if world.same_name > 1 {
            warnings.push(format!(
                "ProPresenter has {} playlists named \"{}\" (its API cannot delete a playlist, so leftovers of a test pile up). StagePilot writes to the one you chose, but ProPresenter's screen finds a playlist by its name only: a song added through the screen cannot be moved into place while the name is not unique. Rename or delete the others in ProPresenter first.",
                world.same_name, world.playlist.name
            ));
        }
        // AG-24: ProPresenter's playlist write resets the arrangement a person chose for an entry; the warning names them (it depends on
        // the entries and their files only, so the plan does not change from one minute to the next).
        if to_add > 0 {
            if let Ok(names) =
                crate::link::playlist_steps::unproven_entries(&*self.host, &*self.api, &items).await
            {
                if !names.is_empty() {
                    warnings.push(format!(
                        "{} StagePilot sets each of them again on ProPresenter's screen after the write (the mouse only, no key); when the screen cannot be used then, the result names each entry and the arrangement to choose again.",
                        crate::link::playlist_steps::reset_words(&names)
                    ));
                }
            }
        }
        let playlist = PlaylistPlan {
            id: world.playlist.uuid.clone(),
            name: world.playlist.name.clone(),
            folder: world.playlist.folder.clone(),
            place: place_words(&request.place),
            insert_at: u32::try_from(insert_at).unwrap_or(u32::MAX),
            total_items: u32::try_from(items.len()).unwrap_or(u32::MAX),
            before: insert_at
                .checked_sub(1)
                .and_then(|i| items.get(i))
                .map(item_name),
            after: items.get(insert_at).map(item_name),
            untouched: u32::try_from(items.len()).unwrap_or(u32::MAX),
            blocked: blocked.clone(),
            items_hash: items_hash(&items),
        };
        let mut plan = Plan {
            plan_id: String::new(),
            can_apply: blocked.is_none() && to_add > 0,
            playlist,
            to_add: u32::try_from(to_add).unwrap_or(u32::MAX),
            stuck: u32::try_from(stuck).unwrap_or(u32::MAX),
            needs_choice: u32::try_from(needs_choice).unwrap_or(u32::MAX),
            preflight,
            songs,
            propresenter: None,
            can_import: world.info.can_import,
            warnings,
            not_in_setlist: Vec::new(),
        };
        plan.plan_id = plan_id(&plan, &request.sources);
        plan.propresenter = world.version;
        Ok(plan)
    }

    async fn plan_song(
        &self,
        wanted: &WantedSong,
        world: &World,
        taken: &mut BTreeSet<String>,
        in_playlist: &HashSet<String>,
        sources: &BTreeMap<String, String>,
        fallbacks: &BTreeMap<String, Fallback>,
    ) -> SongPlan {
        let mut plan = self
            .plan_song_as_is(wanted, world, taken, in_playlist, sources, fallbacks)
            .await;
        // BUILD-21C: a song that is not available only for lack of cues may be one StagePilot can fix before it is added.
        self.offer_template_fix(&mut plan, wanted);
        self.note_original(&mut plan, world);
        plan
    }

    /// AG-24 item 3b: a song that is asked for with its Playback copy and whose own `Songs` row is in the playlist already: the row is
    /// switched to the copy in the same place (the copy is added, checked, and only then the original taken out), unless a person chose
    /// an arrangement for it (`2 verses`): then it is left alone and the copy is not added.
    fn note_original(&self, plan: &mut SongPlan, world: &World) {
        use crate::link::playlist_steps::{entries, original_of, Original};
        if !self.switch_originals
            || !matches!(
                plan.action,
                SongAction::Copy | SongAction::Reuse | SongAction::ImportThenCopy
            )
        {
            return;
        }
        let Some(copy) = plan.file.clone() else {
            return;
        };
        let rows = entries(&items_of(&world.playlist_json));
        match original_of(&rows, &copy) {
            Original::None => {}
            Original::Unchosen { name, .. } => {
                if plan.already_in_playlist {
                    // The copy is there already: nothing is added and nothing is taken out (a second row of the original is a
                    // person's own placing and may be wanted twice).
                    plan.notes.push(format!(
                        "\"{copy}\" is in the playlist already, and so is the Songs original \"{name}\": both are left as they are."
                    ));
                    return;
                }
                plan.notes.push(format!(
                    "The song's own row \"{name}\" is already in the playlist. It is switched to \"{copy}\" in the same place: the copy is added and checked first, then the original is taken out. Nothing is left twice."
                ));
            }
            Original::Chosen { name, arrangement } => {
                plan.already_in_playlist = true;
                plan.notes.push(format!(
                    "Left alone: \"{name}\" is in the playlist with the arrangement \"{arrangement}\", which a person chose. Nothing is added or switched for this song."
                ));
            }
        }
    }

    async fn plan_song_as_is(
        &self,
        wanted: &WantedSong,
        world: &World,
        taken: &mut BTreeSet<String>,
        in_playlist: &HashSet<String>,
        sources: &BTreeMap<String, String>,
        fallbacks: &BTreeMap<String, Fallback>,
    ) -> SongPlan {
        let pick = sources.get(&wanted.ref_id);
        let mut plan = SongPlan {
            ref_id: wanted.ref_id.clone(),
            title: wanted
                .plan_name
                .clone()
                .unwrap_or_else(|| wanted.title.clone()),
            position: wanted.position,
            content_id: wanted.content_id,
            content_type_id: wanted.content_type_id,
            action: SongAction::Blocked,
            file: None,
            source: None,
            source_file: None,
            import_as: None,
            reason: None,
            choices: Vec::new(),
            offer: None,
            via: None,
            template_file: None,
            chosen_by: None,
            chosen_file: None,
            notes: Vec::new(),
            groups: Vec::new(),
            arrangement: Vec::new(),
            arrangement_name: None,
            metadata: Vec::new(),
            mapping: Vec::new(),
            guesses: Vec::new(),
            sections: u32::try_from(wanted.sections.len()).unwrap_or(u32::MAX),
            key: wanted.key.clone(),
            already_in_playlist: false,
            auto_presenter: follow_before_copy(wanted),
        };
        let stuck = |mut plan: SongPlan, why: String| {
            plan.reason = Some(why);
            plan
        };
        if wanted.as_is {
            let fresh = plan.clone();
            let found = Self::plan_as_is(plan, wanted, world, in_playlist, pick);
            if wanted.custom.is_none() {
                return self
                    .describe_as_is(
                        found,
                        "StagePilot has no tracks data for this title (it is not in Playback's setlist or library, or Playback is not connected)",
                    )
                    .await;
            }
            // A custom arrangement is never "as it is": the one Songs file with this title is copied, with the groups in the order asked.
            let Some(file) = found
                .source
                .as_deref()
                .and_then(|s| s.strip_prefix(&format!("{SONGS_LIBRARY} / ")))
                .filter(|_| found.action == SongAction::AsIs)
                .map(str::to_string)
            else {
                return found;
            };
            let entry = IndexEntry {
                library: SONGS_LIBRARY.to_string(),
                file,
                multitracks_id: None,
            };
            let mut made = self
                .plan_copy(fresh, wanted, &[entry], taken, false, None)
                .await;
            made.chosen_by = found.chosen_by;
            made.chosen_file = found.chosen_file;
            made.choices = found.choices;
            return made;
        }
        // An item that is not a song has no MultiTracks song number whatever ProPresenter's library holds: no file is looked up by
        // it, nothing is imported, nothing is copied. A plain row, not a failure.
        if super::not_a_song(wanted.content_type_id) {
            plan.action = SongAction::NotASong;
            plan.reason = Some(format!("{}.", super::NOT_A_SONG_ROW));
            return plan;
        }
        let Some(id) = wanted.content_id else {
            return stuck(
                plan,
                "Playback did not give this song's MultiTracks number, so StagePilot cannot find it in ProPresenter."
                    .into(),
            );
        };
        if wanted.rental_expired {
            return stuck(
                plan,
                "The rental of this song has run out in Playback.".into(),
            );
        }
        if wanted.custom.is_none() && wanted.sections.is_empty() {
            // AG-24 item 3b rule 2: no tracks data to design the arrangement from: the song's own file is added with its `Full`.
            let fresh = plan.clone();
            let found = Self::plan_as_is(plan, wanted, world, in_playlist, pick);
            if found.action == SongAction::AsIs {
                return self
                    .describe_as_is(found, "Playback has no sections for this song")
                    .await;
            }
            return stuck(
                fresh,
                format!(
                    "Playback gave no arrangement (no sections) for this song, so there is nothing to copy, and the song's own file could not be used instead: {}",
                    found.reason.unwrap_or_default()
                ),
            );
        }
        match wanted.click_lead_in() {
            Err(problem) => {
                return stuck(
                    plan,
                    format!("{}. Nothing is made for this song.", problem.words()),
                );
            }
            Ok(count) if count > 0 => plan
                .notes
                .push("The opening Click shares the one blank slide used for Count Off.".into()),
            Ok(_) => {}
        }
        plan.notes.extend(key_note(wanted.key.as_deref()));
        let sections = wanted.copy_sections();
        // 1. a copy in the Playback library that already plays what Playback plays
        let mut copies: Vec<&IndexEntry> = world
            .index
            .iter()
            .filter(|e| e.multitracks_id == Some(id) && e.library == PLAYBACK_LIBRARY)
            .collect();
        let mtime = |file: &str| {
            world
                .playback
                .iter()
                .find(|f| f.name == file)
                .map_or(0, |f| f.mtime)
        };
        copies.sort_by(|a, b| {
            mtime(&b.file)
                .cmp(&mtime(&a.file))
                .then_with(|| b.file.cmp(&a.file))
        });
        for copy in copies.iter().take(MAX_COPIES_LOOKED_AT) {
            if let Some(song) = self.song_of(&copy.library, &copy.file).await {
                if song.already_plays_cued(&sections, wanted.copy_cued(), wanted.key.as_deref())
                    && wanted.custom.as_ref().is_none_or(|c| {
                        song.selected_arrangement()
                            .is_some_and(|a| a.name == c.name)
                    })
                {
                    let name = stem(&copy.file);
                    let known_by = match listing_of(&world.entries, PLAYBACK_LIBRARY, name) {
                        Listing::Id(uuid) => uuid,
                        _ => String::new(),
                    };
                    if !song.uuid.eq_ignore_ascii_case(&known_by)
                        && self.plays_an_older_file(name, &known_by).await
                    {
                        plan.notes.push(format!(
                            "ProPresenter still has an older version of \"{name}\" in memory, so that copy is not used. If the playlist has a row \"{name}\", take it out."
                        ));
                        continue;
                    }
                    plan.action = SongAction::Reuse;
                    describe_song(&mut plan, &song);
                    plan.arrangement_name = Some(wanted.arrangement_name().to_string());
                    plan.auto_presenter = self.follow_copy(wanted, &song);
                    plan.file = Some(stem(&copy.file).to_string());
                    plan.source = Some(format!("{PLAYBACK_LIBRARY} / {}", copy.file));
                    // After a restart ProPresenter lists a copy without an id until it is opened. Its row has the id in the file.
                    let id = if known_by.is_empty() {
                        &song.uuid
                    } else {
                        &known_by
                    };
                    plan.already_in_playlist =
                        !id.is_empty() && in_playlist.contains(&id.to_ascii_uppercase());
                    plan.notes.insert(
                        0,
                        "A copy that already plays this arrangement is in the Playback library, so nothing new is made."
                            .into(),
                    );
                    return plan;
                }
            }
        }
        // 2. the song in ProPresenter to make a copy from
        let mut sources: Vec<&IndexEntry> = world
            .index
            .iter()
            .filter(|e| e.multitracks_id == Some(id) && e.library != PLAYBACK_LIBRARY)
            .collect();
        sources.sort_by(|a, b| {
            (a.library != SONGS_LIBRARY, &a.library, &a.file).cmp(&(
                b.library != SONGS_LIBRARY,
                &b.library,
                &b.file,
            ))
        });
        if sources.is_empty() {
            if let Some(newest) = copies.first() {
                // Only earlier copies exist: build from the newest.
                return self
                    .plan_copy(plan, wanted, &[(*newest).clone()], taken, true, pick)
                    .await;
            }
            // No file of this number: the number decides, so no file is picked by its title. The import is planned (or, when it cannot
            // be tried, the song waits for its offered default); the offer is read before the import claims its names.
            if let Some(chosen) = fallbacks.get(&wanted.ref_id) {
                return self
                    .plan_fallback(plan, wanted, id, world, taken, chosen)
                    .await;
            }
            let offer = self.offer_for(wanted, id, world, taken).await;
            if wanted.custom.is_some() {
                return stuck(
                    plan,
                    "ProPresenter does not have this song yet, so its group names are not known and a custom arrangement cannot be checked. Add the song once without a custom arrangement (or import it in ProPresenter), then ask again with the group names from the preview.".into(),
                );
            }
            let mut plan = self.plan_import(plan, wanted, world, taken);
            plan.offer = Some(offer);
            return plan;
        }
        let candidates: Vec<IndexEntry> = sources
            .into_iter()
            .take(MAX_SOURCES_LOOKED_AT)
            .cloned()
            .collect();
        self.plan_copy(plan, wanted, &candidates, taken, false, pick)
            .await
    }

    fn plan_import(
        &self,
        mut plan: SongPlan,
        wanted: &WantedSong,
        world: &World,
        taken: &mut BTreeSet<String>,
    ) -> SongPlan {
        if !world.info.can_import {
            // Not stuck: the song is not added by this change and waits for its offered default (Continue).
            plan.action = SongAction::NeedsFallback;
            plan.reason = Some(format!(
                "ProPresenter does not have this song and it cannot be imported from here. {}",
                world.info.import_blocker.clone().unwrap_or_else(|| {
                    "Import it in ProPresenter once, then look again.".into()
                })
            ));
            return plan;
        }
        let base = clean_name(wanted.plan_name.as_deref().unwrap_or(&wanted.title));
        if base.is_empty() {
            plan.reason =
                Some("The song's title has no letters StagePilot can use as a file name.".into());
            return plan;
        }
        // The name the import is given: the title, or `<title> (MultiTracks)` when another song already has the title.
        let mut import_as = base.clone();
        let mut n = 1;
        while taken.contains(&lower(&import_as)) {
            n += 1;
            import_as = if n == 2 {
                format!("{base} (MultiTracks)")
            } else {
                format!("{base} (MultiTracks {})", n - 1)
            };
            if n > 12 {
                plan.reason = Some("Too many songs already have this title.".into());
                return plan;
            }
        }
        taken.insert(lower(&import_as));
        let copy = claim_copy_name(&import_as, taken);
        plan.action = SongAction::ImportThenCopy;
        plan.metadata = metadata_lines(wanted, None);
        plan.notes.insert(
            0,
            format!(
                "ProPresenter does not have this song. It is imported through ProPresenter's own Search as \"{import_as}\", then copied."
            ),
        );
        plan.import_as = Some(import_as);
        plan.file = Some(copy);
        // The sections cannot be checked before the song is there: said plainly.
        plan.notes.push(
            "The sections can only be matched after the song is imported; if one has no group with that name, nothing is added for this song. Sections that fit more than one group are guessed and listed after the import."
                .into(),
        );
        plan
    }

    /// A copy from one of `candidates` (files with this song's number); `from_copy` when the candidate is an earlier copy.
    async fn plan_copy(
        &self,
        mut plan: SongPlan,
        wanted: &WantedSong,
        candidates: &[IndexEntry],
        taken: &mut BTreeSet<String>,
        from_copy: bool,
        pick: Option<&String>,
    ) -> SongPlan {
        struct Candidate {
            entry: IndexEntry,
            bytes: Vec<u8>,
            mapping: Vec<Mapped>,
            /// The mapping is the cue sequence's (see `pro_file::resolve_by_cues`).
            from_cues: bool,
            full: bool,
            groups: Vec<String>,
            arrangements: Vec<String>,
        }
        let mut read: Vec<Candidate> = Vec::new();
        for entry in candidates {
            if let Some((song, bytes)) = self.song_with_bytes(&entry.library, &entry.file).await {
                let (mapping, from_cues) =
                    resolve_cued(&song, &wanted.copy_sections(), wanted.copy_cued());
                // AG-24 item 3b rule 3: a group of a similar name stands in for a missing one only when the file IS the right song (it
                // has Playback's MultiTracks number, or a person picked it). A custom arrangement's group names stay exact.
                let right = wanted.content_id.is_some()
                    && entry.multitracks_id == wanted.content_id
                    || pick.is_some_and(|p| *p == file_label(&entry.library, &entry.file));
                let mapping = if right && wanted.custom.is_none() {
                    mapping
                } else {
                    crate::pro_file::without_similar(mapping)
                };
                let full = song.arrangements.iter().any(|a| a.name == "Full");
                read.push(Candidate {
                    groups: group_names(&song),
                    arrangements: song.arrangements.iter().map(|a| a.name.clone()).collect(),
                    entry: entry.clone(),
                    bytes,
                    mapping,
                    from_cues,
                    full,
                });
            }
        }
        if read.is_empty() {
            plan.reason = Some(
                "ProPresenter's file for this song could not be read, so nothing can be copied from it.".into(),
            );
            return plan;
        }
        let mapped = |c: &Candidate| c.mapping.iter().all(Mapped::is_mapped);
        let label = |c: &Candidate| file_label(&c.entry.library, &c.entry.file);
        let mut settled: Option<ChosenBy> = None;
        let mut offered: Vec<String> = Vec::new();
        let chosen: &Candidate = if read.len() == 1 {
            &read[0]
        } else {
            let labels: Vec<String> = read.iter().map(label).collect();
            let mut good: Vec<&Candidate> = read.iter().filter(|c| c.full && mapped(c)).collect();
            // Files where every name matches exactly are preferred over files that need a similar group.
            if good
                .iter()
                .any(|c| !c.mapping.iter().any(Mapped::is_similar))
            {
                good.retain(|c| !c.mapping.iter().any(Mapped::is_similar));
            }
            if let Some(i) = picked_index(pick, &labels) {
                // The person's pick is used as it is: a file that cannot make the arrangement says why below.
                settled = Some(ChosenBy::Pick);
                offered = if good.len() > 1 && good.iter().any(|c| label(c) == labels[i]) {
                    good.iter().map(|c| label(c)).collect()
                } else {
                    labels
                };
                &read[i]
            } else {
                match good.as_slice() {
                    [one] => one,
                    [] => {
                        // None works: say why for the one that is closest.
                        read.iter()
                            .min_by_key(|c| c.mapping.iter().filter(|m| !m.is_mapped()).count())
                            .unwrap_or(&read[0])
                    }
                    several => {
                        let names: Vec<&str> =
                            several.iter().map(|c| c.entry.file.as_str()).collect();
                        offered = several.iter().map(|c| label(c)).collect();
                        match title_index(&wanted.title, &names) {
                            Some(i) => {
                                settled = Some(ChosenBy::Title);
                                several[i]
                            }
                            None => {
                                plan.action = SongAction::NeedsChoice;
                                plan.choices = offered;
                                plan.reason = Some("Two files are this song. Pick one.".into());
                                return plan;
                            }
                        }
                    }
                }
            }
        };
        if let Some(by) = settled {
            plan.chosen_by = Some(by);
            plan.chosen_file = Some(label(chosen));
            plan.choices = offered;
            plan.notes.push(used_note(by, &chosen.entry.file, true));
        }
        plan.mapping = chosen
            .mapping
            .iter()
            .map(|m| MappingLine {
                section: m.section.clone(),
                group: m.group_name.clone(),
                how: how_word(m.how).to_string(),
                line: confidence_line(m),
            })
            .collect();
        plan.groups = chosen.groups.clone();
        if !mapped(chosen) {
            plan.reason = Some(if wanted.custom.is_some() {
                format!(
                    "These group names are not in the song's file: {}. The file's groups are: {}. Nothing is made for this song.",
                    unmapped_names(&chosen.mapping).join(", "),
                    quoted_list(&chosen.groups)
                )
            } else {
                format!(
                    "These sections have no group with that name in the song: {}. Nothing is made for this song.",
                    unmapped_names(&chosen.mapping).join(", ")
                )
            });
            return plan;
        }
        if let Some(custom) = &wanted.custom {
            if chosen
                .arrangements
                .iter()
                .any(|a| a.eq_ignore_ascii_case(&custom.name))
            {
                plan.reason = Some(format!(
                    "The song's file already has an arrangement named \"{}\" (it has: {}). Choose another arrangement name. Nothing is made for this song.",
                    custom.name,
                    quoted_list(&chosen.arrangements)
                ));
                return plan;
            }
            plan.notes.push(format!(
                "A custom arrangement \"{}\" of {} groups is built into a new file; the song's own file is not edited.",
                custom.name,
                custom.groups.len()
            ));
        }
        plan.arrangement = chosen.mapping.iter().map(shown_group).collect();
        plan.arrangement_name = Some(wanted.arrangement_name().to_string());
        if chosen.from_cues {
            plan.notes.push(cue_arrangement_note(
                chosen.mapping.len(),
                wanted.sections.len(),
            ));
        }
        plan.guesses = guesses_of(&chosen.mapping);
        // The guesses are listed on their own (`guesses`); the other lines are notes.
        plan.notes.extend(
            plan.mapping
                .iter()
                .filter(|m| m.how != "guessed")
                .filter_map(|m| m.line.clone()),
        );
        let source_stem = stem(&chosen.entry.file);
        let base = if from_copy || chosen.entry.library == PLAYBACK_LIBRARY {
            strip_copy_suffix(source_stem)
        } else {
            source_stem
        };
        // A song a person paired by hand is named after the plan song; every other copy keeps its source's name.
        let named = wanted
            .plan_name
            .as_deref()
            .map(clean_name)
            .filter(|name| !name.is_empty());
        plan.action = SongAction::Copy;
        plan.metadata = metadata_lines(wanted, Some(&chosen.bytes));
        plan.auto_presenter = self.preview_follow_copy(wanted, &chosen.bytes, None);
        plan.file = Some(claim_copy_name(named.as_deref().unwrap_or(base), taken));
        plan.source = Some(format!("{} / {}", chosen.entry.library, chosen.entry.file));
        plan.source_file = Some((chosen.entry.library.clone(), chosen.entry.file.clone()));
        plan
    }
}

/// The group names of a song file in the file's order, each once (a blank group is `Count Off`).
pub(super) fn group_names(song: &Song) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for group in &song.groups {
        let name = shown_name(&group.name);
        if !out.contains(&name) {
            out.push(name);
        }
    }
    out
}

fn shown_name(name: &str) -> String {
    if name.trim().is_empty() {
        "Count Off".to_string()
    } else {
        name.to_string()
    }
}

fn shown_group(mapped: &Mapped) -> String {
    shown_name(mapped.group_name.as_deref().unwrap_or(&mapped.section))
}

fn quoted_list(names: &[String]) -> String {
    names
        .iter()
        .map(|n| format!("\"{n}\""))
        .collect::<Vec<_>>()
        .join(", ")
}

/// What a file has: its group names and the groups of the arrangement it has selected, in order.
pub(super) fn describe_song(plan: &mut SongPlan, song: &Song) {
    plan.groups = group_names(song);
    if let Some(selected) = song.selected_arrangement() {
        plan.arrangement = song
            .arrangement_group_names(selected)
            .iter()
            .map(|n| shown_name(n))
            .collect();
        plan.arrangement_name = Some(selected.name.clone());
    }
}

impl AddSongs {
    /// A song that goes in as it is: its file's groups and the arrangement the file has selected (read only).
    async fn describe_as_is(&self, mut plan: SongPlan, reason: &str) -> SongPlan {
        if plan.action == SongAction::AsIs {
            if let Some(file) = plan
                .source
                .as_deref()
                .and_then(|s| s.strip_prefix(&format!("{SONGS_LIBRARY} / ")))
            {
                if let Some(song) = self.song_of(SONGS_LIBRARY, file).await {
                    describe_song(&mut plan, &song);
                    // AG-24 item 3b rule 2: `Full`, because the tracks data to design a Playback arrangement from cannot be had. The
                    // song's own file is never edited: the arrangement is chosen on the playlist row.
                    if song.arrangements.iter().any(|a| a.name == "Full") {
                        plan.arrangement_name = Some("Full".into());
                        if let Some(full) = song.arrangements.iter().find(|a| a.name == "Full") {
                            plan.arrangement = song
                                .arrangement_group_names(full)
                                .iter()
                                .map(|n| shown_name(n))
                                .collect();
                        }
                        plan.notes.push(format!(
                            "Gets the arrangement Full, because {reason}. Asking again once the tracks data is there switches it to a Playback arrangement. The song's own file is not edited."
                        ));
                    } else {
                        plan.notes.push(format!(
                            "{reason}, so there is no Playback arrangement to design, but the file has no Full arrangement either: it keeps the one it has selected ({}).",
                            plan.arrangement_name.clone().unwrap_or_else(|| "Master".into())
                        ));
                    }
                }
            }
        }
        plan
    }
}

/// When there is no file yet, don't promise that its slides match the cues. A lack of cues can already be reported.
fn follow_before_copy(wanted: &WantedSong) -> AutoPresenterVerdict {
    if wanted.custom.is_some() {
        // The person's own order is not the order Playback's cues follow.
        return AutoPresenterVerdict::new(&Readiness::ArrangementChanged, None);
    }
    let readiness = match &wanted.follow {
        _ if wanted.as_is || super::not_a_song(wanted.content_type_id) => Readiness::NotInPlayback,
        None => Readiness::LibraryNotReady,
        Some(song) if song.sections.is_empty() => Readiness::NoSections,
        Some(song) if song.cues.is_empty() => Readiness::CuesUnavailable {
            problem: CueProblem::NoCues,
            lines: None,
        },
        Some(_) => Readiness::CheckedAfterImport,
    };
    AutoPresenterVerdict::new(&readiness, None)
}

impl AddSongs {
    pub(super) fn follow_copy(&self, wanted: &WantedSong, copy: &Song) -> AutoPresenterVerdict {
        if wanted.custom.is_some() {
            return follow_before_copy(wanted);
        }
        let Some(input) = &wanted.follow else {
            return follow_before_copy(wanted);
        };
        let Ok(map) = SongMap::from_song(copy) else {
            return AutoPresenterVerdict::new(&Readiness::ArrangementChanged, None);
        };
        let (readiness, _) = assess_keyed(&map, input, &self.song_keys);
        AutoPresenterVerdict::knowing(&readiness, map.lines_per_slide(), wanted.lyric_cue_type_id)
    }

    /// Run the real copy builder in memory: its selected arrangement (including any blank Count Off) is what the follower will see.
    /// No generated names, dates or IDs escape this check; the preview still does not write or change any song.
    pub(super) fn preview_follow_copy(
        &self,
        wanted: &WantedSong,
        source: &[u8],
        licence: Option<u64>,
    ) -> AutoPresenterVerdict {
        if wanted.follow.is_none() || wanted.custom.is_some() {
            return follow_before_copy(wanted);
        }
        let mut id = 0u64;
        let copy = build_copy_cued(
            source,
            &CopyRequest {
                sections: &wanted.copy_sections(),
                key: wanted.key.as_deref(),
                arrangement_name: wanted.arrangement_name(),
                now: 0,
                metadata: None,
            },
            licence,
            wanted.copy_cued(),
            &mut || {
                id += 1;
                format!("00000000-0000-4000-8000-{id:012X}")
            },
        );
        let Ok(copy) = copy.and_then(|copy| Song::read(&copy.bytes)) else {
            return AutoPresenterVerdict::new(&Readiness::ArrangementChanged, None);
        };
        self.follow_copy(wanted, &copy)
    }
}

/// What the preview says when the copy's arrangement comes from Playback's lyric cues.
pub(crate) fn cue_arrangement_note(entries: usize, sections: usize) -> String {
    format!(
        "The copy's arrangement is built from Playback's lyric cues, not from the section names: {entries} entries, in the order the cues play them (Playback's own list has {sections} sections). A group the cues never use is left out."
    )
}

pub(crate) fn how_word(how: How) -> &'static str {
    match how {
        How::Full => "full",
        How::Only => "only",
        How::Identical => "identical",
        How::Guessed => "guessed",
        How::AddedCountOff => "added",
        How::Similar => "similar",
        How::Missing => "missing",
    }
}

/// A plain sentence for every match that is not the exact one.
fn confidence_line(m: &Mapped) -> Option<String> {
    let group = m.group_name.clone().unwrap_or_default();
    let shown = if group.is_empty() {
        "the blank group".to_string()
    } else {
        format!("\"{group}\"")
    };
    match m.how {
        How::Full => None,
        How::Only => Some(format!(
            "\"{}\": matched by name to {shown}, the only group with that name.",
            m.section
        )),
        How::Identical => Some(format!(
            "\"{}\": the song has several groups with that name and the same words; the one in turn ({shown}) is used.",
            m.section
        )),
        How::Guessed => m
            .guess
            .as_ref()
            .map(|g| g.words(&m.section, m.group_name.as_deref().unwrap_or_default())),
        How::AddedCountOff => Some(format!(
            "\"{}\": the song has no blank Count Off group, so the copy gets one (one blank slide) at its start.",
            m.section
        )),
        How::Similar => m.similar_words(),
        How::Missing => Some(format!("\"{}\": no group has that name.", m.section)),
    }
}

/// The preview's song-information lines for a copy made from `source` (`None`: the file is imported first, so it is not there to
/// read). The copy builder resolves the same way ([`crate::pro_file::metadata::resolve`]), so the lines are what the copy gets.
pub(super) fn metadata_lines(wanted: &WantedSong, source: Option<&[u8]>) -> Vec<String> {
    let existing = source.and_then(crate::pro_file::metadata::Existing::of_bytes);
    crate::pro_file::metadata::describe(existing.as_ref(), &wanted.metadata)
}

fn key_note(key: Option<&str>) -> Option<String> {
    let key = key.map(str::trim).filter(|k| !k.is_empty())?;
    Some(match parse_key(key) {
        Some(scale) => format!(
            "The key {} is saved in the copy. ProPresenter does not show it for these songs; StagePilot does.",
            scale.name()
        ),
        None => format!(
            "Playback's key \"{key}\" is not one StagePilot knows, so the song's own key stays."
        ),
    })
}

/// The identity of a plan: a hash of everything that decides what apply would do.
fn plan_id(plan: &Plan, sources: &BTreeMap<String, String>) -> String {
    let mut copy = plan.clone();
    copy.plan_id = String::new();
    copy.propresenter = None;
    copy.preflight = None;
    // Advice is not an add precondition. A changed follow verdict alone does not invalidate a confirmed preview.
    for song in &mut copy.songs {
        song.auto_presenter = AutoPresenterVerdict::new(&Readiness::SwitchOff, None);
    }
    let bytes = serde_json::to_vec(&copy).unwrap_or_default();
    let mut digest = Sha256::new();
    digest.update(&bytes);
    // The picks the person made are part of what was previewed: another pick is another plan.
    for (ref_id, file) in sources {
        digest.update(ref_id.as_bytes());
        digest.update([2]);
        digest.update(file.as_bytes());
        digest.update([3]);
    }
    // `source_file` is not part of the JSON but is part of what apply does.
    for song in &copy.songs {
        if let Some((library, file)) = &song.source_file {
            digest.update(library.as_bytes());
            digest.update([0]);
            digest.update(file.as_bytes());
            digest.update([1]);
        }
    }
    hex::encode(digest.finalize())[..32].to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_have_no_dots_or_slashes_and_are_at_most_eighty_letters() {
        assert_eq!(
            clean_name("Emptied (feat. Tyana Reynolds)"),
            "Emptied (feat Tyana Reynolds)"
        );
        assert_eq!(clean_name("  A/B \\ C   D.E  "), "AB C DE");
        assert_eq!(clean_name("tab\there\n"), "tabhere");
        let long = "x".repeat(200);
        assert_eq!(clean_name(&long).chars().count(), 80);
        assert_eq!(copy_file_name("Song", 1), "Song (1)");
        assert_eq!(copy_file_name("Song (feat. X)", 12), "Song (feat X) (12)");
        let cut = copy_file_name(&long, 3);
        assert_eq!(cut.chars().count(), 80);
        assert!(cut.ends_with(" (3)"));
        assert_eq!(copy_file_name(&"y".repeat(78), 10).chars().count(), 80);
    }

    #[test]
    fn a_number_below_the_highest_known_is_never_given_again_and_a_copy_of_a_copy_starts_from_the_song(
    ) {
        let mut taken: BTreeSet<String> = ["song (1)", "song (3)"]
            .iter()
            .map(|s| (*s).to_string())
            .collect();
        assert_eq!(claim_copy_name("Song", &mut taken), "Song (4)");
        // only the latest copy is still known: (1) and (2) can be in ProPresenter's memory
        let mut latest: BTreeSet<String> =
            ["song (2)".to_string(), "song two (9)".to_string()].into();
        assert_eq!(claim_copy_name("Song", &mut latest), "Song (3)");
        assert_eq!(claim_copy_name("Other", &mut latest), "Other (1)");
        assert_eq!(claim_copy_name("SONG", &mut taken), "SONG (5)");
        assert_eq!(strip_copy_suffix("Song (3)"), "Song");
        assert_eq!(strip_copy_suffix("Song (live)"), "Song (live)");
        assert_eq!(strip_copy_suffix("Song (feat X) (12)"), "Song (feat X)");
        assert_eq!(strip_copy_suffix("Song"), "Song");
        assert_eq!(strip_copy_suffix("Song ()"), "Song ()");
    }

    fn header(name: &str) -> Value {
        serde_json::json!({"id": {"uuid": "", "name": name, "index": 0}, "type": "header"})
    }

    fn song(name: &str) -> Value {
        serde_json::json!({"id": {"uuid": "U", "name": name, "index": 0}, "type": "presentation"})
    }

    #[test]
    fn a_header_place_is_the_end_of_that_headers_section() {
        let items = vec![
            header("Welcome"),
            song("a"),
            header("Worship"),
            song("b"),
            song("c"),
            header("Message"),
            song("d"),
        ];
        assert_eq!(insert_position(&items, &Place::End), Ok(7));
        assert_eq!(
            insert_position(&items, &Place::AfterHeader("Worship".into())),
            Ok(5)
        );
        assert_eq!(
            insert_position(&items, &Place::AfterHeader(" message ".into())),
            Ok(7)
        );
        assert_eq!(
            insert_position(&items, &Place::AfterHeader("Welcome".into())),
            Ok(2)
        );
        assert!(insert_position(&items, &Place::AfterHeader("Nope".into()))
            .unwrap_err()
            .contains("no header named \"Nope\""));
        let twice = vec![header("A"), header("A")];
        assert!(insert_position(&twice, &Place::AfterHeader("a".into()))
            .unwrap_err()
            .contains("More than one"));
        assert_eq!(insert_position(&[], &Place::End), Ok(0));
        // A song named like a header is not a header.
        assert!(
            insert_position(&[song("Worship")], &Place::AfterHeader("Worship".into())).is_err()
        );
    }

    #[test]
    fn the_key_note_says_what_happens_to_the_key() {
        assert!(key_note(Some("Eb"))
            .unwrap()
            .contains("The key Eb is saved"));
        assert!(key_note(Some("Am")).unwrap().contains("Am"));
        assert!(key_note(Some("H"))
            .unwrap()
            .contains("not one StagePilot knows"));
        assert_eq!(key_note(Some(" ")), None);
        assert_eq!(key_note(None), None);
    }
}
