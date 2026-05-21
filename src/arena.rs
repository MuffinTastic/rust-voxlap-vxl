use std::{mem::MaybeUninit, ops::Range, slice};

use bitvec::array::BitArray;

use crate::VSID;

/// Represents a range of words in the arena
pub type VxlArenaSpanRange = Range<usize>;

#[derive(Debug, Clone, Copy)]
#[packbits::pack(u32)]
pub struct VxlArenaSpanRangePacked {
    #[bits(22)]
    start: u32,
    #[bits(10)]
    len: u16,
}

impl VxlArenaSpanRangePacked {
    const __: () = {
        assert!(std::mem::size_of::<Self>() == std::mem::size_of::<u32>());
        assert!(std::mem::align_of::<Self>() == std::mem::align_of::<u32>());
    };
}

impl From<VxlArenaSpanRange> for VxlArenaSpanRangePacked {
    fn from(value: VxlArenaSpanRange) -> Self {
        Self {
            start: value.start as u32,
            len: value.len() as u16,
        }
    }
}

impl VxlArenaSpanRangePacked {
    pub fn unpack(self) -> Range<usize> {
        let start = self.start as usize;
        let len = self.len as usize;

        start..start + len
    }
}

pub type VxlData = u32;
pub const VXL_WORD_SIZE: usize = std::mem::size_of::<VxlData>();

// A value of 16 here with a VSID of 512 comes out to 16mb
// It's unlikely that the arena will get saturated through normal use
const VXL_ARENA_WORDS_PER_COLUMN: usize = 16;
const VXL_ARENA_WORDS: usize = VSID * VSID * VXL_ARENA_WORDS_PER_COLUMN;

type VxlArenaBits = BitArray<[usize; bitvec::mem::elts::<usize>(VXL_ARENA_WORDS)]>;
type VxlArenaData = [MaybeUninit<VxlData>; VXL_ARENA_WORDS];

pub struct VxlArena {
    /// Bit array representing word usage in the arena
    /// Tracks whether data is actually valid, letting us safely transmute from MaybeUninit
    used: Box<VxlArenaBits>,

    /// Raw data for the arena
    data: Box<VxlArenaData>,

    /// Cursor for new allocations
    ///
    /// This gets incremented for new allocations, and wraps once it reaches the end of the arena.
    next_alloc_start: usize,
}

impl VxlArena {
    pub fn new() -> VxlArena {
        let used = unsafe { Box::<VxlArenaBits>::new_zeroed().assume_init() };
        // SAFETY: This is just saying the array exists, not that the data inside it is initialized
        let data = unsafe { Box::<VxlArenaData>::new_uninit().assume_init() };
        let next_alloc_start = 0;

        Self {
            used,
            data,
            next_alloc_start,
        }
    }

    pub fn raw_data(&self) -> &VxlArenaData {
        &self.data
    }

    pub fn raw_data_mut(&mut self) -> &mut VxlArenaData {
        &mut self.data
    }

    pub fn get(&self, span_range: VxlArenaSpanRange) -> &[VxlData] {
        assert!(span_range.start < VXL_ARENA_WORDS && span_range.end <= VXL_ARENA_WORDS);
        assert!(self.used[span_range.clone()].all());

        // All bits are valid, return a slice

        unsafe {
            let len = span_range.end - span_range.start;
            let ptr = self.data.as_ptr().add(span_range.start).cast::<VxlData>();
            slice::from_raw_parts(ptr, len)
        }
    }

    pub fn get_bytes(&self, span_range: VxlArenaSpanRange) -> &[u8] {
        assert!(span_range.start < VXL_ARENA_WORDS && span_range.end <= VXL_ARENA_WORDS);
        assert!(self.used[span_range.clone()].all());

        // All bits are valid, return a slice

        unsafe {
            let len = span_range.end - span_range.start;
            let ptr = self.data.as_ptr().add(span_range.start).cast::<u8>();
            slice::from_raw_parts(ptr, len * VXL_WORD_SIZE)
        }
    }

