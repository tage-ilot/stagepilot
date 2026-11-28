//! Pair Playback songs with service-plan songs: mirrors `playback_api/arrangement.py`, plus the
//! person's own pairs.
//!
//! The person's decisions come first and always win: a plan song they paired with a Playback song
//! by hand (the pair map, plan song id -> Playback song number) goes with that song, and a song they
//! skipped is left out. Only the songs they have not decided are paired by place: the Nth of those
//! on the plan side with the Nth of those on the Playback side. Neither list is ever reordered.
//!
//! A pair is ignored (and the two songs fall back to place pairing) when either song is not there
//! any more, when either is skipped (the skip is the person's decision too), or when the Playback
//! song is already taken by an earlier plan song.

/// `(plan index, Playback index)` for every linked pair, both zero-based, in plan order.
/// `paired` is the person's pair map as `(plan song id, Playback song number)`.
pub fn pair_songs(
    plan_song_ids: &[&str],
    song_order: &[i64],
    skipped_plan_song_ids: &[&str],
    skipped_song_ids: &[i64],
    paired: &[(&str, i64)],
) -> Vec<(usize, usize)> {
    let mut by_hand: Vec<(usize, usize)> = Vec::new();
    for (plan_id, song_id) in paired {
        let (Some(plan), Some(playback)) = (
            plan_song_ids.iter().position(|id| id == plan_id),
            song_order.iter().position(|id| id == song_id),
        ) else {
            continue;
        };
        if skipped_plan_song_ids.contains(plan_id)
            || skipped_song_ids.contains(song_id)
            || by_hand.iter().any(|(p, s)| *p == plan || *s == playback)
        {
            continue;
        }
        by_hand.push((plan, playback));
    }
    let plan_side = plan_song_ids
        .iter()
        .enumerate()
        .filter(|(i, id)| {
            !skipped_plan_song_ids.contains(id) && !by_hand.iter().any(|(p, _)| p == i)
        })
        .map(|(i, _)| i);
    let playback_side = song_order
        .iter()
        .enumerate()
        .filter(|(i, id)| !skipped_song_ids.contains(id) && !by_hand.iter().any(|(_, s)| s == i))
        .map(|(i, _)| i);
    let mut pairs: Vec<(usize, usize)> = plan_side.zip(playback_side).collect();
    pairs.extend(by_hand);
    pairs.sort_unstable();
    pairs
}

/// The plan song a Playback song starts, or `None` when it must not drive the timer: a skipped
/// Playback song, a song with no partner, an unknown song, and any arrangement that cannot be
/// trusted (skips are saved but the loaded plan is missing or no longer contains every skipped
/// plan song).
pub fn plan_index_for(
    song_id: i64,
    plan_song_ids: Option<&[&str]>,
    song_order: &[i64],
    skipped_plan_song_ids: &[&str],
    skipped_song_ids: &[i64],
    paired: &[(&str, i64)],
) -> Option<usize> {
    if skipped_song_ids.contains(&song_id) {
        return None;
    }
    let position = song_order.iter().position(|id| *id == song_id)?;
    if skipped_plan_song_ids.is_empty() && skipped_song_ids.is_empty() {
        // No skips: the original one-to-one behaviour, unless the person paired songs by hand (which
        // needs the plan, to know where each of them is).
        let Some(plan) = plan_song_ids.filter(|_| !paired.is_empty()) else {
            return Some(position);
        };
        return pair_songs(plan, song_order, &[], &[], paired)
            .into_iter()
            .find(|(_, playback_index)| *playback_index == position)
            .map(|(plan_index, _)| plan_index);
    }
    let plan = plan_song_ids?;
    if !skipped_plan_song_ids.iter().all(|s| plan.contains(s)) {
        return None;
    }
    pair_songs(
        plan,
        song_order,
        skipped_plan_song_ids,
        skipped_song_ids,
        paired,
    )
    .into_iter()
    .find(|(_, playback_index)| song_order[*playback_index] == song_id)
    .map(|(plan_index, _)| plan_index)
}

/// Playback lengths laid out by plan song: `None` where a plan song has no linked track.
pub fn align_lengths(
    plan_song_ids: &[&str],
    song_order: &[i64],
    lengths: &[Option<f64>],
    skipped_plan_song_ids: &[&str],
    skipped_song_ids: &[i64],
    paired: &[(&str, i64)],
) -> Vec<Option<f64>> {
    let mut aligned = vec![None; plan_song_ids.len()];
    for (plan_index, playback_index) in pair_songs(
        plan_song_ids,
        song_order,
        skipped_plan_song_ids,
        skipped_song_ids,
        paired,
    ) {
        if let Some(l) = lengths.get(playback_index) {
            aligned[plan_index] = *l;
        }
    }
    aligned
}
