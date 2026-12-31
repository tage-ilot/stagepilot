//! Placing cues by their slide, in order (BUILD-20, root cause R1).
//!
//! Time is no identity. Playback sends a section's first slide up to a bar early, and a MultiTracks section map and its lyric cues
//! are authored apart from each other (Chorus 1 lyrics run 35 to 75 s against a 37.5 to 67.5 s section), so no section lookup by
//! time is reliable. A cue already names its slide, and the arrangement already has an order. The rule, for cues sorted by time:
//!
//! * the pointer `p` is the arrangement entry of the last placed cue (start 0);
//! * a cue whose slide entry `p` holds stays in `p`;
//! * else it goes to the first entry after `p` that holds the slide;
//! * else, if any entry holds the slide, to the entry nearest `p` (a backward jump: repeated lyrics);
//! * else it is a STRAY: no slide of the arrangement shows it. It is skipped and counted, and never fires another slide.
//!
//! Which occurrence of a repeated group is meant never changes what the audience sees (the same group is the same slide text), and a cue
//! is unshowable only when no entry holds its slide. The entries of this walk are a first guess: [`super::seats`] settles them for the
//! whole song, because the band sees the slide that comes next. Time stays what it
//! always was: WHEN to fire. The Playback section a cue falls in by time is kept for the status text only
//! ([`Step::playback_section`]).

use super::{
    Alignment, CuePlan, CueProblem, CueProblemAt, LyricCue, Section, SongMap, Step, StepKind,
    MIN_CUES,
};
use std::collections::BTreeMap;

/// The Playback section a time falls in, for the status text: the latest section starting at most [`super::SECTION_LEAD_S`] later,
/// the last section after the end, the first before the start.
pub fn playback_section(sections: &[Section], time_s: f64) -> usize {
    match super::section_at(sections, time_s) {
        Ok(k) => k,
        Err(CueProblemAt::AfterEnd) => sections.len().saturating_sub(1),
        Err(CueProblemAt::NoSection) => 0,
    }
}

/// The first of the entries after `p` that holds `group`, else the nearest entry to `p` that does (the earlier one on a tie).
fn entry_for_group(map: &SongMap, group: usize, p: usize) -> Option<usize> {
    let arrangement = map.arrangement();
    let holds = |entry: usize| arrangement.get(entry) == Some(&group);
    if holds(p) {
        return Some(p);
    }
    if let Some(next) = (p + 1..arrangement.len()).find(|e| holds(*e)) {
        return Some(next);
    }
    (0..arrangement.len())
        .filter(|e| holds(*e))
        .min_by_key(|e| (e.abs_diff(p), *e))
}

/// The arrangement entry of each cue (`None`: a stray). `group_of` says which file group a cue's slide is in.
pub fn walk(
    map: &SongMap,
    sorted: &[LyricCue],
    group_of: &dyn Fn(&LyricCue) -> Option<usize>,
) -> Vec<Option<usize>> {
    let mut p = 0;
    sorted
        .iter()
        .map(|cue| {
            let entry = group_of(cue).and_then(|group| entry_for_group(map, group, p));
            if let Some(entry) = entry {
                p = entry;
            }
            entry
        })
        .collect()
}

/// The steps for placed cues, and how many were left out. `raw_of` is the file's cue index a cue's slide number stands for.
pub(super) fn steps_of(
    map: &SongMap,
    sections: &[Section],
    sorted: &[LyricCue],
    entries: &[Option<usize>],
    raw_of: &dyn Fn(&LyricCue) -> usize,
) -> (Vec<Step>, usize) {
    let mut steps = Vec::with_capacity(sorted.len());
    let mut strays = 0;
    for (cue, entry) in sorted.iter().zip(entries) {
        let raw = raw_of(cue);
        let placed = entry.and_then(|e| map.flat_index(e, raw).map(|flat| (e, flat)));
        match placed {
            Some((entry, flat_index)) => steps.push(Step {
                time_s: cue.time_s,
                flat_index,
                raw,
                section_index: entry,
                playback_section: playback_section(sections, cue.time_s),
                kind: StepKind::Cue,
            }),
            None => strays += 1,
        }
    }
    (steps, strays)
}

