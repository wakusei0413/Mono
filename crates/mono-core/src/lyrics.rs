use serde::{Deserialize, Serialize};

/// A single word or syllable span inside a synced [`LyricLine`] (YRC / QRC).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LyricWord {
    /// Absolute start time in milliseconds.
    pub time_ms: u64,
    /// Duration of this syllable/word in milliseconds.
    pub duration_ms: u64,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LyricLine {
    pub time_ms: u64,
    /// Line duration in milliseconds when provided by YRC/QRC (0 if unknown).
    #[serde(default)]
    pub duration_ms: u64,
    pub text: String,
    /// Word-by-word (karaoke / syllable) spans when available (YRC / QRC).
    #[serde(default)]
    pub words: Vec<LyricWord>,
    pub translation: Option<String>,
    /// Optional romanization / transliteration (e.g. NetEase `romalrc` / QQ `roma`).
    #[serde(default)]
    pub romaji: Option<String>,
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
                duration_ms: 0,
                text,
                words: Vec::new(),
                translation: None,
                romaji: None,
            })
            .collect();

        if let Some(tr) = translation {
            merge_translations(&mut lines, &parse_aux_lines(tr), 10);
        }

        Self { lines }
    }

    /// Build lyrics from NetEase YRC (word-by-word) and an optional LRC translation.
    ///
    /// Format per line:
    /// `[line_start_ms,line_dur_ms](word_start_ms,word_dur_ms,0)word...`
    pub fn from_yrc(yrc: &str, translation: Option<&str>) -> Self {
        let mut lines = Vec::new();
        for raw in yrc.lines() {
            let trimmed = raw.trim();
            if trimmed.is_empty() || trimmed.starts_with('{') {
                continue;
            }
            let Some(rest) = trimmed.strip_prefix('[') else {
                continue;
            };
            let Some(close) = rest.find(']') else {
                continue;
            };
            let Some((line_start, line_dur)) = parse_pair_ms(&rest[..close]) else {
                continue;
            };
            let body = &rest[close + 1..];
            let words = parse_yrc_words(body);
            let text: String = if words.is_empty() {
                body.trim().to_string()
            } else {
                words.iter().map(|w| w.text.as_str()).collect()
            };
            if text.trim().is_empty() {
                continue;
            }
            lines.push(LyricLine {
                time_ms: line_start,
                duration_ms: line_dur,
                text,
                words,
                translation: None,
                romaji: None,
            });
        }
        lines.sort_by_key(|l| l.time_ms);

        if let Some(tr) = translation {
            let parsed_tr = parse_aux_lines(tr);
            merge_translations(&mut lines, &parsed_tr, 400);
        }

        Self { lines }
    }

    /// Build lyrics from QQ Music QRC (word-by-word XML or raw QRC) and an
    /// optional LRC/QRC translation.
    ///
    /// Format per line:
    /// `[line_start_ms,line_dur_ms]word(word_start_ms,word_dur_ms)...`
    pub fn from_qrc(qrc: &str, translation: Option<&str>) -> Self {
        let content = extract_qrc_xml_content(qrc).unwrap_or_else(|| qrc.to_string());
        let mut lines = Vec::new();
        for raw in content.lines() {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                continue;
            }
            let Some(rest) = trimmed.strip_prefix('[') else {
                continue;
            };
            let Some(close) = rest.find(']') else {
                continue;
            };
            let Some((line_start, line_dur)) = parse_pair_ms(&rest[..close]) else {
                continue;
            };
            let body = &rest[close + 1..];
            let words = parse_qrc_words(body);
            let text: String = if words.is_empty() {
                strip_inline_word_timings(body)
            } else {
                words.iter().map(|w| w.text.as_str()).collect()
            };
            if text.trim().is_empty() {
                continue;
            }
            lines.push(LyricLine {
                time_ms: line_start,
                duration_ms: line_dur,
                text,
                words,
                translation: None,
                romaji: None,
            });
        }
        if lines.is_empty() {
            // Some songs return plain LRC inside the QRC XML wrapper.
            return Self::from_lrc(&content, translation);
        }
        lines.sort_by_key(|l| l.time_ms);

        if let Some(tr) = translation {
            let parsed_tr = parse_aux_lines(tr);
            merge_translations(&mut lines, &parsed_tr, 400);
        }

        Self { lines }
    }

    pub fn is_empty(&self) -> bool {
        self.lines.is_empty()
    }

    /// Whether any line carries word-by-word timing spans (YRC / QRC).
    pub fn has_word_timing(&self) -> bool {
        self.lines.iter().any(|l| !l.words.is_empty())
    }

    /// Whether any line carries a translation.
    pub fn has_translation(&self) -> bool {
        self.lines.iter().any(|l| l.translation.is_some())
    }

    /// Whether any line carries romanization / transliteration.
    pub fn has_romaji(&self) -> bool {
        self.lines.iter().any(|l| l.romaji.is_some())
    }

    /// Attach romanization / transliteration lines (LRC, NetEase YRC, or QQ QRC).
    pub fn with_romaji(mut self, roma: Option<&str>) -> Self {
        let Some(raw) = roma.filter(|s| !s.trim().is_empty()) else {
            return self;
        };
        if self.lines.is_empty() {
            return self;
        }
        let parsed = parse_aux_lines(raw);
        merge_romaji(&mut self.lines, &parsed, 400);
        self
    }

    /// Index of the line active at `position_ms`.
    pub fn line_at(&self, position_ms: u64) -> Option<usize> {
        match self.lines.partition_point(|l| l.time_ms <= position_ms) {
            0 => None,
            n => Some(n - 1),
        }
    }

    /// Fill missing line translations and romaji from `fallback` (e.g. when
    /// upgrading line-level LRC lyrics with cross-platform word-by-word
    /// QRC/YRC lyrics that lack a translation or romaji track).
    pub fn fill_missing_translations(&mut self, fallback: &Lyrics) {
        if self.lines.is_empty() {
            return;
        }
        if !self.has_translation() {
            let tr: Vec<(u64, String)> = fallback
                .lines
                .iter()
                .filter_map(|l| l.translation.as_ref().map(|t| (l.time_ms, t.clone())))
                .collect();
            if !tr.is_empty() {
                merge_translations(&mut self.lines, &tr, 600);
            }
        }
        if !self.has_romaji() {
            let rm: Vec<(u64, String)> = fallback
                .lines
                .iter()
                .filter_map(|l| l.romaji.as_ref().map(|r| (l.time_ms, r.clone())))
                .collect();
            if !rm.is_empty() {
                merge_romaji(&mut self.lines, &rm, 600);
            }
        }
    }
}

