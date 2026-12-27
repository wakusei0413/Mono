use serde::{Deserialize, Serialize};

/// A single word or syllable span inside a synced [`LyricLine`] (YRC / QRC / TTML).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct LyricWord {
    /// Absolute start time in milliseconds.
    pub time_ms: u64,
    /// Duration of this syllable/word in milliseconds.
    pub duration_ms: u64,
    pub text: String,
    /// True only when the lyric source (e.g. TTML) explicitly marked emphasis.
    #[serde(default)]
    pub is_explicit_emphasis: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LyricLine {
    pub time_ms: u64,
    /// Line duration in milliseconds when provided by YRC/QRC/TTML (0 if unknown).
    #[serde(default)]
    pub duration_ms: u64,
    pub text: String,
    /// Word-by-word (karaoke / syllable) spans when available (YRC / QRC / TTML).
    #[serde(default)]
    pub words: Vec<LyricWord>,
    pub translation: Option<String>,
    /// Optional romanization / transliteration (e.g. NetEase `romalrc` / QQ `roma`).
    #[serde(default)]
    pub romaji: Option<String>,
    /// True for a secondary duet vocalist (e.g. TTML `ttm:agent="v2"`), right-aligned in the stage.
    #[serde(default)]
    pub is_duet_secondary: bool,
    /// Optional attached background vocal text (e.g. TTML `<span ttm:role="x-bg">`).
    #[serde(default)]
    pub bg_text: Option<String>,
    /// Word-by-word spans for `bg_text` when provided by TTML.
    #[serde(default)]
    pub bg_words: Vec<LyricWord>,
}

impl LyricLine {
    /// Earliest active vocal start timestamp in seconds (including any lead-in `x-bg`).
    pub fn vocal_start_sec(&self) -> f64 {
        let main_s = self.time_ms as f64 / 1000.0;
        if let Some((bs, _)) = self.bg_time_range() {
            main_s.min(bs)
        } else {
            main_s
        }
    }

    /// End timestamp in seconds of the main vocal (excluding any trailing `x-bg` tail).
    pub fn main_end_sec(&self) -> f64 {
        let by_dur = if self.duration_ms > 0 {
            self.time_ms.saturating_add(self.duration_ms)
        } else {
            self.words
                .last()
                .map(|w| w.time_ms.saturating_add(w.duration_ms))
                .unwrap_or(self.time_ms.saturating_add(2500))
        };
        let by_words = self
            .words
            .last()
            .map(|w| w.time_ms.saturating_add(w.duration_ms))
            .unwrap_or(by_dur);
        by_dur.max(by_words) as f64 / 1000.0
    }

    /// Full active vocal end timestamp in seconds covering both main and attached `x-bg`.
    pub fn vocal_end_sec(&self) -> f64 {
        let main_e = self.main_end_sec();
        if let Some((_, be)) = self.bg_time_range() {
            main_e.max(be)
        } else {
            main_e
        }
    }

    /// Returns `(start_sec, end_sec)` of attached timed background vocals (`x-bg`), if any.
    pub fn bg_time_range(&self) -> Option<(f64, f64)> {
        let first = self.bg_words.first()?;
        let mut min_s = first.time_ms;
        let mut max_e = first.time_ms.saturating_add(first.duration_ms);
        for w in &self.bg_words[1..] {
            min_s = min_s.min(w.time_ms);
            max_e = max_e.max(w.time_ms.saturating_add(w.duration_ms));
        }
        Some((min_s as f64 / 1000.0, max_e as f64 / 1000.0))
    }

    /// Returns `true` while attached background vocals (`x-bg`) are actively singing at `t_sec`.
    pub fn is_bg_active_at(&self, t_sec: f64) -> bool {
        self.bg_time_range()
            .is_some_and(|(s, e)| t_sec >= s && t_sec <= e + 0.12)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct Lyrics {
    pub lines: Vec<LyricLine>,
}

impl Lyrics {
    /// Build lyrics from an LRC body and an optional LRC translation.
    ///
    /// Understands `[offset:]`, word timing (`<mm:ss.xx>` or `[mm:ss.xx]` inside
    /// a line) and stamps without text, which end the line before them. Without
    /// a separate translation, lines that share a stamp are the original
    /// followed by its translation (and romaji).
    pub fn from_lrc(lrc: &str, translation: Option<&str>) -> Self {
        let entries = parse_lrc(lrc);
        let mut lines: Vec<LyricLine> = Vec::with_capacity(entries.len());
        for (i, entry) in entries.iter().enumerate() {
            if entry.text.is_empty() {
                continue;
            }
            let next = entries[i + 1..].iter().find(|e| e.time_ms > entry.time_ms);
            let mut words = entry.words.clone();
            if let Some(last) = words.last_mut()
                && last.duration_ms == 0
            {
                // Nothing says when the last word ends.
                let guess = (last.text.chars().count() as u64 * 250).clamp(300, 2000);
                let room = next.map_or(guess, |n| n.time_ms.saturating_sub(last.time_ms));
                last.duration_ms = guess.min(room);
            }
            let duration_ms = if let Some(last) = words.last() {
                last.time_ms
                    .saturating_add(last.duration_ms)
                    .saturating_sub(entry.time_ms)
            } else {
                let end = next.filter(|n| {
                    !entries[i + 1..]
                        .iter()
                        .any(|e| e.time_ms == n.time_ms && !e.text.is_empty())
                });
                end.map(|e| e.time_ms - entry.time_ms)
                    .filter(|&d| d >= MIN_LRC_LINE_MS)
                    .unwrap_or(0)
            };
            lines.push(LyricLine {
                time_ms: entry.time_ms,
                duration_ms,
                text: entry.text.clone(),
                words,
                translation: None,
                romaji: None,
                is_duet_secondary: false,
                bg_text: None,
                bg_words: Vec::new(),
            });
        }

        match translation {
            Some(tr) => merge_translations(&mut lines, &parse_aux_lines(tr), 10),
            None => merge_same_stamp_lines(&mut lines),
        }

        Self { lines }
    }

    /// Lyrics without any timing: every line at 0, see [`Lyrics::is_synced`].
    pub fn from_plain(text: &str) -> Self {
        let lines = text
            .trim_start_matches('\u{feff}')
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty() && !is_metadata_tag(l))
            .map(|l| LyricLine {
                time_ms: 0,
                duration_ms: 0,
                text: l.to_string(),
                words: Vec::new(),
                translation: None,
                romaji: None,
                is_duet_secondary: false,
                bg_text: None,
                bg_words: Vec::new(),
            })
            .collect();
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
                is_duet_secondary: false,
                bg_text: None,
                bg_words: Vec::new(),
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
        let mut offset = 0i64;
        for raw in content.lines() {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                continue;
            }
            if let Some(ms) = parse_offset_tag(trimmed) {
                offset = ms;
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
                is_duet_secondary: false,
                bg_text: None,
                bg_words: Vec::new(),
            });
        }
        if lines.is_empty() {
            // Some songs return plain LRC inside the QRC XML wrapper.
            return Self::from_lrc(&content, translation);
        }
        shift_lines(&mut lines, -offset);
        lines.sort_by_key(|l| l.time_ms);

