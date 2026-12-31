//! Playback's slide numbers for a file that is divided a little differently.
//!
//! Playback numbers the slides of MultiTracks' own template. A song file with the same groups may have a line cut in two, or two lines
//! on one slide, in a group or two; from there on every number is off, and no rule by totals ([`super::walk`]) or by lines
//! ([`super::lines`]) can say where. The groups can: Playback numbers them in file order, a group's first number is sent when a
//! section of that name begins, and its other numbers inside such a section. So:
//!
//! 1. [`counts`]: how many numbers each group has. Of all the ways to share the numbers out, the one whose cues fit the sections best
//!    with the fewest groups differing from the file. Two groups that differ in opposite ways are found too, although the totals agree.
//! 2. [`share`]: in a group that differs, which slides a number stands for: by how long the cue stays up against how long the words
//!    are (or how long the same words stay up elsewhere in the song), and by a line that starts in lower case going with the one before.
//! 3. A number that stands for two slides shows the second one in between, at the share of the time its words take.
//!
//! It is only asked when every other rule refused the song, and it refuses too when the cues do not fit well ([`MAX_COST`]).

use super::{
    is_click, walk, Alignment, CuePlan, CueProblem, LyricCue, Section, SongMap, Step, StepKind,
    MIN_CUES,
};
use crate::pro_file::{base_word, normalise};
use std::collections::{BTreeMap, BTreeSet};

/// What a slide says, as far as its place among the numbers needs it.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SlideText {
    /// Its letters and digits in lower case.
    pub words: String,
    /// It starts in lower case: the line before goes on.
    pub goes_on: bool,
}

/// A fit that costs more than this is no fit. On real songs a right one costs 0 to 5; a file with other words costs 30 and more.
const MAX_COST: f64 = 8.0;
/// A short song fits nearly anything a little: it may cost 1 per this many numbers.
const NUMBERS_PER_COST: f64 = 6.0;
/// How early a cue may be for a section, in seconds.
const LEAD_S: f64 = 5.0;
/// The most slides one number may stand for.
const MAX_JOINED: usize = 4;
/// How long the last cue is taken to stay up.
pub(super) const LAST_S: f64 = 8.0;
/// How long a letter is sung when the song does not say, in seconds.
pub(super) const PER_LETTER_S: f64 = 0.17;

struct Block {
    kind: String,
    name: String,
    /// Raw index of its first slide.
    start: usize,
    cues: usize,
    /// The arrangement plays it.
    played: bool,
    /// Positions in the group of the slides with words. Playback numbers no slide that only shows a note sign between two lines.
    text: Vec<usize>,
}

impl Block {
    /// The numbers it has when the file is divided as Playback's template.
    fn expected(&self) -> usize {
        if self.text.is_empty() {
            self.cues.min(1)
        } else {
            self.text.len()
        }
    }
}

fn kind_of(name: &str) -> String {
    let name = normalise(name);
    if is_click(&name) || name == "countoff" {
        String::new()
    } else {
        base_word(&name)
    }
}

fn blocks(map: &SongMap, texts: &[SlideText]) -> Vec<Block> {
    map.groups()
        .iter()
        .zip(&map.group_start)
        .enumerate()
        .map(|(g, (group, start))| Block {
            played: map.arrangement().contains(&g),
            kind: kind_of(&group.name),
            name: normalise(&group.name),
            start: *start,
            cues: group.cues,
            text: (0..group.cues)
                .filter(|i| !texts[start + i].words.is_empty())
                .collect(),
        })
        .collect()
}

/// How badly cues fit the sections, by group.
struct Fit<'a> {
    blocks: &'a [Block],
    sections: Vec<(String, String, f64, f64)>,
    /// Per slide number: its cues' times, each with the time of the cue before.
    times: BTreeMap<usize, Vec<(f64, Option<f64>)>>,
}

impl<'a> Fit<'a> {
    fn new(blocks: &'a [Block], sections: &[Section], sorted: &[LyricCue]) -> Self {
        let mut times: BTreeMap<usize, Vec<(f64, Option<f64>)>> = BTreeMap::new();
        let mut before = None;
        for cue in sorted {
            times
                .entry(cue.slide as usize)
                .or_default()
                .push((cue.time_s, before));
            before = Some(cue.time_s);
        }
        Self {
            blocks,
            sections: sections
                .iter()
                .map(|s| (kind_of(&s.name), normalise(&s.name), s.start, s.end))
                .collect(),
            times,
        }
    }

