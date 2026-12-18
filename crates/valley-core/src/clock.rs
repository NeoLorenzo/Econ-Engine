//! Deterministic discrete-event wake-up queue ported from `archive/ts-browser-life19:src/valley/clock.ts`.
//!
//! Ordered strictly by `(minute, phase, id, kind, walker_id, chunk, route_id, walk_start_minute)`
//! so wake-up execution never depends on insertion order.

use crate::units::Minute;
use core::cmp::Ordering;

/// World updates always settle before individual wake-ups in the same minute.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(u8)]
pub enum WakePhase {
    World = 0,
    Person = 1,
}

/// Wake-up trigger categories in canonical Life 19 tie-breaking priority.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(u8)]
pub enum WakeKind {
    World = 0,
    End = 1,
    Threshold = 2,
    Arrival = 3,
    Address = 4,
}

/// One scheduled discrete wake-up entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct WakeEntry {
    pub minute: Minute,
    pub phase: WakePhase,
    pub id: u32,
    pub kind: WakeKind,
    pub walker_id: Option<u32>,
    pub chunk: Option<u32>,
    pub route_id: Option<u32>,
    pub walk_start_minute: Option<Minute>,
}

impl WakeEntry {
    pub const fn new(minute: Minute, phase: WakePhase, id: u32, kind: WakeKind) -> Self {
        Self {
            minute,
            phase,
            id,
            kind,
            walker_id: None,
            chunk: None,
            route_id: None,
            walk_start_minute: None,
        }
    }

    #[inline]
    fn cmp_key(&self) -> (i64, WakePhase, u32, WakeKind, i64, i64, i64, i64) {
        (
            self.minute.0,
            self.phase,
            self.id,
            self.kind,
            self.walker_id.map_or(-1, i64::from),
            self.chunk.map_or(-1, i64::from),
            self.route_id.map_or(-1, i64::from),
            self.walk_start_minute.map_or(-1, |m| m.0),
        )
    }
}

impl Ord for WakeEntry {
    #[inline]
    fn cmp(&self, other: &Self) -> Ordering {
        self.cmp_key().cmp(&other.cmp_key())
    }
}

