//! Placing cues by TIME: the evidence the line-template detection ([`super::lines`]) and the last-resort section fit
//! ([`super::by_section`]) need, and nothing else.
//!
//! The normal path never uses this ([`super::walk`] places a cue by its slide and the arrangement's order). These two have no slide
//! identity to walk by: Playback's slide numbers there do not stand for the file's cues one to one, so the only way to tell a
//! 1, 2 or 4 Line template (or a section-by-section series) apart is to compare the slide numbers with where the sections are in
//! time. The result is evidence for that comparison (and refused as a whole when it does not fit), never a place for a cue in the
//! normal path.

use super::{section_at, CueProblem, CueProblemAt, LyricCue, Section, SongMap, SECTION_LEAD_MAX_S};

/// The section position of a cue by its time, or why it has none.
pub(super) fn section_for(sections: &[Section], cue: &LyricCue) -> Result<usize, CueProblem> {
    section_at(sections, cue.time_s).map_err(|problem| match problem {
        CueProblemAt::AfterEnd => CueProblem::AfterEnd {
            time_s: cue.time_s,
            slide: cue.slide,
        },
        CueProblemAt::NoSection => CueProblem::NoSection {
            time_s: cue.time_s,
            slide: cue.slide,
        },
    })
}

/// The section a cue could belong to, looking up to [`SECTION_LEAD_MAX_S`] ahead: the section `section_for` finds, or the next
/// one when the cue comes within that time of its start and either an earlier cue already sits in the section `section_for`
/// finds or later (so this cue is not the first of that section, and may well be the first slide of the next one), or the cue's
/// slide is one the section it falls in does not hold but the next one does (`starts_next`: the Count Off holds only its blank
/// slide, so the first lyric cue a bar early belongs to the first verse, even though no cue came before it). A section's own
/// first cue is never moved on, however short the section.
pub(super) fn late_sections(
    sections: &[Section],
    sorted: &[LyricCue],
    starts_next: &dyn Fn(&LyricCue, usize) -> bool,
) -> Result<Vec<usize>, CueProblem> {
    let mut placed: Vec<usize> = Vec::with_capacity(sorted.len());
    for cue in sorted {
        let k = section_for(sections, cue)?;
        let far = sections
            .get(k + 1)
            .is_some_and(|next| next.start - SECTION_LEAD_MAX_S <= cue.time_s);
        let moves =
            far && (placed.last().is_some_and(|before| *before >= k) || starts_next(cue, k));
        placed.push(if moves { k + 1 } else { k });
    }
    Ok(placed)
}

/// Whether a cue in section position `k` belongs to the section after it by its slide alone: the file group its slide is in (the
/// `group_of` of the numbering the cues use) is not the one section `k` plays and is the one section `k + 1` plays.
fn plays_next(
    map: &SongMap,
    group_of: &dyn Fn(u32) -> Option<usize>,
    cue: &LyricCue,
    k: usize,
) -> bool {
    let Some(group) = group_of(cue.slide) else {
        return false;
    };
    map.arrangement.get(k).is_some_and(|here| *here != group)
        && map.arrangement.get(k + 1) == Some(&group)
}

/// The arrangement entry (the section) of each cue. A cue just before the next section starts and still inside the one before
/// goes by continuity: it continues the earlier section when its slide is the previous slide plus one and that section's group
/// (`room` cues of it, in the numbering the cues use) still has room, else it starts the next. That is also how the first slide
/// of a repeated section reaches its own repeat when it arrives a bar early.
pub(super) fn assign(
    map: &SongMap,
    sections: &[Section],
    sorted: &[LyricCue],
    room: &dyn Fn(usize) -> usize,
    group_of: &dyn Fn(u32) -> Option<usize>,
) -> Result<Vec<usize>, CueProblem> {
    let late = late_sections(sections, sorted, &|cue, k| {
        plays_next(map, group_of, cue, k)
    })?;
    let mut entry: Vec<usize> = Vec::with_capacity(sorted.len());
    let mut seen: Vec<Option<(u32, u32)>> = vec![None; sections.len()];
    for (i, cue) in sorted.iter().enumerate() {
        let late = late[i];
        let early = late
            .checked_sub(1)
            .filter(|before| cue.time_s < sections[*before].end);
        let pick = match early {
            Some(before)
                if i > 0
                    && entry[i - 1] == before
                    && sorted[i - 1].slide.checked_add(1) == Some(cue.slide)
                    && seen[before].is_some_and(|(low, high)| {
                        ((high.max(cue.slide) - low.min(cue.slide)) as usize)
                            < room(map.arrangement[before])
                    }) =>
            {
                before
            }
            _ => late,
        };
        seen[pick] = Some(match seen[pick] {
            Some((low, high)) => (low.min(cue.slide), high.max(cue.slide)),
            None => (cue.slide, cue.slide),
        });
        entry.push(pick);
    }
    Ok(entry)
}
