//! The key of a song: which of its slides one Playback number stands for, read from another import of the same song (AG-40).
//!
//! Playback numbers the slides of ONE of MultiTracks' templates (1, 2 or 4 lines per slide). When a church's file is another one, the
//! numbers mean other slides, and which lines the template puts together is not regular (a verse of eight lines may be 2, 1, 2, 1, 2), so
//! it cannot be worked out from the church's file. An import with the right lines per slide HAS those numbers. **Reimport song** gets one
//! and keeps, per group, a fingerprint of the words of every slide: the key. The song itself is never changed.
//!
//! * [`SongKey::read`] places the cues on the key's own slides by their number and nothing else ([`super::read_by_number`]): no lines are
//!   counted, no section is spread, no slide is taken for an added one. A key is a fresh import, so anything but a plain fit is no fit.
//! * The words say which slides of the song a number stands for ([`SongKey::pair`]): one or more whole slides, in order, with exactly the
//!   words of the key's slide. Any difference is a refusal.
//! * The first slide of a number comes on its cue. The others come where their words are sung: at the song's own pace ([`paces`]) and never
//!   later, however long the cue stays up (an instrumental part behind the last line must not hold the line before it).

use super::numbering::{letters, median, LAST_S, PER_LETTER_S};
use super::slides::print_of;
use super::walk::playback_section;
use super::{
    click_lead_in, entry_sections, file_groups, read_by_number, seats, CueProblem, FileGroup,
    Schedule, SongMap, Source, Step, TimedCues, MAX_EXTRA_CUES,
};
use crate::pro_file::{normalise, Song};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// The lines per slide ProPresenter's import can make.
pub const IMPORT_LINES: [u8; 3] = [1, 2, 4];
/// From this many cues on a group has a pace of its own, and it may be this many times as slow as the song's.
const OWN_PACE: usize = 3;
const SLOWEST: f64 = 1.5;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeySlide {
    /// Lines of text (0: blank).
    pub lines: usize,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub print: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeyGroup {
    pub name: String,
    /// The fingerprint of all its words, however they are cut into slides.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub print: String,
    pub slides: Vec<KeySlide>,
}

/// What Playback's numbers stand for in one song. No words, only fingerprints of them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SongKey {
    /// The MultiTracks number.
    pub content_id: u64,
    /// The lines per slide it was imported with.
    pub lines: u8,
    pub groups: Vec<KeyGroup>,
}

/// Why a key does not fit a song.
#[derive(Debug, Clone, PartialEq)]
pub enum KeyMiss {
    /// A group has other words than the song's: no other lines per slide would change that.
    Words,
    /// The words are the same, but a slide of the song belongs to two numbers (or a number to no slide).
    Split,
    /// Playback's cues do not fit its numbers.
    Cues(CueProblem),
}

/// A song followed by its key.
#[derive(Debug, Clone, PartialEq)]
pub struct Keyed {
    pub schedule: Schedule,
    /// The slides that are timed by their words, because their number stands for more than one.
    pub timed: usize,
}

/// Per number of the key the slides of the song (raw index), and per group of the key the song's group.
struct Paired {
    slides: Vec<Vec<usize>>,
    group: Vec<Option<usize>>,
}

/// A group's name to compare: `Count Off` is the group with a blank name.
fn name_key(name: &str) -> String {
    Some(normalise(name))
        .filter(|n| n != "countoff")
        .unwrap_or_default()
}

/// The words of every slide of a map made from a file.
pub(crate) fn words_of_map(map: &SongMap) -> Vec<String> {
    map.texts().iter().map(|t| t.words.clone()).collect()
}

impl SongKey {
    /// From an imported file. Playback's slide 0 is the blank Count Off, which ProPresenter's import does not make.
    pub fn from_song(content_id: u64, lines: u8, song: &Song) -> Self {
        let mut groups: Vec<KeyGroup> = file_groups(song)
            .iter()
            .zip(&song.groups)
            .map(|(group, read)| {
                let words = read.cue_words();
                KeyGroup {
                    name: group.name.clone(),
                    print: print_of(&words.concat()),
                    slides: words
                        .iter()
                        .zip(&group.lines)
                        .map(|(words, lines)| KeySlide {
                            lines: *lines,
                            print: print_of(words),
                        })
                        .collect(),
                }
            })
            .collect();
        if !groups.iter().any(|g| normalise(&g.name).is_empty()) {
            groups.insert(
                0,
                KeyGroup {
                    name: String::new(),
                    print: String::new(),
                    slides: vec![KeySlide {
                        lines: 0,
                        print: String::new(),
                    }],
                },
            );
        }
        Self {
            content_id,
            lines,
            groups,
        }
    }

