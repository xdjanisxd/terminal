//! Per-window developer counters. Use actual elapsed time even after a late wake.
use std::collections::VecDeque;
use std::time::{Duration, Instant};

const REFRESH: Duration = Duration::from_millis(500);

#[derive(Default)]
struct Sample {
    frames: usize,
    drawing: Duration,
    bytes: usize,
}

pub(super) struct Hud {
    started: Instant,
    deadline: Option<Instant>,
    samples: VecDeque<(Instant, Sample)>,
}

impl Hud {
    pub fn new(now: Instant) -> Self {
        Self {
            started: now,
            deadline: Some(now),
            samples: VecDeque::new(),
        }
    }

    pub fn running(&self) -> bool {
        self.deadline.is_some()
    }

    pub fn pause(&mut self) {
        self.deadline = None;
        self.samples.clear();
    }

    pub fn deadline(&self) -> Option<Instant> {
        self.deadline
    }

    pub fn refresh_due(&mut self, now: Instant) -> bool {
        if !self.running() {
            *self = Self::new(now);
        }
        self.deadline.is_some_and(|deadline| now >= deadline)
    }

    // Group bursts so the history stays bounded even under sustained PTY output.
    fn sample(&mut self, now: Instant) -> &mut Sample {
        if self
            .samples
            .back()
            .is_none_or(|(time, _)| now.duration_since(*time) >= Duration::from_millis(5))
        {
            self.samples.push_back((now, Sample::default()));
        }
        &mut self.samples.back_mut().unwrap().1
    }

    pub fn output(&mut self, now: Instant, bytes: usize) {
        if self.running() {
            self.sample(now).bytes += bytes;
        }
    }

    pub fn presented(&mut self, now: Instant, elapsed: Duration) {
        let sample = self.sample(now);
        sample.frames += 1;
        sample.drawing += elapsed;
    }

    pub fn values(
        &mut self,
        now: Instant,
        (backend, glyphs, capacity): (String, usize, usize),
        memory: Option<u64>,
        panes: usize,
        scrollback: usize,
    ) -> [String; 8] {
        self.deadline = Some(now + REFRESH);
        while self
            .samples
            .front()
            .is_some_and(|(time, _)| now.duration_since(*time) >= Duration::from_secs(1))
        {
            self.samples.pop_front();
        }
        let mut total = Sample::default();
        for (_, sample) in &self.samples {
            total.frames += sample.frames;
            total.drawing += sample.drawing;
            total.bytes += sample.bytes;
        }
        let seconds = now
            .duration_since(self.started)
            .as_secs_f64()
            .clamp(0.001, 1.0);
        [
            backend,
            format!("{:.1}", total.frames as f64 / seconds),
            if total.frames == 0 {
                "N/A".into()
            } else {
                format!(
                    "{:.2} ms",
                    total.drawing.as_secs_f64() * 1000.0 / total.frames as f64
                )
            },
            format!("{glyphs} / {capacity}"),
            memory.map_or_else(
                || "N/A".into(),
                |bytes| format!("{:.1} MiB", bytes as f64 / 1048576.0),
            ),
            rate(total.bytes as f64 / seconds),
            panes.to_string(),
            format!("{scrollback} lines"),
        ]
    }
}

fn rate(bytes: f64) -> String {
    if bytes < 1024.0 {
        format!("{bytes:.0} B/s")
    } else if bytes < 1048576.0 {
        format!("{:.1} KiB/s", bytes / 1024.0)
    } else {
        format!("{:.2} MiB/s", bytes / 1048576.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rolling_rates_expire_and_resume_without_stale_samples() {
        let start = Instant::now();
        let mut hud = Hud::new(start);
        let snapshot =
            |hud: &mut Hud, now| hud.values(now, ("Vulkan".into(), 10, 256), None, 4, 120);
        assert!(hud.refresh_due(start));
        snapshot(&mut hud, start);
        assert!(!hud.refresh_due(start + REFRESH / 2));
        hud.output(start, 512);
        hud.presented(start, Duration::from_millis(1));
        hud.presented(start + REFRESH / 2, Duration::from_millis(3));
        assert_eq!(
            snapshot(&mut hud, start + REFRESH),
            [
                "Vulkan",
                "4.0",
                "2.00 ms",
                "10 / 256",
                "N/A",
                "1.0 KiB/s",
                "4",
                "120 lines"
            ]
        );
        let later = start + Duration::from_secs(1);
        assert_eq!(snapshot(&mut hud, later)[1], "1.0");
        assert_eq!(snapshot(&mut hud, later)[5], "0 B/s");
        hud.pause();
        hud.output(later, 100);
        assert!(hud.deadline().is_none());
        assert!(hud.refresh_due(later));
        assert_eq!(&snapshot(&mut hud, later)[1..3], ["0.0", "N/A"]);
    }
}
