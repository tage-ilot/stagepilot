//! Which slides of a song file are the song's own, and which someone added in ProPresenter (AG-34).
//!
//! Playback numbers the slides the song had when StagePilot wrote its copy. A slide someone adds (a background, a macro slide, a
//! welcome text) moves every number after it, and whether it has text does not say whose it is. So the binding remembers, per
//! group, every slide's id, its lines and a fingerprint of its words ([`BoundGroup`]). With that the song is judged AS IT WAS
//! ([`Own::map`]: the usual rules of [`super::build_schedule_in`] on the song's own slides only), and each step is then pointed at
//! where that slide is in the file now ([`Own::translate`]), wherever it was moved and whatever was put around it.
//!
//! * The id finds a slide. The words find it when its id is another one (a slide cut and pasted, ids ProPresenter renewed).
//! * A group whose words are all still there in the same order, only cut into slides in another way (a slide split in two, a
//!   reflow), is taken as the file has it now; the rules by lines place its cues, as for a song that was made that way.
//! * A slide that is gone is not shown: the slide before it stays up, and the status says so.
//! * A group that is not remembered and that the arrangement plays is an added one; without the added ones the arrangement must be
//!   the one that was remembered, else the order was changed and the song is not followed.
//!
//! A binding from before this has only each group's NUMBER of slides ([`Own::from_counts`]): it says how many were added where. That
//! settles blank slides, the opening blank group and new groups; for a slide with text among lyric slides it does not, and the song is
//! refused with what to do ([`CueProblem::AddedText`]).
//!
//! [`merge_live`] brings in what ProPresenter has open and has not saved yet: its API gives every group's name and every slide's text
//! in file order (checked against 5 real answers of ProPresenter 19.0.1 and their files: 306 slides, all the same), but no ids and
//! no arrangement.

use super::{
    arrangement_hash_of, Alignment, CueProblem, FileGroup, Schedule, SlideText, SongMap, MIN_CUES,
};
use crate::link::api::LiveGroup;
use crate::pro_file::{normalise, rtf_visible_lines, words_of, Song};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;

/// One slide of the file as it is told from the others.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Slide {
    /// The cue's uuid in lower case (ProPresenter changes the case when it saves); empty for a slide that is not saved yet.
    pub id: String,
    /// Its letters and digits ([`words_of`]).
    pub words: String,
}

/// The slides of every group of a song file, in file order.
pub fn file_slides(song: &Song) -> Vec<Vec<Slide>> {
    song.groups
        .iter()
        .map(|g| {
            g.cue_ids
                .iter()
                .zip(g.cue_words())
                .map(|(id, words)| Slide {
                    id: id.to_ascii_lowercase(),
                    words,
                })
                .collect()
        })
        .collect()
}

/// A slide as the binding remembers it: no words, only a fingerprint of them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BoundSlide {
    pub id: String,
    /// Lines of text (0: blank).
    pub lines: usize,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub print: String,
}

/// A group as the binding remembers it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BoundGroup {
    pub uuid: String,
    pub name: String,
    /// The fingerprint of all its words, however they are cut into slides.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub print: String,
    pub slides: Vec<BoundSlide>,
}

/// A short fingerprint of a slide's words; empty for none.
pub(super) fn print_of(words: &str) -> String {
    if words.is_empty() {
        return String::new();
    }
    hex::encode(&Sha256::digest(words.as_bytes())[..5])
}

/// What the slides at these places of the file say (nothing for one that is gone).
fn texts_at(map: &SongMap, at: &[Option<usize>]) -> Vec<SlideText> {
    if map.texts().is_empty() {
        return Vec::new();
    }
    at.iter()
        .map(|raw| {
            raw.and_then(|raw| map.texts().get(raw).cloned())
                .unwrap_or_default()
        })
        .collect()
}

fn all_words(slides: &[Slide]) -> String {
    slides.iter().map(|s| s.words.as_str()).collect()
}