/// What a song needs when cues were left out: not more than half of them (more is a template that does not fit the file, not an
/// Intro the arrangement cut), and enough left to follow.
pub(super) fn enough(
    steps: &[Step],
    strays: usize,
    mismatch: CueProblem,
) -> Result<(), CueProblem> {
    if strays * 2 > steps.len() + strays {
        return Err(mismatch);
    }
    if steps.len() < MIN_CUES {
        return Err(CueProblem::TooFew { cues: steps.len() });
    }
    Ok(())
}

/// The exact layout: Playback's slide number is the file's raw cue index.
pub fn exact(
    map: &SongMap,
    sections: &[Section],
    sorted: &[LyricCue],
    mismatch: CueProblem,
) -> Result<CuePlan, CueProblem> {
    let entries = walk(map, sorted, &|c| map.group_of_raw(c.slide as usize));
    let (steps, skipped) = steps_of(map, sections, sorted, &entries, &|c| c.slide as usize);
    enough(&steps, skipped, mismatch)?;
    Ok(CuePlan {
        steps,
        skipped,
        alignment: None,
        repaired: false,
        after_end: 0,
    })
}

/// The shift `d(s)` of each slide number (in `slides`, distinct and ascending) when the file has up to `extras` more cues than the
/// numbers say: slide `s` is the file's cue `s + d(s)`. Shifts never decrease along the slides; the placement that puts most slides on
/// cues with text wins (blank slides are the likely extras), then the smallest shifts. `None` when no shift fits inside the file.
pub fn shifts(map: &SongMap, slides: &[u32], extras: usize) -> Option<BTreeMap<u32, usize>> {
    let total = map.cue_total();
    let on_text = |slide: u32, d: usize| {
        let raw = slide as usize + d;
        map.group_of_raw(raw)
            .and_then(|g| map.groups()[g].has_text.get(raw - map.group_start[g]))
            .copied()
            .unwrap_or(false)
    };
    // Shifts never decrease along the slides. `best[i][d]` is the best value of slides 0..=i with slide i at shift d (the most
    // slides on text, then the smallest sum of shifts), `from[i][d]` the shift of slide i - 1 that led to it.
    type Value = (usize, std::cmp::Reverse<usize>);
    let width = extras + 1;
    let mut best: Vec<Vec<Option<Value>>> = vec![vec![None; width]; slides.len()];
    let mut from: Vec<Vec<usize>> = vec![vec![0; width]; slides.len()];
    for (i, slide) in slides.iter().enumerate() {
        for d in 0..width {
            if *slide as usize + d >= total {
                break;
            }
            let hit = usize::from(on_text(*slide, d));
            let before = if i == 0 {
                Some((0, 0, 0))
            } else {
                (0..=d)
                    .filter_map(|e| {
                        best[i - 1][e].map(|(hits, std::cmp::Reverse(sum))| (hits, sum, e))
                    })
                    .max_by_key(|(hits, sum, e)| {
                        (*hits, std::cmp::Reverse(*sum), std::cmp::Reverse(*e))
                    })
            };
            if let Some((hits, sum, e)) = before {
                best[i][d] = Some((hits + hit, std::cmp::Reverse(sum + d)));
                from[i][d] = e;
            }
        }
    }
    let last = slides.len().checked_sub(1)?;
    let mut d = (0..width)
        .filter_map(|d| best[last][d].map(|value| (value, d)))
        .max_by_key(|(value, d)| (*value, std::cmp::Reverse(*d)))
        .map(|(_, d)| d)?;
    let mut shift_of: BTreeMap<u32, usize> = BTreeMap::new();
    for i in (0..slides.len()).rev() {
        shift_of.insert(slides[i], d);
        d = from[i][d];
    }
    Some(shift_of)
}

/// The sections a cue may belong to by its time: the one it falls in, and the next one when that starts within the time Playback sends
/// a first slide ahead (then the time says nothing).
pub(super) fn by_time(sections: &[Section], time_s: f64) -> std::ops::RangeInclusive<usize> {
    let k = playback_section(sections, time_s);
    let next = sections
        .get(k + 1)
        .is_some_and(|s| s.start - super::SECTION_LEAD_MAX_S <= time_s);
    k..=k + usize::from(next)
}

/// See [`settle`].
const MAX_PLACES: usize = 2;

