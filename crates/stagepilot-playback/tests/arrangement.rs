//! Port of the pure-function half of `test_playback_arrangement.py` (pairing around skipped songs
//! and length alignment). The settings/HTTP/mapper tests in that file are phase 3b.

use stagepilot_playback::arrangement::*;

// The owner's example: five plan songs, five Playback songs; plan song 4 is acoustic (no track)
// and Playback song 5 is background music that is not in the service.
const PLAN: [&str; 5] = ["a", "b", "c", "d", "e"];
const ORDER: [i64; 5] = [900, 17, 42, 55, 70];

#[test]
fn without_skips_nothing_changes() {
    assert_eq!(
        pair_songs(&PLAN, &ORDER, &[], &[], &[]),
        [(0, 0), (1, 1), (2, 2), (3, 3), (4, 4)]
    );
    let got: Vec<_> = ORDER
        .iter()
        .map(|s| plan_index_for(*s, Some(&PLAN), &ORDER, &[], &[], &[]))
        .collect();
    assert_eq!(got, [Some(0), Some(1), Some(2), Some(3), Some(4)]);
}

#[test]
fn the_owners_example_pairs_around_both_skips() {
    assert_eq!(
        pair_songs(&PLAN, &ORDER, &["d"], &[70], &[]),
        [(0, 0), (1, 1), (2, 2), (4, 3)]
    );
    assert_eq!(
        plan_index_for(55, Some(&PLAN), &ORDER, &["d"], &[70], &[]),
        Some(4)
    );
    assert_eq!(
        plan_index_for(70, Some(&PLAN), &ORDER, &["d"], &[70], &[]),
        None
    );
}

#[test]
fn pairs_never_cross_or_reorder() {
    let plan_skips: [&[&str]; 4] = [&[], &["a"], &["b", "d"], &["c"]];
    let pb_skips: [&[i64]; 4] = [&[], &[900], &[17, 55], &[70]];
    for ps in plan_skips {
        for bs in pb_skips {
            let pairs = pair_songs(&PLAN, &ORDER, ps, bs, &[]);
            assert!(
                pairs.windows(2).all(|w| w[0].0 < w[1].0 && w[0].1 < w[1].1),
                "{ps:?} {bs:?}"
            );
        }
    }
}

#[test]
fn a_song_with_no_partner_drives_nothing() {
    assert_eq!(
        plan_index_for(70, Some(&PLAN), &ORDER, &["a"], &[], &[]),
        None
    );
    assert_eq!(
        plan_index_for(900, Some(&PLAN), &ORDER, &["a"], &[], &[]),
        Some(1)
    );
}

#[test]
fn unknown_song_and_missing_plan_drive_nothing() {
    assert_eq!(
        plan_index_for(1, Some(&PLAN), &ORDER, &["d"], &[70], &[]),
        None
    );
    assert_eq!(plan_index_for(900, None, &ORDER, &["d"], &[70], &[]), None);
}

#[test]
fn a_removed_plan_skip_does_not_block_the_remaining_songs() {
    let plan = ["a", "b", "c", "e"];
    assert_eq!(
        plan_index_for(55, Some(&plan), &ORDER, &["d"], &[70], &[]),
        Some(3)
    );
    assert_eq!(
        plan_index_for(70, Some(&plan), &ORDER, &["d"], &[70], &[]),
        None
    );
}

#[test]
fn without_skips_the_one_to_one_rule_needs_no_plan() {
    assert_eq!(plan_index_for(42, None, &ORDER, &[], &[], &[]), Some(2));
}

#[test]
fn lengths_are_laid_out_by_plan_song() {
    let lengths = [
        Some(418.0),
        Some(312.0),
        Some(535.0),
        Some(298.0),
        Some(606.0),
    ];
    assert_eq!(
        align_lengths(&PLAN, &ORDER, &lengths, &["d"], &[70], &[]),
        [Some(418.0), Some(312.0), Some(535.0), None, Some(298.0)]
    );
    assert_eq!(
        align_lengths(&PLAN, &ORDER, &lengths, &[], &[], &[]),
        lengths
    );
    // Fewer measured lengths than songs leaves the rest unmeasured.
    assert_eq!(
        align_lengths(&PLAN, &ORDER, &lengths[..2], &[], &[], &[]),
        [Some(418.0), Some(312.0), None, None, None]
    );
}

