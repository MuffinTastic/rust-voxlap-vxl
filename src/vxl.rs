mod vxl_constants {
    /// Maximum .VXL dimensions in both x & y directions
    pub const VSID: usize = 512;

    /// Maximum .VXL dimensions in z direction (height)
    pub const MAXZDIM: usize = 64;
}

// --- //
use std::ops::Range;

use bitvec::array::BitArray;
use smallvec::SmallVec;

use vxl_constants::*;

/// Represents a range of words in the arena
type VxlArenaSpanRange = Range<usize>;

#[derive(Debug, Clone, Copy)]
#[packbits::pack(u32)]
struct VxlArenaSpanRangePacked {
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
    fn unpack(self) -> Range<usize> {
        let start = self.start as usize;
        let len = self.len as usize;

        start..start + len
    }
}

type VxlWord = u32;
const VXL_WORD_SIZE: usize = std::mem::size_of::<VxlWord>();

// A value of 16 here with a VSID of 512 comes out to 16mb
// It's unlikely that the arena will get saturated through normal use
const VXL_ARENA_WORDS_PER_COLUMN: usize = 16;
const VXL_ARENA_WORDS: usize = VSID * VSID * VXL_ARENA_WORDS_PER_COLUMN;

type VxlArenaBits = BitArray<[usize; bitvec::mem::elts::<usize>(VXL_ARENA_WORDS)]>;
type VxlArenaData = [VxlWord; VXL_ARENA_WORDS];
type VxlDataSlice = [VxlWord];

struct VxlArena {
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
    fn new() -> VxlArena {
        let used = unsafe { Box::<VxlArenaBits>::new_zeroed().assume_init() };
        let data = unsafe { Box::<VxlArenaData>::new_zeroed().assume_init() };
        let next_alloc_start = 0;

        Self {
            used,
            data,
            next_alloc_start,
        }
    }

    /// Finds an open spot in the arena, copies the span to that spot and returns where it lives
    fn alloc(&mut self, span_data: &VxlDataSlice) -> VxlArenaSpanRange {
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

    fn dealloc(&mut self, span_range: VxlArenaSpanRange) {
        self.used[span_range].fill(false);
    }

    fn realloc(
        &mut self,
        span_range: VxlArenaSpanRange,
        new_span_data: &VxlDataSlice,
    ) -> VxlArenaSpanRange {
        self.dealloc(span_range);
        self.alloc(new_span_data)
    }

    fn populate_raw(&mut self, raw_data: &[u8]) {
        assert!(
            raw_data.len() % std::mem::size_of::<VxlWord>() == 0,
            "tried to populate vxl arena with partial word data"
        );

        let src_data = bytemuck::cast_slice(raw_data);

        self.used[..src_data.len()].fill(true);
        self.data[..src_data.len()].copy_from_slice(src_data);

        self.used[src_data.len()..].fill(false);
    }
}

const VXL_MAX_VERTICAL: usize = MAXZDIM / 2;

type VxlCompiledColumns = [VxlArenaSpanRangePacked; VSID * VSID];

struct VxlCompiledRLE {
    arena: VxlArena,
    columns: Box<VxlCompiledColumns>,
}

impl VxlCompiledRLE {
    fn new() -> Self {
        let arena = VxlArena::new();
        let columns = unsafe { Box::<VxlCompiledColumns>::new_zeroed().assume_init() };

        Self {
            arena,
            columns,
        }
    }

    fn column_index(x: i32, y: i32) -> usize {
        y as usize * VSID + x as usize
    }

    fn is_voxel_solid(&self, x: i32, y: i32, z: i32) -> bool {
        if x < 0 || y < 0 || x as usize >= VSID || y as usize >= VSID {
            return false;
        }

        let column_range = self.columns[Self::column_index(x, y)];
        let column_data = &self.arena.data[column_range.unpack()];
        let mut cursor = 0;

        loop {
            let header: &VxlCompiledSpanHeader = bytemuck::cast_ref(&column_data[cursor]);

            if z < header.top_color_start as i32 {
                return false;
            }

            // Everything inside and below the last span's top color run is solid
            if header.is_last_span() {
                return true;
            }

            cursor += header.len as usize;
            let header: &VxlCompiledSpanHeader = bytemuck::cast_ref(&column_data[cursor]);

            // Check if we're inside the bottom color run
            if z < header.air_start as i32 {
                return true;
            }
        }
    }