    /// One cue as the first (or another) number of a group.
    fn one(&self, time: f64, before: Option<f64>, block: &Block, first: bool) -> f64 {
        let mut best: Option<f64> = None;
        let mut named = false;
        for (k, (kind, name, start, end)) in self.sections.iter().enumerate() {
            if *kind != block.kind {
                continue;
            }
            named = true;
            if time < start - LEAD_S || time >= *end {
                continue;
            }
            let late = time - start;
            // A cue just ahead of the section, with this one close behind it, is the likelier first one.
            let second =
                before.is_some_and(|b| time - b <= 2.8 + late && b < *start && start - b <= 2.8);
            let mut cost = if first {
                if late < -3.5 {
                    0.6
                } else if late <= 0.35 {
                    0.0
                } else if second {
                    0.8
                } else if late <= 1.6 {
                    0.0
                } else {
                    (0.25 * (late - 1.6)).min(1.5)
                }
            } else if late < -0.4 {
                2.5
            } else if late > 1.0
                && self
                    .sections
                    .get(k + 1)
                    .is_some_and(|next| (0.0..=2.6).contains(&(next.2 - time)))
            {
                // Just before the next section: likelier that one's first slide.
                1.0
            } else {
                0.0
            };
            // `Chorus 1` in a section `Chorus 2`, although the file has a `Chorus 2`.
            if *name != block.name && self.blocks.iter().any(|b| b.name == *name) {
                cost += 2.0;
            }
            best = Some(best.map_or(cost, |b| b.min(cost)));
        }
        best.unwrap_or(if named { 4.0 } else { 1.5 })
    }

    fn number(&self, number: usize, block: &Block, first: bool) -> f64 {
        self.times.get(&number).map_or(0.0, |times| {
            times
                .iter()
                .map(|(time, before)| self.one(*time, *before, block, first))
                .sum::<f64>()
                .min(12.0)
        })
    }
}

/// How many numbers each group has, and what that costs (the lower the surer).
fn counts(
    blocks: &[Block],
    sections: &[Section],
    sorted: &[LyricCue],
) -> Option<(f64, Vec<usize>)> {
    let last = sorted.iter().map(|c| c.slide as usize).max()?;
    let fit = Fit::new(blocks, sections, sorted);
    // The cheapest way to reach each next number, group by group.
    let mut reached: BTreeMap<usize, (f64, Vec<usize>)> = BTreeMap::from([(0, (0.0, vec![]))]);
    for block in blocks {
        let mut next: BTreeMap<usize, (f64, Vec<usize>)> = BTreeMap::new();
        let expected = block.expected();
        let most = (expected + 4).max(block.cues + 1);
        for (from, (cost, path)) in &reached {
            let mut cues = 0.0;
            for count in 0..=most {
                if count > 0 {
                    let number = from + count - 1;
                    cues += fit.number(number, block, count == 1);
                    // Playback numbers a song to its end: words after its last number are words it does not know.
                    cues += f64::from(u8::from(number > last && !block.text.is_empty()));
                }
                let off = count.abs_diff(expected) as f64;
                let differs = if !block.text.is_empty() {
                    off + if count == 0 { 4.0 } else { 0.0 }
                } else if (1..=block.cues).contains(&count) {
                    0.0
                } else if count == 0 && block.cues > 0 {
                    // A blank group someone put in the file, or one Playback numbers and the song does not play.
                    if block.played {
                        3.0
                    } else {
                        0.0
                    }
                } else {
                    0.5 * off
                };
                let total = cost + cues + differs;
                let to = from + count;
                if to > last + 30 {
                    break;
                }
                if next.get(&to).is_none_or(|(best, _)| total < *best) {
                    let mut path = path.clone();
                    path.push(count);
                    next.insert(to, (total, path));
                }
            }
        }
        reached = next;
    }
    reached
        .into_iter()
        .map(|(to, (cost, path))| (cost + 3.0 * (last + 1).saturating_sub(to) as f64, path))
        .min_by(|a, b| a.0.total_cmp(&b.0))
}

pub(super) fn median(mut values: Vec<f64>) -> Option<f64> {
    values.sort_by(f64::total_cmp);
    let n = values.len();
    match n {
        0 => None,
        _ if n % 2 == 1 => Some(values[n / 2]),
        _ => Some((values[n / 2 - 1] + values[n / 2]) / 2.0),
    }
}

