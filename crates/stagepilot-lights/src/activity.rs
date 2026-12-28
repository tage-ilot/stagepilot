//! How busy a song's lights are, as a few hundred small numbers: what the dashboard's Song timeline draws instead of the song's
//! cue map (a real recording is thousands of rows and many megabytes).
//!
//! The song is cut into bins of half a second. What counts in a bin is how many light values change in it:
//!
//! * a look counts one for every value it sets, in the bin it starts in;
//! * a ramp counts the same, spread over the bins it takes (a slow fade is one change, not one per bin);
//! * a loop counts, in every bin it runs in, the fixtures that change there, each at most once: it is steady motion, and must not
//!   drown the looks around it;
//! * a MIDI cue, and an OSC message that is not for one fixture, makes the lighting desk do a whole look of its own. How many
//!   lights that moves is not known here, so it counts as [`WHOLE_LOOK`].
//!
//! The answer is a heat from 0 (nothing changes) to 100 for each bin, on a scale made for this song, so that a quiet song and a
//! very busy one can both be read.

use stagepilot_core::config::{LightingEffect, LightingMethod, OscLightingCue, SongLightingCueMap};

/// The length of a bin, seconds.
pub const BIN_SECONDS: f64 = 0.5;
/// Most bins in an answer (20 minutes of half seconds); a longer song gets longer bins.
pub const MAX_BINS: usize = 2_400;
/// What a cue that makes the desk do a look of its own counts as.
pub const WHOLE_LOOK: f64 = 24.0;
/// The scale never ends below this many changes in a bin: a song in which only single lights move has no "big" change.
const LOWEST_FULL_HEAT: f64 = 12.0;
/// The look a song starts with sets every light; it is left out of the scale so that it does not make the rest look like nothing.
const START_SECONDS: f64 = 1.0;
/// The part of the bins with changes that lies at or under full heat.
const FULL_HEAT_AT: f64 = 0.95;

#[derive(Debug, Clone, PartialEq)]
pub struct LightActivity {
    pub bin_seconds: f64,
    /// 0..=100 for each bin from the start of the song.
    pub heat: Vec<u8>,
}

/// The activity of the cues the saved method plays, or `None` when it has none inside the song.
pub fn light_activity(
    map: &SongLightingCueMap,
    method: LightingMethod,
    length_seconds: f64,
) -> Option<LightActivity> {
    if !length_seconds.is_finite() || length_seconds <= 0.0 {
        return None;
    }
    let mut bins = Bins::new(length_seconds);
    match method {
        LightingMethod::Osc => {
            for row in &map.osc_cues {
                bins.spread(row.at_seconds, row.fade_seconds, changes(row));
            }
            for effect in &map.effects {
                bins.repeat(effect);
            }
        }
        LightingMethod::Midi => {
            for cue in &map.cues {
                bins.spread(cue.at_seconds, 0.0, WHOLE_LOOK);
            }
        }
    }
    bins.heat()
}

fn changes(row: &OscLightingCue) -> f64 {
    let one = |address: &str| {
        if address.starts_with("/fixture/") {
            1.0
        } else {
            WHOLE_LOOK
        }
    };
    if row.messages.is_empty() {
        one(&row.address)
    } else {
        row.messages.iter().map(|m| one(&m.address)).sum()
    }
}

struct Bins {
    width: f64,
    length: f64,
    /// What falls into single bins.
    at: Vec<f64>,
    /// Running sum: what every bin from here on gets (the middle of long ramps), so a ramp costs the same however long it is.
    from: Vec<f64>,
}

impl Bins {
    fn new(length: f64) -> Self {
        // Whole half seconds, so the bins of a long song are still easy to say.
        let width = BIN_SECONDS * (length / (BIN_SECONDS * MAX_BINS as f64)).ceil().max(1.0);
        let count = ((length / width).ceil() as usize).max(1);
        Self {
            width,
            length,
            at: vec![0.0; count],
            from: vec![0.0; count + 1],
        }
    }

    fn index(&self, seconds: f64) -> usize {
        ((seconds / self.width) as usize).min(self.at.len() - 1)
    }