    fn any_voxel_solid(&self, x: i32, y: i32, z_range: Range<i32>) -> bool {
        if x < 0 || y < 0 || x as usize >= VSID || y as usize >= VSID {
            return false;
        }

        let column_range = self.columns[Self::column_index(x, y)];
        let column_data = &self.arena.data[column_range.unpack()];
        let mut cursor = 0;

        loop {
            let header: &VxlCompiledSpanHeader = bytemuck::cast_ref(&column_data[cursor]);

            if z_range.end <= header.top_color_start as i32 {
                return false;
            }

            if header.is_last_span() {
                return true;
            }

            cursor += header.len as usize;
            let header: &VxlCompiledSpanHeader = bytemuck::cast_ref(&column_data[cursor]);

            if z_range.start < header.air_start as i32 {
                return true;
            }
        }
    }

    fn any_voxel_empty(&self, x: i32, y: i32, z_range: Range<i32>) -> bool {
        if x < 0 || y < 0 || x as usize >= VSID || y as usize >= VSID {
            return true;
        }

        let column_range = self.columns[Self::column_index(x, y)];
        let column_data = &self.arena.data[column_range.unpack()];
        let mut cursor = 0;

        loop {
            let header: &VxlCompiledSpanHeader = bytemuck::cast_ref(&column_data[cursor]);

            if z_range.start < header.top_color_start as i32 {
                return true;
            }

            // Start of the range is below the last air voxel, all solid past that point
            if header.is_last_span() {
                return false;
            }

            cursor += header.len as usize;
            let header: &VxlCompiledSpanHeader = bytemuck::cast_ref(&column_data[cursor]);

            if z_range.end <= header.air_start as i32 {
                return false;
            }
        }
    }

    fn get_floor_z(&self, x: i32, y: i32, z: i32) -> i32 {
        if x < 0 || y < 0 || x as usize >= VSID || y as usize >= VSID {
            return z;
        }

        let column_range = self.columns[Self::column_index(x, y)];
        let column_data = &self.arena.data[column_range.unpack()];
        let mut cursor = 0;

        loop {
            let header: &VxlCompiledSpanHeader = bytemuck::cast_ref(&column_data[cursor]);

            if z <= header.top_color_start as i32 {
                return header.top_color_start as i32;
            }

            if header.is_last_span() {
                break;
            }

            cursor += header.len as usize;
            let header: &VxlCompiledSpanHeader = bytemuck::cast_ref(&column_data[cursor]);

            if z < header.air_start as i32 {
                break;
            }
        }

        return z;
    }

    fn get_voxel(&self, x: i32, y: i32, z: i32) -> VxlState {
        if x < 0 || y < 0 || x as usize >= VSID || y as usize >= VSID {
            return VxlState::Air;
        }

        let column_range = self.columns[Self::column_index(x, y)];
        let column_data = &self.arena.data[column_range.unpack()];
        let mut cursor = 0;

        loop {
            let header: &VxlCompiledSpanHeader = bytemuck::cast_ref(&column_data[cursor]);

            if z <= header.top_color_end as i32 {
                if z < header.top_color_start as i32 {
                    return VxlState::Air;
                }

                // We're in the top color run, grab the color from there
                let cursor_top_color_start = cursor + 1;
                let offset = z as usize - header.top_color_start as usize;
                let color: &VxlColor =
                    bytemuck::cast_ref(&column_data[cursor_top_color_start + offset]);
                return VxlState::Color(*color);
            }

            if header.is_last_span() {
                return VxlState::Unexposed;
            }

            let top_color_length =
                header.top_color_end as usize - header.top_color_start as usize + 1;
            let bottom_color_length = (header.len as usize - 1) - top_color_length as usize;

            cursor += header.len as usize;
            let header: &VxlCompiledSpanHeader = bytemuck::cast_ref(&column_data[cursor]);

            if z < header.air_start as i32 {
                // In the bottom color run we grab the color by calculating its penetration into the ceiling
                let z_ceiling_depth = header.air_start as i32 - z;

                if z_ceiling_depth > bottom_color_length as i32 {
                    return VxlState::Unexposed;
                }

                let color: &VxlColor =
                    bytemuck::cast_ref(&column_data[cursor - z_ceiling_depth as usize]);
                return VxlState::Color(*color);
            }
        }
    }


}

/// Arena-backed voxel storage
///
/// The map is stored as a 2D array
struct VxlMap {
    compiled: VxlCompiledRLE,