/// The shift of every slide number: ONE place for it, so the follower and the arrangement the import builds cannot disagree. They are
/// the ones [`shifts`] gives, or the ones the sections speak for when those do not fit them: a slide someone added WITH text makes every
/// later cue land one slide early, so the first cue of nearly every section lands in the group before. Counted per slide: one point for
/// a slide with text, one for a group that plays in the section its cues fall in. When something is clearly better, but in more than one
/// way, it is [`CueProblem::AddedText`].
///
/// * Nothing added and some slides at the end never cued is the plainest reading: it is taken whenever it is among the best ones (a
///   real song with a blank slide that HAS a cue, and slides at its end that have none, was one slide off from there on).
/// * Slides that seem added in more than [`MAX_PLACES`] places are not added slides but a file divided into slides in another way than
///   Playback's cues (a real song: 11 slides in a Chorus where the cues count 8, 5 in a Bridge where they count 6). The sections say
///   which group a cue is in, but nothing says which of the group's slides it means: [`CueProblem::Divided`].
pub(crate) fn settle(
    map: &SongMap,
    sections: &[Section],
    sorted: &[LyricCue],
    extras: usize,
) -> Result<BTreeMap<u32, usize>, CueProblem> {
    let mut slides: Vec<u32> = sorted.iter().map(|c| c.slide).collect();
    slides.sort_unstable();
    slides.dedup();
    let plain = shifts(map, &slides, extras).ok_or(CueProblem::Mismatch {
        max_slide: slides.last().copied().unwrap_or(0),
        file_cues: map.cue_total(),
    })?;
    let normal = crate::pro_file::normalise;
    // One entry per section, unless the names say that the two lists only happen to be of one length.
    let known = |k: usize| {
        let name = normal(&sections[k].name);
        map.groups().iter().any(|g| normal(&g.name) == name)
    };
    let one_each = map.arrangement().len() == sections.len()
        && (0..sections.len())
            .filter(|k| known(*k))
            .all(|k| normal(&sections[k].name) == normal(&map.groups()[map.arrangement()[k]].name));
    let plays = |k: usize, g: usize| {
        if one_each {
            map.arrangement()[k] == g
        } else {
            normal(&sections[k].name) == normal(&map.groups()[g].name)
        }
    };
    let worth = |slide: u32, d: usize| -> Option<usize> {
        let raw = slide as usize + d;
        let g = map.group_of_raw(raw)?;
        let text = map.groups()[g].has_text[raw - map.group_start[g]];
        let (mut cues, mut fit) = (0, 0);
        for cue in sorted.iter().filter(|c| c.slide == slide) {
            cues += 1;
            fit += usize::from(by_time(sections, cue.time_s).any(|k| plays(k, g)));
        }
        Some(usize::from(text) + usize::from(fit * 2 > cues))
    };
    // `best[i][d]`: the most points of slides i.. when slide i has shift d and shifts never decrease.
    let table: Vec<Vec<Option<usize>>> = slides
        .iter()
        .map(|s| (0..=extras).map(|d| worth(*s, d)).collect())
        .collect();
    let mut best = table.clone();
    for i in (0..slides.len().saturating_sub(1)).rev() {
        for d in 0..=extras {
            let after = (d..=extras).filter_map(|e| best[i + 1][e]).max();
            best[i][d] = table[i][d].zip(after).map(|(own, after)| own + after);
        }
    }
    let path = |last: bool| -> Option<Vec<usize>> {
        let mut from = 0;
        best.iter()
            .map(|row| {
                let most = (from..=extras).filter_map(|d| row[d]).max()?;
                let mut ways = (from..=extras).filter(|d| row[*d] == Some(most));
                from = if last { ways.next_back() } else { ways.next() }?;
                Some(from)
            })
            .collect()
    };
    let (Some(low), Some(high)) = (path(false), path(true)) else {
        return Ok(plain);
    };
    let points = |ds: &mut dyn Iterator<Item = usize>| -> usize {
        ds.enumerate().filter_map(|(i, d)| table[i][d]).sum()
    };
    let have = points(&mut slides.iter().map(|s| plain[s]));
    if points(&mut low.iter().copied()) < have + 2 {
        return Ok(plain);
    }
    let places = |ds: &[usize]| {
        usize::from(ds[0] > 0) + ds.windows(2).filter(|pair| pair[1] > pair[0]).count()
    };
    if places(&low) > MAX_PLACES {
        return Err(CueProblem::Divided);
    }
    if low != high && places(&low) > 0 {
        return Err(CueProblem::AddedText);
    }
    Ok(slides.iter().copied().zip(low).collect())
}

