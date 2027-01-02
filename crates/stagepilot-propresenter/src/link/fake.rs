//! [`FakeHost`]: a ProPresenter computer in memory, for tests. It follows the same rules as the real hosts (names, the Playback-only
//! create-only writes, the size limit, `Songs` that only an import adds to), keeps a log of what was asked and can be told to fail
//! the next call or to refuse imports. Nothing here touches a disk or the network.

use super::paths::{
    ensure_name, import_name, library_name, lines_per_slide, playlist_name, screen_name,
    sha256_hex, song_file_name, song_number, song_title,
};
use super::protobuf::multitracks_id;
use super::screen::AuthorizePanel;
use super::{
    HostInfo, ImportRequest, IndexEntry, LibraryFile, LinkError, ProPresenterHost, ScreenAdd,
    ScreenMove, ScreenRow, ScreenSelect, SelectOutcome, MAX_FILE_BYTES, PLAYBACK_LIBRARY,
    SONGS_LIBRARY,
};
use async_trait::async_trait;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::io::Cursor;
use std::sync::Mutex;

/// One playlist row step on screen as the fake was asked for it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RowStep {
    Move(ScreenMove),
    Remove(ScreenRow),
    Arrange(ScreenRow, String),
}

type RowEffect =
    std::sync::Arc<dyn Fn(&RowStep) -> Result<Option<String>, LinkError> + Send + Sync>;

#[derive(Default)]
struct State {
    /// Every playlist row step as asked, what every one answers (`None`: it works) and what it does in the world of the test.
    row_steps: Vec<RowStep>,
    row_error: Option<LinkError>,
    row_effect: Option<RowEffect>,
    /// The seconds the person at the computer has been idle (`None`: cannot be told) and where the pointer is, one answer per ask
    /// (the last one stays).
    idle: Option<u64>,
    pointers: std::collections::VecDeque<Option<(i64, i64)>>,
    own_input: Option<super::OwnInput>,
    /// Every add by title: the request and whether keys were allowed. When the Add to list has no readable titles
    /// (`no_titles`), only an add with keys allowed works.
    title_adds: Vec<(ScreenAdd, bool)>,
    no_titles: bool,
    libraries: BTreeMap<String, BTreeMap<String, Vec<u8>>>,
    calls: Vec<String>,
    fail_next: Option<LinkError>,
    can_import: bool,
    blocker: Option<String>,
    /// What an import writes: the bytes of the new file (default: a few bytes).
    import_bytes: Vec<u8>,
    import_by_id: BTreeMap<String, Vec<u8>>,
    /// What the import of a song with that many lines per slide writes.
    import_versions: BTreeMap<(String, u8), Vec<u8>>,
    imports: Vec<(String, String, Option<String>)>,
    /// The operating system the host says it has (`macOS` unless a test says another).
    os: Option<String>,
    /// Every import as it was asked (with the title and the lines per slide).
    import_requests: Vec<ImportRequest>,
    /// Every add to a playlist on screen as it was asked, and what it answers (`None`: it works).
    screen_adds: Vec<ScreenAdd>,
    screen_add_error: Option<LinkError>,
    /// What a screen add does in the world of the test (the fake API's playlist), when a test says.
    #[allow(clippy::type_complexity)]
    screen_add_effect:
        Option<std::sync::Arc<dyn Fn(&ScreenAdd) -> Result<(), LinkError> + Send + Sync>>,
    /// What every screen add answers besides success: why the song was not moved (`None`: nothing).
    screen_add_why: Option<String>,
    /// Every move of a song that is already in the playlist, as asked, what it answers and what it does in the world of the test.
    screen_moves: Vec<ScreenAdd>,
    screen_move_error: Option<LinkError>,
    #[allow(clippy::type_complexity)]
    screen_move_effect:
        Option<std::sync::Arc<dyn Fn(&ScreenAdd) -> Result<(), LinkError> + Send + Sync>>,
    /// Every selection of a playlist row on screen as it was asked; what it answers; how many of the next clicks do not take (the row
    /// stays unselected); and the row that is selected now.
    item_selects: Vec<ScreenSelect>,
    select_item_error: Option<LinkError>,
    select_item_misses: u32,
    /// What a selection does in the world of the test (BUILD-22D: e.g. something goes live), when a test says.
    #[allow(clippy::type_complexity)]
    select_item_effect: Option<std::sync::Arc<dyn Fn(&ScreenSelect) + Send + Sync>>,
    focused: Option<ScreenSelect>,
    /// ProPresenter's authorize panel as it is on screen (`None`: this computer cannot tell), how often Retry was pressed, and what a
    /// press does in the world of the test.
    authorize_panel: Option<AuthorizePanel>,
    authorize_presses: usize,
    #[allow(clippy::type_complexity)]
    authorize_effect: Option<std::sync::Arc<dyn Fn(usize) + Send + Sync>>,
    selected: Vec<String>,
    select_tries: bool,
    select_detail: Option<String>,
    /// Every import fails with this (until it is cleared), the way a locked screen or a missing permission would.
    import_error: Option<LinkError>,
    locked: Option<bool>,
    /// The screen locks (`screen_locked` answers `Some(true)`) once this many imports were made: the display sleeping in the middle of a job.
    lock_after_imports: Option<usize>,
}