    /// For caching solidity edits
    slab_cache: VxlSlabCache,
}

impl VxlMap {
    fn new() -> VxlMapBuilder {
        let compiled = VxlCompiledRLE::new();
        let slab_cache = VxlSlabCache::new();

        let map = Self { compiled, slab_cache };

        VxlMapBuilder { map }
    }

    /// Checks if a given voxel is solid.
    fn is_voxel_solid(&self, x: i32, y: i32, z: i32) -> bool {
        self.compiled.is_voxel_solid(x, y, z)
    }

    /// Checks if any voxels are solid within the half-empty range [z0, z1)
    fn any_voxel_solid(&self, x: i32, y: i32, z_range: Range<i32>) -> bool {
        self.compiled.any_voxel_solid(x, y, z_range)
    }

    /// Checks if any voxels are empty within the half-empty z range [z0, z1)
    fn any_voxel_empty(&self, x: i32, y: i32, z_range: Range<i32>) -> bool {
        self.compiled.any_voxel_empty(x, y, z_range)
    }

    // Gets the solid surface z position directly below x, y, z.
    fn get_floor_z(&self, x: i32, y: i32, z: i32) -> i32 {
        self.compiled.get_floor_z(x, y, z)
    }

    // Gets the state of a given voxel.
    fn get_voxel(&self, x: i32, y: i32, z: i32) -> VxlState {
        self.compiled.get_voxel(x, y, z)
    }


    /* fn get_column_slabs<'d>(
        data: &'d VxlArenaData,
        column_pos: VxlArenaSpanRangePacked,
    ) -> (
        SmallVec<[VxlCompiledSpan<'d>; VXL_MAX_VERTICAL]>,
        VxlArenaSpanRange,
    ) {
        let mut spans = SmallVec::new();
        let mut cursor = column_pos.0 as usize;
        let cursor_start = cursor;

        loop {
            let header: &VxlCompiledSpanHeader = bytemuck::cast_ref(&data[cursor]);

            let top_color_length = header.top_color_end - header.top_color_start + 1;
            let cursor_top_color_start = cursor + 1;
            let cursor_top_color_end = cursor_top_color_start + top_color_length as usize;

            let top_color_heights = header.top_color_start..header.top_color_end + 1;
            let top_colors: &[VxlColor] =
                bytemuck::cast_slice(&data[cursor_top_color_start..cursor_top_color_end]);

            if header.len == 0 {
                spans.push(VxlCompiledSpan {
                    header,
                    top_colors: VxlCompiledColorRun {
                        heights: top_color_heights,
                        colors: top_colors,
                    },
                    bottom_colors: None,
                });

                break;
            }

            let bottom_color_length = (header.len - 1) - top_color_length;

            let next_header: &VxlCompiledSpanHeader =
                bytemuck::cast_ref(&data[cursor + header.len as usize]);

            let z_bottom_color_end = next_header.air_start;
            let z_bottom_color_start = z_bottom_color_end - bottom_color_length;

            let bottom_color_z = z_bottom_color_start..z_bottom_color_end;

            let cursor_bottom_color_start = cursor_top_color_end + 1;
            let cursor_bottom_color_end = cursor_bottom_color_start + bottom_color_length as usize;

            let bottom_colors: &[VxlColor] =
                bytemuck::cast_slice(&data[cursor_bottom_color_start..cursor_bottom_color_end]);

            spans.push(VxlCompiledSpan {
                header,
                top_colors: VxlCompiledColorRun {
                    heights: top_color_heights,
                    colors: top_colors,
                },
                bottom_colors: Some(VxlCompiledColorRun {
                    heights: bottom_color_z,
                    colors: bottom_colors,
                }),
            });

            cursor += header.len as usize;
        }

        let cursor_end = cursor - 1;

        (spans, cursor_start..cursor_end)
    }

    */

