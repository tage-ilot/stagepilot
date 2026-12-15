//! Following a song whose cues are neither the file's own numbering nor a whole number of lines per slide (a real 4 Line series:
//! the Father's House file has 8 one-line slides in a verse and Playback's 4 Line template cues 4 of them in a verse, 3 in a
//! chorus, 2 in a bridge, 1 in a tag). The count of cues per section is not the file's count divided by anything, so one global
//! ratio cannot map it. Instead each section is mapped on its own: Playback's slide `j` of a group of `c` slides shows the file's
//! text slides `[j * m / c, (j + 1) * m / c)` of that group's `m` text slides, fired in turn and evenly spaced up to the next cue
//! (the way [`super::lines::by_lines`] does when one slide covers several).
//!
//! It is the last try, after the exact layout, the extra slides and the lines: a song is followed this way only when every section
//! is consistent (each section's slides run one after the other, a repeated group starts at the same slide, groups follow each
//! other in the file's order, every section that has words has cues, no section has more slides than the file's group or more than [`MAX_SPREAD`] file slides to one
//! cue). Anything else stays refused and is not followed: a wrong slide is never shown.

use super::{Alignment, CuePlan, CueProblem, LyricCue, Section, SongMap, Step, StepKind};

/// The most file slides one Playback slide may stand for (a 4 Line template at most holds four one-line slides).
pub const MAX_SPREAD: usize = 4;

/// The file slide numbers (raw cue index inside the group) of the group's text slides; a group with no text is its first cue.
fn text_cues(map: &SongMap, g: usize) -> Vec<usize> {
    let group = &map.groups[g];
    let text: Vec<usize> = group
        .lines
        .iter()
        .enumerate()
        .filter(|(_, lines)| **lines > 0)
        .map(|(i, _)| i)
        .collect();
    if text.is_empty() && group.cues > 0 {
        vec![0]
    } else {
        text
    }
}

/// The steps that follow `sorted` section by section, or `mismatch` when the cues do not fit the file that way.
pub fn by_sections(
    map: &SongMap,
    sections: &[Section],
    sorted: &[LyricCue],
    mismatch: CueProblem,
) -> Result<CuePlan, CueProblem> {
    if map.arrangement.len() != sections.len() || sorted.is_empty() {
        return Err(mismatch);
    }
    let entry = super::by_time::late_sections(sections, sorted, &|_, _| false)?;
    let mut in_section: Vec<Vec<usize>> = vec![Vec::new(); sections.len()];
    for (i, k) in entry.iter().enumerate() {
        in_section[*k].push(i);
    }
    // Per file group: the slide its first play starts at, and the most slides any play of it has.
    let mut base: Vec<Option<u32>> = vec![None; map.groups.len()];
    let mut slides: Vec<usize> = vec![0; map.groups.len()];
    for (k, cues) in in_section.iter().enumerate() {
        let Some(first) = cues.first() else {
            // A section with words and no cue at all is not followed: the cues stop short of the file.
            if map.groups[map.arrangement[k]].text_lines() > 0 {
                return Err(mismatch);
            }
            continue;
        };
        let low = sorted[*first].slide;
        // A section's slides run one after the other.
        for (n, i) in cues.iter().enumerate() {
            if u64::from(sorted[*i].slide) != u64::from(low) + n as u64 {
                return Err(mismatch);
            }
        }
        let g = map.arrangement[k];
        match base[g] {
            None => base[g] = Some(low),
            // A repeat of a group starts where the group started.
            Some(b) if b != low => return Err(mismatch),
            Some(_) => {}
        }
        slides[g] = slides[g].max(cues.len());
    }
    // Groups are numbered one after the other, in the file's order, and each holds the slides it is played with.
    let mut before: Option<u64> = None;
    for g in 0..map.groups.len() {
        let Some(low) = base[g] else { continue };
        if before.is_some_and(|b| u64::from(low) <= b) {
            return Err(mismatch);
        }
        before = Some(u64::from(low) + slides[g] as u64 - 1);
        let (c, m) = (slides[g], text_cues(map, g).len());
        let blank = map.groups[g].text_lines() == 0;
        let fits = if blank {
            c == 1 && m == 1
        } else {
            c <= m && m <= c * MAX_SPREAD
        };
        if !fits {
            return Err(mismatch);
        }
    }
    let mut steps: Vec<Step> = Vec::with_capacity(sorted.len());
    for (i, cue) in sorted.iter().enumerate() {
        let k = entry[i];
        let g = map.arrangement[k];
        let text = text_cues(map, g);
        let (c, m) = (slides[g], text.len());
        let j = (cue.slide - base[g].unwrap_or(cue.slide)) as usize;
        let mut targets: Vec<usize> =
            text[j * m / c..((j + 1) * m / c).max(j * m / c + 1)].to_vec();
        if targets.first().is_some_and(|first| {
            steps.last().map(|s| s.flat_index) == Some(map.entry_base[k] + first)
        }) {
            targets.remove(0);
        }
        if targets.is_empty() {
            continue;
        }
        // The file's slides of this one, evenly spaced from this cue to the next one (or the end of the section).
        let next = sorted[i + 1..]
            .iter()
            .map(|c| c.time_s)
            .find(|t| *t > cue.time_s);
        let limit = next.map_or(sections[k].end, |t| t.min(sections[k].end));
        let span = (limit - cue.time_s).max(0.0);
        let count = targets.len();
        for (n, inside) in targets.into_iter().enumerate() {
            steps.push(Step {
                time_s: cue.time_s + span * n as f64 / count as f64,
                flat_index: map.entry_base[k] + inside,
                raw: map.group_start[g] + inside,
                section_index: k,
                playback_section: k,
                kind: StepKind::Cue,
            });
        }
    }
    if steps.is_empty() {
        return Err(mismatch);
    }
    let check_section = steps.first().map_or(0, |s| s.playback_section);
    Ok(CuePlan {
        skipped: 0,
        repaired: false,
        after_end: 0,
        steps,
        alignment: Some(Alignment {
            extras: 0,
            shifts: vec![0; map.groups.len()],
            check_section,
            uncertain: false,
            lines: None,
            by_section: true,
        }),
    })
}