/// Parse an auxiliary lyric track (translation or romaji) in LRC, YRC, or QRC
/// (XML or raw) format, stripping any per-word timing markers `(start,dur)` or
/// `(start,dur,flag)` so clean readable text is always returned.
fn parse_aux_lines(raw: &str) -> Vec<(u64, String)> {
    let content = extract_qrc_xml_content(raw).unwrap_or_else(|| raw.to_string());

    let lrc: Vec<(u64, String)> = parse_lrc(&content)
        .into_iter()
        .filter_map(|(ms, text)| {
            let cleaned = strip_inline_word_timings(&text);
            (!cleaned.is_empty()).then_some((ms, cleaned))
        })
        .collect();
    if !lrc.is_empty() {
        return lrc;
    }

    // Both NetEase YRC and QQ Music QRC use `[line_start_ms,line_dur_ms]body`.
    // Check YRC 3-tuple word spans first, then QRC 2-tuple word spans, and fall
    // back to stripping inline timing tuples so QRC `(start,dur)` markers are
    // never leaked verbatim into romaji/translation lines.
    let mut out = Vec::new();
    for line in content.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('{') {
            continue;
        }
        let Some(rest) = trimmed.strip_prefix('[') else {
            continue;
        };
        let Some(close) = rest.find(']') else {
            continue;
        };
        let Some((line_start, _line_dur)) = parse_pair_ms(&rest[..close]) else {
            continue;
        };
        let body = &rest[close + 1..];
        let yrc_words = parse_yrc_words(body);
        let text = if !yrc_words.is_empty() {
            yrc_words
                .iter()
                .map(|w| w.text.as_str())
                .collect::<String>()
                .trim()
                .to_string()
        } else {
            let qrc_words = parse_qrc_words(body);
            if !qrc_words.is_empty() {
                qrc_words
                    .iter()
                    .map(|w| w.text.as_str())
                    .collect::<String>()
                    .trim()
                    .to_string()
            } else {
                strip_inline_word_timings(body)
            }
        };
        if !text.is_empty() {
            out.push((line_start, text));
        }
    }
    out.sort_by_key(|(ms, _)| *ms);
    out
}