/// What the binding remembers of a file.
pub fn bound_groups(map: &SongMap, slides: &[Vec<Slide>]) -> Vec<BoundGroup> {
    map.groups()
        .iter()
        .zip(slides)
        .map(|(group, slides)| BoundGroup {
            uuid: group.uuid.clone(),
            name: group.name.clone(),
            print: print_of(&all_words(slides)),
            slides: slides
                .iter()
                .zip(&group.lines)
                .map(|(slide, lines)| BoundSlide {
                    id: slide.id.clone(),
                    lines: *lines,
                    print: print_of(&slide.words),
                })
                .collect(),
        })
        .collect()
}

/// Why the song's own slides cannot be told.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unsure {
    /// The arrangement plays the song's groups in another order.
    Arrangement,
    /// Slides were added, removed or renewed in a way that leaves more than one reading.
    Slides,
}

/// The song as Playback numbers it, and where each of its slides is in the file now.
#[derive(Debug, Clone, PartialEq)]
pub struct Own {
    /// The song without what was added: the map the cues are judged on.
    pub map: SongMap,
    file: SongMap,
    /// Per slide of `map` (raw index), the raw index in the file; `None` when it is gone.
    at: Vec<Option<usize>>,
    /// Per arrangement entry of `map`, the file's entry.
    entry: Vec<usize>,
    /// A group is cut into slides in another way than it was.
    reflowed: bool,
    /// What each slide of `map` says now (nothing for one that is gone).
    pub words: Vec<String>,
    /// Worth a look although nothing was added: ProPresenter has the song open in another state than its file.
    pub check: bool,
}

/// A slide of the file while the song's own are looked for.
struct Candidate<'a> {
    group: usize,
    slide: &'a Slide,
    print: String,
    taken: bool,
}

/// A remembered slide while it is looked for: the file's group with its group's uuid, and where it was found.
struct Wanted<'a> {
    group: Option<usize>,
    slide: &'a BoundSlide,
    at: Option<usize>,
}