/// A ProPresenter computer in memory.
pub struct FakeHost {
    state: Mutex<State>,
}

impl Default for FakeHost {
    fn default() -> Self {
        Self::new()
    }
}

impl FakeHost {
    /// A folder with the library `Songs` and nothing else; imports are possible.
    pub fn new() -> Self {
        let mut state = State {
            can_import: true,
            idle: Some(3600),
            pointers: vec![Some((200, 200))].into(),
            own_input: None,
            authorize_panel: Some(AuthorizePanel::None),
            import_bytes: b"imported".to_vec(),
            select_tries: true,
            select_detail: None,
            ..State::default()
        };
        state
            .libraries
            .insert(SONGS_LIBRARY.to_string(), BTreeMap::new());
        Self {
            state: Mutex::new(state),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Adds a library (a folder), as ProPresenter itself would have made it.
    #[must_use]
    pub fn with_library(self, name: &str) -> Self {
        self.lock().libraries.entry(name.to_string()).or_default();
        self
    }

    /// Adds a file to a library, as ProPresenter itself would have (no rule applies). A song of the Playback library gets the uuid the
    /// fake API lists it with ([`super::api::fake::entry_uuid`]), as ProPresenter knows a file by the uuid that is in it.
    #[must_use]
    pub fn with_file(self, library: &str, file: &str, bytes: &[u8]) -> Self {
        let own = (library == PLAYBACK_LIBRARY)
            .then(|| {
                let uuid = super::api::fake::entry_uuid(library, file);
                crate::pro_file::with_presentation_uuid(bytes, &uuid)
            })
            .flatten();
        self.lock()
            .libraries
            .entry(library.to_string())
            .or_default()
            .insert(file.to_string(), own.unwrap_or_else(|| bytes.to_vec()));
        self
    }

    /// Puts a file into a library or takes it away (`None`) while everything runs, as a person does in Finder.
    pub fn change_file(&self, library: &str, file: &str, bytes: Option<Vec<u8>>) {
        let mut s = self.lock();
        let folder = s.libraries.entry(library.to_string()).or_default();
        match bytes {
            Some(bytes) => folder.insert(file.to_string(), bytes),
            None => folder.remove(file),
        };
    }

    /// Whether a song can be imported from here, and why not.
    pub fn set_import(&self, can: bool, blocker: Option<&str>) {
        let mut s = self.lock();
        s.can_import = can;
        s.blocker = blocker.map(str::to_string);
    }

    /// What the next imports write into `Songs`.
    pub fn set_import_bytes(&self, bytes: &[u8]) {
        self.lock().import_bytes = bytes.to_vec();
    }

    /// What the import of ONE song number writes (a made-up `.pro` that carries that number); other numbers still write
    /// [`Self::set_import_bytes`].
    pub fn set_import_song(&self, multitracks_id: u64, bytes: &[u8]) {
        self.lock()
            .import_by_id
            .insert(multitracks_id.to_string(), bytes.to_vec());
    }

    /// What the import of a song with `lines` per slide writes. Once one is given, the song has no version with other lines: the dialog
    /// refuses them, as the real one does.
    pub fn set_import_version(&self, multitracks_id: u64, lines: u8, bytes: &[u8]) {
        self.lock()
            .import_versions
            .insert((multitracks_id.to_string(), lines), bytes.to_vec());
    }

    /// Every import fails with this error from now on (`None` clears it); the call is still logged.
    pub fn fail_imports(&self, error: Option<LinkError>) {
        self.lock().import_error = error;
    }

    /// The operating system the host says it has in `info` (`Windows`: no screen step of any kind is tried).
    pub fn set_os(&self, os: &str) {
        self.lock().os = Some(os.to_string());
    }

    /// The seconds since the person last used the keyboard or the mouse (`None`: cannot be told). The default is an hour.
    pub fn set_idle(&self, idle: Option<u64>) {
        self.lock().idle = idle;
    }

    /// The pointer answers, one per ask; the last one stays (`None`: cannot be told).
    pub fn set_pointer(&self, answers: Vec<Option<(i64, i64)>>) {
        self.lock().pointers = answers.into();
    }

    /// The Add to list has no readable titles: only an add that may use the arrow keys works.
    pub fn set_add_to_without_titles(&self, none: bool) {
        self.lock().no_titles = none;
    }

    /// Every add by title, as asked, with whether the arrow keys were allowed for it.
    pub fn title_adds(&self) -> Vec<(ScreenAdd, bool)> {
        self.lock().title_adds.clone()
    }

    /// The playlist row steps (move, remove, arrangement) as asked.
    pub fn row_steps(&self) -> Vec<RowStep> {
        self.lock().row_steps.clone()
    }

    /// Every row step fails with this (`None` clears it).
    pub fn fail_row_steps(&self, error: Option<LinkError>) {
        self.lock().row_error = error;
    }

    /// What every row step does to the test's world (the fake API's playlist), and what it answers.
    pub fn on_row_step(
        &self,
        effect: impl Fn(&RowStep) -> Result<Option<String>, LinkError> + Send + Sync + 'static,
    ) {
        self.lock().row_effect = Some(std::sync::Arc::new(effect));
    }

    /// What `screen_locked` answers (`None`: the host cannot tell).
    pub fn set_locked(&self, locked: Option<bool>) {
        self.lock().locked = locked;
    }

    /// The screen locks once this many imports were made.
    pub fn lock_after_imports(&self, imports: usize) {
        self.lock().lock_after_imports = Some(imports);
    }

    /// The next call (whatever it is) fails with this error.
    pub fn fail_next(&self, error: LinkError) {
        self.lock().fail_next = Some(error);
    }

    /// The reason `select_library` gives when it did not try (None: it gives none).
    pub fn set_select_detail(&self, detail: Option<&str>) {
        self.lock().select_detail = detail.map(str::to_string);
    }

    /// Whether `select_library` reports that it tried.
    pub fn set_select_tries(&self, tries: bool) {
        self.lock().select_tries = tries;
    }

    /// Every call made, as `name(args)`.
    pub fn calls(&self) -> Vec<String> {
        self.lock().calls.clone()
    }

    /// The imports asked for: (song number, name, playlist).
    pub fn imports(&self) -> Vec<(String, String, Option<String>)> {
        self.lock().imports.clone()
    }

    /// The imports as they were asked, with the title and the lines per slide.
    pub fn import_requests(&self) -> Vec<ImportRequest> {
        self.lock().import_requests.clone()
    }

    /// The adds to a playlist on screen, as they were asked.
    pub fn screen_adds(&self) -> Vec<ScreenAdd> {
        self.lock().screen_adds.clone()
    }

    /// Every add to a playlist on screen fails with this (`None` clears it).
    pub fn fail_screen_adds(&self, error: Option<LinkError>) {
        self.lock().screen_add_error = error;
    }

    /// What an add to a playlist on screen does to the test's world (the fake API's playlist). Without it nothing happens.
    pub fn on_screen_add(
        &self,
        effect: impl Fn(&ScreenAdd) -> Result<(), LinkError> + Send + Sync + 'static,
    ) {
        self.lock().screen_add_effect = Some(std::sync::Arc::new(effect));
    }

    /// Every screen add answers that the song was added but not moved, for this reason (`None` clears it).
    pub fn say_screen_adds_not_moved(&self, why: Option<&str>) {
        self.lock().screen_add_why = why.map(str::to_string);
    }

    /// The moves of a song already in a playlist, as they were asked.
    pub fn screen_moves(&self) -> Vec<ScreenAdd> {
        self.lock().screen_moves.clone()
    }

    /// Every move on screen fails with this (`None` clears it).
    pub fn fail_screen_moves(&self, error: Option<LinkError>) {
        self.lock().screen_move_error = error;
    }

    /// What a move on screen does to the test's world. Without it nothing happens.
    pub fn on_screen_move(
        &self,
        effect: impl Fn(&ScreenAdd) -> Result<(), LinkError> + Send + Sync + 'static,
    ) {
        self.lock().screen_move_effect = Some(std::sync::Arc::new(effect));
    }

    /// The playlist rows that were selected on screen, as they were asked.
    pub fn item_selects(&self) -> Vec<ScreenSelect> {
        self.lock().item_selects.clone()
    }

    /// Every selection of a playlist row fails with this (`None` clears it).
    pub fn fail_item_selects(&self, error: Option<LinkError>) {
        self.lock().select_item_error = error;
    }

    /// The next `times` clicks on a playlist row are made but do not take: the row is not selected afterwards.
    pub fn miss_item_selects(&self, times: u32) {
        self.lock().select_item_misses = times;
    }

    /// What every selection of a playlist row does in the world of the test, after it was made.
    pub fn on_item_select(&self, effect: impl Fn(&ScreenSelect) + Send + Sync + 'static) {
        self.lock().select_item_effect = Some(std::sync::Arc::new(effect));
    }

    /// ProPresenter's "Unable to authorize ..." panel as it is on screen now (`None`: this computer cannot tell).
    pub fn set_authorize_panel(&self, panel: Option<AuthorizePanel>) {
        self.lock().authorize_panel = panel;
    }

    /// How often its Retry was pressed.
    pub fn authorize_presses(&self) -> usize {
        self.lock().authorize_presses
    }

    /// What a press of Retry does in the world of the test (it is given the number of the press, from 1), after it was made.
    pub fn on_authorize_retry(&self, effect: impl Fn(usize) + Send + Sync + 'static) {
        self.lock().authorize_effect = Some(std::sync::Arc::new(effect));
    }

    /// The playlist row that is selected on screen now (what ProPresenter's `/v1/playlist/focused` says).
    pub fn focused_row(&self) -> Option<ScreenSelect> {
        self.lock().focused.clone()
    }

    /// A person (or a test) selects a row by hand.
    pub fn focus_row(&self, row: Option<ScreenSelect>) {
        self.lock().focused = row;
    }

    /// The libraries `select_library` was asked for.
    pub fn selected(&self) -> Vec<String> {
        self.lock().selected.clone()
    }

    /// A file's bytes, for a test to look at.
    pub fn file(&self, library: &str, file: &str) -> Option<Vec<u8>> {
        self.lock().libraries.get(library)?.get(file).cloned()
    }

    /// The names of the libraries (folders), without a call being counted.
    pub fn library_names(&self) -> Vec<String> {
        self.lock().libraries.keys().cloned().collect()
    }

    /// The files of a library with their bytes, without a call being counted (what ProPresenter itself would see on disk).
    pub fn files_of(&self, library: &str) -> Vec<(String, Vec<u8>)> {
        self.lock()
            .libraries
            .get(library)
            .map(|l| l.iter().map(|(n, b)| (n.clone(), b.clone())).collect())
            .unwrap_or_default()
    }

    /// One playlist row step: logged, checked like the real host checks it, answered by the error that was set or by the effect.
    fn row_step(
        &self,
        call: String,
        checked: Result<(), LinkError>,
        step: RowStep,
    ) -> Result<Option<String>, LinkError> {
        let mut s = self.begin(call)?;
        checked?;
        if let Some(error) = s.row_error.clone() {
            return Err(error);
        }
        if !s.can_import {
            return Err(LinkError::CannotImport(s.blocker.clone().unwrap_or_else(
                || "StagePilot may not control ProPresenter on screen.".into(),
            )));
        }
        s.row_steps.push(step.clone());
        let effect = s.row_effect.clone();
        drop(s);
        match effect {
            Some(effect) => effect(&step),
            None => Ok(None),
        }
    }

    fn begin(&self, call: String) -> Result<std::sync::MutexGuard<'_, State>, LinkError> {
        let mut s = self.lock();
        // As on a Mac: a step on the screen counts as use of the computer.
        let on_screen = ["select_", "playlist_", "row_"]
            .iter()
            .any(|step| call.starts_with(step));
        if on_screen && s.idle.is_some() {
            s.idle = Some(0);
        }
        s.calls.push(call);
        match s.fail_next.take() {
            Some(error) => Err(error),
            None => Ok(s),
        }
    }
}

#[async_trait]
impl ProPresenterHost for FakeHost {
    async fn info(&self) -> Result<HostInfo, LinkError> {
        let s = self.begin("info()".into())?;
        Ok(HostInfo {
            folder_access: None,
            version: crate::helper_assets::BUNDLED_HELPER_VERSION.to_string(),
            propresenter_version: Some("19.0.1".to_string()),
            os: s.os.clone().unwrap_or_else(|| "macOS".to_string()),
            data_folder: "/fake/ProPresenter".to_string(),
            data_folder_exists: true,
            libraries: s.libraries.keys().cloned().collect(),
            can_import: s.can_import,
            import_blocker: if s.can_import {
                None
            } else {
                s.blocker.clone()
            },
        })
    }

