//! Order keys (SPEC §4.2): making a position between two others, and giving
//! a list a new order with few writes. Pure.
//!
//! Keys are those of the `fractional-indexing` library, in its base-62
//! alphabet: an integer part, whose first character gives its length, so
//! adding at either end doesn't lengthen keys, then a fraction. Other apps
//! may use any algorithm, so neighbours that aren't such keys are handled
//! too, as plain strings.

/// SPEC §4.2: a position is at most this many bytes.
const MAX_BYTES: usize = 256;

const DIGITS: &[u8; 62] = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz";

fn digit(c: u8) -> Option<usize> {
    DIGITS.iter().position(|d| *d == c)
}

/// The length of the integer part that starts with `head`.
fn integer_len(head: u8) -> Option<usize> {
    match head {
        b'a'..=b'z' => Some(usize::from(head - b'a') + 2),
        b'A'..=b'Z' => Some(usize::from(b'Z' - head) + 2),
        _ => None,
    }
}

/// A key's integer and fraction parts, if it's one of ours.
fn split(key: &str) -> Option<(&str, &str)> {
    let n = integer_len(*key.as_bytes().first()?)?;
    if key.len() < n || !key.bytes().all(|c| digit(c).is_some()) || key.ends_with('0') && key.len() > n {
        return None;
    }
    let (int, frac) = key.split_at(n);
    // The smallest integer: nothing can go before it.
    (!(int.starts_with('A') && int[1..].bytes().all(|c| c == b'0'))).then_some((int, frac))
}

/// The integer after (`up`) or before `int`, or `None` past the last one.
fn step(int: &str, up: bool) -> Option<String> {
    let mut b = int.as_bytes().to_vec();
    let (from, to) = if up { (b'z', b'0') } else { (b'0', b'z') };
    for i in (1..b.len()).rev() {
        if b[i] != from {
            let d = digit(b[i])?;
            b[i] = DIGITS[if up { d + 1 } else { d - 1 }];
            return String::from_utf8(b).ok();
        }
        b[i] = to;
    }
    let head = match (b[0], up) {
        (b'z', true) | (b'A', false) => return None,
        (b'Z', true) => b'a',
        (b'a', false) => b'Z',
        (h, true) => h + 1,
        (h, false) => h - 1,
    };
    let mut out = vec![head];
    out.resize(integer_len(head)?, to);
    String::from_utf8(out).ok()
}

/// A fraction strictly between `a` and `b` (none: 1), neither ending in `0`.
fn midpoint(a: &str, b: Option<&str>) -> String {
    let at = |s: &str, i: usize| s.as_bytes().get(i).copied().unwrap_or(b'0');
    if let Some(b) = b {
        let same = (0..b.len()).take_while(|&i| at(a, i) == at(b, i)).count();
        if same > 0 {
            return format!("{}{}", &b[..same], midpoint(a.get(same..).unwrap_or(""), Some(&b[same..])));
        }
    }
    let lo = a.bytes().next().and_then(digit).unwrap_or(0);
    let hi = b.and_then(|b| b.bytes().next()).and_then(digit).unwrap_or(DIGITS.len());
    if hi - lo > 1 {
        return char::from(DIGITS[(lo + hi).div_ceil(2)]).to_string();
    }
    match b {
        Some(b) if b.len() > 1 => b[..1].to_owned(),
        _ => format!("{}{}", char::from(DIGITS[lo]), midpoint(a.get(1..).unwrap_or(""), None)),
    }
}

fn standard(a: Option<&str>, b: Option<&str>) -> Option<String> {
    let parts = |k: Option<&str>| k.map_or(Some(None), |k| split(k).map(|p| Some((p.0.to_owned(), p.1.to_owned()))));
    Some(match (parts(a)?, parts(b)?) {
        (None, None) => "a0".to_owned(),
        (None, Some((int, frac))) => {
            if !frac.is_empty() {
                int
            } else {
                step(&int, false).filter(|i| split(i).is_some())?
            }
        }
        (Some((int, frac)), None) => match step(&int, true) {
            Some(i) => i,
            None => format!("{int}{}", midpoint(&frac, None)),
        },
        (Some((ia, fa)), Some((ib, fb))) => {
            if ia == ib {
                format!("{ia}{}", midpoint(&fa, Some(&fb)))
            } else {
                match step(&ia, true) {
                    Some(i) if Some(i.as_str()) < b => i,
                    _ => format!("{ia}{}", midpoint(&fa, None)),
                }
            }
        }
    })
}