    pub fn get_mut(&mut self, span_range: VxlArenaSpanRange) -> &mut [VxlData] {
        assert!(span_range.start < VXL_ARENA_WORDS && span_range.end <= VXL_ARENA_WORDS);
        assert!(self.used[span_range.clone()].all());

        // All bits are valid, return a mutable slice

        unsafe {
            let len = span_range.end - span_range.start;
            let ptr = self
                .data
                .as_mut_ptr()
                .add(span_range.start)
                .cast::<VxlData>();
            slice::from_raw_parts_mut(ptr, len)
        }
    }

    pub fn used_bytes_count(&self) -> usize {
        self.used.count_ones() * VXL_WORD_SIZE
    }

    pub fn free_bytes_count(&self) -> usize {
        VXL_ARENA_WORDS * VXL_WORD_SIZE - self.used_bytes_count()
    }

    /// Finds an open spot in the arena, copies the span to that spot and returns where it lives
    pub fn alloc(&mut self, span_data: &[VxlData]) -> VxlArenaSpanRange {
        let span_len = span_data.len();
        debug_assert!(span_len > 0, "attempted to add 0-length span");

        let mut range = None;

        // Suppose we start in the middle of the arena when it has a lot of fragmentation like so:
        //    ..xxxxx....xxxx..xx..x.xx.xxxx.xx.x.
        //                          ^
        // and we want to allocate a small span like xxx. It's going to reach the end even though there's open space.
        // To handle this we simply search to the end, wrap, then search again:
        // 1) ..xxxxx....xxxx..xx..x.xx.xxxx.xx.x.
        //                                       ^
        // 2) ..xxxxx....xxxx..xx..x.xx.xxxx.xx.x.
        //    ^
        // 3) ..xxxxx!!!.xxxx..xx..x.xx.xxxx.xx.x.
        //          !^!
        // We only wrap once, because if it fails after a single wrap there's really no space left.
        // To achieve this wrap we run the search pass twice, which means we need a range of 0..2
        'search: for _pass in 0..2 {
            'candidate_pass: for sample_pos in
                (self.next_alloc_start..self.data.len()).step_by(span_len)
            {
                if self.used[sample_pos] {
                    continue;
                }

                // Sample position says there's a candidate opening here. Let's check it...

                // Slide the position back until it's up against a used word from a different allocation
                let candidate_start = {
                    let mut pos = sample_pos;

                    'slide: loop {
                        if pos == 0 || self.used[pos - 1] {
                            break 'slide;
                        }

                        pos -= 1;
                    }

                    pos
                };

                let candidate_end = candidate_start + span_len;

                if candidate_end > self.data.len() {
                    self.next_alloc_start = 0;
                    break 'candidate_pass;
                }

                // By this point we know that [candidate_start, sample_pos] is free.
                // So we sample from (sample_pos, candidate_end), and do it in reverse to discard small holes more quickly
                for pos in (sample_pos + 1..candidate_end).rev() {
                    if self.used[pos] {
                        continue 'candidate_pass;
                    }
                }

                // We have space!
                range = Some(candidate_start..candidate_end);

                if candidate_end == self.data.len() {
                    self.next_alloc_start = 0;
                } else {
                    self.next_alloc_start = candidate_end;
                }

                break 'search;
            }

