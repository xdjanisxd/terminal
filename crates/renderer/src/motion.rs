//! Transient presentation state for the focused pane, in cell units.
use std::time::Instant;

#[derive(Clone, Copy)]
struct Tween {
    from: [f32; 2],
    to: [f32; 2],
    start: Instant,
}

impl Tween {
    fn sample(self, now: Instant, duration: f32) -> [f32; 2] {
        let t = (now.duration_since(self.start).as_secs_f32() / duration).min(1.0);
        std::array::from_fn(|i| self.to[i] + (self.from[i] - self.to[i]) * (1.0 - t).powi(3))
    }
}

#[derive(Default)]
pub(super) struct Motion {
    cursor: Option<Tween>,
    scroll: Option<Tween>,
    pub active: bool,
}

impl Motion {
    pub fn cursor(&mut self, target: Option<[f32; 2]>, now: Instant) -> [f32; 2] {
        let Some(to) = target else {
            self.cursor = None;
            return [0.0; 2];
        };
        let tween = self.cursor.get_or_insert(Tween {
            from: to,
            to,
            start: now,
        });
        let pos = tween.sample(now, 0.075);
        if tween.to != to {
            *tween = Tween {
                from: pos,
                to,
                start: now,
            };
        }
        self.active |= pos != to;
        [pos[0] - to[0], pos[1] - to[1]]
    }

    pub fn cancel_scroll(&mut self) {
        self.scroll = None;
    }

    pub fn wheel(&mut self, old: usize, new: usize, now: Instant) {
        let from = self.scroll_position(old, now);
        self.scroll = Some(Tween {
            from: [0.0, from],
            to: [0.0, new as f32],
            start: now,
        });
    }

    pub fn scroll_position(&mut self, offset: usize, now: Instant) -> f32 {
        if let Some(tween) = self.scroll {
            let pos = tween.sample(now, 0.115)[1];
            if tween.to[1] == offset as f32 && pos != tween.to[1] {
                self.active = true;
                return pos;
            }
        }
        self.scroll = None;
        offset as f32
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;
    #[test]
    fn motion_retargets_continuously_and_settles() {
        let mut m = Motion::default();
        let start = Instant::now();
        let mid = start + Duration::from_millis(25);
        let end = start + Duration::from_millis(200);
        assert_eq!(m.cursor(Some([0.; 2]), start), [0.; 2]);
        assert_eq!(m.cursor(Some([4., 0.]), start), [-4., 0.]);
        let dx = m.cursor(Some([4., 0.]), mid)[0];
        assert!((-4.0..0.0).contains(&dx));
        assert_eq!(m.cursor(Some([2., 0.]), mid)[0], dx + 2.);
        m.wheel(0, 3, start);
        let p = m.scroll_position(3, mid);
        assert!(p > 0. && p < 3.);
        m.wheel(3, 1, mid);
        assert_eq!(m.scroll_position(1, mid), p);
        m.active = false;
        assert_eq!(m.scroll_position(1, end), 1.);
        assert_eq!(m.cursor(Some([2., 0.]), end), [0.; 2]);
        assert!(!m.active);
    }
}