/// Remove inline QRC `(start,dur)` and YRC `(start,dur,flag)` word-timing tags
/// from a lyric line while preserving normal parenthetical text like `(Live)`.
fn strip_inline_word_timings(body: &str) -> String {
    let bytes = body.as_bytes();
    let mut out = String::with_capacity(body.len());
    let mut i = 0usize;
    let mut last = 0usize;

    while i < bytes.len() {
        if bytes[i] == b'('
            && let Some(rel_end) = body[i + 1..].find(')')
        {
            let inner = &body[i + 1..i + 1 + rel_end];
            if is_strict_word_timing_tag(inner) {
                out.push_str(&body[last..i]);
                i = i + 1 + rel_end + 1;
                last = i;
                continue;
            }
        }
        i += 1;
    }
    out.push_str(&body[last..]);
    out.trim().to_string()
}

/// Matches strict `(digits,digits)` (QRC) or `(digits,digits,int)` (YRC) with no
/// internal whitespace so normal prose parentheses are left untouched.
fn is_strict_word_timing_tag(inner: &str) -> bool {
    let mut parts = inner.split(',');
    let Some(a) = parts.next() else {
        return false;
    };
    let Some(b) = parts.next() else {
        return false;
    };
    let is_digits = |s: &str| !s.is_empty() && s.bytes().all(|c| c.is_ascii_digit());
    if !is_digits(a) || !is_digits(b) {
        return false;
    }
    match parts.next() {
        None => true,
        Some(c) => {
            if parts.next().is_some() {
                return false;
            }
            let c_digits = c.strip_prefix('-').unwrap_or(c);
            is_digits(c_digits)
        }
    }
}

fn merge_romaji(lines: &mut [LyricLine], rm: &[(u64, String)], max_drift_ms: u64) {
    if rm.is_empty() || lines.is_empty() {
        return;
    }
    for line in lines.iter_mut() {
        if let Some((_, r)) = rm
            .iter()
            .filter(|(ms, _)| ms.abs_diff(line.time_ms) <= max_drift_ms)
            .min_by_key(|(ms, _)| ms.abs_diff(line.time_ms))
            && !is_placeholder_translation(r, &line.text)
        {
            line.romaji = Some(r.trim().to_string());
        }
    }
}

fn merge_translations(lines: &mut [LyricLine], tr: &[(u64, String)], max_drift_ms: u64) {
    if tr.is_empty() || lines.is_empty() {
        return;
    }
    for line in lines.iter_mut() {
        // Pick the closest translation timestamp within `max_drift_ms`.
        if let Some((_, t)) = tr
            .iter()
            .filter(|(ms, _)| ms.abs_diff(line.time_ms) <= max_drift_ms)
            .min_by_key(|(ms, _)| ms.abs_diff(line.time_ms))
            && !is_placeholder_translation(t, &line.text)
        {
            line.translation = Some(t.trim().to_string());
        }
    }
}

impl Lyrics {
    /// Clear placeholder translations/romaji and strip any leaked QRC/YRC
    /// inline word-timing tags (including from previously cached SQLite rows).
    pub fn drop_placeholder_translations(&mut self) {
        for line in &mut self.lines {
            if let Some(tr) = line.translation.as_mut() {
                let cleaned = strip_inline_word_timings(tr);
                if cleaned != *tr {
                    *tr = cleaned;
                }
            }
            if line
                .translation
                .as_deref()
                .is_some_and(|t| is_placeholder_translation(t, &line.text))
            {
                line.translation = None;
            }
            if let Some(rm) = line.romaji.as_mut() {
                let cleaned = strip_inline_word_timings(rm);
                if cleaned != *rm {
                    *rm = cleaned;
                }
            }
            if line
                .romaji
                .as_deref()
                .is_some_and(|r| is_placeholder_translation(r, &line.text))
            {
                line.romaji = None;
            }
        }
    }
}