    async fn list_library(&self, name: &str) -> Result<Vec<LibraryFile>, LinkError> {
        let s = self.begin(format!("list_library({name})"))?;
        let library = s.libraries.get(library_name(name)?).ok_or_else(|| {
            LinkError::NotFound("That library is not in ProPresenter's folder.".into())
        })?;
        Ok(library
            .iter()
            .filter(|(file, _)| file.ends_with(".pro") && !file.starts_with('.'))
            .map(|(file, bytes)| LibraryFile {
                name: file.clone(),
                size: bytes.len() as u64,
                mtime: 1_700_000_000,
            })
            .collect())
    }

    async fn read_file(&self, library: &str, file: &str) -> Result<Vec<u8>, LinkError> {
        let s = self.begin(format!("read_file({library},{file})"))?;
        let (library, file) = (library_name(library)?, song_file_name(file)?);
        let bytes = s
            .libraries
            .get(library)
            .and_then(|l| l.get(file))
            .ok_or_else(|| LinkError::NotFound("That file is not in the library.".into()))?;
        if bytes.len() > MAX_FILE_BYTES {
            return Err(LinkError::TooLarge);
        }
        Ok(bytes.clone())
    }

    async fn ensure_library(&self, name: &str) -> Result<bool, LinkError> {
        let mut s = self.begin(format!("ensure_library({name})"))?;
        let name = ensure_name(name)?;
        if s.libraries.contains_key(name) {
            return Ok(false);
        }
        s.libraries.insert(name.to_string(), BTreeMap::new());
        Ok(true)
    }