        if let Some(tr) = translation {
            let parsed_tr = parse_aux_lines(tr);
            merge_translations(&mut lines, &parsed_tr, 400);
        }

        Self { lines }
    }

    /// Build lyrics from Apple Music TTML (`syllable-lyrics` or line-synced `lyrics`).
    ///
    /// Supports word/syllable-level `<span begin="..." end="...">`, line-level `<p begin="..." end="...">`,
    /// inline `ttm:role="x-translation"` / `ttm:role="x-roman"`, and `<iTunesMetadata>`
    /// `<translations>` / `<transliterations>` matched by `itunes:key`.
    pub fn from_ttml(ttml: &str) -> Self {
        let mut lines = parse_ttml(ttml);
        lines.sort_by_key(|l| l.time_ms);
        let mut lyrics = Self { lines };
        lyrics.drop_placeholder_translations();
        lyrics
    }

    pub fn is_empty(&self) -> bool {
        self.lines.is_empty()
    }

    /// Whether the lines say when they are sung. Plain text does not.
    pub fn is_synced(&self) -> bool {
        self.lines
            .iter()
            .any(|l| l.time_ms > 0 || l.duration_ms > 0 || !l.words.is_empty())
    }

    /// Fit these lyrics, found on another platform, to the recording that
    /// `reference` belongs to: a constant difference (another intro) is
    /// corrected. Returns `false` when they are sung at other times.
    pub fn align_to(&mut self, reference: &Lyrics) -> bool {
        if !reference.is_synced() {
            return true;
        }
        let norm = |text: &str| -> String {
            text.chars()
                .filter(|c| c.is_alphanumeric())
                .flat_map(char::to_lowercase)
                .collect()
        };
        let mut known: std::collections::HashMap<String, Vec<u64>> = Default::default();
        for line in &reference.lines {
            known
                .entry(norm(&line.text))
                .or_default()
                .push(line.time_ms);
        }
        known.remove("");
        let mut shifts: Vec<i64> = self
            .lines
            .iter()
            .filter_map(|line| {
                known
                    .get(&norm(&line.text))?
                    .iter()
                    .map(|&t| t as i64 - line.time_ms as i64)
                    .min_by_key(|d| d.abs())
            })
            .collect();
        let shorter = self.lines.len().min(reference.lines.len());
        if shifts.len() < 3 || shifts.len() * 4 < shorter {
            // Written differently (traditional characters, other line breaks):
            // most lines still have to begin together.
            let together = self
                .lines
                .iter()
                .filter(|l| {
                    let i = reference.lines.partition_point(|r| r.time_ms < l.time_ms);
                    reference.lines[i.saturating_sub(1)..(i + 1).min(reference.lines.len())]
                        .iter()
                        .any(|r| r.time_ms.abs_diff(l.time_ms) <= 600)
                })
                .count();
            return together * 2 >= self.lines.len();
        }
        shifts.sort_unstable();
        let shift = shifts[shifts.len() / 2];
        let agreeing = shifts.iter().filter(|s| (*s - shift).abs() <= 700).count();
        if shift.abs() > 30_000 || agreeing * 10 < shifts.len() * 7 {
            return false;
        }
        // Platforms differ by a few hundred milliseconds in what they call the start.
        if shift.abs() > 500 {
            shift_lines(&mut self.lines, shift);
        }
        true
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
        .filter_map(|e| {
            let cleaned = strip_inline_word_timings(&e.text);
            (!cleaned.is_empty()).then_some((e.time_ms, cleaned))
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

/// A line whose end stamp follows sooner is only separated from the next one.
const MIN_LRC_LINE_MS: u64 = 1000;

/// For every line the text from `aux` that belongs to it: the closest within
/// `max_drift_ms`, and no text for two lines.
fn pair_by_time<'a>(
    lines: &[LyricLine],
    aux: &'a [(u64, String)],
    max_drift_ms: u64,
) -> Vec<Option<&'a str>> {
    let mut pairs = Vec::new();
    for (i, line) in lines.iter().enumerate() {
        for (j, (ms, _)) in aux.iter().enumerate() {
            let drift = ms.abs_diff(line.time_ms);
            if drift <= max_drift_ms {
                pairs.push((drift, i, j));
            }
        }
    }
    pairs.sort_unstable();
    let mut out = vec![None; lines.len()];
    let mut taken = vec![false; aux.len()];
    for (_, i, j) in pairs {
        if out[i].is_none() && !taken[j] {
            out[i] = Some(aux[j].1.trim());
            taken[j] = true;
        }
    }
    out
}

fn merge_romaji(lines: &mut [LyricLine], rm: &[(u64, String)], max_drift_ms: u64) {
    let found = pair_by_time(lines, rm, max_drift_ms);
    for (line, text) in lines.iter_mut().zip(found) {
        if let Some(r) = text.filter(|r| !is_placeholder_translation(r, &line.text)) {
            line.romaji = Some(r.to_string());
        }
    }
}

fn merge_translations(lines: &mut [LyricLine], tr: &[(u64, String)], max_drift_ms: u64) {
    let found = pair_by_time(lines, tr, max_drift_ms);
    for (line, text) in lines.iter_mut().zip(found) {
        if let Some(t) = text.filter(|t| !is_placeholder_translation(t, &line.text)) {
            line.translation = Some(t.to_string());
        }
    }
}

/// Files with translations repeat the stamp for them. Credits, which often all
/// stand at the start, stay lines of their own, and so do the few lines two
/// voices begin together.
fn merge_same_stamp_lines(lines: &mut Vec<LyricLine>) {
    let groups: Vec<&[LyricLine]> = lines.chunk_by(|a, b| a.time_ms == b.time_ms).collect();
    let bilingual = |g: &[LyricLine]| g[0].time_ms > 0 && matches!(g.len(), 2 | 3);
    let count = groups.iter().filter(|g| bilingual(g)).count();
    if count < 2 || count * 3 < groups.len() {
        return;
    }
    let latin = |t: &str| {
        t.chars().any(|c| c.is_ascii_alphabetic())
            && !t.chars().any(|c| c.is_alphabetic() && c as u32 >= 0x0370)
    };
    let mut out = Vec::with_capacity(groups.len());
    for group in groups {
        if !bilingual(group) {
            out.extend_from_slice(group);
            continue;
        }
        // Romaji stands above the original in some files with three lines.
        let first_is_romaji = group.len() == 3 && latin(&group[0].text) && !latin(&group[1].text);
        let main_idx = usize::from(first_is_romaji);
        let mut main = group[main_idx].clone();
        for (i, other) in group.iter().enumerate() {
            if i == main_idx || is_placeholder_translation(&other.text, &main.text) {
                continue;
            }
            let romaji = latin(&other.text) && !latin(&main.text) && group.len() == 3;
            let slot = if romaji {
                &mut main.romaji
            } else {
                &mut main.translation
            };
            if slot.is_none() {
                *slot = Some(other.text.clone());
            }
        }
        out.push(main);
    }
    *lines = out;
}

/// Move everything by `ms`, not before the start of the song.
fn shift_lines(lines: &mut [LyricLine], ms: i64) {
    if ms == 0 {
        return;
    }
    for line in lines {
        line.time_ms = line.time_ms.saturating_add_signed(ms);
        for word in line.words.iter_mut().chain(&mut line.bg_words) {
            word.time_ms = word.time_ms.saturating_add_signed(ms);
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
                is_explicit_emphasis: false,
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
                        is_explicit_emphasis: false,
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

/// `[key:value]` as a whole line, such as `[ar:...]`.
fn is_metadata_tag(line: &str) -> bool {
    line.strip_prefix('[')
        .and_then(|l| l.strip_suffix(']'))
        .and_then(|l| l.split_once(':'))
        .is_some_and(|(key, _)| !key.is_empty() && key.bytes().all(|b| b.is_ascii_alphabetic()))
}

/// `[offset:±ms]`: a positive value shows the lyrics earlier.
fn parse_offset_tag(line: &str) -> Option<i64> {
    let (key, value) = line.strip_prefix('[')?.split_once(']')?.0.split_once(':')?;
    if !key.trim().eq_ignore_ascii_case("offset") {
        return None;
    }
    let ms: i64 = value.trim().parse().ok()?;
    (ms.unsigned_abs() <= 600_000).then_some(ms)
}

struct LrcEntry {
    time_ms: u64,
    /// Empty when the stamp only ends the line before it.
    text: String,
    /// The last word has no duration when its end is unknown.
    words: Vec<LyricWord>,
}

/// Parse `[mm:ss.xx]text` lines. Multiple timestamps per line are supported.
/// Metadata tags (`[ar:...]`) and JSON lines (NetEase credits) are skipped.
fn parse_lrc(src: &str) -> Vec<LrcEntry> {
    let mut out: Vec<LrcEntry> = Vec::new();
    let mut offset = 0i64;
    for raw in src.trim_start_matches('\u{feff}').lines() {
        let mut rest = raw.trim();
        if let Some(ms) = parse_offset_tag(rest) {
            offset = ms;
            continue;
        }
        let mut stamps = Vec::new();
        while let Some(stripped) = rest.strip_prefix('[') {
            let Some(end) = stripped.find(']') else { break };
            match parse_stamp(&stripped[..end]) {
                Some(ms) => stamps.push(ms),
                None => break,
            }
            rest = &stripped[end + 1..];
        }
        let Some(&first) = stamps.first() else {
            continue;
        };
        let (text, words) = parse_lrc_words(rest, first);
        for ms in stamps {
            // A repeated line sings its words at the same pace.
            let mut words = words.clone();
            for word in &mut words {
                word.time_ms = word.time_ms.saturating_sub(first).saturating_add(ms);
            }
            out.push(LrcEntry {
                time_ms: ms,
                text: text.clone(),
                words,
            });
        }
    }
    if offset != 0 {
        for entry in &mut out {
            entry.time_ms = entry.time_ms.saturating_add_signed(-offset);
            for word in &mut entry.words {
                word.time_ms = word.time_ms.saturating_add_signed(-offset);
            }
        }
    }
    out.sort_by_key(|e| e.time_ms);
    out
}

/// Split the text of a line at its word stamps, each of which starts a word and
/// ends the one before. Text without stamps has no words.
fn parse_lrc_words(body: &str, line_start: u64) -> (String, Vec<LyricWord>) {
    let mut parts: Vec<(u64, &str)> = Vec::new();
    let mut start = line_start;
    let mut from = 0usize;
    let mut i = 0usize;
    while let Some(rel) = body[i..].find(['<', '[']) {
        let open = i + rel;
        let close = if body.as_bytes()[open] == b'<' {
            '>'
        } else {
            ']'
        };
        let stamp = body[open + 1..].find(close).and_then(|len| {
            let tag = &body[open + 1..open + 1 + len];
            // `[3:16]` in a text is no stamp.
            let ms = tag.contains('.').then(|| parse_stamp(tag))??;
            Some((ms, open + len + 2))
        });
        let Some((ms, after)) = stamp else {
            i = open + 1;
            continue;
        };
        parts.push((start, &body[from..open]));
        start = ms;
        from = after;
        i = after;
    }
    if parts.is_empty() {
        return (body.trim().to_string(), Vec::new());
    }
    let ended = body[from..].trim().is_empty();
    let end = start;
    if !ended {
        parts.push((start, &body[from..]));
    }

    let mut words: Vec<LyricWord> = Vec::new();
    for (i, &(time_ms, part)) in parts.iter().enumerate() {
        // Both `<t>word <t>` and `<t> word <t>` are common.
        let spaced = words.last().is_none_or(|w| w.text.ends_with(' '));
        let text = if spaced { part.trim_start() } else { part };
        if text.trim().is_empty() {
            if !text.is_empty()
                && let Some(last) = words.last_mut()
            {
                last.text.push(' ');
            }
            continue;
        }
        let until = parts.get(i + 1).map(|p| p.0).or(ended.then_some(end));
        words.push(LyricWord {
            time_ms,
            // Never 0, which means unknown.
            duration_ms: until.map_or(0, |u| u.saturating_sub(time_ms).max(1)),
            text: text.to_string(),
            is_explicit_emphasis: false,
        });
    }
    if let Some(last) = words.last_mut() {
        last.text.truncate(last.text.trim_end().len());
    }
    let text = words.iter().map(|w| w.text.as_str()).collect();
    // One stamp before the whole text is no word timing.
    if matches!(words.as_slice(), [only] if only.duration_ms == 0) {
        words.clear();
    }
    (text, words)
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
    Some(
        min.saturating_mul(60_000)
            .saturating_add(sec.saturating_mul(1000))
            .saturating_add(frac_ms),
    )
}

// ---------------------------------------------------------------- TTML parser

fn parse_ttml(xml: &str) -> Vec<LyricLine> {
    let translations = parse_ttml_metadata_map(xml, "translations");
    let transliterations = parse_ttml_metadata_map(xml, "transliterations");

    // Extract body section if present, else parse full document.
    let body = extract_tag_inner(xml, "body").unwrap_or(xml);
    let mut lines = Vec::new();
    let groups = parse_ttml_group_agents(xml);
    // The singer before and whether they stand on the right.
    let mut singer: Option<(&str, bool)> = None;
    let mut pos = 0usize;

    while let Some((_p_start, p_attrs, p_inner, p_end)) = next_element(body, pos, "p") {
        pos = p_end;

        let line_begin = xml_attr(p_attrs, "begin").and_then(parse_ttml_time_ms);
        let line_end = xml_attr(p_attrs, "end").and_then(parse_ttml_time_ms);
        let key = xml_attr(p_attrs, "itunes:key").or_else(|| xml_attr(p_attrs, "key"));
        let agent = xml_attr(p_attrs, "ttm:agent").or_else(|| xml_attr(p_attrs, "agent"));
        let p_emph = has_ttml_emphasis(p_attrs);

        let parsed = parse_ttml_p_inner(p_inner, 0, p_emph);
        let text = parsed.text.trim().to_string();
        if text.is_empty() {
            continue;
        }

        // Like Apple Music: every other singer changes the side, and what all
        // sing together stands on the left.
        let agent = agent
            .map(str::trim)
            .filter(|a| !a.is_empty())
            .unwrap_or("v1");
        let is_duet_secondary = if groups.contains(&agent) {
            false
        } else {
            let right = singer.is_some_and(|(last, right)| right != (last != agent));
            singer = Some((agent, right));
            right
        };

        let time_ms = line_begin
            .or_else(|| parsed.words.first().map(|w| w.time_ms))
            .unwrap_or(0);
        let duration_ms = match (line_begin, line_end) {
            (Some(b), Some(e)) => e.saturating_sub(b),
            _ => parsed
                .words
                .last()
                .map(|w| {
                    w.time_ms
                        .saturating_add(w.duration_ms)
                        .saturating_sub(time_ms)
                })
                .unwrap_or(0),
        };

        let translation = parsed
            .translation
            .or_else(|| key.and_then(|k| translations.get(k).cloned()))
            .filter(|s| !s.trim().is_empty());
        let romaji = parsed
            .romaji
            .or_else(|| key.and_then(|k| transliterations.get(k).cloned()))
            .filter(|s| !s.trim().is_empty());
        let bg_text = parsed.bg_text.filter(|s| !s.trim().is_empty());
        let bg_words = if bg_text.is_some() {
            parsed.bg_words
        } else {
            Vec::new()
        };

        lines.push(LyricLine {
            time_ms,
            duration_ms,
            text,
            words: parsed.words,
            translation,
            romaji,
            is_duet_secondary,
            bg_text,
            bg_words,
        });
    }

    lines
}

/// Ids of the `<ttm:agent>`s that are several people.
fn parse_ttml_group_agents(xml: &str) -> Vec<&str> {
    let mut groups = vec!["v1000"];
    let head = extract_tag_inner(xml, "head").unwrap_or_default();
    let mut pos = 0usize;
    while let Some((_, attrs, _, end)) = next_element(head, pos, "agent") {
        pos = end;
        if xml_attr(attrs, "type") == Some("group")
            && let Some(id) = xml_attr(attrs, "xml:id")
        {
            groups.push(id);
        }
    }
    groups
}

fn has_ttml_emphasis(attrs: &str) -> bool {
    let fw = xml_attr(attrs, "tts:fontWeight")
        .or_else(|| xml_attr(attrs, "fontWeight"))
        .unwrap_or("");
    let fs = xml_attr(attrs, "tts:fontStyle")
        .or_else(|| xml_attr(attrs, "fontStyle"))
        .unwrap_or("");
    let role = xml_attr(attrs, "ttm:role")
        .or_else(|| xml_attr(attrs, "itunes:role"))
        .or_else(|| xml_attr(attrs, "role"))
        .unwrap_or("");
    fw.eq_ignore_ascii_case("bold")
        || fs.eq_ignore_ascii_case("italic")
        || role.eq_ignore_ascii_case("x-emphasis")
        || role.eq_ignore_ascii_case("emphasis")
}

struct ParsedTtmlP {
    text: String,
    words: Vec<LyricWord>,
    translation: Option<String>,
    romaji: Option<String>,
    bg_text: Option<String>,
    bg_words: Vec<LyricWord>,
}

const MAX_TTML_DEPTH: usize = 32;

fn parse_ttml_p_inner(inner: &str, depth: usize, outer_emph: bool) -> ParsedTtmlP {
    let mut text = String::new();
    let mut words: Vec<LyricWord> = Vec::new();
    let mut translation: Option<String> = None;
    let mut romaji: Option<String> = None;
    let mut bg_text: Option<String> = None;
    let mut bg_words: Vec<LyricWord> = Vec::new();
    if depth >= MAX_TTML_DEPTH {
        return ParsedTtmlP {
            text,
            words,
            translation,
            romaji,
            bg_text,
            bg_words,
        };
    }

    let mut pos = 0usize;
    let bytes = inner.as_bytes();
    while pos < bytes.len() {
        let Some(rel_lt) = inner[pos..].find('<') else {
            append_ttml_plain(&inner[pos..], &mut text, &mut words);
            break;
        };
        if rel_lt > 0 {
            append_ttml_plain(&inner[pos..pos + rel_lt], &mut text, &mut words);
        }
        let tag_start = pos + rel_lt;
        let rest = &inner[tag_start..];
        if rest.starts_with("<!--") {
            pos = rest.find("-->").map_or(bytes.len(), |i| tag_start + i + 3);
            continue;
        }
        let Some(rel_gt) = rest.find('>') else {
            break;
        };
        let tag_raw = &rest[1..rel_gt];
        let after_open = tag_start + rel_gt + 1;
        let self_closing = tag_raw.trim_end().ends_with('/');
        let tag_clean = tag_raw.trim().trim_end_matches('/').trim();
        let (tag_name, tag_attrs) = split_tag_name_attrs(tag_clean);

        if tag_name.eq_ignore_ascii_case("br") {
            if !text.ends_with(' ') && !text.is_empty() {
                text.push(' ');
            }
            pos = after_open;
            continue;
        }
        if tag_name.starts_with('/') || self_closing {
            pos = after_open;
            continue;
        }

        let Some((elem_inner, after_close)) = find_matching_close(inner, after_open, tag_name)
        else {
            pos = after_open;
            continue;
        };
        pos = after_close;

        if tag_name.eq_ignore_ascii_case("span") {
            let role = xml_attr(tag_attrs, "ttm:role")
                .or_else(|| xml_attr(tag_attrs, "itunes:role"))
                .or_else(|| xml_attr(tag_attrs, "role"))
                .unwrap_or("");
            match role {
                "x-translation" => {
                    let tr = strip_xml_tags(elem_inner);
                    if !tr.is_empty() && translation.is_none() {
                        translation = Some(tr);
                    }
                    continue;
                }
                "x-roman" => {
                    let rm = strip_xml_tags(elem_inner);
                    if !rm.is_empty() && romaji.is_none() {
                        romaji = Some(rm);
                    }
                    continue;
                }
                "x-bg" | "background" => {
                    let bg_emph = outer_emph || has_ttml_emphasis(tag_attrs);
                    let parsed_bg = parse_ttml_p_inner(elem_inner, depth + 1, bg_emph);
                    let t = parsed_bg.text.trim().to_string();
                    if !t.is_empty() {
                        match bg_text.as_mut() {
                            Some(existing) => {
                                existing.push(' ');
                                existing.push_str(&t);
                            }
                            None => bg_text = Some(t),
                        }
                        bg_words.extend(parsed_bg.words);
                    }
                    if translation.is_none() {
                        translation = parsed_bg.translation;
                    }
                    if romaji.is_none() {
                        romaji = parsed_bg.romaji;
                    }
                    continue;
                }
                _ => {}
            }

            let span_emph = outer_emph || has_ttml_emphasis(tag_attrs);
            if let Some(begin) = xml_attr(tag_attrs, "begin").and_then(parse_ttml_time_ms) {
                let end = xml_attr(tag_attrs, "end")
                    .and_then(parse_ttml_time_ms)
                    .unwrap_or(begin);
                let word_text = strip_xml_tags_preserve_spaces(elem_inner);
                if !word_text.is_empty() {
                    text.push_str(&word_text);
                    words.push(LyricWord {
                        time_ms: begin,
                        duration_ms: end.saturating_sub(begin),
                        text: word_text,
                        is_explicit_emphasis: span_emph,
                    });
                }
            } else {
                let nested = parse_ttml_p_inner(elem_inner, depth + 1, span_emph);
                if !nested.text.is_empty() {
                    text.push_str(&nested.text);
                }
                words.extend(nested.words);
                if translation.is_none() {
                    translation = nested.translation;
                }
                if romaji.is_none() {
                    romaji = nested.romaji;
                }
                if bg_text.is_none() {
                    bg_text = nested.bg_text;
                    bg_words = nested.bg_words;
                } else if let Some(more) = nested.bg_text {
                    if let Some(existing) = bg_text.as_mut() {
                        existing.push(' ');
                        existing.push_str(&more);
                    }
                    bg_words.extend(nested.bg_words);
                }
            }
        }
    }

    while text.ends_with(char::is_whitespace) {
        text.pop();
    }
    if let Some(last) = words.last_mut() {
        let trimmed_end = last.text.trim_end().to_string();
        if !trimmed_end.is_empty() {
            last.text = trimmed_end;
        }
    }

    ParsedTtmlP {
        text,
        words,
        translation,
        romaji,
        bg_text,
        bg_words,
    }
}

fn append_ttml_plain(raw: &str, text: &mut String, words: &mut [LyricWord]) {
    let decoded = decode_xml_entities(raw);
    if decoded.is_empty() {
        return;
    }
    if decoded.chars().all(char::is_whitespace) {
        if !text.is_empty() && !text.ends_with(' ') {
            text.push(' ');
            if let Some(last) = words.last_mut()
                && !last.text.ends_with(' ')
            {
                last.text.push(' ');
            }
        }
        return;
    }
    let normalized = collapse_xml_ws(&decoded);
    if !normalized.is_empty() {
        text.push_str(&normalized);
    }
}

fn parse_ttml_metadata_map(xml: &str, section: &str) -> std::collections::HashMap<String, String> {
    let mut map = std::collections::HashMap::new();
    let Some(block) = extract_tag_inner(xml, section) else {
        return map;
    };
    let mut pos = 0usize;
    while let Some((_, attrs, inner, end)) = next_element(block, pos, "text") {
        pos = end;
        let Some(key) = xml_attr(attrs, "for") else {
            continue;
        };
        let cleaned = strip_xml_tags(inner);
        if !cleaned.is_empty() {
            map.entry(key.to_string()).or_insert(cleaned);
        }
    }
    map
}

fn parse_ttml_time_ms(raw: &str) -> Option<u64> {
    let s = raw.trim();
    if let Some(ms_str) = s.strip_suffix("ms") {
        return ms_str.trim().parse::<f64>().ok().map(|v| v.round() as u64);
    }
    if let Some(sec_str) = s.strip_suffix('s') {
        return sec_str
            .trim()
            .parse::<f64>()
            .ok()
            .map(|v| (v * 1000.0).round() as u64);
    }
    let parts: Vec<&str> = s.split(':').collect();
    match parts.as_slice() {
        [sec] => parse_seconds_ms(sec),
        [min, sec] => {
            let m: u64 = min.trim().parse().ok()?;
            let s_ms = parse_seconds_ms(sec)?;
            Some(m.saturating_mul(60_000).saturating_add(s_ms))
        }
        [hr, min, sec] => {
            let h: u64 = hr.trim().parse().ok()?;
            let m: u64 = min.trim().parse().ok()?;
            let s_ms = parse_seconds_ms(sec)?;
            Some(
                h.saturating_mul(3_600_000)
                    .saturating_add(m.saturating_mul(60_000))
                    .saturating_add(s_ms),
            )
        }
        _ => None,
    }
}

fn parse_seconds_ms(raw: &str) -> Option<u64> {
    let raw = raw.trim();
    if let Some((whole, frac)) = raw.split_once('.') {
        let s: u64 = whole.parse().ok()?;
        let frac = frac.trim();
        let ms: u64 = match frac.len() {
            0 => 0,
            1 => frac.parse::<u64>().ok()? * 100,
            2 => frac.parse::<u64>().ok()? * 10,
            _ => frac.get(..3)?.parse::<u64>().ok()?,
        };
        Some(s.saturating_mul(1000).saturating_add(ms))
    } else {
        let s: u64 = raw.parse().ok()?;
        Some(s.saturating_mul(1000))
    }
}

fn extract_tag_inner<'a>(xml: &'a str, tag: &str) -> Option<&'a str> {
    next_element(xml, 0, tag).map(|(_, _, inner, _)| inner)
}

fn next_element<'a>(
    xml: &'a str,
    from: usize,
    target: &str,
) -> Option<(usize, &'a str, &'a str, usize)> {
    let mut pos = from;
    while let Some(rel_lt) = xml[pos..].find('<') {
        let start = pos + rel_lt;
        let rest = &xml[start..];
        if rest.starts_with("<!--") {
            pos = rest.find("-->").map_or(xml.len(), |i| start + i + 3);
            continue;
        }
        let rel_gt = rest.find('>')?;
        let raw_tag = &rest[1..rel_gt];
        let after_open = start + rel_gt + 1;
        let self_closing = raw_tag.trim_end().ends_with('/');
        let clean = raw_tag.trim().trim_end_matches('/').trim();
        let (name, attrs) = split_tag_name_attrs(clean);
        let local = name.rsplit(':').next().unwrap_or(name);
        if local.eq_ignore_ascii_case(target) {
            if self_closing {
                return Some((start, attrs, "", after_open));
            }
            if let Some((inner, after_close)) = find_matching_close(xml, after_open, name) {
                return Some((start, attrs, inner, after_close));
            }
            return None;
        }
        pos = after_open;
    }
    None
}

fn find_matching_close<'a>(
    xml: &'a str,
    content_start: usize,
    tag_name: &str,
) -> Option<(&'a str, usize)> {
    let mut depth = 1usize;
    let mut pos = content_start;
    while let Some(rel_lt) = xml[pos..].find('<') {
        let start = pos + rel_lt;
        let rest = &xml[start..];
        if rest.starts_with("<!--") {
            pos = rest.find("-->").map_or(xml.len(), |i| start + i + 3);
            continue;
        }
        let rel_gt = rest.find('>')?;
        let raw = rest[1..rel_gt].trim();
        let after = start + rel_gt + 1;
        if let Some(close_name) = raw.strip_prefix('/') {
            if close_name.trim().eq_ignore_ascii_case(tag_name) {
                depth -= 1;
                if depth == 0 {
                    return Some((&xml[content_start..start], after));
                }
            }
        } else if !raw.ends_with('/') {
            let (open_name, _) = split_tag_name_attrs(raw);
            if open_name.eq_ignore_ascii_case(tag_name) {
                depth += 1;
            }
        }
        pos = after;
    }
    None
}

