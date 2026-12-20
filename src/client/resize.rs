/// Dedupe terminal resize events for exec/attach TTY sessions:
/// forwards the initial size and each actual change, ignores
/// zero-sized reports (some terminals report 0x0 on startup).
#[derive(Default)]
pub(crate) struct ResizeTracker {
    pub(crate) last: (u16, u16),
}

impl ResizeTracker {
    pub fn next(&mut self, width: u16, height: u16) -> Option<(u16, u16)> {
        if width == 0 || height == 0 || (width, height) == self.last {
            return None;
        }
        self.last = (width, height);
        Some((width, height))
    }
}

#[cfg(test)]
mod resize_tests {
    use super::ResizeTracker;

    #[test]
    fn resize_dedupes_and_ignores_zero() {
        let mut tracker = ResizeTracker::default();
        assert_eq!(tracker.next(0, 0), None);
        assert_eq!(tracker.next(80, 24), Some((80, 24)));
        assert_eq!(tracker.next(80, 24), None);
        assert_eq!(tracker.next(120, 40), Some((120, 40)));
        assert_eq!(tracker.next(0, 40), None);
        assert_eq!(tracker.next(120, 40), None);
        assert_eq!(tracker.next(80, 24), Some((80, 24)));
    }
}
