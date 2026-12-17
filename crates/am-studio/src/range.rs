//! Exporting part of a project: an in point and an out point.
//!
//! The range belongs to the project it was set in. Opening another one ignores
//! it, so a half-second clip does not follow the user into the next preset.

use crate::Player;

/// The shortest range worth keeping, in milliseconds: about one frame.
const LEAST_MS: f64 = 10.0;

/// "0:03.5": minutes, seconds and a tenth.
pub(crate) fn clock(ms: f64) -> String {
    let tenths = (ms.max(0.0) / 100.0).round() as u64;
    format!("{}:{:02}.{}", tenths / 600, tenths / 10 % 60, tenths % 10)
}

impl Player {
    fn serial(&self) -> Option<u64> {
        self.loaded.as_ref().map(|l| l.serial)
    }

    /// The in and out times in force, if a range is set for this project.
    pub(crate) fn export_window(&self) -> Option<(f64, f64)> {
        let (serial, from, to) = self.export_range?;
        (Some(serial) == self.serial()).then_some((from, to))
    }

    /// The range as the menu words it.
    pub(crate) fn range_label(&self) -> String {
        match self.export_window() {
            Some((from, to)) => format!("{}  to  {}", clock(from), clock(to)),
            None => "the whole project".to_string(),
        }
    }

    /// Starts the exported part at the playhead.
    pub(crate) fn set_range_in(&mut self) {
        let Some(serial) = self.serial() else {
            return;
        };
        let total = self.duration_ms();
        let at = self.playhead_ms.clamp(0.0, total);
        let to = self
            .export_window()
            .map(|(_, to)| to)
            .filter(|to| *to > at + LEAST_MS)
            .unwrap_or(total);
        if to <= at + LEAST_MS {
            self.notice = Some("the in point is at the very end".into());
            return;
        }
        self.export_range = Some((serial, at, to));
    }

    /// Ends the exported part at the playhead.
    pub(crate) fn set_range_out(&mut self) {
        let Some(serial) = self.serial() else {
            return;
        };
        let total = self.duration_ms();
        let at = self.playhead_ms.clamp(0.0, total);
        let from = self
            .export_window()
            .map(|(from, _)| from)
            .filter(|from| *from + LEAST_MS < at)
            .unwrap_or(0.0);
        if at <= from + LEAST_MS {
            self.notice = Some("the out point is at the very start".into());
            return;
        }
        self.export_range = Some((serial, from, at));
    }

    pub(crate) fn clear_range(&mut self) {
        self.export_range = None;
    }
}

#[cfg(test)]
mod tests {
    use super::clock;

    #[test]
    fn a_time_reads_as_minutes_seconds_and_a_tenth() {
        assert_eq!(clock(0.0), "0:00.0");
        assert_eq!(clock(3540.0), "0:03.5");
        assert_eq!(clock(61_000.0), "1:01.0");
        assert_eq!(clock(-5.0), "0:00.0");
    }
}
