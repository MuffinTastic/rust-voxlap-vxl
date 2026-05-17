use std::ops::Range;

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

pub type VxlWord = u32;
const VXL_WORD_SIZE: usize = std::mem::size_of::<VxlWord>();

// A value of 16 here with a VSID of 512 comes out to 16mb
// It's unlikely that the arena will get saturated through normal use
const VXL_ARENA_WORDS_PER_COLUMN: usize = 16;
const VXL_ARENA_WORDS: usize = VSID * VSID * VXL_ARENA_WORDS_PER_COLUMN;

type VxlArenaBits = BitArray<[usize; bitvec::mem::elts::<usize>(VXL_ARENA_WORDS)]>;
type VxlArenaData = [VxlWord; VXL_ARENA_WORDS];

pub type VxlDataSlice = [VxlWord];

pub struct VxlArena {
    /// Bit array representing word usage in the arena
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
        let data = unsafe { Box::<VxlArenaData>::new_zeroed().assume_init() };
        let next_alloc_start = 0;

        Self {
            used,
            data,
            next_alloc_start,
        }
    }

    pub fn data(&self) -> &VxlArenaData {
        &self.data
    }

    pub fn data_mut(&mut self) -> &mut VxlArenaData {
        &mut self.data
    }

    /// Finds an open spot in the arena, copies the span to that spot and returns where it lives
    pub fn alloc(&mut self, span_data: &VxlDataSlice) -> VxlArenaSpanRange {
        let span_len = span_data.len();
        debug_assert!(span_len > 0, "attempted to add 0-length span");

        let mut range = None;

        'search: for _wraps in 0..2 {
            'candidate_pass: for sample_pos in
                (self.next_alloc_start..VXL_ARENA_WORDS).step_by(span_len)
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

                if candidate_end > VXL_ARENA_WORDS {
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

                self.next_alloc_start = candidate_end;
                if self.next_alloc_start >= VXL_ARENA_WORDS {
                    self.next_alloc_start = 0;
                }

                break 'search;
            }

            self.next_alloc_start = 0;
        }

        let range = range.expect("alloc wrapped twice - vxl arena full");
        debug_assert_eq!(span_len, range.len());

        self.used[range.clone()].fill(true);
        self.data[range.clone()].copy_from_slice(span_data);

        range
    }

    pub fn dealloc(&mut self, span_range: VxlArenaSpanRange) {
        self.used[span_range].fill(false);
    }

    pub fn realloc(
        &mut self,
        span_range: VxlArenaSpanRange,
        new_span_data: &VxlDataSlice,
    ) -> VxlArenaSpanRange {
        self.dealloc(span_range);
        self.alloc(new_span_data)
    }

    pub fn populate_raw(&mut self, raw_data: &[u8]) {
        assert!(
            raw_data.len().is_multiple_of(std::mem::size_of::<VxlWord>()),
            "tried to populate vxl arena with partial word data"
        );

        let src_data = bytemuck::cast_slice(raw_data);

        self.used[..src_data.len()].fill(true);
        self.data[..src_data.len()].copy_from_slice(src_data);

        self.used[src_data.len()..].fill(false);
    }
}