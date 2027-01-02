//! Resolves the live cue into the played order. A slide's identity is newer than its index;
//! the API's next cue is not used unless the order cannot otherwise be resolved.

use super::Line;

pub struct Follower {
    orders: Vec<Vec<String>>,
    pub pos: Option<usize>,
    current: String,
    changed: f64,
    back: bool,
    index: Option<usize>,
    index_at: f64,
    /// This number was late for a repeated slide. It counts again when ProPresenter sends another one.
    late: bool,
    next: String,
    next_at: f64,
}

impl Follower {
    const LATE: f64 = 0.45;

    pub fn new(orders: Vec<Vec<String>>) -> Self {
        assert!(!orders.is_empty());
        Self {
            orders,
            pos: None,
            current: String::new(),
            changed: -9.,
            back: false,
            index: None,
            index_at: -9.,
            late: false,
            next: String::new(),
            next_at: -9.,
        }
    }
    /// What the playlist row says plays. The place in it is found again with the next report.
    pub fn prefer(&mut self, order: &[String]) {
        if self.orders[0] != order {
            if let Some(i) = self.orders.iter().position(|o| o == order) {
                let order = self.orders.remove(i);
                self.orders.insert(0, order);
                self.pos = None;
                self.late = false;
            }
        }
    }
    /// Another arrangement fits this place as well, but goes on with something else.
    pub fn ambiguous(&self) -> bool {
        self.known_at().is_some_and(|p| {
            self.orders[1..].iter().any(|o| {
                o.get(p) == Some(&self.current) && o.get(p + 1) != self.orders[0].get(p + 1)
            })
        })
    }
    pub fn order(&self) -> &[String] {
        &self.orders[0]
    }
    pub fn contains(&self, id: &str) -> bool {
        self.orders.iter().any(|o| o.iter().any(|c| c == id))
    }
    fn go(&mut self, pos: usize) {
        self.back = self.pos.is_some_and(|old| pos < old);
        self.pos = Some(pos);
    }

