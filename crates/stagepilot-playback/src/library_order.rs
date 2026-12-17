//! The song order from the Library Link: the decision, and nothing else.
//!
//! The Playback API tells StagePilot which song is playing by `songId`; the Library Link's setlist
//! (`/setlists/current`, the one Playback opened last) lists the same numbers as `setlist_song_id`,
//! in Playback's order, with each song's length. With both in hand StagePilot can know the order and
//! the lengths without a scan, but a wrong order starts the wrong timer, so the order is used only
//! when every one of these holds (the first that does not is the reason given):
//!
//! 1. the Library Link is ready (or outdated, which still works) and its answer is current;
//! 2. the Playback API is connected and has said which song is selected and its setlist version;
//! 3. the setlist is the one Playback has open, and the selected song is in it;
//! 4. the loaded service plan pairs with it: every plan song pairs exactly or closely by title, or by the
//!    pair a person confirmed by hand (`library::match_setlist`, the one matcher; songs only Playback has
//!    are allowed). A plan song the person skipped in Song arrangement does not have to pair at all;
//! 5. no `setlist_song_id` is missing or repeated.
//!
//! A sixth guard keeps condition 4 honest: the countdown starts the plan song a Playback song is paired
//! with, and `arrangement::pair_songs` decides that with the person's own pairs first (the pair map: a
//! plan song they paired with a Playback song by hand, a song they skipped is left out) and the Nth plan
//! song with the Nth Playback song only for the songs they have not decided (neither list is ever
//! reordered). A pair the person made is therefore never refused for its place. For every other plan
//! song, its own song must sit where the countdown would pair it, with the skips already saved in Song
//! arrangement. If it does not, the library order would start the wrong timer, so it is not used and the
//! learned order or the scan stays what decides, as today.
//!
//! This module is pure: it reads what it is given and returns a verdict. Saving the order is the
//! plugin's job (`PlaybackPlugin::apply_library_order`), asking the helper is the server's.

use crate::arrangement::pair_songs;
use crate::library::{
    match_setlist, MatchConfidence, ParsedSetlist, PlanMatch, PlanTitle, SetlistMatch,
};
use crate::normalizer::Heartbeat;
use std::collections::{BTreeMap, BTreeSet};

/// What every sentence of the Song order section starts with when the Library Link's order is not used.
pub const NOT_USING: &str = "Not using the Library Link's order:";

/// What a refusal for a plan song without a Playback song ends with: the two things a person can do about it.
pub const PICK_OR_SKIP: &str =
    "Pick the Playback song for it, or skip it, in the Song order section.";

/// What the decision reads. The caller fills it from the helper, the Playback plugin and the plan.
#[derive(Debug, Clone)]
pub struct Evidence<'a> {
    /// The Library Link answers with a ready or outdated helper and a readable library. When it
    /// does not, the Library Link is simply not part of this and the verdict is `Quiet`.
    pub link_in_use: bool,
    /// The helper's answer is a fresh one, not the last good copy shown while it is silent.
    pub link_current: bool,
    /// The setlist Playback has open (`/setlists/current`), when the helper could say.
    pub current: Option<&'a ParsedSetlist>,
    pub api_connected: bool,
    /// Playback is connected but has no song yet.
    pub loading_setlist: bool,
    pub heartbeat: Option<Heartbeat>,
    /// The loaded service plan's songs, in plan order; `None` when no plan is loaded.
    pub plan: Option<&'a [PlanTitle]>,
    /// The plan songs' own ids (`Song::id`), in the same order as `plan`.
    pub plan_ids: &'a [String],
    /// The skips saved in Song arrangement: plan songs by id, Playback songs by number.
    pub skipped_plan: &'a [String],
    pub skipped_playback: &'a [i64],
}