/// How long the words of each slide with text stay up, as far as the song says.
struct Pace<'a> {
    blocks: &'a [Block],
    counts: &'a [usize],
    texts: &'a [SlideText],
    /// Per group and number in it: how long its cue stays up.
    up: BTreeMap<(usize, usize), f64>,
    said: BTreeMap<&'a str, f64>,
    per_letter: f64,
}

impl<'a> Pace<'a> {
    fn new(
        blocks: &'a [Block],
        counts: &'a [usize],
        texts: &'a [SlideText],
        sorted: &[LyricCue],
    ) -> Self {
        let mut owner = Vec::new();
        for (g, count) in counts.iter().enumerate() {
            owner.extend((0..*count).map(|j| (g, j)));
        }
        let mut times: BTreeMap<(usize, usize), Vec<f64>> = BTreeMap::new();
        for (i, cue) in sorted.iter().enumerate() {
            let until = sorted.get(i + 1).map_or(cue.time_s + LAST_S, |n| n.time_s);
            if let Some(own) = owner.get(cue.slide as usize) {
                times.entry(*own).or_default().push(until - cue.time_s);
            }
        }
        let up: BTreeMap<_, _> = times
            .into_iter()
            .filter_map(|(own, v)| Some((own, median(v)?)))
            .collect();
        let (mut said, mut rates) = (BTreeMap::<&str, Vec<f64>>::new(), Vec::new());
        for (g, block) in blocks.iter().enumerate() {
            if counts[g] != block.text.len() {
                continue;
            }
            for (j, i) in block.text.iter().enumerate() {
                if let Some(time) = up.get(&(g, j)) {
                    let words = texts[block.start + i].words.as_str();
                    said.entry(words).or_default().push(*time);
                    rates.push(time / letters(words));
                }
            }
        }
        Self {
            blocks,
            counts,
            texts,
            up,
            said: said
                .into_iter()
                .filter_map(|(w, v)| Some((w, median(v)?)))
                .collect(),
            per_letter: median(rates).unwrap_or(PER_LETTER_S),
        }
    }

    /// Per slide with text of group `g`: how long it should stay up.
    fn wanted(&self, g: usize) -> Vec<f64> {
        let block = &self.blocks[g];
        let lines = block.text.len();
        // A group of the same kind that is divided as Playback's template and has as many slides.
        let sister = (0..self.blocks.len()).find(|h| {
            *h != g
                && self.blocks[*h].kind == block.kind
                && self.blocks[*h].text.len() == lines
                && self.counts[*h] == lines
        });
        block
            .text
            .iter()
            .enumerate()
            .map(|(j, i)| {
                let words = self.texts[block.start + i].words.as_str();
                self.said
                    .get(words)
                    .or_else(|| self.up.get(&(sister?, j)))
                    .copied()
                    .unwrap_or_else(|| self.per_letter * letters(words))
                    .max(0.05)
            })
            .collect()
    }
}

/// How long words are sung, in letters: a short line is held.
pub(super) fn letters(words: &str) -> f64 {
    words.chars().count().max(6) as f64
}

fn apart(a: f64, b: f64) -> f64 {
    (a - b).abs() / ((a + b) / 2.0).max(1.0)
}