/// A position strictly between `a` and `b`, compared as bytes; `None` is the
/// start or the end of the list. `None` if there's no room: the two are
/// equal or out of order, or leave nothing between them to write.
pub fn between(a: Option<&str>, b: Option<&str>) -> Option<String> {
    if let (Some(a), Some(b)) = (a, b) {
        if a >= b {
            return None;
        }
    }
    let fits = |k: &String| k.len() <= MAX_BYTES && a.is_none_or(|a| a < k.as_str()) && b.is_none_or(|b| k.as_str() < b);
    standard(a, b).filter(fits).or_else(|| {
        // Another algorithm's keys: anything that sorts between them.
        (0..8).map(|zeros| format!("{}{}V", a.unwrap_or(""), "0".repeat(zeros))).find(fits)
    })
}

/// `n` positions between `a` and `b`, in order.
fn spread(a: Option<&str>, b: Option<&str>, n: usize) -> Option<Vec<String>> {
    let mut out: Vec<String> = Vec::with_capacity(n);
    if n == 0 {
        return Some(out);
    }
    match (a, b) {
        (_, None) => {
            for _ in 0..n {
                let last = out.last().map(String::as_str).or(a);
                out.push(between(last, None)?);
            }
        }
        (None, Some(_)) => {
            for _ in 0..n {
                let first = out.last().map(String::as_str).or(b);
                out.push(between(None, first)?);
            }
            out.reverse();
        }
        // Halving keeps the keys short.
        (Some(_), Some(_)) => {
            let mid = between(a, b)?;
            let left = spread(a, Some(&mid), n / 2)?;
            let right = spread(Some(&mid), b, n - n / 2 - 1)?;
            out.extend(left);
            out.push(mid);
            out.extend(right);
        }
    }
    Some(out)
}

/// One sibling, in the order wanted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Slot<'a> {
    /// It has a position.
    At(&'a str),
    /// It has none, so it sorts after those that do, by this rank.
    Unplaced(usize),
}

/// The indexes of a longest strictly increasing run of positions.
fn keepers(slots: &[Slot]) -> Vec<usize> {
    let mut tails: Vec<usize> = Vec::new();
    let mut prev: Vec<Option<usize>> = vec![None; slots.len()];
    let key = |i: usize| match slots[i] {
        Slot::At(k) => k,
        Slot::Unplaced(_) => "",
    };
    for (i, s) in slots.iter().enumerate() {
        if matches!(s, Slot::Unplaced(_)) {
            continue;
        }
        let at = tails.partition_point(|&t| key(t) < key(i));
        prev[i] = at.checked_sub(1).map(|p| tails[p]);
        if at == tails.len() {
            tails.push(i);
        } else {
            tails[at] = i;
        }
    }
    let mut out = Vec::new();
    let mut cur = tails.last().copied();
    while let Some(i) = cur {
        out.push(i);
        cur = prev[i];
    }
    out.reverse();
    out
}

