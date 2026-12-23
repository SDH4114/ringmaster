//! Text that is longer than its place, cut the same way on every platform.

/// The longest part of `s` that `fits`, with "…" where it was cut: the
/// start, but of a path the end, which tells one folder from another.
pub fn cut(s: &str, fits: impl Fn(&str) -> bool) -> String {
    let path = (s.starts_with('/') || s.starts_with("~/")) && !s.contains(char::is_whitespace);
    if path {
        let ends = s.match_indices('/').skip(1);
        let whole = ends.map(|(i, _)| format!("…{}", &s[i..]));
        if let Some(end) = whole.filter(|e| e.len() > "…/".len()).find(|e| fits(e)) {
            return end;
        }
    }
    let name = s.trim_end_matches('/').rsplit('/').next();
    let s = name.filter(|n| path && !n.is_empty()).unwrap_or(s);
    if path && fits(s) {
        return s.to_string();
    }
    let chars: Vec<char> = s.chars().collect();
    let start = |n: usize| {
        let start: String = chars[..n].iter().collect();
        start.trim_end().to_string() + "…"
    };
    // Binary search on how many characters stay.
    let (mut lo, mut hi) = (0, chars.len());
    while lo < hi {
        let mid = (lo + hi).div_ceil(2);
        if fits(&start(mid)) {
            lo = mid;
        } else {
            hi = mid - 1;
        }
    }
    if lo == 0 { String::new() } else { start(lo) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_the_start_of_words_and_the_end_of_paths() {
        let to = |s: &str, n: usize| cut(s, |t| t.chars().count() <= n);
        assert_eq!(to("a fairly long name", 9), "a fairly…");
        assert_eq!(
            to("a fairly long name", 10),
            "a fairly…",
            "no space before …"
        );
        assert_eq!(to("a name", 2), "a…");
        assert_eq!(to("a name", 1), "", "a mark alone says nothing");
        let path = "/private/tmp/work/live/hello";
        assert_eq!(to(path, 27), "…/tmp/work/live/hello");
        assert_eq!(to(path, 12), "…/live/hello");
        assert_eq!(to(path, 11), "…/hello");
        assert_eq!(to(path, 5), "hello");
        assert_eq!(to(path, 4), "hel…");
        assert_eq!(to("~/giti/spidey/", 13), "…/spidey/");
        assert_eq!(to("/averylongname", 6), "avery…");
        // A command is no path, a file in a project is known by its start.
        assert_eq!(to("/bin/sh -c 'make all'", 12), "/bin/sh -c…");
        assert_eq!(to("src/chat/view.rs", 8), "src/cha…");
    }
}