/// An order ready to be saved the way a finished scan saves one.
#[derive(Debug, Clone, PartialEq)]
pub struct LibraryOrder {
    /// Playback's song numbers, in Playback's order.
    pub order: Vec<i64>,
    /// The countdown length of each song (`LibrarySong::countdown_length_s`), `None` when unknown.
    pub lengths: Vec<Option<f64>>,
    /// The API's `setlistVersion` at the moment the order was decided.
    pub version: i64,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Verdict {
    /// No Library Link in use: nothing to say, nothing changes.
    Quiet,
    /// One plain sentence, ready to show ("Not using the Library Link's order: ...").
    NotUsed(String),
    Use(LibraryOrder),
}

fn not_used(reason: &str) -> Verdict {
    Verdict::NotUsed(format!("{NOT_USING} {reason}"))
}

/// Titles come from a plan or from Playback; keep the sentence a sentence.
fn quoted(title: &str) -> String {
    let clean: String = title.chars().filter(|c| !c.is_control()).take(60).collect();
    clean.trim().to_string()
}

/// The plan songs a person paired with a Playback song by hand, as the pair map the countdown reads: plan song id ->
/// Playback song number (`setlist_song_id`). Only a pair the person made counts (a song matched by its title is paired
/// by place, as it always was); a song whose Playback song has no number is left out.
pub fn hand_pairs(matched: &SetlistMatch, plan_ids: &[String]) -> BTreeMap<String, i64> {
    if matched.songs.len() != plan_ids.len() {
        return BTreeMap::new();
    }
    matched
        .songs
        .iter()
        .zip(plan_ids)
        .filter(|(song, _)| song.confidence == Some(MatchConfidence::ByHand))
        .filter_map(|(song, id)| Some((id.clone(), song.library.as_ref()?.setlist_song_id?)))
        .collect()
}

/// `hand_pairs` for a plan and the setlist Playback has open.
pub fn hand_pairs_of(
    plan: &[PlanTitle],
    plan_ids: &[String],
    setlist: &ParsedSetlist,
) -> BTreeMap<String, i64> {
    hand_pairs(&match_setlist(plan, &setlist.songs), plan_ids)
}

pub fn decide(evidence: &Evidence<'_>) -> Verdict {
    if !evidence.link_in_use {
        return Verdict::Quiet;
    }
    // 1. The Library Link answers, and it is a current answer.
    if !evidence.link_current {
        return not_used("The Library Link did not answer just now.");
    }
    let Some(setlist) = evidence.current else {
        return not_used("The Library Link cannot read the setlist Playback has open.");
    };
    // 2. The Playback API.
    if !evidence.api_connected {
        return not_used("Playback is not connected.");
    }
    let heartbeat = match evidence.heartbeat {
        Some(heartbeat) if !evidence.loading_setlist => heartbeat,
        _ => return not_used("Playback has not said which song is selected yet."),
    };
    let Some(version) = heartbeat.setlist_version else {
        return not_used("Playback has not said which version of its setlist is open.");
    };
    // 5. One number per song, none twice. (Checked before the song is looked up in the list.)
    let mut ids = Vec::with_capacity(setlist.songs.len());
    for song in &setlist.songs {
        match song.setlist_song_id {
            Some(id) => ids.push(id),
            None => {
                return not_used(&format!(
                    "{} has no number in Playback's setlist.",
                    quoted(&song.title)
                ))
            }
        }
    }
    if ids.is_empty() {
        return not_used("Playback's setlist has no songs.");
    }
    let mut seen = BTreeSet::new();
    if let Some(repeated) = ids.iter().position(|id| !seen.insert(*id)) {
        return not_used(&format!(
            "{} is in Playback's setlist more than once.",
            quoted(&setlist.songs[repeated].title)
        ));
    }
    // 3. The setlist is the one the API is playing from.
    if !ids.contains(&heartbeat.song_id) {
        return not_used(
            "The song Playback has selected is not in the setlist the Library Link says is open.",
        );
    }
    // 4. Every song of the plan pairs.
    let Some(plan) = evidence.plan.filter(|plan| !plan.is_empty()) else {
        return not_used("No service plan is loaded.");
    };
    let matched = match_setlist(plan, &setlist.songs);
    // A plan song skipped in Song arrangement (no track in Playback) does not have to pair. The saved skips
    // are plan song ids, so they can only be read when the ids line up with the plan.
    let ids_line_up = plan.len() == evidence.plan_ids.len();
    let skipped_plan_ids: Vec<&str> = evidence.skipped_plan.iter().map(String::as_str).collect();
    let is_skipped =
        |index: usize| ids_line_up && skipped_plan_ids.contains(&evidence.plan_ids[index].as_str());
    if let Some((_, song)) = matched
        .songs
        .iter()
        .enumerate()
        .find(|(index, song)| song.status != PlanMatch::Matched && !is_skipped(*index))
    {
        let title = quoted(&song.title);
        let words = match song.status {
            PlanMatch::Uncertain => format!(
                "{title} may be {} in Playback's setlist, but the titles are only alike. {PICK_OR_SKIP}",
                song.candidate
                    .as_ref()
                    .map_or_else(String::new, |c| format!("“{}”", quoted(&c.title)))
            ),
            PlanMatch::DuplicateInPlan => {
                format!("{title} is in the plan more than once. {PICK_OR_SKIP}")
            }
            PlanMatch::DuplicateInPlayback => {
                format!("{title} is in Playback's setlist more than once. {PICK_OR_SKIP}")
            }
            _ => format!("{title} is not in Playback's setlist. {PICK_OR_SKIP}"),
        };
        return not_used(&words);
    }
    // 6. The countdown's pairing (the Nth with the Nth, skips left out) is the pairing by title.
    if plan.len() == evidence.plan_ids.len() {
        let plan_ids: Vec<&str> = evidence.plan_ids.iter().map(String::as_str).collect();
        let skipped_plan: Vec<&str> = evidence.skipped_plan.iter().map(String::as_str).collect();
        // The person's pairs are read first, exactly as the countdown reads them: only the songs they have not
        // decided are paired by place.
        let by_hand = hand_pairs(&matched, evidence.plan_ids);
        let by_hand: Vec<(&str, i64)> = by_hand.iter().map(|(p, s)| (p.as_str(), *s)).collect();
        let pairs = pair_songs(
            &plan_ids,
            &ids,
            &skipped_plan,
            evidence.skipped_playback,
            &by_hand,
        );
        // The Playback song the countdown would start for a plan song, when it is not the song the plan song is
        // paired to (by title or by hand). `Some(None)`: the plan song would start nothing.
        let crossed = |plan_index: usize| -> Option<Option<usize>> {
            if is_skipped(plan_index) {
                return None;
            }
            let own = matched.songs[plan_index]
                .library
                .as_ref()
                .and_then(|song| song.setlist_song_id);
            match pairs.iter().find(|(p, _)| *p == plan_index) {
                None => Some(None),
                Some((_, playback_index)) if own != Some(ids[*playback_index]) => {
                    Some(Some(*playback_index))
                }
                Some(_) => None,
            }
        };
        if let Some((plan_index, starts)) =
            (0..plan.len()).find_map(|i| crossed(i).map(|starts| (i, starts)))
        {
            let place = "is not in the same place in the plan as in Playback's setlist";
            let title = quoted(&plan[plan_index].title);
            let words = match starts {
                Some(playback_index) => format!(
                    "{title} {place}: the countdown would start “{}” for it. Skip one of them, or pick another Playback song for {title}, in the Song order section.",
                    quoted(&setlist.songs[playback_index].title)
                ),
                None => format!(
                    "{title} {place}: no Playback song is left to start it. Skip it, or skip a Playback song that is not in this service, in the Song order section."
                ),
            };
            return not_used(&words);
        }
    }
    Verdict::Use(LibraryOrder {
        order: ids,
        lengths: setlist
            .songs
            .iter()
            .map(|song| {
                song.countdown_length_s
                    .filter(|s| s.is_finite() && *s > 0.0)
            })
            .collect(),
        version,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::library::parse_setlist;
    use serde_json::json;

    fn setlist(items: &[(Option<i64>, &str)]) -> ParsedSetlist {
        let items: Vec<_> = items
            .iter()
            .enumerate()
            .map(|(i, (id, title))| {
                json!({"setlist_song_id": id, "order": i + 1, "title": title, "content_id": 500 + i,
                       "length_s": 300.0 + i as f64, "scan_length_s": 296.5 + i as f64})
            })
            .collect();
        parse_setlist(&json!({"setlist_id": 7, "title": "Sunday", "performance_date": "2026-11-22", "items": items})).unwrap()
    }

    fn titles(names: &[&str]) -> Vec<PlanTitle> {
        names
            .iter()
            .enumerate()
            .map(|(i, name)| PlanTitle {
                key: format!("k{i}"),
                title: (*name).into(),
                seconds: Some(300),
                key_name: None,
                planning_center_song_id: None,
                pair: None,
            })
            .collect()
    }

    fn ids_of(plan: &[PlanTitle]) -> &'static [String] {
        // The plan's own song ids, one per title (leaked: a few bytes in a test run).
        Box::leak(
            (0..plan.len())
                .map(|i| format!("song-{i}"))
                .collect::<Vec<_>>()
                .into_boxed_slice(),
        )
    }

    fn beat(song_id: i64) -> Heartbeat {
        Heartbeat {
            song_id,
            position: 0.0,
            playing: false,
            pad: false,
            setlist_version: Some(41),
        }
    }

    fn evidence<'a>(list: &'a ParsedSetlist, plan: &'a [PlanTitle]) -> Evidence<'a> {
        Evidence {
            link_in_use: true,
            link_current: true,
            current: Some(list),
            api_connected: true,
            loading_setlist: false,
            heartbeat: Some(beat(11)),
            plan: Some(plan),
            plan_ids: ids_of(plan),
            skipped_plan: &[],
            skipped_playback: &[],
        }
    }

    fn reason(verdict: Verdict) -> String {
        match verdict {
            Verdict::NotUsed(line) => line,
            other => panic!("expected a reason, got {other:?}"),
        }
    }

    #[test]
    fn all_holding_gives_playbacks_order_with_the_countdown_lengths_and_keeps_a_song_only_playback_has(
    ) {
        // Playback has one more song, at the end, which the plan does not: it stays in the order, as in a scan.
        let list = setlist(&[(Some(11), "Holy"), (Some(12), "Way"), (Some(13), "Extra")]);
        let plan = titles(&["Holy", "Way"]);
        match decide(&evidence(&list, &plan)) {
            Verdict::Use(order) => {
                assert_eq!(order.order, vec![11, 12, 13]);
                assert_eq!(order.version, 41);
                assert_eq!(order.lengths, vec![Some(296.5), Some(297.5), Some(298.5)]);
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn a_plan_in_another_order_than_playbacks_is_not_used_because_the_countdown_pairs_by_place() {
        // Plan #1 is Playback #2: every song pairs by title, but the Nth plan song starts the Nth Playback
        // song, so the library order would start the wrong timer. Not used.
        let list = setlist(&[(Some(11), "Holy"), (Some(12), "Way")]);
        let plan = titles(&["Way", "Holy"]);
        assert_eq!(
            reason(decide(&evidence(&list, &plan))),
            "Not using the Library Link's order: Way is not in the same place in the plan as in Playback's setlist: the countdown would start “Holy” for it. Skip one of them, or pick another Playback song for Way, in the Song order section."
        );
    }

    #[test]
    fn a_song_only_playback_has_in_the_middle_is_used_once_it_is_skipped_in_song_arrangement() {
        let list = setlist(&[(Some(11), "Holy"), (Some(12), "Walk-in"), (Some(13), "Way")]);
        let plan = titles(&["Holy", "Way"]);
        let base = evidence(&list, &plan);
        assert!(reason(decide(&base)).contains("Way is not in the same place"));
        let skipped = [12];
        assert!(matches!(
            decide(&Evidence {
                skipped_playback: &skipped,
                ..base
            }),
            Verdict::Use(_)
        ));
    }

    #[test]
    fn a_skipped_plan_song_does_not_have_to_pair_in_place() {
        // The plan's second song was skipped (no track); its title is still looked up and pairs.
        let list = setlist(&[(Some(11), "Holy"), (Some(12), "Way")]);
        let plan = titles(&["Holy", "Way"]);
        let skipped = ["song-1".to_string()];
        assert!(matches!(
            decide(&Evidence {
                skipped_plan: &skipped,
                ..evidence(&list, &plan)
            }),
            Verdict::Use(_)
        ));
    }

    #[test]
    fn a_skipped_plan_song_with_no_track_in_playback_does_not_stop_the_order() {
        // Give Thanks is only in the plan. Refused until the person skips it, then the rest pairs.
        let list = setlist(&[(Some(11), "Holy"), (Some(12), "Way")]);
        let plan = titles(&["Holy", "Give Thanks", "Way"]);
        let base = evidence(&list, &plan);
        assert_eq!(
            reason(decide(&base)),
            "Not using the Library Link's order: Give Thanks is not in Playback's setlist. Pick the Playback song for it, or skip it, in the Song order section."
        );
        let skipped = ["song-1".to_string()];
        match decide(&Evidence {
            skipped_plan: &skipped,
            ..base.clone()
        }) {
            Verdict::Use(order) => assert_eq!(order.order, vec![11, 12]),
            other => panic!("{other:?}"),
        }
        // Skipping a song that does pair, but leaving the missing one: still refused.
        let other = ["song-0".to_string()];
        assert!(reason(decide(&Evidence {
            skipped_plan: &other,
            ..base
        }))
        .contains("Give Thanks is not in Playback's setlist"));
    }

    #[test]
    fn a_plan_song_paired_by_hand_with_a_different_title_counts_as_matched_in_place() {
        let list = setlist(&[
            (Some(11), "Holy"),
            (Some(12), "Oh My Soul, Bless The Lord (Psalm 103)"),
            (Some(13), "Way"),
        ]);
        let mut plan = titles(&["Holy", "Oh My Soul", "Way"]);
        // Alone, the titles are only alike: refused, with what to do.
        let line = reason(decide(&evidence(&list, &plan)));
        assert!(line.contains("only alike"), "{line}");
        assert!(line.ends_with(PICK_OR_SKIP), "{line}");
        // The person paired it with Playback song 12 (MultiTracks number 501 in this setlist).
        plan[1].pair = Some(crate::library::HandPair {
            content_id: 501,
            title_seen: "Oh My Soul, Bless The Lord (Psalm 103)".into(),
        });
        match decide(&evidence(&list, &plan)) {
            Verdict::Use(order) => assert_eq!(order.order, vec![11, 12, 13]),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn a_hand_pair_that_crosses_the_order_is_used_because_the_persons_pair_wins() {
        // Plan song #2 was paired by hand with Playback's song #3. Place alone would start Playback's #2 for it; the
        // person's pair is read first, and only Holy and Way (undecided) are paired by place with the rest.
        let list = setlist(&[
            (Some(11), "Holy"),
            (Some(12), "Way"),
            (Some(13), "Grace Abounding"),
        ]);
        let mut plan = titles(&["Holy", "Mercy", "Way"]);
        plan[1].pair = Some(crate::library::HandPair {
            content_id: 502,
            title_seen: "Grace Abounding".into(),
        });
        match decide(&evidence(&list, &plan)) {
            Verdict::Use(order) => assert_eq!(order.order, vec![11, 12, 13]),
            other => panic!("{other:?}"),
        }
        let paired = hand_pairs_of(&plan, ids_of(&plan), &list);
        assert_eq!(paired.len(), 1);
        assert_eq!(paired.get("song-1"), Some(&13));
    }

    /// Every complaint a person can clear in Song order: shown with what to do, then the person's choice (skip, or pair by
    /// hand) clears it and the order is used.
    #[test]
    fn every_complaint_a_person_can_clear_names_the_song_and_the_choice_then_the_order_is_used() {
        let hand = |content_id| {
            Some(crate::library::HandPair {
                content_id,
                title_seen: "x".into(),
            })
        };
        let used = |e: Evidence<'_>| match decide(&e) {
            Verdict::Use(order) => order.order,
            other => panic!("expected the order to be used, got {other:?}"),
        };
        let skip_plan = |index: usize| vec![format!("song-{index}")];

        // Not in Playback's setlist: skip it, or pair it.
        let list = setlist(&[(Some(11), "Holy"), (Some(12), "Way")]);
        let mut plan = titles(&["Holy", "Give Thanks", "Way"]);
        assert!(reason(decide(&evidence(&list, &plan))).ends_with(PICK_OR_SKIP));
        let skips = skip_plan(1);
        assert_eq!(
            used(Evidence {
                skipped_plan: &skips,
                ..evidence(&list, &plan)
            }),
            vec![11, 12]
        );

        // Only alike: pair it (Playback song 12), or skip it.
        let list = setlist(&[(Some(11), "Holy"), (Some(12), "Oceans Where Feet May Fail")]);
        plan = titles(&["Holy", "Oceans"]);
        let line = reason(decide(&evidence(&list, &plan)));
        assert!(
            line.contains("only alike") && line.ends_with(PICK_OR_SKIP),
            "{line}"
        );
        let skips = skip_plan(1);
        assert_eq!(
            used(Evidence {
                skipped_plan: &skips,
                ..evidence(&list, &plan)
            }),
            vec![11, 12]
        );
        plan[1].pair = hand(501);
        assert_eq!(used(evidence(&list, &plan)), vec![11, 12]);

        // The plan has a title twice: skip one, or pair it by hand.
        let list = setlist(&[(Some(11), "Holy"), (Some(12), "Way")]);
        plan = titles(&["Holy", "Holy", "Way"]);
        let line = reason(decide(&evidence(&list, &plan)));
        assert!(
            line.contains("Holy is in the plan more than once") && line.ends_with(PICK_OR_SKIP)
        );
        let skips = skip_plan(1);
        // (The skipped copy no longer has to pair; the other copy still has to be told apart, so it is paired too.)
        plan[0].pair = hand(500);
        assert_eq!(
            used(Evidence {
                skipped_plan: &skips,
                ..evidence(&list, &plan)
            }),
            vec![11, 12]
        );

        // Playback has a title twice: pair the plan song with the right one.
        let list = setlist(&[(Some(11), "Holy"), (Some(12), "Holy"), (Some(13), "Way")]);
        plan = titles(&["Holy", "Way"]);
        let line = reason(decide(&evidence(&list, &plan)));
        assert!(
            line.contains("Holy is in Playback's setlist more than once")
                && line.ends_with(PICK_OR_SKIP)
        );
        plan[0].pair = hand(500);
        // Paired to the first copy, the second copy is a Playback song that is not in this service: skip it.
        let skipped_playback = [12];
        assert_eq!(
            used(Evidence {
                skipped_playback: &skipped_playback,
                ..evidence(&list, &plan)
            }),
            vec![11, 12, 13]
        );
        // The other copy is the one the person wants: the countdown would start the first one, so it is refused
        // until that first copy is skipped (a Playback song that is not in this service).
        plan[0].pair = hand(501);
        let line = reason(decide(&evidence(&list, &plan)));
        assert!(
            line.contains("countdown would start “Holy” for it"),
            "{line}"
        );
        let skipped_playback = [11];
        assert_eq!(
            used(Evidence {
                skipped_playback: &skipped_playback,
                ..evidence(&list, &plan)
            }),
            vec![11, 12, 13]
        );

        // Crossed order: a Playback song in the middle that the plan does not have. Skip it, and the order is used.
        let list = setlist(&[(Some(11), "Holy"), (Some(12), "Walk-in"), (Some(13), "Way")]);
        plan = titles(&["Holy", "Way"]);
        let line = reason(decide(&evidence(&list, &plan)));
        assert!(
            line.contains("countdown would start “Walk-in” for it"),
            "{line}"
        );
        assert!(line.contains("Skip one of them"), "{line}");
        let skipped_playback = [12];
        assert_eq!(
            used(Evidence {
                skipped_playback: &skipped_playback,
                ..evidence(&list, &plan)
            }),
            vec![11, 12, 13]
        );
        // ...or skip the plan song instead of the Playback one? Then Way is skipped and Walk-in starts nothing: used.
        let skips = skip_plan(1);
        assert_eq!(
            used(Evidence {
                skipped_plan: &skips,
                ..evidence(&list, &plan)
            }),
            vec![11, 12, 13]
        );
    }

    #[test]
    fn each_condition_failing_on_its_own_says_why_and_never_uses_the_order() {
        let list = setlist(&[(Some(11), "Holy"), (Some(12), "Way")]);
        let plan = titles(&["Holy", "Way"]);
        let base = evidence(&list, &plan);
        assert_eq!(
            decide(&Evidence {
                link_in_use: false,
                ..base.clone()
            }),
            Verdict::Quiet
        );
        let line = reason(decide(&Evidence {
            link_current: false,
            ..base.clone()
        }));
        assert_eq!(
            line,
            "Not using the Library Link's order: The Library Link did not answer just now."
        );
        assert!(reason(decide(&Evidence {
            current: None,
            ..base.clone()
        }))
        .contains("cannot read the setlist Playback has open"));
        assert!(reason(decide(&Evidence {
            api_connected: false,
            ..base.clone()
        }))
        .ends_with("Playback is not connected."));
        assert!(reason(decide(&Evidence {
            heartbeat: None,
            ..base.clone()
        }))
        .contains("which song is selected"));
        assert!(reason(decide(&Evidence {
            loading_setlist: true,
            ..base.clone()
        }))
        .contains("which song is selected"));
        let no_version = Heartbeat {
            setlist_version: None,
            ..beat(11)
        };
        assert!(reason(decide(&Evidence {
            heartbeat: Some(no_version),
            ..base.clone()
        }))
        .contains("version"));
        assert!(reason(decide(&Evidence {
            heartbeat: Some(beat(99)),
            ..base.clone()
        }))
        .contains("is not in the setlist the Library Link says is open"));
        assert!(reason(decide(&Evidence {
            plan: None,
            ..base.clone()
        }))
        .contains("No service plan"));
    }

    #[test]
    fn a_plan_song_that_does_not_pair_is_named() {
        let list = setlist(&[(Some(11), "Holy"), (Some(12), "Way")]);
        let missing = titles(&["Holy", "Faithfulness"]);
        assert_eq!(
            reason(decide(&evidence(&list, &missing))),
            "Not using the Library Link's order: Faithfulness is not in Playback's setlist. Pick the Playback song for it, or skip it, in the Song order section."
        );
        let twice = titles(&["Holy", "Holy"]);
        assert!(
            reason(decide(&evidence(&list, &twice))).contains("Holy is in the plan more than once")
        );
        let alike = setlist(&[(Some(11), "Oceans Where Feet May Fail"), (Some(12), "Way")]);
        let plan = titles(&["Oceans", "Way"]);
        assert!(reason(decide(&evidence(&alike, &plan))).contains("“Oceans Where Feet May Fail”"));
        let twin = setlist(&[(Some(11), "Holy"), (Some(12), "Holy")]);
        let plan = titles(&["Holy"]);
        assert!(reason(decide(&evidence(&twin, &plan)))
            .contains("Holy is in Playback's setlist more than once"));
    }

    #[test]
    fn a_missing_or_repeated_song_number_is_refused() {
        let plan = titles(&["Holy", "Way"]);
        let repeated = setlist(&[(Some(11), "Holy"), (Some(11), "Way")]);
        assert!(reason(decide(&evidence(&repeated, &plan)))
            .contains("Way is in Playback's setlist more than once"));
        let blank = setlist(&[(Some(11), "Holy"), (None, "Way")]);
        assert!(reason(decide(&evidence(&blank, &plan))).contains("Way has no number"));
    }

    #[test]
    fn an_unknown_length_stays_unknown_and_never_zero() {
        let list = parse_setlist(&json!({"setlist_id": 7, "title": "S", "items": [
            {"setlist_song_id": 11, "order": 1, "title": "Holy"},
            {"setlist_song_id": 12, "order": 2, "title": "Way", "length_s": 0.0}]}))
        .unwrap();
        let plan = titles(&["Holy", "Way"]);
        match decide(&evidence(&list, &plan)) {
            Verdict::Use(order) => assert_eq!(order.lengths, vec![None, None]),
            other => panic!("{other:?}"),
        }
    }
    /// The plan song at `index` is paired by hand with the Playback song that has MultiTracks number `content_id`
    /// (the helper's test setlist numbers its songs 500, 501, ... in Playback's order).
    fn by_hand(plan: &mut [PlanTitle], index: usize, content_id: u64) {
        plan[index].pair = Some(crate::library::HandPair {
            content_id,
            title_seen: "x".into(),
        });
    }

    #[test]
    fn a_song_matched_by_its_title_is_not_a_hand_pair() {
        let list = setlist(&[(Some(11), "Holy"), (Some(12), "Way")]);
        let plan = titles(&["Holy", "Way"]);
        assert!(hand_pairs_of(&plan, ids_of(&plan), &list).is_empty());
    }

    #[test]
    fn a_hand_pair_whose_playback_song_the_person_skipped_goes_back_to_place_pairing() {
        // The person paired Mercy with Playback's third song and then skipped that song: the skip is a decision
        // too, so Mercy is paired by place (with Playback's second song), which crosses the order for Way.
        let list = setlist(&[
            (Some(11), "Holy"),
            (Some(12), "Way"),
            (Some(13), "Grace Abounding"),
        ]);
        let mut plan = titles(&["Holy", "Mercy", "Way"]);
        by_hand(&mut plan, 1, 502);
        let skipped = [13];
        let line = reason(decide(&Evidence {
            skipped_playback: &skipped,
            ..evidence(&list, &plan)
        }));
        assert!(line.contains("is not in the same place"), "{line}");
    }
}