    async fn create_file(
        &self,
        library: &str,
        file: &str,
        bytes: &[u8],
        sha256: &str,
    ) -> Result<(), LinkError> {
        let mut s = self.begin(format!("create_file({library},{file})"))?;
        if library != PLAYBACK_LIBRARY {
            return Err(LinkError::NotAllowed(format!(
                "Files can only be added to the library named {PLAYBACK_LIBRARY}."
            )));
        }
        let file = song_file_name(file)?;
        let sha256 = sha256_hex(sha256)?;
        if bytes.len() > MAX_FILE_BYTES {
            return Err(LinkError::TooLarge);
        }
        let folder = s.libraries.get_mut(PLAYBACK_LIBRARY).ok_or_else(|| {
            LinkError::NotFound(format!(
                "The {PLAYBACK_LIBRARY} library does not exist yet."
            ))
        })?;
        if folder.contains_key(file) {
            return Err(LinkError::AlreadyExists(
                "A file with that name is already in the library. Files are never replaced.".into(),
            ));
        }
        if hex::encode(Sha256::digest(bytes)) != sha256 {
            return Err(LinkError::HashMismatch);
        }
        folder.insert(file.to_string(), bytes.to_vec());
        Ok(())
    }

    async fn song_index(&self) -> Result<Vec<IndexEntry>, LinkError> {
        let s = self.begin("song_index()".into())?;
        Ok(s.libraries
            .iter()
            .flat_map(|(library, files)| {
                files
                    .iter()
                    .filter(|(file, _)| file.ends_with(".pro"))
                    .map(move |(file, bytes)| IndexEntry {
                        library: library.clone(),
                        file: file.clone(),
                        multitracks_id: multitracks_id(Cursor::new(bytes), bytes.len() as u64),
                    })
            })
            .collect())
    }

