//! Setting a song's Lyrics Bus template in Playback during the import (BUILD-21C).
//!
//! A song that is "not available" for Auto-Presenter because it has no lyric cues is, for one kind of song, a song StagePilot can fix: its
//! Lyrics Bus is `User Cues`, it is a MultiTracks song and the file's lines per slide match one of Playback's three templates. Playback then
//! offers the ProPresenter templates (when MultiTracks has made them), and picking one on Playback's own screen makes Playback create the
//! cue events itself. StagePilot never writes Playback: the Library Link on the Playback computer drives that screen (see
//! `docs/playback-api.md`). Here is only what the import does around it:
//!
//! * the **plan** says which songs could be fixed (`auto_presenter.fix`) and what the fix is (always told before it happens);
//! * the **apply** job runs a `template` step for those songs, only when the person switched it on (`allow_template_change`), before the
//!   song's copy is made, then makes the copy from the cues that are there now;
//! * **every** result that is not a success leaves the song imported as before, with the words of its verdict.

use super::{AddSongs, SongAction, SongPlan, WantedSong};
use crate::follow::prepare::{template_name, AutoPresenterVerdict, FIX_SET_TEMPLATE};
use async_trait::async_trait;
use serde::Serialize;
use ts_rs::TS;

/// Playback's Lyrics Bus choice that means "no template": the only one the fix is offered for.
pub const USER_CUES: i64 = -1;

/// What the setter answers for one song.
#[derive(Debug, Clone)]
pub enum TemplateOutcome {
    /// The template is set and the cues are in the Library Link data: `wanted` is the song as read again, with its cues.
    Set { cues: u32, wanted: Box<WantedSong> },
    /// Playback offers no ProPresenter template for the song: nothing was changed.
    NotOffered,
    /// Nothing was touched, and why (Playback is playing, the Mac is busy, the helper is too old...).
    Refused(String),
    /// The screen was used and it did not finish, and why. The screen was put back.
    Failed(String),
}

/// Sets a song's Lyrics Bus template. The product's is in `stagepilot-server` (it asks the Library Link); tests use a fake.
#[async_trait]
pub trait TemplateSetter: Send + Sync {
    /// `lines` is 1, 2 or 4 (Playback's `ProPresenter {lines} Line Template`).
    async fn set_template(&self, wanted: &WantedSong, lines: u8) -> TemplateOutcome;
}

/// What happened to a song's template, as the report shows it. Only present for a song the fix was tried for.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export, rename = "AddSongsTemplateResult")]
pub struct TemplateResult {
    /// `template_set`, `template_not_offered`, `template_refused` or `template_failed`.
    pub state: String,
    /// The template that was asked for.
    pub template: String,
    /// For `template_set`: how many lyric cues the song has now.
    #[ts(type = "number | null")]
    pub cues: Option<u32>,
    /// For `template_refused` and `template_failed`: why, in a sentence.
    pub why: Option<String>,
    /// The plain sentence for the window.
    pub text: String,
}

pub const TEMPLATE_SET: &str = "template_set";
pub const TEMPLATE_NOT_OFFERED: &str = "template_not_offered";
pub const TEMPLATE_REFUSED: &str = "template_refused";
pub const TEMPLATE_FAILED: &str = "template_failed";

impl TemplateResult {
    pub fn of(outcome: &TemplateOutcome, template: &str) -> Self {
        let (state, cues, why, text) = match outcome {
            TemplateOutcome::Set { cues, .. } => (
                TEMPLATE_SET,
                Some(*cues),
                None,
                format!(
                    "StagePilot set the Lyrics Bus in Playback to {template}: the song has {cues} lyric cues now."
                ),
            ),
            TemplateOutcome::NotOffered => (
                TEMPLATE_NOT_OFFERED,
                None,
                None,
                "Playback offers no ProPresenter template for this song (MultiTracks has not made cues for it yet), so nothing was changed in Playback.".to_string(),
            ),
            TemplateOutcome::Refused(why) => (
                TEMPLATE_REFUSED,
                None,
                Some(why.clone()),
                format!("StagePilot did not change Playback: {why}"),
            ),
            TemplateOutcome::Failed(why) => (
                TEMPLATE_FAILED,
                None,
                Some(why.clone()),
                format!("Setting the Lyrics Bus in Playback did not finish: {why}"),
            ),
        };
        Self {
            state: state.to_string(),
            template: template.to_string(),
            cues,
            why,
            text,
        }
    }
}

/// The plan note when the setting is on, word for word.
pub fn will_set_words(template: &str) -> String {
    format!(
        "StagePilot will set the Lyrics Bus in Playback to {template} for this song (Playback must be idle)."
    )
}

/// What the preview says when the setting is off: what could be done, and the two ways to have it done.
pub fn could_set_words(template: &str) -> String {
    format!(
        "StagePilot could set the Lyrics Bus in Playback to {template} for this song during the import. Switch on \"Let StagePilot set the Lyrics Bus template in Playback during the import\", or do it by hand in Playback (the song, Lyrics Bus, {template}); Playback must be idle."
    )
}

/// How a template that was chosen on the plan is asked of the setter: `Some(lines)` when the verdict says the fix is on offer.
pub(super) fn lines_of_fix(verdict: &AutoPresenterVerdict) -> Option<u8> {
    if verdict.fix.as_deref() != Some(FIX_SET_TEMPLATE) {
        return None;
    }
    match verdict.lines {
        Some(1) => Some(1),
        Some(2) => Some(2),
        Some(4) => Some(4),
        _ => None,
    }
}

impl AddSongs {
    /// The song's plan says, before anything happens, that StagePilot could set its Lyrics Bus template: exactly when the song is not
    /// available for lack of cues, Playback's choice for it is User Cues, it is a MultiTracks song, it will be added, and the file's
    /// lines per slide are 1, 2 or 4 (a file that is to be imported is made with 1 line per slide, or Playback's own when it is known).
    pub(super) fn offer_template_fix(&self, plan: &mut SongPlan, wanted: &WantedSong) {
        let adds = matches!(
            plan.action,
            SongAction::Reuse | SongAction::Copy | SongAction::ImportThenCopy
        ) && !plan.already_in_playlist;
        if !adds
            || wanted.custom.is_some()
            || plan.auto_presenter.code != "no_cues"
            || wanted
                .content_type_id
                .is_none_or(|t| super::not_a_song(Some(t)))
            || wanted.lyric_cue_type_id != Some(USER_CUES)
        {
            return;
        }
        let lines = match plan.action {
            SongAction::ImportThenCopy => Some(usize::from(wanted.lines_per_slide.unwrap_or(1))),
            _ => plan.auto_presenter.lines,
        };
        let Some(template) = template_name(lines) else {
            return;
        };
        let words = if self.templates.is_some() {
            let said = will_set_words(&template);
            plan.notes.push(said.clone());
            said
        } else {
            could_set_words(&template)
        };
        plan.auto_presenter.lines = lines;
        plan.auto_presenter.fix = Some(FIX_SET_TEMPLATE.to_string());
        plan.auto_presenter.template = Some(template);
        plan.auto_presenter.fix_words = Some(words);
    }
}
