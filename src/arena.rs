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
const VXL_WORD_SIZE: usize = std::mem::size_of::<VxlData>();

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

    pub fn populate_raw(&mut self, raw_data: &[u8]) {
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
    }

    pub fn clear(&mut self) {
        self.used.fill(false);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    
}