    pub fn report(&mut self, cur: &str, index: Option<usize>, t: f64, next: &str) -> bool {
        let before = self.pos;
        if index != self.index {
            self.index = index;
            self.index_at = t;
            self.late = false;
        }
        if next != self.next {
            next.clone_into(&mut self.next);
            self.next_at = t;
        }
        let moved = cur != self.current;
        if moved {
            cur.clone_into(&mut self.current);
            self.changed = t;
        }
        let settled = t - self.changed > Self::LATE && t - self.index_at > 0.03;
        let matches = |order: &[String], i: usize| order.get(i).is_some_and(|c| c == cur);
        let next_matches = |order: &[String], i: usize| {
            i.checked_add(1)
                .and_then(|i| order.get(i))
                .is_some_and(|c| c == next)
        };
        if let Some(other) = index
            .filter(|&i| {
                // Two arrangements can agree on everything up to here and differ in what follows. At a
                // change ProPresenter names the new next cue before the new current one: wait that out.
                settled
                    && (!matches(self.order(), i)
                        || !next.is_empty()
                            && t - self.next_at > Self::LATE
                            && !next_matches(self.order(), i))
            })
            .and_then(|i| {
                self.orders
                    .iter()
                    .position(|o| matches(o, i) && (next.is_empty() || next_matches(o, i)))
            })
        {
            let other = self.orders.remove(other);
            self.orders.insert(0, other);
            self.pos = None;
            self.late = false;
        }
        let named =
            !next.is_empty() && t - self.changed > Self::LATE && t - self.next_at > Self::LATE;
        let order = self.order();
        let at = |i| matches(order, i);
        let after = self.pos.and_then(|p| p.checked_add(1)).filter(|&i| at(i));
        let before_pos = self.pos.and_then(|p| p.checked_sub(1)).filter(|&i| at(i));
        let fresh = self.index_at >= self.changed;
        if let Some(p) = self.pos.filter(|_| moved).and(after.or(before_pos)) {
            self.go(p);
        } else if self.pos.is_none_or(|p| !at(p)) || moved {
            let mut places = order
                .iter()
                .enumerate()
                .filter_map(|(i, c)| (c == cur).then_some(i));
            let one = places.next();
            if let Some(i) = one.filter(|_| places.next().is_none()) {
                self.go(i);
            } else if let Some(i) = index.filter(|&i| at(i) && (fresh || settled)) {
                self.go(i);
            }
        } else if let Some((i, _)) = index.zip(self.pos).filter(|&(i, p)| {
            i != p
                // Late once: only when it fits what ProPresenter says and the present place does not.
                && (!self.late || named && next_matches(order, i) && !next_matches(order, p))
                && at(i)
                // The number can be seconds late. The next cue comes together with the current one.
                && !(named && next_matches(order, p) && !next_matches(order, i))
                && (settled || (i == p + 1 && !self.back && (fresh || self.index_at == t)))
        }) {
            self.go(i);
        }
        // The same slide several times in a row and a late number: the one of them where both cues fit, ahead
        // first. Never another part of the song: a disabled slide looks the same from here.
        if let Some(p) = self
            .pos
            .filter(|&p| named && matches(self.order(), p) && !next_matches(self.order(), p))
        {
            let order = self.order();
            let ahead = (p + 1..order.len()).take_while(|&i| matches(order, i));
            let behind = (0..p).rev().take_while(|&i| matches(order, i));
            let place = ahead.chain(behind).find(|&i| next_matches(order, i));
            if let Some(i) = place {
                self.go(i);
                self.late = index != Some(i);
            }
        }
        let p = self.pos;
        if !next.is_empty()
            && p.is_none_or(|i| !matches(self.order(), i))
            && t - self.changed > Self::LATE
        {
            for (k, order) in self.orders.iter().enumerate() {
                let start = p.filter(|_| k == 0);
                if let Some(i) = (0..order.len())
                    .filter(|&i| matches(order, i) && next_matches(order, i))
                    .min_by_key(|&i| (start.is_some_and(|p| i < p), i.abs_diff(start.unwrap_or(0))))
                {
                    if k != 0 {
                        let other = self.orders.remove(k);
                        self.orders.insert(0, other);
                    }
                    self.go(i);
                    break;
                }
            }
        }
        self.pos != before
    }

    /// ProPresenter names the next cue of this order, or nothing of this song after its last slide.
    pub fn agrees(&self, next: &str, t: f64) -> bool {
        self.known_at()
            .is_some_and(|p| match self.order().get(p + 1) {
                Some(c) => c == next,
                None => t - self.changed.max(self.next_at) > Self::LATE && !self.contains(next),
            })
    }
    /// ProPresenter names another next cue than this order.
    pub fn disputed(&self, next: &str) -> bool {
        let here = self.known_at().and_then(|p| self.order().get(p + 1));
        !next.is_empty() && here.is_some_and(|c| c != next)
    }
    /// ProPresenter has named another next cue than this order for longer than it takes to settle, for
    /// example for a disabled slide or an arrangement which was not saved. Returns the cue expected here.
    pub fn contradicted(&self, next: &str, t: f64) -> Option<&String> {
        let p = self
            .known_at()
            .filter(|_| t - self.changed > 1.5 && t - self.next_at > 1.)?;
        self.order()
            .get(p + 1)
            .filter(|c| !next.is_empty() && c.as_str() != next)
    }

    pub fn known_at(&self) -> Option<usize> {
        self.pos
            .filter(|&p| self.order().get(p) == Some(&self.current))
    }
}

fn blank(text: &str) -> bool {
    text.trim_matches([
        '\u{200b}', '\u{200c}', '\u{200d}', '\u{2060}', '\u{feff}', ' ', '\t', '\r', '\n',
        '\u{2001}', '\u{2002}', '\u{2003}', '\u{2028}', '\u{00a0}',
    ])
    .is_empty()
}