    /// Which slides of the song each number stands for. Groups with words go together in file order, whatever they are called now;
    /// blank ones by their name.
    fn pair(&self, map: &SongMap, words: &[String]) -> Result<Paired, KeyMiss> {
        if words.len() != map.cue_total() {
            return Err(KeyMiss::Words);
        }
        let range = |g: usize| map.group_start[g]..map.group_start[g] + map.groups()[g].cues;
        let blank = |g: usize| words[range(g)].iter().all(String::is_empty);
        let total = map.groups().len();
        let mut next = 0;
        let mut out = Paired {
            slides: Vec::new(),
            group: Vec::new(),
        };
        for group in &self.groups {
            if group.print.is_empty() {
                let found = (next..total)
                    .take_while(|g| blank(*g))
                    .find(|g| name_key(&map.groups()[*g].name) == name_key(&group.name))
                    .filter(|g| map.groups()[*g].cues > 0);
                let numbers = group.slides.len();
                match found {
                    Some(g) => {
                        let last = map.groups()[g].cues - 1;
                        let slides = (0..numbers).map(|j| vec![range(g).start + j.min(last)]);
                        out.slides.extend(slides);
                        next = g + 1;
                    }
                    None => out.slides.extend(std::iter::repeat_n(Vec::new(), numbers)),
                }
                out.group.push(found);
                continue;
            }
            let g = (next..total).find(|g| !blank(*g)).ok_or(KeyMiss::Words)?;
            let own = &words[range(g)];
            if print_of(&own.concat()) != group.print {
                return Err(KeyMiss::Words);
            }
            let mut at = 0;
            for slide in &group.slides {
                let mut stands_for = Vec::new();
                if slide.print.is_empty() {
                    if own.get(at).is_none_or(|w| !w.is_empty()) {
                        return Err(KeyMiss::Split);
                    }
                    stands_for.push(range(g).start + at);
                    at += 1;
                } else {
                    // Slides that show nothing between two lines have no number.
                    let mut text = String::new();
                    while print_of(&text) != slide.print {
                        let words = own.get(at).ok_or(KeyMiss::Split)?;
                        if !words.is_empty() {
                            text.push_str(words);
                            stands_for.push(range(g).start + at);
                        }
                        at += 1;
                    }
                }
                out.slides.push(stands_for);
            }
            out.group.push(Some(g));
            next = g + 1;
        }
        if (next..total).any(|g| !blank(g)) {
            return Err(KeyMiss::Words);
        }
        Ok(out)
    }

    /// The key's own slides as a song file, played in the order the song's arrangement plays its groups, and the song's entry of each.
    fn numbered(&self, map: &SongMap, paired: &Paired) -> Option<(SongMap, Vec<usize>)> {
        let groups = self.groups.iter().enumerate().map(|(k, g)| FileGroup {
            uuid: k.to_string(),
            name: g.name.clone(),
            cues: g.slides.len(),
            has_text: g.slides.iter().map(|s| s.lines > 0).collect(),
            lines: g.slides.iter().map(|s| s.lines).collect(),
        });
        let (entries, arrangement) = map
            .arrangement()
            .iter()
            .enumerate()
            .filter_map(|(e, g)| Some((e, paired.group.iter().position(|p| *p == Some(*g))?)))
            .unzip();
        SongMap::new(groups.collect(), arrangement)
            .ok()
            .map(|numbers| (numbers, entries))
    }

