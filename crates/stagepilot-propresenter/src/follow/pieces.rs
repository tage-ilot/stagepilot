//! A cue list and an arrangement that plays pieces of the recording twice or in another order (AG-35).
//!
//! [`super::clock`] maps a list on the original recording's clock through CUTS, where a second of the recording is played once or
//! never. Where a piece is played twice, every later second of the recording comes later than it sits in it, so a list followed as it
//! is runs ahead of the song by the length of the repeat (measured: 14.4 s after the first repeat, 28.8 s after the second one, with
//! nothing said).
//!
//! * [`to_played`]: every piece shows its own cues at its own place, so a cue in a piece that is played twice is shown both times.
//! * The first slide of a section comes up to [`SECTION_LEAD_MAX_S`] before it, so it sits at the end of the piece BEFORE it in the
//!   recording. It belongs to the section it leads into ([`Leads`]): it is shown before every play of that section, and not at the end
//!   of a play that something else follows.
//! * [`with_repeats`]: a list Playback made while the song was loaded has the cues of a repeated piece at ONE of its plays only
//!   (measured once: the last one; the first play had none, so the last lyric of the section before stayed up all through it). A play
//!   without a cue of its own gets those of the play that has them.

use super::clock::{sorted_by_time, Segment};
use super::{lines, walk, LyricCue, Section, SongMap, MAX_EXTRA_CUES, SECTION_LEAD_MAX_S};
use crate::pro_file::normalise;
use std::collections::BTreeMap;
use std::ops::Range;

/// Two pieces follow each other in the recording when the end of one and the start of the next are this close (seconds).
const JOIN_S: f64 = 0.05;

fn close(a: f64, b: f64) -> bool {
    (a - b).abs() <= JOIN_S
}

/// The played pieces, one per section, whatever their order; `None` when a range is missing or is not as long as its section (a loop).
pub(super) fn pieces(
    sections: &[Section],
    original: &[Option<(f64, f64)>],
) -> Option<Vec<Segment>> {
    if original.len() != sections.len() || sections.is_empty() {
        return None;
    }
    sections
        .iter()
        .zip(original)
        .map(|(section, span)| {
            let (from, to) = (*span)?;
            let fits = from.is_finite()
                && to.is_finite()
                && to > from
                && ((section.end - section.start) - (to - from)).abs() <= 0.1;
            fits.then_some(Segment {
                from,
                to,
                start: section.start,
            })
        })
        .collect()
}

/// The sections as they sit in the recording, each once.
pub(super) fn recorded(sections: &[Section], segments: &[Segment]) -> Vec<Section> {
    let mut out: Vec<Section> = Vec::new();
    for (section, s) in sections.iter().zip(segments) {
        if !out
            .iter()
            .any(|o| o.name == section.name && close(o.start, s.from) && close(o.end, s.to))
        {
            out.push(Section {
                name: section.name.clone(),
                start: s.from,
                end: s.to,
            });
        }
    }
    out.sort_by(|a, b| a.start.total_cmp(&b.start));
    out
}

/// The file group of every slide number of a list whose times are on the clock of `sections`; empty when the numbers do not say (a
/// Lyrics Bus template that does not fit the file).
pub(super) fn groups_of(
    map: &SongMap,
    sections: &[Section],
    cues: &[LyricCue],
) -> BTreeMap<u32, usize> {
    let mut slides: Vec<u32> = cues.iter().map(|c| c.slide).collect();
    slides.sort_unstable();
    slides.dedup();
    let Some(numbered) = slides.last().map(|s| *s as usize + 1) else {
        return BTreeMap::new();
    };
    let total = map.cue_total();
    if numbered != total {
        if let Some(group) = lines::numbered_by_lines(map, numbered) {
            return slides.iter().map(|s| (*s, group[*s as usize])).collect();
        }
    }
    if numbered > total || total - numbered > MAX_EXTRA_CUES {
        return BTreeMap::new();
    }
    let Ok(shift) = walk::settle(map, sections, cues, total - numbered) else {
        return BTreeMap::new();
    };
    slides
        .iter()
        .filter_map(|s| Some((*s, map.group_of_raw(*s as usize + shift.get(s)?)?)))
        .collect()
}

/// Finds the cues before a boundary that already belong to the section after it.
struct Leads<'a> {
    map: &'a SongMap,
    cues: &'a [LyricCue],
    groups: BTreeMap<u32, usize>,
}

impl Leads<'_> {
    /// Whether cue `i` starts something new after the cue before it: another group, or its own group again. `None`: not known.
    fn starts(&self, i: usize) -> Option<bool> {
        let Some(before) = i.checked_sub(1).map(|b| self.cues[b].slide) else {
            return Some(true);
        };
        let slide = self.cues[i].slide;
        match (self.groups.get(&before), self.groups.get(&slide)) {
            (Some(a), Some(b)) => Some(a != b || slide <= before),
            _ if slide != before.saturating_add(1) => Some(true),
            _ => None,
        }
    }

    /// The cues that lead into the section `next`, which starts at `at` where `here` ends (`None`: a piece that is not played, so its
    /// name is not known). The result is `None` when it cannot be told whether the last cue before `at` does.
    fn before(&self, at: f64, here: Option<&str>, next: Option<&str>) -> Option<Range<usize>> {
        let end = self.cues.partition_point(|c| c.time_s < at);
        for i in (0..end).rev() {
            if self.cues[i].time_s < at - SECTION_LEAD_MAX_S {
                break;
            }
            if !self.starts(i)? {
                continue;
            }
            // A slide of a group named like the section it is in, and not like the next one, is that section's own. When the next one
            // is not played its name is not known: then it is the section's own unless the cue before was that already.
            let named = |i: usize, section: Option<&str>| {
                let group = self.groups.get(&self.cues[i].slide);
                let name = group.map(|g| normalise(&self.map.groups()[*g].name));
                name.is_some() && section.map(normalise) == name
            };
            let goes_on = match next {
                Some(_) => named(i, next),
                None => i > 0 && named(i - 1, here),
            };
            if named(i, here) && !goes_on {
                break;
            }
            return Some(i..end);
        }
        Some(end..end)
    }
}