pub fn strip(lines: impl Iterator<Item = Line>) -> (Vec<Line>, Vec<usize>) {
    let mut out: Vec<Line> = Vec::new();
    let mut place = Vec::new();
    for line in lines {
        if !out.last().is_some_and(|last| {
            blank(&last.text) && blank(&line.text) && last.chords == line.chords
        }) {
            out.push(line);
        }
        place.push(out.len() - 1);
    }
    (out, place)
}

#[cfg(test)]
mod tests {
    use super::*;
    const ORDER: &str = "i a b c1 c2 c1 c2 t t z";
    fn run(orders: &[&str], rows: &[(f64, &str, usize, &str)], expected: &[usize]) {
        let mut f = Follower::new(
            orders
                .iter()
                .map(|s| s.split_whitespace().map(str::to_owned).collect())
                .collect(),
        );
        f.report("i", Some(0), 0., "");
        f.report("i", Some(0), 1., "");
        let mut got = vec![f.pos.unwrap()];
        for &(t, c, i, n) in rows {
            if f.report(c, Some(i), t, n) {
                got.push(f.pos.unwrap());
            }
        }
        assert_eq!(got, expected);
    }

    #[test]
    fn late_index_fast_forward_back_and_repeated_slide() {
        run(
            &[ORDER],
            &[
                (2., "i", 0, "b"),
                (2.1, "a", 0, "b"),
                (2.2, "b", 0, "c1"),
                (2.3, "c1", 1, "c2"),
                (2.4, "c2", 2, "c1"),
                (2.5, "c1", 3, "c2"),
                (2.6, "c2", 4, "t"),
                (2.7, "c2", 5, "t"),
                (2.8, "c2", 6, "t"),
            ],
            &[0, 1, 2, 3, 4, 5, 6],
        );
        run(
            &[ORDER],
            &[
                (2., "a", 0, ""),
                (2.2, "a", 1, ""),
                (3., "i", 1, ""),
                (3.2, "i", 0, ""),
                (4., "i", 0, ""),
            ],
            &[0, 1, 0],
        );
        run(
            &[ORDER],
            &[
                (2., "t", 0, ""),
                (2.2, "t", 8, ""),
                (4.2, "t", 7, ""),
                (5., "t", 7, ""),
                (6., "c2", 7, ""),
                (6.1, "c1", 7, ""),
                (6.3, "c1", 5, ""),
                (7., "c1", 5, ""),
            ],
            &[0, 8, 7, 6, 5],
        );
        run(
            &[ORDER],
            &[
                (2., "t", 0, ""),
                (2.2, "t", 7, ""),
                (4., "t", 7, ""),
                (4.2, "t", 8, ""),
                (5., "t", 8, ""),
            ],
            &[0, 7, 8],
        );
        run(&[ORDER], &[(2., "z", 0, ""), (2.2, "z", 9, "")], &[0, 9]);
        run(
            &[ORDER],
            &[
                (2., "c1", 0, ""),
                (2.1, "c1", 0, ""),
                (2.2, "c1", 5, ""),
                (3., "c1", 5, ""),
            ],
            &[0, 5],
        );
    }

