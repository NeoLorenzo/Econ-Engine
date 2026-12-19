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
    generation: u32,
}

/// Binary min-heap with O(1) per-`(person_id, kind)` generation cancellation and automatic compaction.
#[derive(Debug, Clone, Default)]
pub struct WakeQueue {
    heap: Vec<HeapSlot>,
    cancelled: usize,
    person_gen: Vec<[u32; 5]>,
    live_by_person: Vec<[u32; 5]>,
}

impl WakeQueue {
    pub const fn new() -> Self {
        Self {
            heap: Vec::new(),
            cancelled: 0,
            person_gen: Vec::new(),
            live_by_person: Vec::new(),
        }
    }

    #[inline]
    fn ensure_person(&mut self, id: usize) {
        if self.person_gen.len() <= id {
            self.person_gen.resize(id + 1, [0; 5]);
            self.live_by_person.resize(id + 1, [0; 5]);
        }
    }

    #[inline]
    fn is_live(&self, slot: &HeapSlot) -> bool {
        if slot.entry.phase != WakePhase::Person {
            return true;
        }
        let id = slot.entry.id as usize;
        let k = slot.entry.kind as usize;
        self.person_gen
            .get(id)
            .is_some_and(|gens| gens[k] == slot.generation)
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
        let generation = if entry.phase == WakePhase::Person {
            let id = entry.id as usize;
            let k = entry.kind as usize;
            self.ensure_person(id);
            self.live_by_person[id][k] += 1;
            self.person_gen[id][k]
        } else {
            0
        };
        let slot = HeapSlot { entry, generation };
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
        if self.cancelled > 64 && self.cancelled * 2 > self.heap.len() {
            self.compact();
        }
    }

    pub fn peek(&mut self) -> Option<WakeEntry> {
        while let Some(top) = self.heap.first() {
            if self.is_live(top) {
                return Some(top.entry);
            }
            self.cancelled -= 1;
            let _ = self.remove_first();
        }
        None
    }

    pub fn pop(&mut self) -> Option<WakeEntry> {
        self.peek()?;
        let slot = self.remove_first();
        if slot.entry.phase == WakePhase::Person {
            let id = slot.entry.id as usize;
            let k = slot.entry.kind as usize;
            self.live_by_person[id][k] -= 1;
        }
        Some(slot.entry)
    }

    /// Cancels all live person wake-ups for `id` (optionally restricted to `kind`) in O(1).
    pub fn cancel_person(&mut self, id: u32, kind: Option<WakeKind>) {
        let pid = id as usize;
        if pid < self.person_gen.len() {
            let (start, end) = match kind {
                Some(k) => (k as usize, k as usize + 1),
                None => (0, 5),
            };
            for k in start..end {
                let live = self.live_by_person[pid][k];
                if live > 0 {
                    self.person_gen[pid][k] = self.person_gen[pid][k].wrapping_add(1);
                    self.cancelled += live as usize;
                    self.live_by_person[pid][k] = 0;
                }
            }
            if self.cancelled > 64 && self.cancelled * 2 > self.heap.len() {
                self.compact();
            }
        }
    }

    /// Returns all live wake-ups queued for person `id` in canonical firing order.
    pub fn entries_of(&self, id: u32) -> Vec<WakeEntry> {
        let mut entries: Vec<WakeEntry> = self
            .heap
            .iter()
            .filter(|slot| {
                self.is_live(slot) && slot.entry.phase == WakePhase::Person && slot.entry.id == id
            })
            .map(|slot| slot.entry)
            .collect();
        entries.sort();
        entries
    }

    fn compact(&mut self) {
        let mut kept = Vec::with_capacity(self.heap.len() - self.cancelled);
        for slot in self.heap.drain(..) {
            if slot.entry.phase != WakePhase::Person
                || self.person_gen[slot.entry.id as usize][slot.entry.kind as usize]
                    == slot.generation
            {
                kept.push(slot.entry);
            }
        }
        self.cancelled = 0;
        self.live_by_person.fill([0; 5]);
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