    /*
    fn get_column_range(
        data: &VxlArenaData,
        column_start: VxlArenaSpanRangePacked,
    ) -> Range<usize> {
        let mut cursor = column_start.0 as usize;
        let cursor_start = cursor;

        loop {
            let header: &VxlCompiledSpanHeader = bytemuck::cast_ref(&data[cursor]);

            let color_length_top = header.top_color_end - header.top_color_start + 1;
            let color_length_bottom = (header.len - 1) - color_length_top;
            cursor += (color_length_top + color_length_bottom) as usize;

            if header.len == 0 {
                break;
            }
        }

        let cursor_end = cursor;

        cursor_start..cursor_end
    }
     */

    fn color_func(x: i32, y: i32, z: i32) -> VxlColor {
        VxlColor {
            b: 0,
            g: 0,
            r: 0,
            shade: 0,
        }
    }
}

struct VxlMapBuilder {
    map: VxlMap,
}

impl VxlMapBuilder {
    fn finish(self) -> VxlMap {
        self.map
    }
}

/// Rolling cache of edited voxel columns
///
/// Only solidity information is stored, and colors are copied back from
/// the original compiled span, so this is pretty cheap
struct VxlSlabCache {
    columns: Box<[VxlSlabColumn; Self::COLUMN_COUNT]>,
    
    loaded: BitArray<[usize; bitvec::mem::elts::<usize>(Self::COLUMN_COUNT)]>,
    dirty: BitArray<[usize; bitvec::mem::elts::<usize>(Self::COLUMN_COUNT)]>,

    base_y: usize,
    base_slot: usize,

    dirty_x_start: usize,
    dirty_x_end: usize,
}

impl VxlSlabCache {
    const WIDTH: usize = 3;
    const COLUMN_COUNT: usize = VSID * Self::WIDTH;

    pub fn new() -> Self {
        let columns =
            unsafe { Box::<[VxlSlabColumn; Self::COLUMN_COUNT]>::new_zeroed().assume_init() };

        let loaded = BitArray::ZERO;
        let dirty = BitArray::ZERO;

        Self { columns, loaded, dirty }
    }
}

#[derive(Clone, Default)]
/// A sorted stack of non-overlapping, non-touching slabs,
/// representing solidity information for a column of the vxl map
struct VxlSlabColumn {
    len: usize,
    slabs: [VxlSlab; VXL_MAX_VERTICAL],
}

impl VxlSlabColumn {
    fn len(&self) -> usize {
        self.len
    }

    fn insert(&mut self, mut slab: VxlSlab) {
        if slab.start >= slab.end {
            return;
        }

        let mut i = 0;

        // Skip slabs that end before the inserted slab
        while i < self.len && self.slabs[i].end < slab.start {
            i += 1;
        }

        // Merge overlapping and touching slabs
        while i < self.len && self.slabs[i].start <= slab.end {
            // i does not change here so this is safe to run multiple times
            // It simply eats away from the middle of the stack

            slab.start = slab.start.min(self.slabs[i].start);
            slab.end = slab.end.max(self.slabs[i].end);

            // Remove self.slabs[i] by shifting left
            for j in i + 1..self.len {
                self.slabs[j - 1] = self.slabs[j];
            }

            self.len -= 1;
        }

        // We're about to insert the merged slab, make sure we have space
        debug_assert!(
            self.len < self.slabs.len(),
            "VxlSlabColumn overflow in insert"
        );

        // Make room for new slab by shifting right
        for j in (i..self.len).rev() {
            self.slabs[j + 1] = self.slabs[j];
        }

        // Insert new slab
        self.slabs[i] = slab;
        self.len += 1;
    }