    async fn search_import(
        &self,
        multitracks_id: &str,
        name: &str,
        playlist: Option<String>,
    ) -> Result<String, LinkError> {
        self.import_song(&ImportRequest {
            multitracks_id: multitracks_id.to_string(),
            name: name.to_string(),
            playlist,
            title: None,
            lines_per_slide: None,
        })
        .await
    }

    async fn import_song(&self, request: &ImportRequest) -> Result<String, LinkError> {
        let (multitracks_id, name, playlist) = (
            request.multitracks_id.as_str(),
            request.name.as_str(),
            request.playlist.clone(),
        );
        let mut s = self.begin(format!("search_import({multitracks_id},{name})"))?;
        if let Some(title) = &request.title {
            song_title(title)?;
        }
        if let Some(lines) = request.lines_per_slide {
            lines_per_slide(lines)?;
        }
        s.import_requests.push(request.clone());
        let id = song_number(multitracks_id)?.to_string();
        let name = import_name(name)?;
        if let Some(playlist) = &playlist {
            playlist_name(playlist)?;
        }
        if let Some(error) = s.import_error.clone() {
            return Err(error);
        }
        if !s.can_import {
            return Err(LinkError::CannotImport(s.blocker.clone().unwrap_or_else(
                || "A song cannot be imported from this computer.".into(),
            )));
        }
        let file = format!("{name}.pro");
        let version = request.lines_per_slide.map(|lines| (id.clone(), lines));
        let version = version.filter(|_| s.import_versions.keys().any(|(song, _)| *song == id));
        if let Some((_, lines)) = version
            .as_ref()
            .filter(|v| !s.import_versions.contains_key(*v))
        {
            return Err(LinkError::Screen {
                step: "Import song".into(),
                message: format!(
                    "The Lines Per Slide could not be set to {lines}. Nothing was imported."
                ),
            });
        }
        let bytes = version
            .and_then(|v| s.import_versions.get(&v))
            .or_else(|| s.import_by_id.get(&id))
            .cloned()
            .unwrap_or_else(|| s.import_bytes.clone());
        let songs = s.libraries.entry(SONGS_LIBRARY.to_string()).or_default();
        if songs.contains_key(&file) {
            return Err(LinkError::AlreadyExists(
                "A song with that name is already in the Songs library.".into(),
            ));
        }
        songs.insert(file.clone(), bytes);
        s.imports.push((id, name, playlist));
        if s.lock_after_imports.is_some_and(|n| s.imports.len() >= n) {
            s.locked = Some(true);
        }
        Ok(file)
    }