/// A translation line that carries nothing: empty, only slashes (QQ Music
/// fills untranslated lines such as credits with `//`), or the original text.
fn is_placeholder_translation(tr: &str, original: &str) -> bool {
    let tr = tr.trim();
    tr.is_empty() || tr.chars().all(|c| c == '/' || c.is_whitespace()) || tr == original.trim()
}

fn parse_pair_ms(tag: &str) -> Option<(u64, u64)> {
    let (a, b) = tag.split_once(',')?;
    Some((a.trim().parse().ok()?, b.trim().parse().ok()?))
}

/// Parse `(start,dur,flag)text(start,dur,flag)text...` (NetEase YRC).
fn parse_yrc_words(body: &str) -> Vec<LyricWord> {
    let mut out = Vec::new();
    let bytes = body.as_bytes();
    let mut i = 0;

    // Collect positions of all valid `(start,dur,flag)` markers.
    let mut markers: Vec<(usize, usize, u64, u64)> = Vec::new();
    while i < bytes.len() {
        if bytes[i] == b'('
            && let Some(rel_end) = body[i + 1..].find(')')
        {
            let inner = &body[i + 1..i + 1 + rel_end];
            if let Some((start, dur)) = parse_yrc_tuple(inner) {
                let after = i + 1 + rel_end + 1;
                markers.push((i, after, start, dur));
                i = after;
                continue;
            }
        }
        i += 1;
    }

    for (idx, &(_, after, time_ms, duration_ms)) in markers.iter().enumerate() {
        let end = markers
            .get(idx + 1)
            .map_or(body.len(), |&(next_start, ..)| next_start);
        let text = &body[after..end];
        if !text.is_empty() {
            out.push(LyricWord {
                time_ms,
                duration_ms,
                text: text.to_string(),
            });
        }
    }
    out
}

fn parse_yrc_tuple(s: &str) -> Option<(u64, u64)> {
    let mut parts = s.split(',');
    let start: u64 = parts.next()?.trim().parse().ok()?;
    let dur: u64 = parts.next()?.trim().parse().ok()?;
    // 3rd field is an integer flag (usually 0); require it so lyrics containing
    // normal parentheses like `(1,2)` aren't misread unless 3-tuple.
    let _flag: i64 = parts.next()?.trim().parse().ok()?;
    if parts.next().is_some() {
        return None;
    }
    Some((start, dur))
}

/// Parse `word(start,dur)word(start,dur)...` (QQ Music QRC).
fn parse_qrc_words(body: &str) -> Vec<LyricWord> {
    let mut out = Vec::new();
    let bytes = body.as_bytes();
    let mut text_start = 0usize;
    let mut i = 0usize;

    while i < bytes.len() {
        if bytes[i] == b'('
            && let Some(rel_end) = body[i + 1..].find(')')
        {
            let inner = &body[i + 1..i + 1 + rel_end];
            if let Some((time_ms, duration_ms)) = parse_pair_ms(inner) {
                let text = &body[text_start..i];
                if !text.is_empty() {
                    out.push(LyricWord {
                        time_ms,
                        duration_ms,
                        text: text.to_string(),
                    });
                }
                i = i + 1 + rel_end + 1;
                text_start = i;
                continue;
            }
        }
        i += 1;
    }
    out
}

/// Extract and XML-unescape `LyricContent="..."` from a QQ Music QRC XML document.
fn extract_qrc_xml_content(xml: &str) -> Option<String> {
    let key = "LyricContent=\"";
    let start = xml.find(key)? + key.len();
    let rest = &xml[start..];
    // Find closing quote followed by `/>` or `>` or whitespace + attribute.
    let end = rest
        .rfind("\"/>")
        .or_else(|| rest.rfind("\" />"))
        .or_else(|| rest.rfind('"'))?;
    let raw = &rest[..end];
    Some(unescape_xml(raw))
}