/// Gives every slide not found yet the first free slide of the file that `fits`; says how many were found.
fn find(
    wanted: &mut [Wanted<'_>],
    file: &mut [Candidate<'_>],
    fits: impl Fn(&Wanted<'_>, &Candidate<'_>) -> bool,
) -> usize {
    let mut found = 0;
    for want in wanted.iter_mut().filter(|w| w.at.is_none()) {
        if let Some(raw) = file.iter().position(|c| !c.taken && fits(want, c)) {
            file[raw].taken = true;
            want.at = Some(raw);
            found += 1;
        }
    }
    found
}

/// The commonest number of lines of the slides that have text (the smaller one on a tie), as `Song::usual_lines`.
fn usual_lines(groups: &[FileGroup]) -> Option<usize> {
    let mut counts = std::collections::BTreeMap::<usize, usize>::new();
    for lines in groups.iter().flat_map(|g| &g.lines).filter(|l| **l > 0) {
        *counts.entry(*lines).or_default() += 1;
    }
    counts
        .into_iter()
        .max_by_key(|(lines, count)| (*count, std::cmp::Reverse(*lines)))
        .map(|(lines, _)| lines)
}

impl Own {
    /// From a binding that remembers the slides. `hash`: the remembered arrangement.
    pub fn from_bound(
        bound: &[BoundGroup],
        hash: &str,
        map: &SongMap,
        slides: &[Vec<Slide>],
    ) -> Result<Self, Unsure> {
        let same = |a: &str, b: &str| a.eq_ignore_ascii_case(b);
        let (mut entry, mut arrangement) = (Vec::new(), Vec::new());
        for (e, g) in map.arrangement().iter().enumerate() {
            let uuid = &map.groups()[*g].uuid;
            if let Some(b) = bound.iter().position(|b| same(&b.uuid, uuid)) {
                entry.push(e);
                arrangement.push(b);
            }
        }
        if arrangement_hash_of(arrangement.iter().map(|b| bound[*b].uuid.as_str())) != hash {
            return Err(Unsure::Arrangement);
        }
        let mut file: Vec<Candidate<'_>> = slides
            .iter()
            .enumerate()
            .flat_map(|(group, slides)| {
                slides.iter().map(move |slide| Candidate {
                    group,
                    slide,
                    print: print_of(&slide.words),
                    taken: false,
                })
            })
            .collect();
        // Groups whose words are the same and only cut in another way: their slides are the file's.
        let place = |b: &BoundGroup| map.groups().iter().position(|g| same(&g.uuid, &b.uuid));
        let recut: Vec<Option<usize>> = bound
            .iter()
            .map(|b| {
                place(b).filter(|g| {
                    let now = slides[*g].iter().map(|s| print_of(&s.words));
                    let was = b.slides.iter().map(|s| s.print.clone());
                    !b.print.is_empty()
                        && b.print == print_of(&all_words(&slides[*g]))
                        && !now
                            .filter(|p| !p.is_empty())
                            .eq(was.filter(|p| !p.is_empty()))
                })
            })
            .collect();
        for candidate in &mut file {
            candidate.taken = recut.contains(&Some(candidate.group));
        }
        let mut wanted: Vec<Wanted<'_>> = bound
            .iter()
            .zip(&recut)
            .filter(|(_, recut)| recut.is_none())
            .flat_map(|(b, _)| {
                let group = place(b);
                b.slides.iter().map(move |slide| Wanted {
                    group,
                    slide,
                    at: None,
                })
            })
            .collect();
        let id = |w: &Wanted<'_>, c: &Candidate<'_>| {
            !c.slide.id.is_empty() && same(&w.slide.id, &c.slide.id)
        };
        let words = |w: &Wanted<'_>, c: &Candidate<'_>| w.slide.print == c.print;
        let here = |w: &Wanted<'_>, c: &Candidate<'_>| w.group == Some(c.group);
        let text = |w: &Wanted<'_>| !w.slide.print.is_empty();
        // The slide itself, where it was or moved; then its words where it was (its id is another one now); then the slide with
        // other words (someone corrected it); then its words anywhere (cut and pasted into another group).
        let mut by_id = find(&mut wanted, &mut file, |w, c| {
            id(w, c) && words(w, c) && here(w, c)
        });
        by_id += find(&mut wanted, &mut file, |w, c| id(w, c) && words(w, c));
        find(&mut wanted, &mut file, |w, c| {
            text(w) && words(w, c) && here(w, c)
        });
        by_id += find(&mut wanted, &mut file, id);
        find(&mut wanted, &mut file, |w, c| text(w) && words(w, c));
        find(&mut wanted, &mut file, |w, c| {
            !text(w) && words(w, c) && here(w, c)
        });
        if by_id == 0 {
            // No id says anything (ProPresenter renewed them all). A slide that also has other words now is only known by its place,
            // and only when as many are left over in its group as are missing.
            for g in 0..slides.len() {
                let missing: Vec<usize> = (0..wanted.len())
                    .filter(|w| wanted[*w].at.is_none() && wanted[*w].group == Some(g))
                    .collect();
                let free: Vec<usize> = (0..file.len())
                    .filter(|c| {
                        file[*c].group == g && !file[*c].taken && !file[*c].print.is_empty()
                    })
                    .collect();
                if missing.len() == free.len() {
                    for (w, c) in missing.into_iter().zip(free) {
                        wanted[w].at = Some(c);
                        file[c].taken = true;
                    }
                }
            }
            if wanted.iter().any(|w| w.at.is_none() && text(w)) {
                return Err(Unsure::Slides);
            }
        }
        let lyrics = wanted.iter().filter(|w| text(w)).count();
        let gone = wanted.iter().filter(|w| text(w) && w.at.is_none()).count();
        if gone * 2 > lyrics {
            return Err(Unsure::Slides);
        }
        let mut at = Vec::new();
        let mut found = wanted.iter().map(|w| w.at);
        let mut groups = Vec::with_capacity(bound.len());
        for (b, recut) in bound.iter().zip(&recut) {
            if let Some(g) = recut {
                at.extend((0..map.groups()[*g].cues).map(|i| Some(map.group_start[*g] + i)));
                groups.push(map.groups()[*g].clone());
                continue;
            }
            at.extend(found.by_ref().take(b.slides.len()));
            groups.push(FileGroup {
                uuid: b.uuid.clone(),
                name: b.name.clone(),
                cues: b.slides.len(),
                has_text: b.slides.iter().map(|s| s.lines > 0).collect(),
                lines: b.slides.iter().map(|s| s.lines).collect(),
            });
        }
        let usual = usual_lines(&groups);
        let texts = texts_at(map, &at);
        Ok(Self {
            map: SongMap::new(groups, arrangement)
                .map_err(|_| Unsure::Slides)?
                .with_lines_per_slide(usual)
                .with_texts(texts),
            file: map.clone(),
            at,
            entry,
            reflowed: recut.iter().any(Option::is_some),
            words: Vec::new(),
            check: false,
        })
    }

    /// From a binding that only remembers how many slides each group had (`counts`, in file order) and the arrangement (`hash`,
    /// `None` when it is too old to be compared).
    pub fn from_counts(
        counts: &[usize],
        hash: Option<&str>,
        map: &SongMap,
    ) -> Result<Self, Unsure> {
        let played = map.arrangement();
        // Groups in front that the arrangement plays now and did not then.
        let in_front = (0..played.len().min(5))
            .find(|n| {
                let (front, rest) = played.split_at(*n);
                front.iter().all(|g| !rest.contains(g))
                    && hash.is_none_or(|hash| {
                        arrangement_hash_of(rest.iter().map(|g| map.groups()[*g].uuid.as_str()))
                            == hash
                    })
            })
            .ok_or(Unsure::Arrangement)?;
        let new: BTreeSet<usize> = played[..in_front].iter().copied().collect();
        let mut own: Vec<usize> = (0..map.groups().len())
            .filter(|g| !new.contains(g))
            .collect();
        if counts.is_empty() {
            // Nothing is known about the slides: the file is read as it is.
            return Self::with_groups(map, &own, in_front, |g| {
                Some((0..map.groups()[g].cues).collect())
            });
        }
        if own.len() > counts.len() {
            own = without_added_groups(map, &own, counts).ok_or(Unsure::Slides)?;
        }
        if own.len() != counts.len() {
            return Err(Unsure::Slides);
        }
        let was = |g: usize| own.iter().position(|o| *o == g).map_or(0, |i| counts[i]);
        Self::with_groups(map, &own, in_front, |g| {
            own_slides(&map.groups()[g], was(g))
        })
    }

    /// The groups `own` of the file with the slides `keep` says (positions in the group), the first `in_front` entries left out.
    fn with_groups(
        map: &SongMap,
        own: &[usize],
        in_front: usize,
        keep: impl Fn(usize) -> Option<Vec<usize>>,
    ) -> Result<Self, Unsure> {
        let (mut groups, mut at) = (Vec::new(), Vec::new());
        for g in own {
            let (group, kept) = (&map.groups()[*g], keep(*g).ok_or(Unsure::Slides)?);
            at.extend(kept.iter().map(|i| Some(map.group_start[*g] + i)));
            groups.push(FileGroup {
                uuid: group.uuid.clone(),
                name: group.name.clone(),
                cues: kept.len(),
                has_text: kept.iter().map(|i| group.has_text[*i]).collect(),
                lines: kept.iter().map(|i| group.lines[*i]).collect(),
            });
        }
        let arrangement = map.arrangement()[in_front..]
            .iter()
            .map(|g| own.iter().position(|o| o == g).ok_or(Unsure::Slides))
            .collect::<Result<Vec<_>, _>>()?;
        Ok(Self {
            entry: (in_front..map.arrangement().len()).collect(),
            map: SongMap::new(groups, arrangement)
                .map_err(|_| Unsure::Slides)?
                .with_lines_per_slide(map.lines_per_slide())
                .with_texts(texts_at(map, &at)),
            file: map.clone(),
            at,
            reflowed: false,
            words: Vec::new(),
            check: false,
        })
    }

    /// This song knowing what the slides of the file say.
    pub fn saying(mut self, slides: &[Vec<Slide>]) -> Self {
        let file: Vec<&str> = slides.iter().flatten().map(|s| s.words.as_str()).collect();
        let words = |at: &Option<usize>| at.and_then(|raw| file.get(raw).copied());
        self.words = self
            .at
            .iter()
            .map(|at| words(at).unwrap_or_default().to_string())
            .collect();
        self
    }

    /// Whether the file is laid out as it was: nothing added, moved or gone.
    pub fn is_unchanged(&self) -> bool {
        !self.reflowed
            && self.at.len() == self.file.cue_total()
            && self.at.iter().enumerate().all(|(i, at)| *at == Some(i))
            && self.entry.len() == self.file.arrangement().len()
    }

    /// The steps of a schedule made on [`Self::map`], pointed at the file's slides, and how many of the song's slides that have a cue
    /// are gone. A cue of a slide that is gone (or that is in a group nothing plays) is left out: the slide before it stays up.
    pub fn translate(&self, mut schedule: Schedule) -> Result<(Schedule, usize), CueProblem> {
        // Playback's numbers do not fit a group that was cut in another way, and its lines do not say how: no guess.
        if self.reflowed
            && schedule
                .alignment
                .as_ref()
                .is_some_and(|a| a.lines.is_none() && !a.by_section && a.extras > 0)
        {
            return Err(CueProblem::AddedText);
        }
        let cues = schedule.steps.len();
        let mut gone = BTreeSet::new();
        schedule.steps.retain_mut(|step| {
            let entry = self.entry.get(step.section_index).copied();
            let place = self.at[step.raw].zip(entry).and_then(|(raw, entry)| {
                let group = self.file.group_of_raw(raw)?;
                let entry = if self.file.arrangement()[entry] == group {
                    entry
                } else {
                    self.file.entry_for(group, entry)?
                };
                Some((raw, entry, self.file.flat_index(entry, raw)?))
            });
            match place {
                Some((raw, entry, flat)) => {
                    (step.raw, step.section_index, step.flat_index) = (raw, entry, flat);
                }
                None => {
                    gone.insert(step.raw);
                }
            }
            place.is_some()
        });
        if schedule.steps.len() * 2 < cues || schedule.steps.len() < MIN_CUES {
            return Err(CueProblem::AddedText);
        }
        if schedule.alignment.is_none() && (self.check || !self.is_unchanged()) {
            schedule.alignment = Some(Alignment {
                extras: self
                    .file
                    .cue_total()
                    .saturating_sub(self.at.iter().flatten().count()),
                shifts: Vec::new(),
                check_section: schedule.steps[0].playback_section,
                uncertain: false,
                lines: None,
                by_section: false,
            });
        }
        Ok((schedule, gone.len()))
    }
}

/// `own` without the groups that were added: groups the arrangement does not play, taken out so that every other group has the number
/// of slides it had. `None` when that can be done in no way or in more than one.
fn without_added_groups(map: &SongMap, own: &[usize], counts: &[usize]) -> Option<Vec<usize>> {
    fn walk(
        map: &SongMap,
        own: &[usize],
        counts: &[usize],
        kept: &mut Vec<usize>,
        out: &mut Vec<Vec<usize>>,
    ) {
        // Two ways are as bad as many.
        if out.len() > 1 || own.len() < counts.len() {
            return;
        }
        let Some((g, rest)) = own.split_first() else {
            out.push(kept.clone());
            return;
        };
        if counts.first() == Some(&map.groups()[*g].cues) {
            kept.push(*g);
            walk(map, rest, &counts[1..], kept, out);
            kept.pop();
        }
        if !map.arrangement().contains(g) {
            walk(map, rest, counts, kept, out);
        }
    }
    let mut out = Vec::new();
    walk(map, own, counts, &mut Vec::new(), &mut out);
    (out.len() == 1).then(|| out.remove(0))
}

/// Which slides of a group are its own when it had `was` of them and nothing else is known. `None`: not to be told.
fn own_slides(group: &FileGroup, was: usize) -> Option<Vec<usize>> {
    let all = 0..group.cues;
    let blank: Vec<usize> = all.clone().filter(|i| !group.has_text[*i]).collect();
    let text = group.cues - blank.len();
    if group.cues < was {
        return None;
    }
    if group.cues == was {
        return Some(all.collect());
    }
    if normalise(&group.name).is_empty() {
        // The opening blank group (the Count Off) never holds a lyric, so which of its slides is the old one does not matter.
        let first = blank
            .iter()
            .copied()
            .chain(all.filter(|i| group.has_text[*i]));
        let mut kept: Vec<usize> = first.take(was).collect();
        kept.sort_unstable();
        return Some(kept);
    }
    // Only blank slides were added: all the text is the song's. Which blank ones are the song's only matters when they stand apart.
    let added = group.cues - was;
    if text > was || (text < was && blank.windows(2).any(|w| w[1] != w[0] + 1)) {
        return None;
    }
    Some(all.filter(|i| !blank[..added].contains(i)).collect())
}

/// The song file with what ProPresenter has open and not saved.
#[derive(Debug, Clone, PartialEq)]
pub enum Live {
    /// The slides are laid out as in the file.
    Same,
    /// Slides were added, taken out or moved: the song as ProPresenter has it.
    Newer(SongMap, Vec<Vec<Slide>>),
    /// Groups were added or moved, or one the arrangement plays was taken out. The API does not say what the arrangement plays, so
    /// nothing can be followed until the song is saved.
    Unknown,
}

/// Compares the file with what ProPresenter's API says about the song.
pub fn merge_live(map: &SongMap, slides: &[Vec<Slide>], live: &[LiveGroup]) -> Live {
    // Groups the file has and ProPresenter does not: only ones the arrangement does not play may be left out.
    let mut open = live.iter().peekable();
    let mut pairs = Vec::with_capacity(live.len());
    let mut spare = map.groups().len().saturating_sub(live.len());
    for (g, group) in map.groups().iter().enumerate() {
        let same = |now: &&&LiveGroup| normalise(&now.name) == normalise(&group.name);
        if spare > 0 && open.peek().filter(same).is_none() && !map.arrangement().contains(&g) {
            spare -= 1;
        } else if let Some(now) = open.next() {
            pairs.push((g, now));
        } else {
            return Live::Unknown;
        }
    }
    if open.next().is_some() {
        return Live::Unknown;
    }
    let mut changed = pairs.len() != map.groups().len();
    let (mut groups, mut merged) = (Vec::new(), Vec::new());
    for (g, now) in &pairs {
        let (group, slides) = (&map.groups()[*g], &slides[*g]);
        let words: Vec<String> = now.slides.iter().map(|t| words_of(t.as_bytes())).collect();
        if words.iter().eq(slides.iter().map(|s| &s.words)) {
            groups.push(group.clone());
            merged.push(slides.clone());
            continue;
        }
        if normalise(&group.name) != normalise(&now.name) {
            return Live::Unknown;
        }
        // Each slide of the file goes to the first free slide with its words; what is left on both sides goes together in order when
        // it is the same number (someone corrected a word).
        let mut from: Vec<Option<usize>> = vec![None; words.len()];
        let mut left = Vec::new();
        for (i, slide) in slides.iter().enumerate() {
            match (0..words.len()).find(|n| from[*n].is_none() && words[*n] == slide.words) {
                Some(n) => from[n] = Some(i),
                None => left.push(i),
            }
        }
        let free: Vec<usize> = (0..words.len()).filter(|n| from[*n].is_none()).collect();
        if free.len() == left.len() {
            for (n, i) in free.into_iter().zip(left) {
                from[n] = Some(i);
            }
        }
        changed |=
            words.len() != slides.len() || from.iter().enumerate().any(|(n, i)| *i != Some(n));
        let lines: Vec<usize> = from
            .iter()
            .zip(&now.slides)
            .map(|(i, text)| {
                i.map_or_else(|| rtf_visible_lines(text.as_bytes()), |i| group.lines[i])
            })
            .collect();
        groups.push(FileGroup {
            uuid: group.uuid.clone(),
            name: group.name.clone(),
            cues: words.len(),
            has_text: lines.iter().map(|l| *l > 0).collect(),
            lines,
        });
        merged.push(
            from.iter()
                .zip(words)
                .map(|(i, words)| Slide {
                    id: i.map_or_else(String::new, |i| slides[i].id.clone()),
                    words,
                })
                .collect(),
        );
    }
    if !changed {
        return Live::Same;
    }
    let place = |g: &usize| pairs.iter().position(|(old, _)| old == g);
    let arrangement: Option<Vec<usize>> = map.arrangement().iter().map(place).collect();
    match arrangement.map(|arrangement| SongMap::new(groups, arrangement)) {
        Some(Ok(new)) => Live::Newer(new.with_lines_per_slide(map.lines_per_slide()), merged),
        _ => Live::Unknown,
    }
}