    /// The slides to show for `song` when it has the words `words` (per slide of `map`), or why this is not its key.
    pub fn read(
        &self,
        map: &SongMap,
        words: &[String],
        song: TimedCues<'_>,
    ) -> Result<Keyed, KeyMiss> {
        let paired = self.pair(map, words)?;
        let (numbers, entries) = self.numbered(map, &paired).ok_or(KeyMiss::Words)?;
        // A group the arrangement does not play, with the very slides of one that it does: the same words are shown there.
        let alike: Vec<usize> = (0..self.groups.len())
            .map(|k| {
                let played = |k: &usize| numbers.arrangement().contains(k);
                let same = |o: &usize| self.groups[*o].slides == self.groups[k].slides;
                Some(k)
                    .filter(played)
                    .or_else(|| (0..self.groups.len()).filter(played).find(same))
                    .unwrap_or(k)
            })
            .collect();
        let plan = read_by_number(&numbers, song, &alike).map_err(KeyMiss::Cues)?;
        let long: Vec<f64> = paired
            .slides
            .iter()
            .map(|raws| raws.iter().map(|raw| letters(&words[*raw])).sum())
            .collect();
        let stays = |i: usize| {
            let next = plan.steps.get(i + 1);
            next.map_or(LAST_S, |n| n.time_s - plan.steps[i].time_s)
        };
        let paces = paces(&numbers, &plan.steps, &stays, |n| {
            (!words[paired.slides[n].first().copied()?].is_empty()).then(|| long[n])
        });
        let mut steps = Vec::with_capacity(plan.steps.len());
        let mut timed = 0;
        for (i, step) in plan.steps.iter().enumerate() {
            let entry = entries[step.section_index];
            let shown = &paired.slides[step.raw];
            let pace = (stays(i) / long[step.raw]).min(paces[i]);
            let mut sung = 0.0;
            // A number that stands for nothing in the song: what the screen should show then is not known.
            if shown.is_empty() {
                return Err(KeyMiss::Split);
            }
            for (j, raw) in shown.iter().enumerate() {
                let time_s = step.time_s + pace * sung;
                steps.push(Step {
                    time_s,
                    flat_index: map.flat_index(entry, *raw).ok_or(KeyMiss::Split)?,
                    raw: *raw,
                    section_index: entry,
                    playback_section: playback_section(song.sections, time_s),
                    kind: step.kind,
                });
                sung += letters(&words[*raw]);
                timed += usize::from(j > 0);
            }
        }
        let lead_in = click_lead_in(song.sections.iter().map(|s| s.name.as_str()));
        let sections = entry_sections(song.sections, lead_in.map_err(KeyMiss::Cues)?);
        seats::settle(map, &sections, &mut steps);
        Ok(Keyed {
            schedule: Schedule {
                source: Source::Cues,
                steps,
                arrangement_hash: map.arrangement_hash(),
                alignment: None,
                playback_lines: Some(usize::from(self.lines)),
                cue_max_slide: song.cues.iter().map(|c| c.slide).max(),
                skipped_cues: plan.skipped,
                after_end_cues: plan.after_end,
                clock_repaired: plan.repaired,
            },
            timed,
        })
    }
}

/// Per step the longest its words may take, in seconds per letter: what is usual in its group when that has enough cues, else in the
/// song. The middle one of them, so that a few cues that stay up through an instrumental part say nothing.
fn paces(
    numbers: &SongMap,
    steps: &[Step],
    stays: &dyn Fn(usize) -> f64,
    long: impl Fn(usize) -> Option<f64>,
) -> Vec<f64> {
    let mut all = Vec::new();
    let mut by_group: BTreeMap<Option<usize>, Vec<f64>> = BTreeMap::new();
    for (i, step) in steps.iter().enumerate() {
        // The last cue has no next one that says how long its words take.
        let Some(long) = long(step.raw).filter(|_| i + 1 < steps.len()) else {
            continue;
        };
        let pace = stays(i) / long;
        all.push(pace);
        by_group
            .entry(numbers.group_of_raw(step.raw))
            .or_default()
            .push(pace);
    }
    let song = median(all).unwrap_or(PER_LETTER_S);
    steps
        .iter()
        .map(|step| {
            by_group
                .get(&numbers.group_of_raw(step.raw))
                .filter(|paces| paces.len() >= OWN_PACE)
                .and_then(|paces| median(paces.clone()))
                .map_or(song, |own| own.min(SLOWEST * song))
        })
        .collect()
}

/// The lines per slide worth an import for a song whose own slides are `map`, the likeliest first. Playback's numbers say how many
/// slides its template has; an import of `n` lines has at least one slide per `n` lines of a group. Left out: what the file is already,
/// one that would cut a slide of the song in two, and one that cannot have as many slides as there are numbers.
pub fn worth_importing(map: &SongMap, cues: &[super::LyricCue]) -> Vec<u8> {
    let Some(numbered) = cues.iter().map(|c| c.slide as usize + 1).max() else {
        return Vec::new();
    };
    let most = map.groups().iter().flat_map(|g| &g.lines).max();
    let most = most.copied().unwrap_or(0);
    if most == 0 {
        return Vec::new();
    }
    let groups = || map.groups().iter().filter(|g| g.cues > 0);
    let slides = |n: usize| -> usize { groups().map(|g| g.text_lines().div_ceil(n).max(1)).sum() };
    // A slide that starts in the middle of a sentence was cut by a person: the file is not the import any more.
    let cut = map.texts().iter().any(|t| t.goes_on);
    let mut worth: Vec<(f64, u8)> = IMPORT_LINES
        .into_iter()
        .filter(|n| {
            let n = usize::from(*n);
            let already = map.lines_per_slide() == Some(n) && !cut;
            most <= n
                && !already
                && slides(n) <= numbered + MAX_EXTRA_CUES
                && numbered <= slides(1) + MAX_EXTRA_CUES
        })
        .map(|n| {
            let far = (slides(usize::from(n)) as f64 / numbered as f64).ln().abs();
            (far, n)
        })
        .collect();
    worth.sort_by(|a, b| a.0.total_cmp(&b.0));
    worth.into_iter().map(|(_, n)| n).collect()
}