impl PartialOrd for WakeEntry {
    #[inline]
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct HeapSlot {
    entry: WakeEntry,
    cancelled: bool,
}

/// Binary min-heap with lazy cancellation and automatic compaction.
#[derive(Debug, Clone, Default)]
pub struct WakeQueue {
    heap: Vec<HeapSlot>,
    cancelled: usize,
}

impl WakeQueue {
    pub const fn new() -> Self {
        Self {
            heap: Vec::new(),
            cancelled: 0,
        }
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.heap.len() - self.cancelled
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn schedule(&mut self, entry: WakeEntry) {
        assert!(
            entry.minute.0 >= 0,
            "wake-ups require non-negative minutes, got {}",
            entry.minute
        );
        let slot = HeapSlot {
            entry,
            cancelled: false,
        };
        let mut index = self.heap.len();
        self.heap.push(slot);
        while index > 0 {
            let parent = (index - 1) >> 1;
            if self.heap[parent].entry <= slot.entry {
                break;
            }
            self.heap[index] = self.heap[parent];
            index = parent;
        }
        self.heap[index] = slot;
    }

    pub fn peek(&mut self) -> Option<WakeEntry> {
        while let Some(top) = self.heap.first() {
            if !top.cancelled {
                return Some(top.entry);
            }
            self.cancelled -= 1;
            let _ = self.remove_first();
        }
        None
    }

    pub fn pop(&mut self) -> Option<WakeEntry> {
        self.peek()?;
        Some(self.remove_first().entry)
    }

    /// Cancels all live person wake-ups for `id` (optionally restricted to `kind`).
    pub fn cancel_person(&mut self, id: u32, kind: Option<WakeKind>) {
        for slot in &mut self.heap {
            if !slot.cancelled
                && slot.entry.phase == WakePhase::Person
                && slot.entry.id == id
                && kind.is_none_or(|k| slot.entry.kind == k)
            {
                slot.cancelled = true;
                self.cancelled += 1;
            }
        }
        if self.cancelled * 2 > self.heap.len() {
            self.compact();
        }
    }

    /// Returns all live wake-ups queued for person `id` in canonical firing order.
    pub fn entries_of(&self, id: u32) -> Vec<WakeEntry> {
        let mut entries: Vec<WakeEntry> = self
            .heap
            .iter()
            .filter(|slot| {
                !slot.cancelled && slot.entry.phase == WakePhase::Person && slot.entry.id == id
            })
            .map(|slot| slot.entry)
            .collect();
        entries.sort();
        entries
    }

    fn compact(&mut self) {
        let kept: Vec<WakeEntry> = self
            .heap
            .drain(..)
            .filter(|slot| !slot.cancelled)
            .map(|slot| slot.entry)
            .collect();
        self.cancelled = 0;
        for entry in kept {
            self.schedule(entry);
        }
    }

    fn remove_first(&mut self) -> HeapSlot {
        let first = self.heap[0];
        let last = self.heap.pop().expect("non-empty heap");
        if !self.heap.is_empty() {
            let mut index = 0usize;
            while 2 * index + 1 < self.heap.len() {
                let mut child = 2 * index + 1;
                if child + 1 < self.heap.len()
                    && self.heap[child + 1].entry < self.heap[child].entry
                {
                    child += 1;
                }
                if last.entry <= self.heap[child].entry {
                    break;
                }
                self.heap[index] = self.heap[child];
                index = child;
            }
            self.heap[index] = last;
        }
        first
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_entries() -> [WakeEntry; 4] {
        [
            WakeEntry::new(Minute(5), WakePhase::Person, 3, WakeKind::End),
            WakeEntry::new(Minute(5), WakePhase::World, 0, WakeKind::World),
            WakeEntry::new(Minute(5), WakePhase::Person, 3, WakeKind::Threshold),
            WakeEntry::new(Minute(4), WakePhase::Person, 7, WakeKind::End),
        ]
    }

    fn drain(queue: &mut WakeQueue) -> Vec<WakeEntry> {
        let mut out = Vec::new();
        while let Some(entry) = queue.pop() {
            out.push(entry);
        }
        out
    }

    #[test]
    fn orders_by_minute_phase_id_and_kind_regardless_of_insertion() {
        let entries = sample_entries();
        let mut a = WakeQueue::new();
        let mut b = WakeQueue::new();
        for e in entries {
            a.schedule(e);
        }
        for e in entries.into_iter().rev() {
            b.schedule(e);
        }
        let expected = vec![entries[3], entries[1], entries[0], entries[2]];
        assert_eq!(drain(&mut a), expected);
        assert_eq!(drain(&mut b), expected);
        assert_eq!(a.peek(), None);
    }

    #[test]
    fn cancels_only_requested_person_and_optional_kind() {
        let entries = sample_entries();
        let mut q = WakeQueue::new();
        for e in entries {
            q.schedule(e);
        }
        q.cancel_person(3, Some(WakeKind::Threshold));
        assert_eq!(q.entries_of(3), vec![entries[0]]);
        q.cancel_person(3, None);
        assert_eq!(q.len(), 2);
        assert_eq!(drain(&mut q), vec![entries[3], entries[1]]);
    }

    #[test]
    fn clones_independently() {
        let entries = sample_entries();
        let mut q = WakeQueue::new();
        q.schedule(entries[0]);
        let mut copy = q.clone();
        let _ = copy.pop();
        assert_eq!(q.peek(), Some(entries[0]));
        assert!(copy.is_empty());
    }

    #[test]
    fn orders_simultaneous_arrivals_independently_of_insertion() {
        let mut notices = [
            WakeEntry::new(Minute(5), WakePhase::Person, 0, WakeKind::Arrival),
            WakeEntry::new(Minute(5), WakePhase::Person, 0, WakeKind::Arrival),
        ];
        notices[0].walker_id = Some(2);
        notices[1].walker_id = Some(1);

        let mut a = WakeQueue::new();
        let mut b = WakeQueue::new();
        for n in notices {
            a.schedule(n);
        }
        for n in notices.into_iter().rev() {
            b.schedule(n);
        }
        assert_eq!(drain(&mut a), drain(&mut b));
    }
}