    #[test]
    fn other_arrangement_and_frozen_index() {
        run(
            &[ORDER, "i b a z"],
            &[
                (2., "b", 0, ""),
                (2.2, "b", 1, ""),
                (2.8, "b", 1, ""),
                (4., "a", 1, ""),
                (4.2, "a", 2, ""),
            ],
            &[0, 2, 1, 2],
        );
        run(
            &[ORDER],
            &[
                (2., "c2", 0, "t"),
                (2.3, "c2", 0, "t"),
                (2.6, "c2", 0, "t"),
                (4., "c2", 0, "t"),
                (6., "c2", 6, "t"),
            ],
            &[0, 6],
        );
        run(
            &[ORDER],
            &[
                (2., "c1", 0, "c2"),
                (2.6, "c1", 0, "c2"),
                (5., "c1", 5, "c2"),
                (5.6, "c1", 5, "c2"),
            ],
            &[0, 3, 5],
        );
        run(
            &[ORDER, "a c2 b z"],
            &[(2., "c2", 1, "t"), (2.6, "c2", 1, "t"), (3., "c2", 6, "t")],
            &[0, 6],
        );
        run(
            &[ORDER, "i a b z"],
            &[(2., "b", 0, "z"), (2.6, "b", 0, "z")],
            &[0, 2],
        );
        // Same cue at the same index in both: only the next one tells which arrangement plays.
        let orders = ["a b c", "a b d"].map(|o| o.split(' ').map(str::to_owned).collect());
        let mut f = Follower::new(orders.into());
        f.report("b", Some(1), 0., "c");
        f.report("b", Some(1), 0.3, "d");
        assert_eq!(f.order()[2], "c", "not settled yet");
        f.report("b", Some(1), 0.6, "d");
        assert_eq!(f.order()[2], "c", "the next one may be early");
        assert!(f.ambiguous());
        f.report("b", Some(1), 0.8, "d");
        assert_eq!((f.known_at(), f.order()[2].as_str()), (Some(1), "d"));
        f.report("b", Some(1), 5., "x");
        assert_eq!(f.contradicted("x", 5.9), None, "one early report");
        f.report("b", Some(1), 6.1, "x");
        assert_eq!(f.contradicted("x", 6.1).map(String::as_str), Some("d"));
        assert_eq!(f.contradicted("d", 6.1), None);
        assert_eq!(f.contradicted("", 6.1), None);
        f.prefer(&["a", "b", "c"].map(str::to_owned));
        f.report("b", Some(1), 6.2, "c");
        assert_eq!((f.known_at(), f.order()[2].as_str()), (Some(1), "c"));
        let mut f = Follower::new(vec![ORDER.split_whitespace().map(str::to_owned).collect()]);
        assert!(!f.report("t", Some(3), 0., "z"));
        assert!(!f.report("t", Some(3), 0.3, "z"));
        assert!(f.report("t", Some(3), 0.6, "z"));
        assert_eq!(f.known_at(), Some(8));
    }

    /// Seen with ProPresenter 19.1: the same slide three times in a row, and its number more than a second late.
    #[test]
    fn a_late_number_on_a_repeated_slide_is_no_reason_to_distrust_the_song() {
        let order = "i c c c b z c c x";
        let mut f = Follower::new(vec![order.split(' ').map(str::to_owned).collect()]);
        f.report("i", Some(0), 0., "c");
        f.report("c", Some(1), 2., "c");
        f.report("c", Some(1), 2.5, "c");
        // Two slides on, the number still says 1.
        for t in [5., 5.3, 5.5, 6., 6.2, 9.] {
            f.report("c", Some(1), t, "b");
            assert_eq!(f.contradicted("b", t), None, "{t}");
        }
        assert_eq!(f.known_at(), Some(3));
        f.report("c", Some(3), 9.1, "b");
        assert_eq!(f.known_at(), Some(3));
        f.report("b", Some(3), 10., "z");
        assert_eq!(f.known_at(), Some(4));
        // What the song has nowhere is still a contradiction.
        f.report("b", Some(4), 12., "q");
        f.report("b", Some(4), 14., "q");
        assert_eq!(f.contradicted("q", 14.).map(String::as_str), Some("z"));
    }