fn split_tag_name_attrs(clean: &str) -> (&str, &str) {
    match clean.find(char::is_whitespace) {
        Some(i) => (&clean[..i], clean[i..].trim()),
        None => (clean, ""),
    }
}

fn xml_attr<'a>(attrs: &'a str, name: &str) -> Option<&'a str> {
    let bytes = attrs.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        let key_start = i;
        while i < bytes.len() && !bytes[i].is_ascii_whitespace() && bytes[i] != b'=' {
            i += 1;
        }
        let key = &attrs[key_start..i];
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() || bytes[i] != b'=' {
            continue;
        }
        i += 1;
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }
        let quote = bytes[i];
        if quote == b'"' || quote == b'\'' {
            i += 1;
            let val_start = i;
            while i < bytes.len() && bytes[i] != quote {
                i += 1;
            }
            let val = &attrs[val_start..i];
            if i < bytes.len() {
                i += 1;
            }
            if key.eq_ignore_ascii_case(name) {
                return Some(val);
            }
        } else {
            let val_start = i;
            while i < bytes.len() && !bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            let val = &attrs[val_start..i];
            if key.eq_ignore_ascii_case(name) {
                return Some(val);
            }
        }
    }
    None
}

fn strip_xml_tags(raw: &str) -> String {
    collapse_xml_ws(&strip_xml_tags_preserve_spaces(raw))
        .trim()
        .to_string()
}

