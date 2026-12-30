//! How often the session needs [`Session::tick`] and a window showing it needs a new picture.

use crate::Session;
use std::sync::atomic::Ordering;
use std::time::Duration;

/// Peaks below this (−60 dBFS) draw nothing on the meters.
const SILENT_PEAK: f32 = 0.001;

/// What the session is doing, from the least to the most demanding.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Activity {
    /// Nothing moves: only the periodic checks run.
    Idle,
    /// Background work reports progress, or a clock is shown.
    Working,
    /// Something moves on screen or waits for the next tick: a deck, a sampler pad, a meter, a load.
    Moving,
}

impl Activity {
    /// Longest wait before the next tick and picture. Input wakes a window earlier.
    pub fn interval(self) -> Duration {
        Duration::from_millis(match self {
            Activity::Idle => 250,
            Activity::Working => 100,
            Activity::Moving => 16,
        })
    }
}

impl Session {
    /// What the session is doing now.
    pub fn activity(&self) -> Activity {
        let st = self.engine.shared();
        let on = |a: &std::sync::atomic::AtomicBool| a.load(Ordering::Relaxed);
        let loud = |l: f32, r: f32| l.max(r) > SILENT_PEAK;
        let moving = self.decks.iter().any(|d| d.loading || d.jog_last_time.is_some())
            || self.pads.iter().any(|p| p.loading)
            || st.decks.iter().any(|d| {
                on(&d.playing)
                    || on(&d.scratching)
                    || on(&d.loop_roll)
                    || loud(d.peak_l.get(), d.peak_r.get())
            })
            || st.pads.iter().any(|p| on(&p.playing))
            || loud(st.master_peak_l.get(), st.master_peak_r.get());
        if moving {
            return Activity::Moving;
        }
        let working = on(&st.recording)
            || on(&st.broadcasting)
            || self.browser.scanner.is_some()
            || self.imports.running
            || self.timecode_jobs.is_running()
            || self.stems.is_working()
            || self.decks.iter().any(|d| d.grid.analysing())
            || self.config.automix.enabled
            || self.config.dvs.decks.iter().any(|d| d.mode() != djcraft_engine::dvs::DvsMode::Off);
        if working {
            Activity::Working
        } else {
            Activity::Idle
        }
    }

    /// Call `wake` (from any thread) when a HID controller sends something, so that a window that
    /// is waiting for its next [`Session::tick`] can run it at once.
    pub fn set_waker(&mut self, wake: djcraft_hid::Waker) {
        self.set_hid_waker(wake);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{FileAccess, LibraryLocation, SessionOptions};
    use djcraft_engine::track::Track;
    use djcraft_engine::Command;

    #[test]
    fn a_playing_deck_moves_and_a_stopped_one_rests() {
        let opts = SessionOptions::headless(LibraryLocation::Memory, FileAccess::Unconfined);
        let mut s = Session::open(opts).unwrap();
        assert_eq!(s.activity(), Activity::Idle);

        let mut track = Track::silent(48_000 * 4, s.sample_rate());
        track.samples.fill(0.5);
        s.send(Command::LoadTrack(0, track.shared()));
        s.send(Command::Play(0));
        s.advance(0.5).unwrap();
        assert_eq!(s.activity(), Activity::Moving);

        s.send(Command::Pause(0));
        s.settle();
        assert_eq!(s.activity(), Activity::Moving, "the meters are still falling");
        s.advance(10.0).unwrap();
        assert_eq!(s.activity(), Activity::Idle);

        s.config.automix.enabled = true;
        assert_eq!(s.activity(), Activity::Working);
    }
}