// ---- the person's own pairs -------------------------------------------------------------------

#[test]
fn a_pair_the_person_made_wins_and_only_the_rest_is_paired_by_place() {
    // Plan song a is paired by hand with Playback song 42 (the third); everything else is undecided.
    let paired: [(&str, i64); 1] = [("a", 42)];
    assert_eq!(
        pair_songs(&PLAN, &ORDER, &[], &[], &paired),
        [(0, 2), (1, 0), (2, 1), (3, 3), (4, 4)]
    );
    assert_eq!(
        plan_index_for(42, Some(&PLAN), &ORDER, &[], &[], &paired),
        Some(0)
    );
    // Playback's first song now goes with the first plan song that was not decided.
    assert_eq!(
        plan_index_for(900, Some(&PLAN), &ORDER, &[], &[], &paired),
        Some(1)
    );
}

#[test]
fn a_pair_and_a_skip_decide_together() {
    // Plan song a goes with Playback song 42; plan song d has no track and is skipped.
    let paired: [(&str, i64); 1] = [("a", 42)];
    assert_eq!(
        pair_songs(&PLAN, &ORDER, &["d"], &[], &paired),
        [(0, 2), (1, 0), (2, 1), (4, 3)]
    );
    assert_eq!(
        plan_index_for(55, Some(&PLAN), &ORDER, &["d"], &[], &paired),
        Some(4)
    );
    assert_eq!(
        plan_index_for(70, Some(&PLAN), &ORDER, &["d"], &[], &paired),
        None,
        "Playback's last song has no plan song left"
    );
}

#[test]
fn a_pair_that_cannot_stand_is_ignored_and_place_pairing_takes_over() {
    let by_place = [(0, 0), (1, 1), (2, 2), (3, 3), (4, 4)];
    // A song that is not in the plan, and one that is not in Playback.
    assert_eq!(
        pair_songs(&PLAN, &ORDER, &[], &[], &[("zzz", 42)]),
        by_place
    );
    assert_eq!(pair_songs(&PLAN, &ORDER, &[], &[], &[("a", 7)]), by_place);
    // The plan song is skipped: the skip is the person's decision too.
    assert_eq!(
        pair_songs(&PLAN, &ORDER, &["a"], &[], &[("a", 42)]),
        [(1, 0), (2, 1), (3, 2), (4, 3)]
    );
    // The Playback song is skipped: it starts nothing, and plan song a is paired by place.
    assert_eq!(
        plan_index_for(42, Some(&PLAN), &ORDER, &[], &[42], &[("a", 42)]),
        None
    );
    assert_eq!(
        plan_index_for(900, Some(&PLAN), &ORDER, &[], &[42], &[("a", 42)]),
        Some(0)
    );
    // One Playback song goes with one plan song: the first keeps it, the other is undecided.
    let got = pair_songs(&PLAN, &ORDER, &[], &[], &[("b", 42), ("c", 42)]);
    assert!(got.contains(&(1, 2)) && !got.contains(&(2, 2)), "{got:?}");
}

#[test]
fn no_pairs_leave_every_old_answer_unchanged() {
    for ps in [&[][..], &["a"][..], &["b", "d"][..]] {
        for bs in [&[][..], &[900][..], &[17, 55][..]] {
            let with_none = pair_songs(&PLAN, &ORDER, ps, bs, &[]);
            assert!(with_none
                .windows(2)
                .all(|w| w[0].0 < w[1].0 && w[0].1 < w[1].1));
        }
    }
    // Without skips a pair needs the plan to be told where its song is.
    assert_eq!(
        plan_index_for(42, None, &ORDER, &[], &[], &[("a", 42)]),
        Some(2)
    );
}

#[test]
fn lengths_follow_the_pair_not_the_place() {
    let lengths = [
        Some(418.0),
        Some(312.0),
        Some(535.0),
        Some(298.0),
        Some(606.0),
    ];
    // Plan song a goes with Playback's third song (535 s); plan song d is skipped.
    assert_eq!(
        align_lengths(&PLAN, &ORDER, &lengths, &["d"], &[], &[("a", 42)]),
        [Some(535.0), Some(418.0), Some(312.0), None, Some(298.0)]
    );
}
