//! Chord spelling for the helper. Transpose the root and any slash bass, leaving
//! suffixes and original character positions to the caller.
const BASE: [i32; 7] = [0, 2, 3, 5, 7, 8, 10];
const LETTERS: &[u8; 7] = b"ABCDEFG";

fn key(n: u32) -> Option<(usize, i32)> {
    (n <= 20).then_some(((n / 3) as usize, (n % 3) as i32 - 1))
}
fn note(s: &str) -> Option<(usize, i32, &str)> {
    let l = LETTERS
        .iter()
        .position(|c| Some(c) == s.as_bytes().first())?;
    let rest = &s[1..];
    for (mark, a) in [("#", 1), ("♯", 1), ("b", -1), ("♭", -1)] {
        if let Some(r) = rest.strip_prefix(mark) {
            return Some((l, a, r));
        }
    }
    Some((l, 0, rest))
}
fn semi(l: usize, a: i32) -> i32 {
    BASE[l] + a
}
fn mark(a: i32) -> &'static str {
    match a {
        -1 => "b",
        1 => "#",
        _ => "",
    }
}

pub fn shift(chord: &str, original: Option<u32>, played: Option<u32>, notation: u64) -> String {
    let old = original.and_then(key);
    let new = played.and_then(key).or(old);
    let mut parts = chord.split('/');
    std::iter::once(parts.next().unwrap_or_default())
        .chain(parts)
        .map(|part| {
            let Some((mut l, mut a, suffix)) = note(part) else {
                return part.to_owned();
            };
            if let Some(((lo, ao), (lu, au))) = old.zip(new).filter(|(o, n)| o != n) {
                let pitch = (semi(l, a) + semi(lu, au) - semi(lo, ao)).rem_euclid(12);
                l = (l + lu + 7 - lo) % 7;
                a = (pitch - BASE[l] + 6).rem_euclid(12) - 6;
                if a.abs() > 1 {
                    (l, a) = [0, -1, 1]
                        .into_iter()
                        .flat_map(|a| (0..7).map(move |l| (l, a)))
                        .find(|&(l, a)| semi(l, a).rem_euclid(12) == pitch)
                        .expect("every semitone has a single-accidental spelling");
                }
            } else if notation == 0 {
                return part.to_owned();
            }
            if let Some((lu, au)) = new {
                let degree = (l + 7 - lu) % 7;
                let expected = [0, 2, 4, 5, 7, 9, 11][degree];
                let delta = (semi(l, a) - semi(lu, au) - expected + 6).rem_euclid(12) - 6;
                let label = match notation {
                    1 => Some(["1", "2", "3", "4", "5", "6", "7"][degree]),
                    2 => Some(["I", "II", "III", "IV", "V", "VI", "VII"][degree]),
                    3 => Some(["Do", "Re", "Mi", "Fa", "Sol", "La", "Ti"][degree]),
                    _ => None,
                };
                if let Some(label) = label {
                    let direction = if delta < 0 { "b" } else { "#" };
                    return format!(
                        "{}{label}{suffix}",
                        direction.repeat(delta.unsigned_abs() as usize)
                    );
                }
            }
            format!("{}{acc}{suffix}", char::from(LETTERS[l]), acc = mark(a))
        })
        .collect::<Vec<_>>()
        .join("/")
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn transposes_spelling_suffix_slash_and_relative_notation() {
        for (notation, result) in [(0, "F#m7/A"), (1, "3m7/5"), (2, "IIIm7/V"), (3, "Mim7/Sol")] {
            assert_eq!(shift("Em7/G", Some(7), Some(10), notation), result);
        }
        assert_eq!(shift("C♯sus/G♭", Some(7), Some(7), 0), "C♯sus/G♭");
        assert_eq!(shift("B7", None, None, 2), "B7");
        assert_eq!(shift("N.C.", Some(7), Some(10), 1), "N.C.");
        assert_eq!(shift("E#", Some(7), Some(8), 0), "Gb");
        assert_eq!(shift("Ab", None, None, 2), "Ab");
    }
}