    #[test]
    fn a_disabled_slide_does_not_lead_to_a_later_chorus() {
        let order = "i c d x a c x b";
        let mut f = Follower::new(vec![order.split(' ').map(str::to_owned).collect()]);
        f.report("i", Some(0), 0., "c");
        // "d" is disabled.
        for t in [2., 2.3, 2.6, 3.] {
            f.report("c", Some(1), t, "x");
            assert_eq!(f.known_at(), Some(1), "{t}");
        }
        f.report("c", Some(1), 4., "x");
        assert_eq!(f.contradicted("x", 4.).map(String::as_str), Some("d"));
        f.report("x", Some(3), 4.1, "a");
        assert_eq!(f.known_at(), Some(3));
    }

    #[test]
    fn a_number_found_late_once_is_not_believed_again_until_it_changes() {
        let order = "i c c b x c d";
        let mut f = Follower::new(vec![order.split(' ').map(str::to_owned).collect()]);
        f.report("i", Some(0), 0., "c");
        f.report("c", Some(1), 2., "c");
        for t in [3., 3.3, 3.5, 4.] {
            f.report("c", Some(1), t, "b");
        }
        assert_eq!(f.known_at(), Some(2));
        // A jump to the later "c"; the number still says 1.
        for t in [5., 5.2, 5.5, 6.] {
            f.report("c", Some(1), t, "d");
            assert_ne!(f.known_at(), Some(1), "{t}");
        }
        f.report("c", Some(5), 6.1, "d");
        f.report("c", Some(5), 6.2, "d");
        assert_eq!(f.known_at(), Some(5));
    }

    #[test]
    fn a_late_number_that_is_right_again_is_used() {
        let orders =
            ["i c c b x c d", "i c c b x c e"].map(|o| o.split(' ').map(str::to_owned).collect());
        let mut f = Follower::new(orders.to_vec());
        f.report("i", Some(0), 0., "c");
        f.report("c", Some(1), 2., "c");
        for t in [3., 3.3, 3.5, 4.] {
            f.report("c", Some(1), t, "b");
        }
        f.report("b", Some(1), 5., "x");
        f.report("x", Some(1), 6., "c");
        assert_eq!(f.known_at(), Some(4));
        // Back to the first "c", where the number is still from.
        for t in [7., 7.3, 7.5, 7.6] {
            f.report("c", Some(1), t, "c");
        }
        assert_eq!(f.known_at(), Some(1));
        for t in [8., 8.3, 8.5, 9.] {
            f.report("c", Some(1), t, "b");
        }
        assert!(f.late);
        f.prefer(
            &"i c c b x c e"
                .split(' ')
                .map(str::to_owned)
                .collect::<Vec<_>>(),
        );
        assert!(!f.late);
    }

    #[test]
    fn the_last_slide_agrees_when_nothing_of_the_song_follows() {
        let mut f = Follower::new(vec!["a d x".split(' ').map(str::to_owned).collect()]);
        f.report("x", Some(2), 0., "");
        assert!(!f.agrees("", 0.2), "perhaps only not there yet");
        f.report("x", Some(2), 0.6, "");
        assert!(f.agrees("", 0.6));
        f.report("x", Some(2), 1., "another song");
        assert!(f.agrees("another song", 1.6));
        assert!(!f.agrees("d", 1.6));
        f.report("a", Some(0), 2., "");
        f.report("a", Some(0), 3., "");
        assert!(!f.agrees("", 3.));
    }

    #[test]
    fn only_equivalent_instrumental_neighbors_coalesce() {
        let l = |text: &str, n| Line {
            id: format!("{n}"),
            text: text.into(),
            chords: if n == 0 {
                vec![]
            } else {
                vec![(0, "B".into())]
            },
        };
        let (lines, place) = strip(
            [
                l("", 0),
                l("\u{200b}\u{2001}", 1),
                l("\u{200b}", 2),
                l("Fixture A", 3),
                l("Fixture A", 4),
                l(" ", 5),
                l(" ", 0),
            ]
            .into_iter(),
        );
        assert_eq!(place, [0, 1, 1, 2, 3, 4, 5]);
        assert_eq!(lines.len(), 6);
    }
}