    /// `amount` changes from `start` on, over `fade` seconds. What comes after the end of the song is never seen.
    fn spread(&mut self, start: f64, fade: f64, amount: f64) {
        if !start.is_finite() || start < 0.0 || start >= self.length {
            return;
        }
        let first = self.index(start);
        let end = start + fade.max(0.0);
        let shown = end.min(self.length);
        if !end.is_finite() || end <= start {
            self.at[first] += amount;
            return;
        }
        let rate = amount / (end - start);
        let first_end = (first + 1) as f64 * self.width;
        self.at[first] += rate * (shown.min(first_end) - start);
        if shown <= first_end {
            return;
        }
        // The last bin the ramp reaches, and the whole ones before it.
        let last = ((shown / self.width).ceil() as usize - 1).min(self.at.len() - 1);
        self.from[first + 1] += rate * self.width;
        self.from[last] -= rate * self.width;
        self.at[last] += rate * (shown - last as f64 * self.width);
    }

    /// A loop: one turn is cut into cells of about a quarter of a second, each with the number of fixtures that change in it, and
    /// the cells are laid out over the time the loop runs. The work depends on the loop's steps and the song's length, never on
    /// steps times turns.
    fn repeat(&mut self, effect: &LightingEffect) {
        let (start, period) = (effect.start_seconds.max(0.0), effect.period_seconds);
        let end = effect.end_seconds.min(self.length);
        let usable = start.is_finite() && end > start && period.is_finite() && period > 0.0;
        if !usable || effect.members.is_empty() || effect.cycle.is_empty() {
            return;
        }
        let cells = ((period / (BIN_SECONDS / 2.0)).round() as usize).clamp(1, 4 * MAX_BINS);
        let cell = period / cells as f64;
        let mut moving = vec![0.0_f64; cells];
        let mut counted_for = vec![usize::MAX; cells];
        for (member, fixture) in effect.members.iter().enumerate() {
            for step in &effect.cycle {
                let phase = (step.at_seconds + fixture.offset_seconds).rem_euclid(period);
                if !phase.is_finite() {
                    continue;
                }
                let at = ((phase / cell) as usize).min(cells - 1);
                if counted_for[at] != member {
                    counted_for[at] = member;
                    moving[at] += 1.0;
                }
            }
        }
        // Integrate the cycle across each touched bin, without expanding it into one event per turn. The partial cells at the
        // edges split their activity between the bins they touch. The loop's own ramps and patches are an estimate here, not replay.
        let mut prefix = vec![0.0];
        for count in &moving {
            prefix.push(prefix.last().unwrap() + count);
        }
        let full_cycle = prefix[cells];
        let through = |time: f64| {
            let turns = (time / period).floor();
            let phase = ((time - turns * period) / cell).clamp(0.0, cells as f64);
            let index = (phase as usize).min(cells - 1);
            turns * full_cycle + prefix[index] + moving[index] * (phase - index as f64)
        };
        let fixtures = effect.members.len() as f64;
        for bin in self.index(start)..=self.index(end) {
            let from = (bin as f64 * self.width).max(start) - start;
            let to = ((bin + 1) as f64 * self.width).min(end) - start;
            self.at[bin] += (through(to) - through(from)).clamp(0.0, fixtures);
        }
    }