    async fn playlist_add_by_screen(
        &self,
        request: &ScreenAdd,
    ) -> Result<Option<String>, LinkError> {
        let mut s = self.begin(format!(
            "playlist_add_by_screen({},{},{})",
            request.library, request.item, request.playlist
        ))?;
        library_name(&request.library)?;
        screen_name(&request.item)?;
        screen_name(&request.playlist)?;
        if let Some(error) = s.screen_add_error.clone() {
            return Err(error);
        }
        if !s.can_import {
            return Err(LinkError::CannotImport(s.blocker.clone().unwrap_or_else(
                || "StagePilot may not control ProPresenter on screen.".into(),
            )));
        }
        s.screen_adds.push(request.clone());
        let effect = s.screen_add_effect.clone();
        let why = s.screen_add_why.clone();
        drop(s);
        match effect {
            Some(effect) => effect(request).map(|()| why),
            None => Ok(why),
        }
    }

    async fn playlist_move_by_screen(
        &self,
        request: &ScreenAdd,
    ) -> Result<Option<String>, LinkError> {
        let mut s = self.begin(format!(
            "playlist_move_by_screen({},{},{})",
            request.library, request.item, request.playlist
        ))?;
        library_name(&request.library)?;
        screen_name(&request.item)?;
        screen_name(&request.playlist)?;
        if let Some(error) = s.screen_move_error.clone() {
            return Err(error);
        }
        if !s.can_import {
            return Err(LinkError::CannotImport(s.blocker.clone().unwrap_or_else(
                || "StagePilot may not control ProPresenter on screen.".into(),
            )));
        }
        s.screen_moves.push(request.clone());
        let effect = s.screen_move_effect.clone();
        drop(s);
        match effect {
            Some(effect) => effect(request).map(|()| None),
            None => Ok(None),
        }
    }