    fn remove(&mut self, slab: VxlSlab) {
        if slab.start >= slab.end {
            return;
        }

        let mut i = 0;

        while i < self.len {
            let current = self.slabs[i];

            // Skip slabs that will go unaffected
            if current.end <= slab.start {
                i += 1;
                continue;
            }

            // Slabs are sorted so nothing past this will overlap
            if current.start >= slab.end {
                break;
            }

            let left_remains = current.start < slab.start;
            let right_remains = slab.end < current.end;

            match (left_remains, right_remains) {
                (true, true) => {
                    // Split slab in the middle

                    //   ccccccccc
                    // -   sssss
                    // = cc     cc

                    // This involves inserting a new slab, so make sure we have room
                    debug_assert!(
                        self.len < self.slabs.len(),
                        "VxlSlabColumn overflow in remove"
                    );

                    self.slabs[i].end = slab.start;

                    // Make room for new slab by shifting right
                    for j in (i + 1..self.len).rev() {
                        self.slabs[j + 1] = self.slabs[j];
                    }

                    // Insert merged slab at i + 1
                    self.slabs[i + 1] = VxlSlab {
                        start: slab.end,
                        end: current.end,
                    };
                    self.len += 1;

                    // End handled here, break
                    break;
                }
                (true, false) => {
                    // Trim end of current slab

                    //   ccccc
                    // -   sssss
                    // = cc

                    self.slabs[i].end = slab.start;

                    // End unhandled, advance to next slab
                    i += 1;
                }
                (false, true) => {
                    // Trim beginning of current slab

                    //     ccccc
                    // - sssss
                    // =      cc

                    self.slabs[i].start = slab.end;

                    // End handled, break
                    break;
                }
                (false, false) => {
                    // Eat up entire slab

                    //     ccccc
                    // - sssssssss
                    // =

                    // No manipulation needed, just remove the slab
                    for j in i + 1..self.len {
                        self.slabs[j - 1] = self.slabs[j];
                    }

                    self.len -= 1;

                    // End unhandled, advance
                    // But don't touch i, because a new slab slid into place
                }
            }
        }
    }
}

#[derive(Clone, Copy, Default)]
/// A single solid region in a column
struct VxlSlab {
    start: u8,
    end: u8, // half-open
}

#[derive(Debug)]
struct VxlCompiledSpan<'d> {
    header: &'d VxlCompiledSpanHeader,
    top_colors: VxlCompiledColorRun<'d>,
    bottom_colors: Option<VxlCompiledColorRun<'d>>,
}

#[derive(Debug)]
struct VxlCompiledColorRun<'d> {
    heights: Range<u8>,
    colors: &'d [VxlColor],
}

#[derive(Debug, Clone, Copy)]
#[repr(C, packed)]
struct VxlCompiledSpanHeader {
    /// Length of the slab data, including the header, in words
    ///
    /// Special case: `0` for end of column
    len: u8,
    top_color_start: u8,
    top_color_end: u8,
    air_start: u8,
}

impl VxlCompiledSpanHeader {
    const __: () = {
        assert!(std::mem::size_of::<Self>() == std::mem::size_of::<VxlWord>());
        assert!(std::mem::align_of::<Self>() <= std::mem::align_of::<VxlWord>());
    };

    fn is_last_span(&self) -> bool {
        self.len == 0
    }
}

unsafe impl bytemuck::Pod for VxlCompiledSpanHeader {}

unsafe impl bytemuck::Zeroable for VxlCompiledSpanHeader {
    fn zeroed() -> Self {
        unsafe { core::mem::zeroed() }
    }
}

#[derive(Debug, Clone, Copy)]
#[repr(C, packed)]
struct VxlColor {
    b: u8,
    g: u8,
    r: u8,
    /// Used for shading in VOXLAP's rendering. Perhaps a brightness multiplier.
    ///
    /// 0x00 -> 0.0, 0x80 -> 1.0, 0xFF -> 2.0? Very bright.
    shade: u8,
}

impl VxlColor {
    const __: () = {
        assert!(std::mem::size_of::<Self>() == std::mem::size_of::<VxlWord>());
        assert!(std::mem::align_of::<Self>() <= std::mem::align_of::<VxlWord>());
    };
}

unsafe impl bytemuck::Pod for VxlColor {}

unsafe impl bytemuck::Zeroable for VxlColor {
    fn zeroed() -> Self {
        unsafe { core::mem::zeroed() }
    }
}

#[derive(Debug, Clone, Copy)]
enum VxlState {
    Air,
    Unexposed,
    Color(VxlColor),
}

#[derive(Debug, Clone, Copy)]
enum VxlSet {
    Air,
    ColorFunc,
    Color(VxlColor),
}