fn unescape_xml(s: &str) -> String {
    s.replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&#39;", "'")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&#10;", "\n")
        .replace("&#13;", "\r")
        .replace("&amp;", "&")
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
        assert!(!l.has_word_timing());
        assert_eq!(l.line_at(0), None);
        assert_eq!(l.line_at(4000), Some(1));
        assert_eq!(l.line_at(99_000), Some(3));
    }

    #[test]
    fn parses_yrc_with_translation() {
        let yrc = concat!(
            "{\"t\":0,\"c\":[{\"tx\":\"作词\"}]}\n",
            "[12340,2100](12340,400,0)故(12740,500,0)事(13240,600,0)的(13840,600,0)小黄花\n",
            "[15000,1800](15000,900,0)Hello (15900,900,0)world\n",
        );
        let tr = "[00:15.05]你好世界";
        let l = Lyrics::from_yrc(yrc, Some(tr));
        assert!(l.has_word_timing());
        assert_eq!(l.lines.len(), 2);
        assert_eq!(l.lines[0].time_ms, 12340);
        assert_eq!(l.lines[0].duration_ms, 2100);
        assert_eq!(l.lines[0].text, "故事的小黄花");
        assert_eq!(l.lines[0].words.len(), 4);
        assert_eq!(l.lines[0].words[0].text, "故");
        assert_eq!(l.lines[0].words[0].time_ms, 12340);
        assert_eq!(l.lines[0].words[0].duration_ms, 400);
        assert_eq!(l.lines[1].text, "Hello world");
        assert_eq!(l.lines[1].words[0].text, "Hello ");
        assert_eq!(l.lines[1].translation.as_deref(), Some("你好世界"));
    }

    #[test]
    fn parses_qrc_xml_with_translation() {
        let qrc = r#"<?xml version="1.0" encoding="utf-8"?>
<QrcInfos><LyricInfo LyricCount="1"><Lyric_1 LyricType="1" LyricContent="[ti:晴天]
[29264,3100]故(29264,340)事(29604,280)的(29884,300)小(30184,320)黄(30504,400)花(30904,1460)
[33000,2000]Say (33000,1000)&quot;hi&quot;(34000,1000)"/></LyricInfo></QrcInfos>"#;
        let tr = "[00:33.00]说嗨";
        let l = Lyrics::from_qrc(qrc, Some(tr));
        assert!(l.has_word_timing());
        assert_eq!(l.lines.len(), 2);
        assert_eq!(l.lines[0].time_ms, 29264);
        assert_eq!(l.lines[0].duration_ms, 3100);
        assert_eq!(l.lines[0].text, "故事的小黄花");
        assert_eq!(l.lines[0].words.len(), 6);
        assert_eq!(l.lines[0].words[5].text, "花");
        assert_eq!(l.lines[0].words[5].time_ms, 30904);
        assert_eq!(l.lines[0].words[5].duration_ms, 1460);
        assert_eq!(l.lines[1].text, "Say \"hi\"");
        assert_eq!(l.lines[1].translation.as_deref(), Some("说嗨"));
    }

    #[test]
    fn fills_missing_translations_from_fallback() {
        let mut word_lyrics = Lyrics::from_qrc(
            "[1000,1500]風(1000,500)が(1500,500)吹(2000,500)く(2500,200)",
            None,
        );
        let fallback = Lyrics::from_lrc("[00:01.10]風が吹く", Some("[00:01.10]风在吹"));
        word_lyrics.fill_missing_translations(&fallback);
        assert_eq!(word_lyrics.lines[0].translation.as_deref(), Some("风在吹"));
    }

    #[test]
    fn placeholder_translations_are_dropped() {
        let lrc = "[00:00.00]Lyrics by: Cassie Wei\n[00:05.00]Hello\n[00:09.00]Same";
        let tr = "[00:00.00]//\n[00:05.00]你好\n[00:09.00]Same";
        let l = Lyrics::from_lrc(lrc, Some(tr));
        assert_eq!(l.lines[0].translation, None);
        assert_eq!(l.lines[1].translation.as_deref(), Some("你好"));
        assert_eq!(l.lines[2].translation, None);
    }

    #[test]
    fn merges_lrc_and_qrc_romaji_and_preserves_on_upgrade() {
        let lrc = "[00:01.00]風が吹く\n[00:04.00]空を見る";
        let tr = "[00:01.00]风在吹\n[00:04.00]仰望天空";
        let rm = "[00:01.00]ka ze ga fu ku\n[00:04.00]so ra wo mi ru";
        let l = Lyrics::from_lrc(lrc, Some(tr)).with_romaji(Some(rm));
        assert!(l.has_romaji());
        assert_eq!(l.lines[0].romaji.as_deref(), Some("ka ze ga fu ku"));
        assert_eq!(l.lines[1].romaji.as_deref(), Some("so ra wo mi ru"));

        let mut word = Lyrics::from_qrc(
            "[1050,1500]風(1050,500)が(1550,500)吹(2050,500)く(2550,200)",
            None,
        );
        word.fill_missing_translations(&l);
        assert_eq!(word.lines[0].translation.as_deref(), Some("风在吹"));
        assert_eq!(word.lines[0].romaji.as_deref(), Some("ka ze ga fu ku"));
    }

    #[test]
    fn strips_qrc_and_yrc_word_timings_from_romaji_and_cached_lines() {
        let qrc = "[22018,4381]息(22018,487)を(22770,192)吸(22962,368)う(23330,368)音(23698,192)だ(24106,471)け(24577,185)聞(24763,239)こ(25003,246)え(25249,470)て(25719,239)る(25959,440)";
        let qrc_roma_xml = r#"<?xml version="1.0" encoding="utf-8"?>
<QrcInfos><LyricInfo LyricCount="1"><Lyric_1 LyricType="1" LyricContent="[22018,4381]i (22018,487)ki (22506,263)wo (22770,192)su (22962,368)u (23330,368)o (23698,192)to (23891,215)da (24106,471)ke (24577,185)ki (24763,239)ko (25003,246)e (25249,470)te (25719,239)ru (25959,440)"/></LyricInfo></QrcInfos>"#;
        let qrc_roma_raw = "[22018,4381]i (22018,487)ki (22506,263)wo (22770,192)su (22962,368)u (23330,368)o (23698,192)to (23891,215)da (24106,471)ke (24577,185)ki (24763,239)ko (25003,246)e (25249,470)te (25719,239)ru (25959,440)";
        let tr = "[00:22.01]耳边只有呼吸声浅浅";

        for roma in [qrc_roma_xml, qrc_roma_raw] {
            let l = Lyrics::from_qrc(qrc, Some(tr)).with_romaji(Some(roma));
            assert_eq!(
                l.lines[0].romaji.as_deref(),
                Some("i ki wo su u o to da ke ki ko e te ru")
            );
            assert_eq!(l.lines[0].translation.as_deref(), Some("耳边只有呼吸声浅浅"));
        }

        // YRC 3-tuple romaji must also parse cleanly.
        let yrc_roma = "[22018,4381](22018,487,0)i (22506,263,0)ki (22770,192,0)wo";
        let l = Lyrics::from_qrc(qrc, None).with_romaji(Some(yrc_roma));
        assert_eq!(l.lines[0].romaji.as_deref(), Some("i ki wo"));

        // Previously cached corrupted romaji is cleaned automatically on load.
        let mut cached = Lyrics {
            lines: vec![LyricLine {
                time_ms: 22018,
                duration_ms: 4381,
                text: "息を吸う音だけ聞こえてる".into(),
                words: Vec::new(),
                translation: Some("耳边只有呼吸声浅浅 (Live)".into()),
                romaji: Some("i (22018,487)ki (22506,263)wo (22770,192)".into()),
            }],
        };
        cached.drop_placeholder_translations();
        assert_eq!(cached.lines[0].romaji.as_deref(), Some("i ki wo"));
        assert_eq!(
            cached.lines[0].translation.as_deref(),
            Some("耳边只有呼吸声浅浅 (Live)")
        );
    }
}