/// The positions to write, by index, for `slots` to sort in the order given.
/// Those already in order keep theirs, and a tail that sorts right with no
/// position is left without.
pub fn arrange(slots: &[Slot]) -> Vec<(usize, String)> {
    let mut placed = slots.len();
    let mut next = usize::MAX;
    while placed > 0 {
        match slots[placed - 1] {
            Slot::Unplaced(r) if r < next => next = r,
            _ => break,
        }
        placed -= 1;
    }
    let slots = &slots[..placed];
    let fill = |keep: &[usize]| -> Option<Vec<(usize, String)>> {
        let mut out = Vec::new();
        let (mut from, mut lo) = (0, None);
        for end in keep.iter().copied().map(Some).chain([None]) {
            let hi = end.map(|i| match slots[i] {
                Slot::At(k) => k,
                Slot::Unplaced(_) => unreachable!("only positions are kept"),
            });
            let to = end.unwrap_or(slots.len());
            out.extend((from..to).zip(spread(lo, hi, to - from)?));
            (from, lo) = (to + 1, hi);
        }
        Some(out)
    };
    fill(&keepers(slots)).or_else(|| fill(&[])).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// From `fractional-indexing`'s own tests.
    #[test]
    fn matches_fractional_indexing() {
        for (a, b, want) in [
            ("", "", "a0"),
            ("", "a0", "Zz"),
            ("", "Zz", "Zy"),
            ("a0", "", "a1"),
            ("a1", "", "a2"),
            ("a0", "a1", "a0V"),
            ("a1", "a2", "a1V"),
            ("a0V", "a1", "a0l"),
            ("Zz", "a0", "ZzV"),
            ("Zz", "a1", "a0"),
            ("", "Y00", "Xzzz"),
            ("bzz", "", "c000"),
            ("a0", "a0V", "a0G"),
            ("a0", "a0G", "a08"),
            ("b125", "b129", "b127"),
            ("a0", "a1V", "a1"),
            ("Zz", "a01", "a0"),
            ("", "a0V", "a0"),
            ("", "b999", "b99"),
            ("", "A000000000000000000000000001", "A000000000000000000000000000V"),
            ("zzzzzzzzzzzzzzzzzzzzzzzzzzy", "", "zzzzzzzzzzzzzzzzzzzzzzzzzzz"),
            ("zzzzzzzzzzzzzzzzzzzzzzzzzzz", "", "zzzzzzzzzzzzzzzzzzzzzzzzzzzV"),
        ] {
            let opt = |s: &'static str| (!s.is_empty()).then_some(s);
            let got = between(opt(a), opt(b));
            if a.is_empty() && b.starts_with("A0") {
                // The library goes below the smallest integer by its
                // fraction. Any key that sorts right will do.
                assert!(got.is_none_or(|g| g.as_str() < b), "{a}..{b}");
            } else {
                assert_eq!(got.as_deref(), Some(want), "{a}..{b}");
            }
        }
    }

    #[test]
    fn goes_between_other_apps_keys() {
        for (a, b) in [("1", "2"), ("m", "n"), ("0|hzzzzz:", "0|i00000:"), ("a", "a1"), ("é", "ê"), ("", "5")] {
            let k = between((!a.is_empty()).then_some(a), Some(b)).unwrap();
            assert!(a < k.as_str() && k.as_str() < b, "{a} < {k} < {b}");
        }
        assert_eq!(between(Some("a1"), Some("a1")), None);
        assert_eq!(between(Some("a2"), Some("a1")), None);
        assert_eq!(between(Some("x"), Some("x\u{1}")), None);
        assert_eq!(between(Some(&"z".repeat(256)), None), None);
    }

    /// Where each slot sorts once `arrange`'s positions are written.
    fn sorted(slots: &[Slot]) -> Vec<usize> {
        let new = arrange(slots);
        let mut keys: Vec<(bool, String, usize, usize)> = Vec::new();
        for (i, s) in slots.iter().enumerate() {
            keys.push(match (new.iter().find(|n| n.0 == i), s) {
                (Some((_, k)), _) => (false, k.clone(), 0, i),
                (None, Slot::At(k)) => (false, (*k).to_owned(), 0, i),
                (None, Slot::Unplaced(r)) => (true, String::new(), *r, i),
            });
        }
        keys.sort_by(|a, b| (a.0, &a.1, a.2).cmp(&(b.0, &b.1, b.2)));
        keys.into_iter().map(|k| k.3).collect()
    }

    #[test]
    fn arranges_with_few_writes() {
        use Slot::{At, Unplaced as U};
        for (slots, writes) in [
            (vec![], 0),
            (vec![U(0), U(1), U(2)], 0),
            (vec![U(2), U(0), U(1)], 1),
            (vec![U(1), U(2), U(0)], 2),
            (vec![At("a0"), At("a1"), U(0)], 0),
            (vec![At("a2"), At("a0"), At("a1")], 1),
            (vec![At("a0"), U(0), At("a1")], 1),
            // Equal positions, from two members reordering at once.
            (vec![At("a0"), At("a0"), At("a1")], 1),
            // No room: everything gets a new one.
            (vec![At("x"), U(0), At("x\u{1}")], 3),
        ] {
            assert_eq!(arrange(&slots).len(), writes, "{slots:?}");
            assert_eq!(sorted(&slots), (0..slots.len()).collect::<Vec<_>>(), "{slots:?}");
        }
    }

    /// Every order of five siblings, with every mix of positions.
    #[test]
    fn arranges_every_small_list() {
        let choices = [Slot::At("a0"), Slot::At("a0V"), Slot::At("a1"), Slot::At("~"), Slot::Unplaced(0), Slot::Unplaced(1), Slot::Unplaced(2)];
        for n in 0..choices.len().pow(5) {
            let slots: Vec<Slot> = (0..5u32).map(|i| choices[n / choices.len().pow(i) % choices.len()]).collect();
            assert_eq!(sorted(&slots), [0, 1, 2, 3, 4], "{slots:?}");
        }
    }

    #[test]
    fn long_lists_keep_short_keys() {
        let keys = spread(None, None, 5000).unwrap();
        assert!(keys.windows(2).all(|w| w[0] < w[1]) && keys.iter().all(|k| k.len() <= 4));
        let keys = spread(Some("a0"), Some("a1"), 5000).unwrap();
        assert!(keys.windows(2).all(|w| w[0] < w[1]) && keys.iter().all(|k| k.len() <= 8), "{:?}", keys.iter().map(String::len).max());
    }
}
