//! Keeps the panics of a decoder inside it.
//!
//! Decoding and seeking happen in the callback of the audio output. On Android
//! that is C code calling Rust, which a panic must not cross: the whole app is
//! aborted. The decoders do panic on damaged files (symphonia's AAC decoder runs
//! out of its tables when a stretch of a frame is zeros), and as the damage is
//! in the file, every seek to that place would end the app again.

use std::any::Any;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::time::Duration;

use rodio::Source;
use rodio::source::SeekError;

/// Packets in a row that may fail before the rest is given up.
const MAX_PANICS: u32 = 16;

fn message(panic: &(dyn Any + Send)) -> &str {
    panic
        .downcast_ref::<String>()
        .map(String::as_str)
        .or_else(|| panic.downcast_ref::<&str>().copied())
        .unwrap_or("unknown")
}

/// `f`, with a panic turned into an error.
pub(crate) fn contain<T>(f: impl FnOnce() -> T) -> Result<T, String> {
    // What a panic leaves behind is only used by `Contained`, which expects it.
    catch_unwind(AssertUnwindSafe(f)).map_err(|panic| message(&*panic).to_owned())
}

/// A decoder that skips what it cannot decode instead of panicking.
pub(crate) struct Contained<S> {
    inner: S,
    /// Panics since the last sample.
    panics: u32,
}

impl<S> Contained<S> {
    pub(crate) fn new(inner: S) -> Self {
        Self { inner, panics: 0 }
    }

    fn failed(&mut self, error: &str) {
        self.panics += 1;
        if self.panics == 1 || self.panics == MAX_PANICS {
            log::error!("decoder panicked ({} in a row): {error}", self.panics);
        }
    }
}

impl<S: Source<Item = f32>> Iterator for Contained<S> {
    type Item = f32;

    #[inline]
    fn next(&mut self) -> Option<f32> {
        // The packet was taken before it was decoded: the next call goes on after it.
        while self.panics < MAX_PANICS {
            match contain(|| self.inner.next()) {
                Ok(sample) => {
                    self.panics = 0;
                    return sample;
                }
                Err(error) => self.failed(&error),
            }
        }
        None
    }
}

impl<S: Source<Item = f32>> Source for Contained<S> {
    fn current_span_len(&self) -> Option<usize> {
        self.inner.current_span_len()
    }

    fn channels(&self) -> u16 {
        self.inner.channels()
    }

    fn sample_rate(&self) -> u32 {
        self.inner.sample_rate()
    }

    fn total_duration(&self) -> Option<Duration> {
        self.inner.total_duration()
    }

    fn try_seek(&mut self, pos: Duration) -> Result<(), SeekError> {
        self.panics = 0;
        contain(|| self.inner.try_seek(pos)).unwrap_or_else(|error| {
            // Decoders move first and then decode what is there, so this is the
            // right place, only that its first packet is damaged.
            self.failed(&error);
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Counts up, but panics at the samples in `bad` after passing them.
    struct Fragile {
        at: usize,
        bad: std::ops::Range<usize>,
    }

    impl Iterator for Fragile {
        type Item = f32;
        fn next(&mut self) -> Option<f32> {
            self.at += 1;
            assert!(!self.bad.contains(&(self.at - 1)), "damaged");
            (self.at <= 100).then_some(self.at as f32 - 1.0)
        }
    }

    impl Source for Fragile {
        fn current_span_len(&self) -> Option<usize> {
            None
        }
        fn channels(&self) -> u16 {
            1
        }
        fn sample_rate(&self) -> u32 {
            1
        }
        fn total_duration(&self) -> Option<Duration> {
            None
        }
        fn try_seek(&mut self, pos: Duration) -> Result<(), SeekError> {
            self.at = pos.as_secs() as usize;
            self.next();
            Ok(())
        }
    }

    #[test]
    fn skips_what_makes_the_decoder_panic() {
        let source = Contained::new(Fragile { at: 0, bad: 10..15 });
        let played: Vec<f32> = source.collect();
        assert_eq!(played.len(), 95);
        assert_eq!(played[9..11], [9.0, 15.0]);
    }

    #[test]
    fn seeking_to_damage_goes_on_behind_it() {
        let mut source = Contained::new(Fragile { at: 0, bad: 10..15 });
        for _ in 0..50 {
            source.try_seek(Duration::from_secs(10)).unwrap();
            assert_eq!(source.next(), Some(15.0));
        }
    }

    #[test]
    fn gives_up_when_nothing_is_left_but_can_seek_back() {
        let mut source = Contained::new(Fragile {
            at: 0,
            bad: 10..usize::MAX,
        });
        assert_eq!(source.by_ref().count(), 10);
        assert_eq!(source.next(), None);
        source.try_seek(Duration::from_secs(3)).unwrap();
        assert_eq!(source.next(), Some(4.0));
    }
}