/// The cues of one song when the file has extra slides: Playback numbers the ORIGINAL layout, in file-group order, with no extras;
/// the file has `extras` more cues. A slide `s` is the file's cue `s + d(s)`, where `d(s)` is the number of extra cues in front of
/// it, so `d` never decreases from one slide to the next.
///
/// 1. For each distinct slide the shifts `0..=extras` that stay inside the file are possible. The placement that puts most slides
///    on cues with text wins (blank slides are the likely extras), then the smallest shifts, with `d` never decreasing.
/// 2. The cues are then placed by the walk on the file cues `s + d`. A cue on a group the arrangement does not play is a stray.
/// 3. A group with no cue (never sampled, like the Count Off) takes the previous shift; a group before the first one that has cues
///    takes that one's shift when the groups in between hold only blank slides, else 0.
///
/// When that does not fit the sections (an added slide with text) the sections decide, or the song is refused ([`settle`]).
///
/// `Err(mismatch)` when more than half of the cues are strays; the song is then not followed by cues.
pub fn align(
    map: &SongMap,
    sections: &[Section],
    sorted: &[LyricCue],
    extras: usize,
    mismatch: CueProblem,
) -> Result<CuePlan, CueProblem> {
    let shift_of = settle(map, sections, sorted, extras)?;
    let raw_of = |c: &LyricCue| c.slide as usize + shift_of.get(&c.slide).copied().unwrap_or(0);
    let entries = walk(map, sorted, &|c| map.group_of_raw(raw_of(c)));
    let (steps, skipped) = steps_of(map, sections, sorted, &entries, &raw_of);
    enough(&steps, skipped, mismatch)?;

    // The alignment: which groups the slides landed in, and what to look at.
    let groups = map.groups().len();
    let mut landed: Vec<std::collections::BTreeSet<usize>> = vec![Default::default(); groups];
    let mut first_shift: Vec<Option<usize>> = vec![None; groups];
    let mut smallest: Vec<Option<u32>> = vec![None; groups];
    for (cue, entry) in sorted.iter().zip(&entries) {
        if entry.is_none() {
            continue;
        }
        let raw = raw_of(cue);
        let Some(g) = map.group_of_raw(raw) else {
            continue;
        };
        landed[g].insert(raw);
        let d = shift_of.get(&cue.slide).copied().unwrap_or(0);
        if smallest[g].is_none_or(|first| cue.slide < first) {
            smallest[g] = Some(cue.slide);
            first_shift[g] = Some(d);
        }
    }
    let uncertain: Vec<bool> = (0..groups)
        .map(|g| !landed[g].is_empty() && landed[g].len() < map.groups()[g].cues)
        .collect();
    let check = steps
        .iter()
        .filter(|s| map.group_of_raw(s.raw).is_some_and(|g| uncertain[g]))
        .map(|s| s.playback_section)
        .min();
    let check_section = check
        .or_else(|| steps.first().map(|s| s.playback_section))
        .unwrap_or(0);
    let mut shifts = vec![0usize; groups];
    let mut previous = None;
    for g in 0..groups {
        if let Some(d) = first_shift[g] {
            previous = Some(d);
        }
        shifts[g] = previous.unwrap_or(0);
    }
    if let Some(first) = first_shift.iter().position(Option::is_some) {
        let d = first_shift[first].unwrap_or(0);
        for g in (0..first).rev() {
            if map.groups()[g].has_text.iter().any(|t| *t) {
                break;
            }
            shifts[g] = d;
        }
    }
    Ok(CuePlan {
        steps,
        skipped,
        repaired: false,
        after_end: 0,
        alignment: Some(Alignment {
            extras,
            shifts,
            check_section,
            uncertain: uncertain.iter().any(|u| *u),
            lines: None,
            by_section: false,
        }),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::follow::{cue_plan, FileGroup};

    /// A small deterministic generator (no new dependency).
    struct Lcg(u64);
    impl Lcg {
        fn next(&mut self, below: usize) -> usize {
            self.0 = self
                .0
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            ((self.0 >> 33) as usize) % below.max(1)
        }
    }

    fn group(i: usize, cues: usize) -> FileGroup {
        FileGroup {
            uuid: format!("g{i}"),
            name: format!("G{i}"),
            cues,
            has_text: vec![true; cues],
            lines: vec![1; cues],
        }
    }

    /// The raw cue each flat slide of the arrangement is, worked out without `flat_index`.
    fn raw_at(map: &SongMap, flat: usize) -> usize {
        let mut base = 0;
        for g in map.arrangement() {
            let n = map.groups()[*g].cues;
            if flat < base + n {
                let first: usize = map.groups()[..*g].iter().map(|g| g.cues).sum();
                return first + flat - base;
            }
            base += n;
        }
        usize::MAX
    }

    #[test]
    fn whatever_the_arrangement_and_the_cues_a_step_fires_the_slide_its_cue_names() {
        let mut rng = Lcg(7);
        let mut placed_some = 0;
        for round in 0..400 {
            let groups: Vec<FileGroup> = (0..2 + rng.next(5))
                .map(|i| group(i, 1 + rng.next(5)))
                .collect();
            let total: usize = groups.iter().map(|g| g.cues).sum();
            // Some groups are not played at all; others repeat, in any order.
            let arrangement: Vec<usize> = (0..1 + rng.next(8))
                .map(|_| rng.next(groups.len()))
                .collect();
            let map = SongMap::new(groups, arrangement).unwrap();
            let mut t = 0.0;
            let mut cues: Vec<LyricCue> = (0..3 + rng.next(30))
                .map(|_| {
                    t += 0.5 + rng.next(40) as f64 / 10.0;
                    LyricCue {
                        time_s: t,
                        slide: rng.next(total) as u32,
                    }
                })
                .collect();
            // The last slide is always cued, so the numbering is the file's own.
            cues.push(LyricCue {
                time_s: t + 1.0,
                slide: total as u32 - 1,
            });
            let sections = [Section {
                name: "A".into(),
                start: 0.0,
                end: t + 10.0,
            }];
            let Ok(plan) = cue_plan(&map, &sections, &cues) else {
                continue;
            };
            placed_some += 1;
            for step in &plan.steps {
                assert_eq!(
                    raw_at(&map, step.flat_index),
                    step.raw,
                    "round {round}: {step:?}"
                );
                assert!(
                    cues.iter()
                        .any(|c| c.slide as usize == step.raw && c.time_s == step.time_s),
                    "round {round}: {step:?} is no cue"
                );
                assert_eq!(
                    map.arrangement()[step.section_index],
                    map.group_of_raw(step.raw).unwrap()
                );
            }
            // A cue is left out only when no entry holds its slide.
            let shown: Vec<usize> = map.arrangement().to_vec();
            let strays = cues
                .iter()
                .filter(|c| {
                    !map.group_of_raw(c.slide as usize)
                        .is_some_and(|g| shown.contains(&g))
                })
                .count();
            assert_eq!(plan.skipped, strays, "round {round}");
            assert_eq!(plan.steps.len() + plan.skipped, cues.len(), "round {round}");
            // Time order, and the pointer only goes back for a lyric an earlier entry holds.
            assert!(plan.steps.windows(2).all(|w| w[0].time_s <= w[1].time_s));
        }
        assert!(placed_some > 100, "{placed_some} rounds placed");
    }

    #[test]
    fn the_pointer_stays_goes_forward_then_back() {
        // Entries: A B A C. Slides: A 0-1, B 2-3, C 4.
        let map = SongMap::new(
            vec![group(0, 2), group(1, 2), group(2, 1)],
            vec![0, 1, 0, 2],
        )
        .unwrap();
        let cue = |t: f64, slide: u32| LyricCue { time_s: t, slide };
        let cues = [
            cue(1.0, 0),
            cue(2.0, 1),
            cue(3.0, 2),
            cue(4.0, 0),
            cue(5.0, 4),
            cue(6.0, 3),
        ];
        let entries = walk(&map, &cues, &|c| map.group_of_raw(c.slide as usize));
        // 0, 1: A (entry 0); 2: B (1); 0: the next A after B (2); 4: C (3); 3: B again, backward: the nearest B is entry 1.
        assert_eq!(
            entries,
            [Some(0), Some(0), Some(1), Some(2), Some(3), Some(1)]
        );
    }
}