    fn heat(self) -> Option<LightActivity> {
        let mut running = 0.0;
        let amounts: Vec<f64> = self
            .at
            .iter()
            .zip(&self.from)
            .map(|(at, from)| {
                running += from;
                // The running sum leaves crumbs of rounding where nothing changes.
                let amount = at + running;
                if amount < 1e-6 {
                    0.0
                } else {
                    amount
                }
            })
            .collect();
        let sorted = |skip: usize| {
            let mut some: Vec<f64> = amounts[skip..]
                .iter()
                .copied()
                .filter(|a| *a > 0.0)
                .collect();
            some.sort_by(f64::total_cmp);
            some
        };
        let opening = ((START_SECONDS / self.width).ceil() as usize).min(amounts.len());
        let mut scale = sorted(opening);
        if scale.is_empty() {
            scale = sorted(0);
        }
        let rank =
            ((scale.len() as f64 * FULL_HEAT_AT).ceil() as usize).clamp(1, scale.len().max(1));
        let full = scale.get(rank - 1)?.max(LOWEST_FULL_HEAT).ln_1p();
        Some(LightActivity {
            bin_seconds: self.width,
            heat: amounts
                .iter()
                .map(|a| {
                    if *a <= 0.0 {
                        0
                    } else {
                        (a.ln_1p() / full * 100.0).round().clamp(1.0, 100.0) as u8
                    }
                })
                .collect(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use stagepilot_core::config::{
        EffectMember, EffectStep, LightingCue, OscCueSource, OscMessage,
    };
    use uuid::Uuid;

    fn look(at: f64, lights: usize, fade: f64) -> OscLightingCue {
        OscLightingCue {
            id: Uuid::new_v4(),
            at_seconds: at,
            address: String::new(),
            args: vec![],
            label: String::new(),
            color: None,
            messages: (0..lights)
                .map(|n| OscMessage {
                    address: format!("/fixture/Par {n}/overrides/dimmer"),
                    args: vec![],
                })
                .collect(),
            source: OscCueSource::Captured,
            edited: false,
            fade_seconds: fade,
        }
    }

    fn song(osc: Vec<OscLightingCue>) -> SongLightingCueMap {
        SongLightingCueMap {
            song_key: "song".into(),
            song_title: "Song".into(),
            cues: vec![],
            osc_cues: osc,
            loudness: None,
            captured_edited: false,
            capture: None,
            effects: vec![],
        }
    }

    fn step(at: f64) -> EffectStep {
        EffectStep {
            at_seconds: at,
            property: "dimmer".into(),
            value: vec![1.0],
            fade_seconds: 0.0,
        }
    }

    fn effect(from: f64, to: f64, period: f64, offsets: &[f64], steps: &[f64]) -> LightingEffect {
        LightingEffect {
            id: Uuid::new_v4(),
            label: String::new(),
            start_seconds: from,
            end_seconds: to,
            period_seconds: period,
            members: offsets
                .iter()
                .enumerate()
                .map(|(n, offset)| EffectMember {
                    fixture: format!("Head {n}"),
                    offset_seconds: *offset,
                })
                .collect(),
            cycle: steps.iter().map(|at| step(*at)).collect(),
            patches: vec![],
            source: OscCueSource::Captured,
            edited: false,
        }
    }

    fn osc(map: &SongLightingCueMap, length: f64) -> LightActivity {
        light_activity(map, LightingMethod::Osc, length).unwrap()
    }

    #[test]
    fn a_quiet_song_is_readable_beside_its_starting_look() {
        // 90 lights set at the start, then single lights and one group.
        let activity = osc(
            &song(vec![
                look(0.0, 90, 0.0),
                look(20.2, 1, 0.0),
                look(40.0, 6, 0.0),
            ]),
            60.0,
        );
        assert_eq!(activity.bin_seconds, 0.5);
        assert_eq!(activity.heat.len(), 120);
        assert_eq!(activity.heat[0], 100);
        assert_eq!(activity.heat[40], 27); // one light: seen, and not called big
        assert_eq!(activity.heat[80], 76);
        assert_eq!(activity.heat.iter().filter(|h| **h > 0).count(), 3);
    }

    #[test]
    fn a_very_busy_song_keeps_its_differences() {
        // Something changes in every bin; the chorus is far busier than the verse and one hit is far above both.
        let mut rows: Vec<_> = (0..400).map(|n| look(n as f64 / 2.0, 6, 0.0)).collect();
        rows.extend((200..400).map(|n| look(n as f64 / 2.0, 120, 0.0)));
        rows.push(look(150.0, 5_000, 0.0));
        let heat = osc(&song(rows), 200.0).heat;
        assert!((35..=45).contains(&heat[50]), "verse {}", heat[50]);
        assert!(heat[250] >= 95, "chorus {}", heat[250]);
        assert_eq!(heat[300], 100);
    }

    #[test]
    fn a_ramp_is_one_change_spread_over_the_time_it_takes() {
        let mut bins = Bins::new(20.0);
        bins.spread(1.25, 4.0, 8.0);
        bins.spread(19.0, 600.0, 599.0); // runs past the end of the song
        let mut running = 0.0;
        let amounts: Vec<f64> = bins
            .at
            .iter()
            .zip(&bins.from)
            .map(|(at, from)| {
                running += from;
                at + running
            })
            .collect();
        assert!((amounts[2] - 0.5).abs() < 1e-9, "{amounts:?}"); // 1.25 to 1.5
        assert!((amounts[5] - 1.0).abs() < 1e-9);
        assert!((amounts[10] - 0.5).abs() < 1e-9); // 5.0 to 5.25
        assert!(amounts[11].abs() < 1e-9);
        assert!((amounts[..12].iter().sum::<f64>() - 8.0).abs() < 1e-9);
        assert!((amounts[38..].iter().sum::<f64>() - 1.0 * 599.0 / 600.0).abs() < 1e-9);
    }

    #[test]
    fn a_loop_is_steady_and_counts_a_fixture_once_in_a_bin() {
        // Ten heads, all changing four times in half a second, for a minute.
        let mut map = song(vec![look(0.0, 60, 0.0), look(90.0, 60, 0.0)]);
        map.effects = vec![effect(
            10.0,
            70.0,
            0.5,
            &[0.0; 10],
            &[0.0, 0.125, 0.25, 0.375],
        )];
        let heat = osc(&map, 100.0).heat;
        let running = &heat[21..139];
        assert!(running.iter().all(|h| *h == running[0]), "{running:?}");
        assert!(running[0] < heat[180], "the look after it still stands out");
        assert_eq!((heat[19], heat[141]), (0, 0));
    }

    #[test]
    fn a_slow_loop_shows_when_it_moves() {
        let mut map = song(vec![]);
        // Every four seconds all eight change at once: nothing in between.
        map.effects = vec![effect(0.0, 20.0, 4.0, &[0.0; 8], &[1.0])];
        let heat = osc(&map, 20.0).heat;
        let moving: Vec<usize> = (0..40).filter(|n| heat[*n] > 0).collect();
        assert_eq!(moving, [2, 10, 18, 26, 34]);
        // The same loop as a chase: one fixture every half second.
        map.effects = vec![effect(
            0.0,
            20.0,
            4.0,
            &[0.0, 0.5, 1.0, 1.5, 2.0, 2.5, 3.0, 3.5],
            &[0.0],
        )];
        let heat = osc(&map, 20.0).heat;
        assert!(heat.iter().all(|h| *h == heat[0] && *h > 0), "{heat:?}");
    }

    #[test]
    fn midi_cues_and_desk_cues_are_whole_looks_and_only_the_saved_method_counts() {
        let mut map = song(vec![OscLightingCue {
            address: "/live/Sunday/cue/Chorus/activate".into(),
            messages: vec![],
            ..look(30.0, 0, 0.0)
        }]);
        map.cues = [4.0, 12.0]
            .map(|at_seconds| LightingCue {
                id: Uuid::new_v4(),
                at_seconds,
                note: 60,
                velocity: 127,
                label: String::new(),
                color: None,
            })
            .to_vec();
        let lit = |method| {
            let heat = light_activity(&map, method, 60.0).unwrap().heat;
            (0..heat.len())
                .filter(|n| heat[*n] == 100)
                .collect::<Vec<_>>()
        };
        assert_eq!(lit(LightingMethod::Midi), [8, 24]);
        assert_eq!(lit(LightingMethod::Osc), [60]);
    }

    #[test]
    fn nothing_inside_the_song_is_no_activity() {
        assert_eq!(
            light_activity(&song(vec![]), LightingMethod::Osc, 60.0),
            None
        );
        let late = song(vec![look(75.0, 5, 0.0)]);
        assert_eq!(light_activity(&late, LightingMethod::Osc, 60.0), None);
        assert_eq!(light_activity(&late, LightingMethod::Midi, 600.0), None);
        assert_eq!(light_activity(&late, LightingMethod::Osc, 0.0), None);
    }

    #[test]
    fn a_very_long_song_gets_longer_bins_not_more() {
        let activity = osc(&song(vec![look(3_599.0, 5, 0.0)]), 3_600.0);
        assert_eq!(activity.bin_seconds, 1.5);
        assert_eq!(activity.heat.len(), 2_400);
        assert_eq!(activity.heat[2_399], 70);
    }
}