            self.next_alloc_start = 0;
        }

        let range = range.expect("alloc couldn't find space after wrap - vxl arena full");
        debug_assert_eq!(span_len, range.len());

        self.used[range.clone()].fill(true);
        self.get_mut(range.clone()).copy_from_slice(span_data);

        range
    }

    pub fn dealloc(&mut self, span_range: VxlArenaSpanRange) {
        self.used[span_range].fill(false);
    }

    pub fn realloc(
        &mut self,
        span_range: VxlArenaSpanRange,
        new_span_data: &[VxlData],
    ) -> VxlArenaSpanRange {
        self.dealloc(span_range);
        self.alloc(new_span_data)
    }

    pub fn populate_raw(&mut self, raw_data: &[u8]) -> VxlArenaSpanRange {
        assert!(
            raw_data
                .len()
                .is_multiple_of(std::mem::size_of::<VxlData>()),
            "tried to populate vxl arena with partial word data"
        );

        let src_data: &[VxlData] = bytemuck::cast_slice(raw_data);
        self.used[..src_data.len()].fill(true);

        self.get_mut(0..src_data.len()).copy_from_slice(src_data);

        self.used[src_data.len()..].fill(false);

        0..src_data.len()
    }

    pub fn clear(&mut self) {
        self.used.fill(false);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn span_range_pack_round_trips_start_and_len() {
        let range = 1234..1299;

        let packed = VxlArenaSpanRangePacked::from(range.clone());

        assert_eq!(packed.unpack(), range);
    }

    #[test]
    fn alloc_stores_words_and_advances_to_next_free_range() {
        let mut arena = VxlArena::new();

        let first = arena.alloc(&[1, 2, 3]);
        let second = arena.alloc(&[4, 5]);

        assert_eq!(first, 0..3);
        assert_eq!(second, 3..5);
        assert_eq!(arena.get(first), &[1, 2, 3]);
        assert_eq!(arena.get(second), &[4, 5]);
    }

    #[test]
    fn get_mut_allows_in_place_updates_for_allocated_range() {
        let mut arena = VxlArena::new();
        let range = arena.alloc(&[10, 20, 30]);

        arena.get_mut(range.clone())[1] = 99;

        assert_eq!(arena.get(range), &[10, 99, 30]);
    }

    #[test]
    fn dealloc_makes_range_available_for_later_allocations() {
        let mut arena = VxlArena::new();
        let first = arena.alloc(&[1, 2, 3]);
        let _second = arena.alloc(&[4, 5, 6]);

        arena.dealloc(first.clone());
        arena.next_alloc_start = 0;

        let reused = arena.alloc(&[7, 8, 9]);

        assert_eq!(reused, first);
        assert_eq!(arena.get(reused), &[7, 8, 9]);
    }

    #[test]
    fn realloc_replaces_data_and_invalidates_old_range() {
        let mut arena = VxlArena::new();
        let first = arena.alloc(&[1, 2, 3]);
        let _block_reuse = arena.alloc(&[4, 5]);

        let replacement = arena.realloc(first.clone(), &[9, 10, 11, 12]);

        assert_ne!(replacement, first);
        assert_eq!(arena.get(replacement), &[9, 10, 11, 12]);
    }

    #[test]
    fn populate_raw_loads_words_and_clears_remaining_usage() {
        let mut arena = VxlArena::new();
        let old_range = arena.alloc(&[1, 2, 3, 4]);
        assert_eq!(arena.get(old_range), &[1, 2, 3, 4]);

        let raw_words = [10_u32, 20, 30];
        let raw_bytes: &[u8] = bytemuck::cast_slice(&raw_words);

        arena.populate_raw(raw_bytes);

        assert_eq!(arena.get(0..3), &[10, 20, 30]);
        assert!(!arena.used[3]);
    }

    #[test]
    #[should_panic(expected = "tried to populate vxl arena with partial word data")]
    fn populate_raw_rejects_partial_words() {
        let mut arena = VxlArena::new();

        arena.populate_raw(&[1, 2, 3]);
    }

    #[test]
    #[should_panic]
    fn get_rejects_deallocated_range() {
        let mut arena = VxlArena::new();
        let range = arena.alloc(&[1, 2, 3]);

        arena.dealloc(range.clone());

        let _ = arena.get(range);
    }

    #[test]
    fn clear_marks_allocated_data_unused() {
        let mut arena = VxlArena::new();
        let range = arena.alloc(&[1, 2, 3]);

        arena.clear();

        assert!(!arena.used[range].any());
    }
}
