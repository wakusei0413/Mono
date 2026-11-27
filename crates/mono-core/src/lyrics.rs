use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LyricLine {
    pub time_ms: u64,
    pub text: String,
    pub translation: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct Lyrics {
    pub lines: Vec<LyricLine>,
}

impl Lyrics {
    /// Build lyrics from an LRC body and an optional LRC translation.
    pub fn from_lrc(lrc: &str, translation: Option<&str>) -> Self {
        let mut lines: Vec<LyricLine> = parse_lrc(lrc)
            .into_iter()
            .map(|(time_ms, text)| LyricLine {
                time_ms,
                text,
                translation: None,
            })
            .collect();

        if let Some(tr) = translation {
            let tr = parse_lrc(tr);
            for line in &mut lines {
                // Translations share timestamps with the original (allow small drift).
                if let Some((_, t)) = tr.iter().find(|(ms, _)| ms.abs_diff(line.time_ms) <= 10) {
                    line.translation = Some(t.clone());
                }
            }
        }

        Self { lines }
    }

    pub fn is_empty(&self) -> bool {
        self.lines.is_empty()
    }

    /// Index of the line active at `position_ms`.
    pub fn line_at(&self, position_ms: u64) -> Option<usize> {
        match self.lines.partition_point(|l| l.time_ms <= position_ms) {
            0 => None,
            n => Some(n - 1),
        }
    }
}

/// Parse `[mm:ss.xx]text` lines. Multiple timestamps per line are supported.
/// Metadata tags (`[ar:...]`) and JSON lines (NetEase credits) are skipped.
fn parse_lrc(src: &str) -> Vec<(u64, String)> {
    let mut out = Vec::new();
    for raw in src.lines() {
        let mut rest = raw.trim();
        let mut stamps = Vec::new();
        while let Some(stripped) = rest.strip_prefix('[') {
            let Some(end) = stripped.find(']') else { break };
            match parse_stamp(&stripped[..end]) {
                Some(ms) => stamps.push(ms),
                None => break,
            }
            rest = &stripped[end + 1..];
        }
        let text = rest.trim();
        if stamps.is_empty() || text.is_empty() {
            continue;
        }
        for ms in stamps {
            out.push((ms, text.to_string()));
        }
    }
    out.sort_by_key(|(ms, _)| *ms);
    out
}

fn parse_stamp(tag: &str) -> Option<u64> {
    let (min, rest) = tag.split_once(':')?;
    let min: u64 = min.trim().parse().ok()?;
    let (sec, frac) = rest.split_once(['.', ':']).unwrap_or((rest, ""));
    let sec: u64 = sec.trim().parse().ok()?;
    let frac = frac.trim();
    let frac_ms = match frac.len() {
        0 => 0,
        1 => frac.parse::<u64>().ok()? * 100,
        2 => frac.parse::<u64>().ok()? * 10,
        _ => frac.get(..3)?.parse::<u64>().ok()?,
    };
    Some(min * 60_000 + sec * 1000 + frac_ms)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_and_merges_translation() {
        let lrc = "[ar:x]\n[00:01.50]hello\n[00:03.123]world\n[00:05.00][00:07.00]again\n{\"t\":0}";
        let tr = "[00:01.50]你好\n[00:03.12]世界";
        let l = Lyrics::from_lrc(lrc, Some(tr));
        assert_eq!(l.lines.len(), 4);
        assert_eq!(l.lines[0].time_ms, 1500);
        assert_eq!(l.lines[0].translation.as_deref(), Some("你好"));
        assert_eq!(l.lines[1].time_ms, 3123);
        assert_eq!(l.lines[1].translation.as_deref(), Some("世界"));
        assert_eq!(l.line_at(0), None);
        assert_eq!(l.line_at(4000), Some(1));
        assert_eq!(l.line_at(99_000), Some(3));
    }
}