/// Per number of group `g`: the raw slides it stands for, each with its share of the time.
fn share(pace: &Pace<'_>, g: usize) -> Vec<Vec<(usize, f64)>> {
    let (block, count) = (&pace.blocks[g], pace.counts[g]);
    let raw = |line: usize| block.start + block.text[line];
    let lines = block.text.len();
    if lines == 0 {
        return (0..count)
            .map(|j| match block.cues {
                0 => vec![],
                cues => vec![(block.start + j.min(cues - 1), 1.0)],
            })
            .collect();
    }
    if count == lines {
        return (0..count).map(|j| vec![(raw(j), 1.0)]).collect();
    }
    let mut wanted = pace.wanted(g);
    let up: Vec<Option<f64>> = (0..count).map(|j| pace.up.get(&(g, j)).copied()).collect();
    if count < lines {
        if let Some(all) = up.iter().copied().sum::<Option<f64>>() {
            let scale = all / wanted.iter().sum::<f64>();
            wanted.iter_mut().for_each(|w| *w *= scale);
        }
        let goes_on = |line: usize| pace.texts[raw(line)].goes_on;
        let long = |line: usize| pace.texts[raw(line)].words.chars().count() as f64;
        let usual = lines as f64 / count as f64;
        let sizes = cheapest(count, lines, MAX_JOINED, |j, from, size| {
            let joined = from..from + size;
            let time: f64 = wanted[joined.clone()].iter().sum();
            let mut cost = match up[j] {
                Some(up) if j + 1 < count => apart(time, up),
                _ => 0.0,
            };
            cost += joined.clone().skip(1).filter(|l| !goes_on(*l)).count() as f64 * 0.35;
            cost += if from > 0 && goes_on(from) { 1.2 } else { 0.0 };
            cost += 0.12 * (size as f64 - usual).powi(2);
            if size > 1 {
                cost += (joined.map(long).sum::<f64>() - 48.0).max(0.0) * 0.02;
            }
            cost
        });
        let mut from = 0;
        return sizes
            .into_iter()
            .map(|size| {
                let joined = from..from + size;
                from += size;
                let time: f64 = wanted[joined.clone()].iter().sum();
                joined.map(|l| (raw(l), wanted[l] / time)).collect()
            })
            .collect();
    }
    // More numbers than slides: a slide stays up for more than one.
    let sizes = cheapest(lines, count, count, |line, from, size| {
        let time = up[from..from + size].iter().copied().sum::<Option<f64>>();
        0.3 * (size - 1) as f64
            + match time {
                Some(time) if line + 1 < lines => apart(wanted[line], time),
                _ => 0.0,
            }
    });
    sizes
        .into_iter()
        .enumerate()
        .flat_map(|(line, size)| std::iter::repeat_n(vec![(raw(line), 1.0)], size))
        .collect()
}

/// `items` cut into `parts` runs of 1 to `most`, the cheapest way. `parts <= items`; `cost(part, from, size)`.
fn cheapest(
    parts: usize,
    items: usize,
    most: usize,
    cost: impl Fn(usize, usize, usize) -> f64,
) -> Vec<usize> {
    let most = most.max(items.div_ceil(parts.max(1)));
    let mut reached: BTreeMap<usize, (f64, Vec<usize>)> = BTreeMap::from([(0, (0.0, vec![]))]);
    for part in 0..parts {
        let mut next: BTreeMap<usize, (f64, Vec<usize>)> = BTreeMap::new();
        for (from, (before, path)) in &reached {
            for size in 1..=most {
                let to = from + size;
                if to + (parts - part - 1) > items {
                    break;
                }
                let total = before + cost(part, *from, size);
                if next.get(&to).is_none_or(|(best, _)| total < *best) {
                    let mut path = path.clone();
                    path.push(size);
                    next.insert(to, (total, path));
                }
            }
        }
        reached = next;
    }
    reached
        .remove(&items)
        .map(|(_, path)| path)
        .unwrap_or_default()
}

