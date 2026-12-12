use anyhow::Result;
use rust_i18n::t;

use crate::scanner::ScannedTrack;

/// A conjunction of typed predicates. `IS`, `HAS`, `GREATER`, and `LESS`
/// follow the common subset of foobar2000's query syntax.
pub struct LibraryQuery(Vec<Predicate>);

#[derive(Clone, Copy)]
enum Field {
    Title,
    Artist,
    Album,
    Format,
    Path,
    SampleRate,
    BitDepth,
    Channels,
    Bitrate,
    Duration,
}

#[derive(Clone, Copy)]
enum Compare {
    Equal,
    Greater,
    Less,
}

enum Predicate {
    Text(Field, bool, String),
    Number(Field, Compare, u64),
}

impl LibraryQuery {
    pub fn parse(input: &str) -> Result<Self> {
        parse(input).ok_or_else(|| anyhow::anyhow!(t!("error.library_query").into_owned()))
    }

    pub(crate) fn matches(&self, track: &ScannedTrack) -> bool {
        self.0.iter().all(|p| p.matches(track))
    }
}

fn parse(mut input: &str) -> Option<LibraryQuery> {
    let mut predicates = Vec::new();
    loop {
        let field = token(&mut input)?.trim_matches('%').to_ascii_lowercase();
        let (field, numeric) = match field.as_str() {
            "title" => (Field::Title, false),
            "artist" => (Field::Artist, false),
            "album" => (Field::Album, false),
            "format" => (Field::Format, false),
            "path" => (Field::Path, false),
            "samplerate" => (Field::SampleRate, true),
            "bitdepth" => (Field::BitDepth, true),
            "channels" => (Field::Channels, true),
            "bitrate" => (Field::Bitrate, true),
            "duration_ms" => (Field::Duration, true),
            _ => return None,
        };
        let op = token(&mut input)?.to_ascii_uppercase();
        let value = token(&mut input)?;
        if value.is_empty() {
            return None;
        }
        predicates.push(if numeric {
            let cmp = match op.as_str() {
                "IS" => Compare::Equal,
                "GREATER" => Compare::Greater,
                "LESS" => Compare::Less,
                _ => return None,
            };
            Predicate::Number(field, cmp, value.parse().ok()?)
        } else {
            let exact = match op.as_str() {
                "IS" => true,
                "HAS" => false,
                _ => return None,
            };
            Predicate::Text(field, exact, value.to_lowercase())
        });
        if input.trim().is_empty() {
            return Some(LibraryQuery(predicates));
        }
        if !token(&mut input)?.eq_ignore_ascii_case("AND") {
            return None;
        }
    }
}

fn token<'a>(input: &mut &'a str) -> Option<&'a str> {
    let text = input.trim_start();
    if let Some(quoted) = text.strip_prefix('"') {
        let (value, rest) = quoted.split_once('"')?;
        if !rest.is_empty() && !rest.starts_with(char::is_whitespace) {
            return None;
        }
        *input = rest;
        return Some(value);
    }
    let end = text.find(char::is_whitespace).unwrap_or(text.len());
    let (value, rest) = text.split_at(end);
    *input = rest;
    (!value.is_empty() && !value.contains('"')).then_some(value)
}

impl Predicate {
    fn matches(&self, t: &ScannedTrack) -> bool {
        match self {
            Self::Text(field, exact, value) => {
                let matches = |s: &str| {
                    let s = s.to_lowercase();
                    if *exact {
                        s == *value
                    } else {
                        s.contains(value)
                    }
                };
                match field {
                    Field::Title => matches(&t.track.name),
                    Field::Artist => t.track.artists.iter().any(|a| matches(&a.name)),
                    Field::Album => matches(&t.track.album.name),
                    Field::Format => matches(&t.format),
                    Field::Path => matches(&t.path.to_string_lossy()),
                    _ => false,
                }
            }
            Self::Number(field, cmp, value) => {
                let found = match field {
                    Field::SampleRate => t.sample_rate.map(u64::from),
                    Field::BitDepth => t.bit_depth.map(u64::from),
                    Field::Channels => t.channels.map(u64::from),
                    Field::Bitrate => Some(t.bitrate),
                    Field::Duration => Some(t.track.duration_ms),
                    _ => None,
                };
                found.is_some_and(|n| match cmp {
                    Compare::Equal => n == *value,
                    Compare::Greater => n > *value,
                    Compare::Less => n < *value,
                })
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_quoted_and_numeric_clauses() {
        assert!(
            LibraryQuery::parse("%album% HAS \"Rock AND Roll\" and %samplerate% GREATER 44100")
                .is_ok()
        );
        for input in [
            "",
            "artist HAS \"missing",
            "samplerate HAS 44100",
            "title IS foo AND",
            "artist IS \"a\"AND title IS b",
        ] {
            assert!(LibraryQuery::parse(input).is_err(), "{input}");
        }
    }
}
