use super::Point;
use std::collections::VecDeque;

pub const PAGE_POINTS: usize = 1024;
const MAX_POINTS: usize = 6002;
const WINDOW_MS: u64 = 600_000;

pub struct History {
    generation: u64,
    next: u64,
    points: VecDeque<(u64, Point)>,
}

pub struct Page {
    pub generation: u64,
    pub cursor: u64,
    pub reset: bool,
    pub more: bool,
    pub points: Vec<Point>,
}

impl History {
    pub fn new(generation: u64) -> Self {
        Self {
            generation,
            next: 1,
            points: VecDeque::new(),
        }
    }

    pub fn push(&mut self, point: Point) {
        if self.next == u64::MAX {
            self.generation = self.generation.wrapping_add(1);
            self.next = 1;
            self.points.clear();
        }
        let cutoff = point.ts.saturating_sub(WINDOW_MS);
        self.points.push_back((self.next, point));
        self.next += 1;
        while self.points.len() > MAX_POINTS
            || self.points.front().is_some_and(|(_, p)| p.ts < cutoff)
        {
            self.points.pop_front();
        }
    }

    pub fn page(&self, generation: u64, cursor: u64) -> Page {
        let latest = self.next - 1;
        let earliest = self.points.front().map_or(self.next, |(id, _)| *id);
        let reset =
            generation != self.generation || cursor > latest || cursor.saturating_add(1) < earliest;
        let start = if reset { earliest - 1 } else { cursor };
        let mut end = start;
        let points = self
            .points
            .iter()
            .filter(|(id, _)| *id > start)
            .take(PAGE_POINTS)
            .map(|(id, point)| {
                end = *id;
                point.clone()
            })
            .collect();
        Page {
            generation: self.generation,
            cursor: end,
            reset,
            more: end < latest,
            points,
        }
    }

    pub fn legacy_since(&self, since: u64) -> Vec<Point> {
        self.points
            .iter()
            .filter(|(_, p)| p.ts > since)
            .map(|(_, p)| p.clone())
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn point(ts: u64) -> Point {
        Point {
            ts,
            values: [None; 9],
            alerts: 0,
        }
    }

    #[test]
    fn pages_are_bounded_and_duplicate_or_reversed_timestamps_are_not_lost() {
        let mut history = History::new(7);
        for i in 0..(PAGE_POINTS + 3) {
            history.push(point(10_000 - i as u64));
        }
        let first = history.page(0, 0);
        assert!(first.reset && first.more);
        assert_eq!(first.points.len(), PAGE_POINTS);
        let rest = history.page(first.generation, first.cursor);
        assert!(!rest.reset && !rest.more);
        assert_eq!(rest.points.len(), 3);
        history.push(point(rest.points.last().unwrap().ts));
        let duplicate_time = history.page(rest.generation, rest.cursor);
        assert_eq!(duplicate_time.points.len(), 1);
        assert_eq!(duplicate_time.points[0].ts, rest.points.last().unwrap().ts);
    }

    #[test]
    fn an_evicted_cursor_or_new_generation_requests_a_reset() {
        let mut history = History::new(7);
        for i in 0..(MAX_POINTS + 2) {
            history.push(point(i as u64));
        }
        let page = history.page(7, 0);
        assert!(page.reset);
        assert_eq!(history.points.len(), MAX_POINTS);
        let restarted = History::new(8).page(7, page.cursor);
        assert!(restarted.reset);
        assert!(restarted.points.is_empty());
    }
}