fn strip_xml_tags_preserve_spaces(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut in_tag = false;
    for c in raw.chars() {
        match c {
            '<' => in_tag = true,
            '>' => in_tag = false,
            _ if !in_tag => out.push(c),
            _ => {}
        }
    }
    decode_xml_entities(&out)
}

fn collapse_xml_ws(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut prev_ws = false;
    for c in s.chars() {
        if c.is_whitespace() {
            if !prev_ws {
                out.push(' ');
                prev_ws = true;
            }
        } else {
            out.push(c);
            prev_ws = false;
        }
    }
    out
}

fn decode_xml_entities(raw: &str) -> String {
    if !raw.contains('&') {
        return raw.to_string();
    }
    let mut out = String::with_capacity(raw.len());
    let mut rest = raw;
    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        let after = &rest[amp + 1..];
        if let Some(semi) = after.find(';') {
            let entity = &after[..semi];
            let decoded = match entity {
                "amp" => Some('&'),
                "lt" => Some('<'),
                "gt" => Some('>'),
                "quot" => Some('"'),
                "apos" => Some('\''),
                _ if entity.starts_with("#x") || entity.starts_with("#X") => {
                    u32::from_str_radix(&entity[2..], 16)
                        .ok()
                        .and_then(char::from_u32)
                }
                _ if entity.starts_with('#') => {
                    entity[1..].parse::<u32>().ok().and_then(char::from_u32)
                }
                _ => None,
            };
            if let Some(ch) = decoded {
                out.push(ch);
                rest = &after[semi + 1..];
                continue;
            }
        }
        out.push('&');
        rest = after;
    }
    out.push_str(rest);
    out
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
            assert_eq!(
                l.lines[0].translation.as_deref(),
                Some("耳边只有呼吸声浅浅")
            );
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
                is_duet_secondary: false,
                bg_text: None,
                bg_words: Vec::new(),
            }],
        };
        cached.drop_placeholder_translations();
        assert_eq!(cached.lines[0].romaji.as_deref(), Some("i ki wo"));
        assert_eq!(
            cached.lines[0].translation.as_deref(),
            Some("耳边只有呼吸声浅浅 (Live)")
        );
    }

    #[test]
    fn parses_apple_music_ttml_syllable_and_metadata() {
        let ttml = r#"<?xml version="1.0" encoding="UTF-8"?>
<tt xmlns="http://www.w3.org/ns/ttml" xmlns:ttm="http://www.w3.org/ns/ttml#metadata" xmlns:itunes="http://music.apple.com/lyric-ttml-internal" itunes:timing="Word">
  <head>
    <metadata>
      <iTunesMetadata xmlns="http://music.apple.com/lyric-ttml-internal">
        <translations>
          <translation type="subtitle" xml:lang="zh-Hans">
            <text for="L1">你好，世界</text>
          </translation>
        </translations>
        <transliterations>
          <transliteration xml:lang="ja-Latn">
            <text for="L2"><span begin="00:15.000" end="00:15.400">ka</span><span begin="00:15.400" end="00:15.800">ze</span></text>
          </transliteration>
        </transliterations>
      </iTunesMetadata>
    </metadata>
  </head>
  <body>
    <div>
      <p begin="00:10.000" end="00:13.500" itunes:key="L1" ttm:agent="v1">
        <span begin="00:10.000" end="00:10.500">Hel</span><span begin="00:10.500" end="00:11.000">lo,</span> <span begin="00:11.200" end="00:12.500">world &amp; sky</span>
        <span ttm:role="x-bg">(<span begin="00:12.000" end="00:12.800">ooh</span>)</span>
      </p>
      <p begin="00:15.000" end="00:17.000" itunes:key="L2">
        <span begin="00:15.000" end="00:15.800">風</span>
        <span ttm:role="x-translation" xml:lang="zh-Hans">风</span>
      </p>
      <p begin="1:02:03.45" end="1:02:05.50">Plain line</p>
    </div>
  </body>
</tt>"#;

        let l = Lyrics::from_ttml(ttml);
        assert!(l.has_word_timing());
        assert_eq!(l.lines.len(), 3);

        assert_eq!(l.lines[0].time_ms, 10_000);
        assert_eq!(l.lines[0].duration_ms, 3_500);
        assert_eq!(l.lines[0].text, "Hello, world & sky");
        assert_eq!(l.lines[0].words.len(), 3);
        assert_eq!(l.lines[0].words[0].text, "Hel");
        assert_eq!(l.lines[0].words[1].text, "lo, ");
        assert_eq!(l.lines[0].words[2].text, "world & sky");
        assert_eq!(l.lines[0].translation.as_deref(), Some("你好，世界"));
        assert!(!l.lines[0].is_duet_secondary);
        assert_eq!(l.lines[0].bg_text.as_deref(), Some("(ooh)"));
        assert_eq!(l.lines[0].bg_words.len(), 1);
        assert_eq!(l.lines[0].bg_words[0].time_ms, 12_000);
        assert_eq!(l.lines[0].bg_words[0].duration_ms, 800);

        assert_eq!(l.lines[1].time_ms, 15_000);
        assert_eq!(l.lines[1].text, "風");
        assert_eq!(l.lines[1].translation.as_deref(), Some("风"));
        assert_eq!(l.lines[1].romaji.as_deref(), Some("kaze"));

        assert_eq!(l.lines[2].time_ms, 3_723_450);
        assert_eq!(l.lines[2].duration_ms, 2_050);
        assert_eq!(l.lines[2].text, "Plain line");
        assert!(l.lines[2].words.is_empty());
    }

    #[test]
    fn lrc_offset_shows_lyrics_earlier() {
        let l = Lyrics::from_lrc("\u{feff}[00:02.00]a\n[offset:+500]\n[00:03.00]b", None);
        assert_eq!(l.lines[0].time_ms, 1500);
        assert_eq!(l.lines[1].time_ms, 2500);
        let q = Lyrics::from_qrc("[offset:-200]\n[1000,500]a(1000,500)", None);
        assert_eq!(
            (q.lines[0].time_ms, q.lines[0].words[0].time_ms),
            (1200, 1200)
        );
    }

    #[test]
    fn stamp_without_text_ends_the_line_before() {
        let l = Lyrics::from_lrc("[00:10.00]a\n[00:14.00]\n[00:30.00]b\n[00:35.00]c", None);
        assert_eq!(l.lines.len(), 3);
        assert_eq!(l.lines[0].duration_ms, 4000);
        assert_eq!(l.lines[1].duration_ms, 0);
    }

    #[test]
    fn enhanced_lrc_becomes_words() {
        for src in [
            "[00:12.00]<00:12.00>Hello <00:12.50>world<00:13.20>",
            "[00:12.00] <00:12.00> Hello <00:12.50> world <00:13.20>",
            "[00:12.00]Hello [00:12.50]world[00:13.20]",
        ] {
            let l = Lyrics::from_lrc(src, None);
            let line = &l.lines[0];
            assert_eq!(line.text, "Hello world", "{src}");
            assert_eq!(line.words.len(), 2);
            assert_eq!(line.words[0].duration_ms, 500);
            assert_eq!(line.words[1].time_ms, 12_500);
            assert_eq!(line.words[1].duration_ms, 700);
            assert_eq!(line.duration_ms, 1200);
        }
        // Without an end the last word stops before the next line.
        let l = Lyrics::from_lrc("[00:01.00]a <00:01.50>long\n[00:01.90]b", None);
        assert_eq!(l.lines[0].words[1].duration_ms, 400);
        // Neither of these is word timing.
        let l = Lyrics::from_lrc("[00:01.00]<00:01.00>John [3:16] <3\n[00:02.00]b", None);
        assert_eq!(l.lines[0].text, "John [3:16] <3");
        assert!(!l.has_word_timing());
    }

    #[test]
    fn lines_with_one_stamp_are_original_and_translation() {
        let l = Lyrics::from_lrc(
            "[00:00.00]Title\n[00:00.00]Artist\n[00:01.00]Hello\n[00:01.00]你好\n[00:03.00]World\n[00:03.00]世界",
            None,
        );
        assert_eq!(l.lines.len(), 4);
        assert_eq!(l.lines[2].text, "Hello");
        assert_eq!(l.lines[2].translation.as_deref(), Some("你好"));
        let l = Lyrics::from_lrc(
            "[00:01.00]kaze\n[00:01.00]風が\n[00:01.00]风\n[00:03.00]sora\n[00:03.00]空を\n[00:03.00]天空",
            None,
        );
        assert_eq!(l.lines.len(), 2);
        assert_eq!(l.lines[0].text, "風が");
        assert_eq!(l.lines[0].romaji.as_deref(), Some("kaze"));
        assert_eq!(l.lines[1].translation.as_deref(), Some("天空"));
        // Two voices that begin together once are no translation.
        let l = Lyrics::from_lrc("[00:01.00]a\n[00:01.00]b\n[00:02.00]c\n[00:03.00]d", None);
        assert_eq!(l.lines.len(), 4);
    }

    #[test]
    fn a_translation_belongs_to_one_line() {
        let yrc = "[1000,300](1000,300,0)Hey\n[1300,900](1300,900,0)You";
        let l = Lyrics::from_yrc(yrc, Some("[00:01.30]你"));
        assert_eq!(l.lines[0].translation, None);
        assert_eq!(l.lines[1].translation.as_deref(), Some("你"));
    }

    #[test]
    fn plain_text_is_not_synced() {
        let l = Lyrics::from_plain("[ti:x]\nOne\n\nTwo");
        assert_eq!(l.lines.len(), 2);
        assert!(!l.is_synced());
        assert!(Lyrics::from_lrc("[00:01.00]a", None).is_synced());
    }

    #[test]
    fn borrowed_lyrics_are_fitted_or_refused() {
        let at = |shift: u64, texts: &[&str]| {
            let lrc: String = texts
                .iter()
                .enumerate()
                .map(|(i, t)| format!("[00:{:02}.00]{t}\n", i as u64 * 4 + 1 + shift))
                .collect();
            Lyrics::from_lrc(&lrc, None)
        };
        let texts = ["One!", "Two", "Three", "Two", "Four"];
        let reference = at(0, &texts);
        let mut late = at(3, &["one", "two", "three", "two", "four"]);
        assert!(late.align_to(&reference));
        assert_eq!(late.lines[0].time_ms, 1000);

        let mut other = Lyrics::from_lrc(
            "[00:01.00]one\n[00:09.00]two\n[00:22.00]three\n[00:40.00]four",
            None,
        );
        assert!(!other.align_to(&reference));

        // Other characters, same times.
        assert!(at(0, &["一", "二", "三", "四", "五"]).align_to(&reference));
        assert!(!at(2, &["一", "二", "三", "四", "五"]).align_to(&reference));
        assert!(at(9, &texts).align_to(&Lyrics::from_plain("One\nTwo")));
    }

    #[test]
    fn singers_take_sides_and_groups_stand_left() {
        let line = |agent: &str| format!("<p begin=\"1s\" end=\"2s\" ttm:agent=\"{agent}\">x</p>");
        let ttml = format!(
            "<tt><head><metadata><ttm:agent type=\"person\" xml:id=\"v1\"/><ttm:agent type=\"person\" xml:id=\"v2\"/><ttm:agent type=\"group\" xml:id=\"v3\"/></metadata></head><body>{}</body></tt>",
            ["v1", "v1", "v2", "v3", "v2", "v1000", "v1"]
                .map(line)
                .concat()
        );
        let sides: Vec<bool> = Lyrics::from_ttml(&ttml)
            .lines
            .iter()
            .map(|l| l.is_duet_secondary)
            .collect();
        assert_eq!(sides, [false, false, true, false, true, false, false]);
    }

    #[test]
    fn oversized_timestamps_saturate_and_deep_ttml_does_not_stack_overflow() {
        let lrc = "[99999999999999999:00.00]overflow";
        let parsed = Lyrics::from_lrc(lrc, None);
        assert_eq!(parsed.lines.len(), 1);
        assert_eq!(parsed.lines[0].time_ms, u64::MAX);

        let depth = 128;
        let mut xml = String::from("<body><p begin=\"0s\" end=\"1s\">");
        for _ in 0..depth {
            xml.push_str("<span>");
        }
        xml.push_str("deep");
        for _ in 0..depth {
            xml.push_str("</span>");
        }
        xml.push_str("</p></body>");
        let _ = Lyrics::from_ttml(&xml);
    }
}