/// The slides to fire when the file is divided a little differently than Playback's numbers. `Err(problem)` when the cues do not fit
/// the file's groups well, or the map does not know what its slides say.
pub fn by_groups(
    map: &SongMap,
    sections: &[Section],
    sorted: &[LyricCue],
    problem: CueProblem,
) -> Result<CuePlan, CueProblem> {
    let texts = map.texts();
    if texts.len() != map.cue_total() || texts.is_empty() {
        return Err(problem);
    }
    let blocks = blocks(map, texts);
    let Some((cost, counts)) = counts(&blocks, sections, sorted) else {
        return Err(problem);
    };
    let numbers = sorted.iter().map(|c| c.slide + 1).max().unwrap_or(0);
    if cost > MAX_COST.min(f64::from(numbers) / NUMBERS_PER_COST) {
        return Err(problem);
    }
    let pace = Pace::new(&blocks, &counts, texts, sorted);
    let slides: Vec<Vec<(usize, f64)>> = (0..blocks.len()).flat_map(|g| share(&pace, g)).collect();
    let of = |cue: &LyricCue| slides.get(cue.slide as usize).filter(|s| !s.is_empty());

    let entries = walk::walk(map, sorted, &|cue| map.group_of_raw(of(cue)?[0].0));
    let mut steps: Vec<Step> = Vec::with_capacity(sorted.len());
    let mut skipped = 0;
    let mut previous: Option<&LyricCue> = None;
    for (i, (cue, entry)) in sorted.iter().zip(&entries).enumerate() {
        let (Some(shown), Some(entry)) = (of(cue), entry) else {
            skipped += 1;
            previous = None;
            continue;
        };
        let next = sorted.get(i + 1);
        let up = next
            .map_or(LAST_S, |n| n.time_s - cue.time_s)
            .min(4.0 * LAST_S);
        let mut time_s = cue.time_s;
        for (raw, part) in shown {
            // The next number of the same slide: it is up already.
            let same = previous.is_some_and(|p| p.slide + 1 == cue.slide)
                && steps.last().is_some_and(|s| s.raw == *raw);
            if let (Some(flat_index), false) = (map.flat_index(*entry, *raw), same) {
                steps.push(Step {
                    time_s,
                    flat_index,
                    raw: *raw,
                    section_index: *entry,
                    playback_section: walk::playback_section(sections, time_s),
                    kind: StepKind::Cue,
                });
            }
            time_s += up * part;
        }
        previous = Some(cue);
    }
    if skipped * 2 > sorted.len() || steps.len() < MIN_CUES {
        return Err(problem);
    }
    let differs: BTreeSet<usize> = (0..blocks.len())
        .filter(|g| counts[*g] != blocks[*g].expected())
        .collect();
    let check_section = steps
        .iter()
        .find(|s| {
            map.group_of_raw(s.raw)
                .is_some_and(|g| differs.contains(&g))
        })
        .or(steps.first())
        .map_or(0, |s| s.playback_section);
    Ok(CuePlan {
        steps,
        skipped,
        after_end: 0,
        repaired: false,
        alignment: Some(Alignment {
            extras: 0,
            shifts: Vec::new(),
            check_section,
            uncertain: false,
            lines: None,
            by_section: true,
        }),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::follow::FileGroup;

    /// A song: `(group, its slides)`; `""` is a blank slide, `~` one with a note sign only. Every group is played once, in order.
    fn song(groups: &[(&str, &[&str])]) -> SongMap {
        let mut texts = Vec::new();
        let groups: Vec<FileGroup> = groups
            .iter()
            .map(|(name, slides)| {
                texts.extend(slides.iter().map(|s| SlideText {
                    words: s.chars().filter(|c| c.is_alphanumeric()).collect(),
                    goes_on: s.starts_with(char::is_lowercase),
                }));
                FileGroup {
                    uuid: format!("{name}-id"),
                    name: name.to_string(),
                    cues: slides.len(),
                    has_text: slides.iter().map(|s| !s.is_empty()).collect(),
                    lines: slides.iter().map(|s| usize::from(!s.is_empty())).collect(),
                }
            })
            .collect();
        let order = (0..groups.len()).collect();
        SongMap::new(groups, order).unwrap().with_texts(texts)
    }

    fn sections(names: &[&str]) -> Vec<Section> {
        names
            .iter()
            .enumerate()
            .map(|(i, name)| Section {
                name: name.to_string(),
                start: i as f64 * 20.0,
                end: (i + 1) as f64 * 20.0,
            })
            .collect()
    }

    fn cues(list: &[(f64, u32)]) -> Vec<LyricCue> {
        list.iter()
            .map(|(time_s, slide)| LyricCue {
                time_s: *time_s,
                slide: *slide,
            })
            .collect()
    }

    fn raws(plan: &CuePlan) -> Vec<(f64, usize)> {
        plan.steps
            .iter()
            .map(|s| ((s.time_s * 10.0).round() / 10.0, s.raw))
            .collect()
    }

    const VERSE: &[&str] = &[
        "Morning over water",
        "Evening over stone",
        "Lanterns on the harbour",
        "Carry me back home",
    ];

    #[test]
    fn a_line_cut_in_two_is_shown_in_two_and_moves_nothing_after_it() {
        // The chorus has five slides, Playback counts four: its third is the third and fourth.
        let map = song(&[
            ("", &[""]),
            ("Verse 1", VERSE),
            (
                "Chorus",
                &[
                    "Sing it to the valley",
                    "Sing it to the sea",
                    "Louder than",
                    "the thunder",
                    "Sing it back to me",
                ],
            ),
            ("Verse 2", VERSE),
        ]);
        let played = sections(&["Count Off", "Verse 1", "Chorus", "Verse 2"]);
        let sorted = cues(&[
            (1.0, 0),
            (19.5, 1),
            (25.0, 2),
            (30.0, 3),
            (35.0, 4),
            (39.5, 5),
            (45.0, 6),
            (50.0, 7),
            (55.0, 8),
            (59.5, 9),
            (65.0, 10),
            (70.0, 11),
            (75.0, 12),
        ]);
        let plan = by_groups(&map, &played, &sorted, CueProblem::Divided).unwrap();
        let shown = raws(&plan);
        assert_eq!(shown[7], (50.0, 7));
        assert_eq!(shown[8].1, 8, "the other half comes in between");
        assert!(shown[8].0 > 51.0 && shown[8].0 < 54.0, "{shown:?}");
        assert_eq!(shown[9], (55.0, 9));
        assert_eq!(
            shown[10..],
            [(59.5, 10), (65.0, 11), (70.0, 12), (75.0, 13)]
        );
        assert_eq!(plan.skipped, 0);
    }

    #[test]
    fn a_slide_with_a_note_sign_only_has_no_number() {
        let map = song(&[
            ("", &[""]),
            (
                "Verse 1",
                &[VERSE[0], VERSE[1], "~", VERSE[2], VERSE[3], "~"],
            ),
            ("Chorus", &["Sing it to the valley", "Sing it to the sea"]),
        ]);
        let played = sections(&["Count Off", "Verse 1", "Chorus"]);
        let sorted = cues(&[
            (1.0, 0),
            (20.0, 1),
            (25.0, 2),
            (30.0, 3),
            (35.0, 4),
            (40.0, 5),
            (50.0, 6),
        ]);
        let plan = by_groups(&map, &played, &sorted, CueProblem::Divided).unwrap();
        let shown: Vec<usize> = plan.steps.iter().map(|s| s.raw).collect();
        assert_eq!(shown, [0, 1, 2, 4, 5, 7, 8]);
    }

    #[test]
    fn two_lines_on_one_slide_stay_up_for_both_numbers() {
        let map = song(&[
            ("", &[""]),
            (
                "Verse 1",
                &[
                    VERSE[0],
                    "Evening over stone Lanterns on the harbour",
                    VERSE[3],
                ],
            ),
            ("Chorus", &VERSE[..3]),
        ]);
        let played = sections(&["Count Off", "Verse 1", "Chorus"]);
        let sorted = cues(&[
            (1.0, 0),
            (20.0, 1),
            (25.0, 2),
            (30.0, 3),
            (35.0, 4),
            (40.0, 5),
            (45.0, 6),
            (50.0, 7),
        ]);
        let plan = by_groups(&map, &played, &sorted, CueProblem::Divided).unwrap();
        assert_eq!(
            raws(&plan),
            [
                (1.0, 0),
                (20.0, 1),
                (25.0, 2),
                (35.0, 3),
                (40.0, 4),
                (45.0, 5),
                (50.0, 6)
            ]
        );
    }

    #[test]
    fn cues_of_another_song_or_a_map_without_words_are_refused() {
        let map = song(&[
            ("", &[""]),
            ("Verse 1", VERSE),
            ("Chorus", &["Sing it to the valley", "Sing it to the sea"]),
            ("Bridge", VERSE),
        ]);
        let played = sections(&["Count Off", "Verse 1", "Chorus", "Bridge"]);
        // Backwards through the song: no way to share the numbers out fits.
        let sorted: Vec<LyricCue> = cues(
            &(0..40)
                .map(|i| (2.0 * f64::from(i), 39 - i))
                .collect::<Vec<_>>(),
        );
        let problem = CueProblem::Divided;
        assert_eq!(
            by_groups(&map, &played, &sorted, problem.clone()),
            Err(problem.clone())
        );
        let fits: Vec<LyricCue> = [
            1.0, 20.0, 25.0, 30.0, 35.0, 40.0, 50.0, 60.0, 65.0, 70.0, 75.0,
        ]
        .into_iter()
        .zip(0..)
        .map(|(time_s, slide)| LyricCue { time_s, slide })
        .collect();
        assert!(by_groups(&map, &played, &fits, problem.clone()).is_ok());
        let silent = map.with_texts(Vec::new());
        assert_eq!(
            by_groups(&silent, &played, &fits, problem.clone()),
            Err(problem)
        );
    }
}