/// A list on the recording's clock as the arrangement plays it.
pub(super) struct Played {
    pub cues: Vec<LyricCue>,
    /// Cues no piece plays.
    pub strays: usize,
    /// Where the arrangement leaves the recording's order it could not be told whose the last cue is.
    pub unsure: bool,
}

/// See the module doc. `cues` are in time order; `sections` give the names of the pieces.
pub(super) fn to_played(
    map: &SongMap,
    sections: &[Section],
    segments: &[Segment],
    cues: &[LyricCue],
) -> Played {
    let leads = Leads {
        map,
        cues,
        groups: groups_of(map, &recorded(sections, segments), cues),
    };
    let name = |k: Option<usize>| k.map(|k| sections[k].name.as_str());
    let mut unsure = false;
    let mut leads_into = |at: f64| {
        let here = name(segments.iter().position(|s| close(s.to, at)));
        let next = name(segments.iter().position(|s| close(s.from, at)));
        leads.before(at, here, next).unwrap_or_else(|| {
            unsure = true;
            0..0
        })
    };
    let mut used = vec![false; cues.len()];
    let mut out = Vec::with_capacity(cues.len());
    for (k, s) in segments.iter().enumerate() {
        let next = segments.get(k + 1).filter(|n| close(s.to, n.from));
        let goes_on = k > 0 && close(segments[k - 1].to, s.from);
        let to = next.map_or(s.to, |n| n.from);
        // What leads into a section that does not come next here is not shown here.
        let elsewhere = match next {
            Some(_) => 0..0,
            None => leads_into(s.to),
        };
        let lead = if goes_on { 0..0 } else { leads_into(s.from) };
        let own = (0..cues.len()).filter(|i| {
            s.from <= cues[*i].time_s && cues[*i].time_s < to && !elsewhere.contains(i)
        });
        for i in lead.chain(own) {
            used[i] = true;
            out.push(LyricCue {
                time_s: (s.start + (cues[i].time_s - s.from)).max(0.0),
                slide: cues[i].slide,
            });
        }
    }
    Played {
        cues: sorted_by_time(out),
        strays: used.iter().filter(|used| !**used).count(),
        unsure,
    }
}

/// A list read as being on the played clock already.
pub(super) struct AsPlayed {
    /// The list, with every play of a repeated piece that has no cue of its own given those of a play that has them.
    pub cues: Vec<LyricCue>,
    /// Two plays of one piece show different slides: Playback does not make such a list.
    pub conflict: bool,
}

/// See the module doc.
pub(super) fn with_repeats(
    map: &SongMap,
    sections: &[Section],
    segments: &[Segment],
    cues: &[LyricCue],
) -> AsPlayed {
    let leads = Leads {
        map,
        cues,
        groups: groups_of(map, sections, cues),
    };
    let name = |k: Option<usize>| Some(sections.get(k?)?.name.as_str());
    let leads_into = |k: usize| {
        let at = sections.get(k).map_or(f64::INFINITY, |s| s.start);
        leads
            .before(at, name(k.checked_sub(1)), name(Some(k)))
            .unwrap_or(0..0)
    };
    let own: Vec<Vec<usize>> = sections
        .iter()
        .enumerate()
        .map(|(k, s)| {
            let after = leads_into(k + 1);
            (0..cues.len())
                .filter(|i| {
                    s.start <= cues[*i].time_s && cues[*i].time_s < s.end && !after.contains(i)
                })
                .collect()
        })
        .collect();
    let twins = |j: usize, k: usize| {
        close(segments[j].from, segments[k].from) && close(segments[j].to, segments[k].to)
    };
    let shows = |k: usize| own[k].iter().map(|i| cues[*i].slide);
    let mut conflict = false;
    let mut out = cues.to_vec();
    for k in 0..sections.len() {
        conflict |= (0..k).any(|j| {
            twins(j, k) && !own[j].is_empty() && !own[k].is_empty() && !shows(j).eq(shows(k))
        });
        if !own[k].is_empty() || !leads_into(k).is_empty() {
            continue;
        }
        // A piece may have one cue only, its first slide, which comes a moment before it (AG-36).
        let has_cues = |j: usize| !own[j].is_empty() || !leads_into(j).is_empty();
        let twin = (0..sections.len()).find(|j| *j != k && twins(*j, k) && has_cues(*j));
        let Some(j) = twin else { continue };
        for i in leads_into(j).chain(own[j].iter().copied()) {
            out.push(LyricCue {
                time_s: (sections[k].start + (cues[i].time_s - sections[j].start)).max(0.0),
                slide: cues[i].slide,
            });
        }
    }
    AsPlayed {
        cues: sorted_by_time(out),
        conflict,
    }
}

/// Whether two lists show the same slides at the same times.
pub(super) fn same_list(a: &[LyricCue], b: &[LyricCue]) -> bool {
    a.len() == b.len()
        && a.iter()
            .zip(b)
            .all(|(a, b)| a.slide == b.slide && close(a.time_s, b.time_s))
}
