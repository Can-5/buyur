//! Small helpers for text.

pub fn short(s: &str, max: usize) -> String {
    let s = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if s.chars().count() <= max {
        s
    } else {
        format!(
            "{}…",
            s.chars().take(max - 1).collect::<String>().trim_end()
        )
    }
}

/// The beginning and the end of a long text.
pub fn ends(s: &str, head: usize, tail: usize) -> String {
    let n = s.chars().count();
    if n <= head + tail {
        return s.into();
    }
    format!(
        "{} […{} characters…] {}",
        s.chars().take(head).collect::<String>(),
        n - head - tail,
        s.chars().skip(n - tail).collect::<String>()
    )
}