    async fn screen_locked(&self) -> Option<bool> {
        self.lock().locked
    }

    async fn playlist_add_by_screen_titles(
        &self,
        request: &ScreenAdd,
        keys_allowed: bool,
    ) -> Result<Option<String>, LinkError> {
        {
            let mut s = self.begin(format!(
                "playlist_add_by_screen_titles({},{},{},{keys_allowed})",
                request.library, request.item, request.playlist
            ))?;
            s.title_adds.push((request.clone(), keys_allowed));
            if s.no_titles && !keys_allowed {
                return Err(LinkError::CannotImport(
                    super::screen::NO_TITLES_NEEDS_KEYS.into(),
                ));
            }
        }
        self.playlist_add_by_screen(request).await
    }

    async fn playlist_row_move_by_screen(
        &self,
        request: &ScreenMove,
    ) -> Result<Option<String>, LinkError> {
        self.row_step(
            format!(
                "playlist_row_move_by_screen({},{},{})",
                request.row.playlist, request.row.position, request.target
            ),
            request.check(),
            RowStep::Move(request.clone()),
        )
    }

    async fn playlist_row_remove_by_screen(&self, request: &ScreenRow) -> Result<(), LinkError> {
        self.row_step(
            format!(
                "playlist_row_remove_by_screen({},{})",
                request.playlist, request.position
            ),
            request.check(),
            RowStep::Remove(request.clone()),
        )
        .map(|_| ())
    }

    async fn playlist_row_arrangement_by_screen(
        &self,
        request: &ScreenRow,
        arrangement: &str,
    ) -> Result<(), LinkError> {
        self.row_step(
            format!(
                "playlist_row_arrangement_by_screen({},{},{arrangement})",
                request.playlist, request.position
            ),
            request.check(),
            RowStep::Arrange(request.clone(), arrangement.to_string()),
        )
        .map(|_| ())
    }

    async fn row_steps_available(&self) -> Result<(), String> {
        let s = self.lock();
        if s.can_import && s.os.as_deref().is_none_or(|os| os == "macOS") {
            Ok(())
        } else {
            Err(s
                .blocker
                .clone()
                .unwrap_or_else(|| super::screen::NO_ROW_STEPS.to_string()))
        }
    }

    async fn input_idle_seconds(&self) -> Option<u64> {
        self.lock().idle
    }

    fn own_input(&self) -> Option<super::OwnInput> {
        self.lock().own_input
    }

    fn note_own_input(&self, step: super::OwnInput) {
        self.lock().own_input = Some(step);
    }

    async fn pointer_position(&self) -> Option<(i64, i64)> {
        let mut s = self.lock();
        if s.pointers.len() > 1 {
            s.pointers.pop_front().flatten()
        } else {
            s.pointers.front().copied().flatten()
        }
    }

    async fn select_item_by_screen(&self, request: &ScreenSelect) -> Result<(), LinkError> {
        let mut s = self.begin(format!(
            "select_item_by_screen({},{})",
            request.playlist, request.item
        ))?;
        screen_name(&request.item)?;
        screen_name(&request.playlist)?;
        if let Some(error) = s.select_item_error.clone() {
            return Err(error);
        }
        if !s.can_import {
            return Err(LinkError::CannotImport(s.blocker.clone().unwrap_or_else(
                || "StagePilot may not control ProPresenter on screen.".into(),
            )));
        }
        s.item_selects.push(request.clone());
        if s.select_item_misses > 0 {
            s.select_item_misses -= 1;
        } else {
            s.focused = Some(request.clone());
        }
        let effect = s.select_item_effect.clone();
        drop(s);
        if let Some(effect) = effect {
            effect(request);
        }
        Ok(())
    }

    async fn authorize_panel(&self) -> Result<AuthorizePanel, LinkError> {
        self.lock()
            .authorize_panel
            .ok_or_else(|| LinkError::CannotImport(super::screen::NO_AUTHORIZE_PANEL.into()))
    }

    async fn press_authorize_retry(&self) -> Result<AuthorizePanel, LinkError> {
        let seen = self.authorize_panel().await?;
        if seen != AuthorizePanel::Retry {
            return Ok(seen);
        }
        let mut s = self.begin("press_authorize_retry()".into())?;
        s.authorize_presses += 1;
        let (presses, effect) = (s.authorize_presses, s.authorize_effect.clone());
        drop(s);
        if let Some(effect) = effect {
            effect(presses);
        }
        Ok(AuthorizePanel::Retry)
    }

    async fn select_library(&self, name: &str) -> Result<SelectOutcome, LinkError> {
        let mut s = self.begin(format!("select_library({name})"))?;
        library_name(name)?;
        s.selected.push(name.to_string());
        // As on a Mac: the click that selects the library leaves the pointer on its row.
        if s.select_tries && s.pointers.len() == 1 && s.pointers[0].is_some() {
            s.pointers[0] = Some((60, 400));
        }
        Ok(SelectOutcome {
            tried: s.select_tries,
            detail: s.select_detail.clone().filter(|_| !s.select_tries),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hash(bytes: &[u8]) -> String {
        hex::encode(Sha256::digest(bytes))
    }

    #[tokio::test]
    async fn the_fake_keeps_the_rules_of_the_real_hosts() {
        let host = FakeHost::new();
        assert!(host.ensure_library("Playback").await.unwrap());
        assert!(!host.ensure_library("Playback").await.unwrap());
        assert!(host.ensure_library("Songs").await.is_err());
        host.create_file("Playback", "A (1).pro", b"abc", &hash(b"abc"))
            .await
            .unwrap();
        assert!(matches!(
            host.create_file("Playback", "A (1).pro", b"abc", &hash(b"abc"))
                .await,
            Err(LinkError::AlreadyExists(_))
        ));
        assert_eq!(
            host.create_file("Playback", "B.pro", b"abc", &hash(b"abd"))
                .await,
            Err(LinkError::HashMismatch)
        );
        assert!(matches!(
            host.create_file("Songs", "B.pro", b"abc", &hash(b"abc"))
                .await,
            Err(LinkError::NotAllowed(_))
        ));
        assert_eq!(
            host.read_file("Playback", "A (1).pro").await.unwrap(),
            b"abc"
        );
        let listed = host.list_library("Playback").await.unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(host.song_index().await.unwrap()[0].multitracks_id, None);
    }

    #[tokio::test]
    async fn an_import_adds_to_songs_only_and_can_be_refused() {
        let host = FakeHost::new();
        assert_eq!(
            host.search_import("123", "New Song", Some("Sunday".into()))
                .await
                .unwrap(),
            "New Song.pro"
        );
        assert_eq!(
            host.imports(),
            [("123".into(), "New Song".into(), Some("Sunday".into()))]
        );
        assert!(matches!(
            host.search_import("123", "New Song", None).await,
            Err(LinkError::AlreadyExists(_))
        ));
        host.set_import(false, Some("Allow it."));
        assert_eq!(
            host.search_import("124", "Other", None).await,
            Err(LinkError::CannotImport("Allow it.".into()))
        );
        host.fail_next(LinkError::NoAnswer);
        assert_eq!(host.info().await, Err(LinkError::NoAnswer));
        assert!(host.info().await.is_ok(), "only the next call fails");
        assert!(host.calls().len() >= 5);
    }
}
