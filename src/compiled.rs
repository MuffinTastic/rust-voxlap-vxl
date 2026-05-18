use std::ops::Range;

use smallvec::SmallVec;

use crate::{
    MAX_VERTICAL_STACK, MAXZDIM, VSID, VxlColor, VxlState,
    arena::{VxlArena, VxlArenaSpanRangePacked, VxlDataSlice, VxlWord},
    slab::{VxlSlab, VxlSlabColumn},
};

type VxlCompiledColumns = [VxlArenaSpanRangePacked; VSID * VSID];

pub struct VxlCompiledRLE {
    arena: VxlArena,
    columns: Box<VxlCompiledColumns>,
}

impl VxlCompiledRLE {
    pub fn new() -> Self {
        let arena = VxlArena::new();
        let columns = unsafe { Box::<VxlCompiledColumns>::new_zeroed().assume_init() };

        Self { arena, columns }
    }

    fn get_index(x: i32, y: i32) -> usize {
        y as usize * VSID + x as usize
    }

    fn column(&self, x: i32, y: i32) -> &VxlDataSlice {
        let column_range = self.columns[Self::get_index(x, y)];
        &self.arena.data()[column_range.unpack()]
    }

    pub fn is_voxel_solid(&self, x: i32, y: i32, z: i32) -> bool {
        if x < 0 || y < 0 || x as usize >= VSID || y as usize >= VSID {
            return false;
        }

        let column = self.column(x, y);
        let mut cursor = 0;

        loop {
            let span = VxlCompiledSpan::new(&column[cursor..]);

            if z < span.solid_start() as i32 {
                return false;
            }

            // Everything inside and below the last span's top color run is solid
            if span.header.is_last_span() {
                return true;
            }

            if z <= span.solid_end() as i32 {
                return true;
            }

            cursor += span.header.len as usize;
        }
    }

    pub fn any_voxel_solid(&self, x: i32, y: i32, z_range: Range<i32>) -> bool {
        if x < 0 || y < 0 || x as usize >= VSID || y as usize >= VSID || z_range.end < 0 {
            return false;
        }

        let column = self.column(x, y);
        let mut cursor = 0;

        loop {
            let span = VxlCompiledSpan::new(&column[cursor..]);

            if z_range.end < span.top_colors.start as i32 {
                return false;
            }

            if span.header.is_last_span() {
                return true;
            }

            if z_range.start <= span.solid_end() as i32 {
                return true;
            }

            cursor += span.header.len as usize;
        }
    }

    pub fn any_voxel_empty(&self, x: i32, y: i32, z_range: Range<i32>) -> bool {
        if x < 0
            || y < 0
            || x as usize >= VSID
            || y as usize >= VSID
            || z_range.end >= MAXZDIM as i32
        {
            return true;
        }

        let column = self.column(x, y);
        let mut cursor = 0;

        loop {
            let span = VxlCompiledSpan::new(&column[cursor..]);

            if z_range.start < span.solid_start() as i32 {
                return true;
            }

            // Start of the range is below the last air voxel, all solid past that point
            if span.header.is_last_span() {
                return false;
            }

            if z_range.end <= span.solid_end() as i32 {
                return false;
            }

            cursor += span.header.len as usize;
        }
    }

    pub fn get_floor_z(&self, x: i32, y: i32, z: i32) -> i32 {
        if x < 0 || y < 0 || x as usize >= VSID || y as usize >= VSID || z >= MAXZDIM as i32 {
            return z;
        }

        let column = self.column(x, y);
        let mut cursor = 0;

        loop {
            let span = VxlCompiledSpan::new(&column[cursor..]);

            if z <= span.top_colors.start as i32 {
                return span.top_colors.start as i32;
            }

            if span.header.is_last_span() {
                break;
            }

            if span.solid_start() as i32 <= z && z <= span.solid_end() as i32 {
                break;
            }

            cursor += span.header.len as usize;
        }

        z
    }

    pub fn get_voxel(&self, x: i32, y: i32, z: i32) -> VxlState {
        if x < 0 || y < 0 || x as usize >= VSID || y as usize >= VSID {
            return VxlState::Air;
        }

        let column = self.column(x, y);
        let mut cursor = 0;

        loop {
            let span = VxlCompiledSpan::new(&column[cursor..]);

            if z <= span.top_colors.end as i32 {
                if z < span.top_colors.start as i32 {
                    return VxlState::Air;
                }

                return VxlState::Color(span.top_colors.at_z(z as u8));
            }

            if span.header.is_last_span() {
                return VxlState::Unexposed;
            }

            let bottom_colors = span.bottom_colors.unwrap();

            if z <= bottom_colors.end as i32 {
                if z < bottom_colors.start as i32 {
                    return VxlState::Unexposed;
                }

                return VxlState::Color(bottom_colors.at_z(z as u8));
            }

            cursor += span.header.len as usize;
        }
    }

    pub(crate) fn populate_slabs(&self, x: i32, y: i32, slab_column: &mut VxlSlabColumn) {
        if x < 0 || y < 0 || x as usize >= VSID || y as usize >= VSID {
            return;
        }

        let compiled_column = self.column(x, y);
        let mut cursor = 0;

        loop {
            let span = VxlCompiledSpan::new(&compiled_column[cursor..]);

            slab_column.append_raw(VxlSlab {
                start: span.solid_start(),
                end: span.solid_end() + 1, // exclusive
            });

            if span.header.is_last_span() {
                break;
            } else {
                cursor += span.header.len as usize;
            }
        }
    }

    pub(crate) fn recompile_column(
        &mut self,
        x: i32,
        y: i32,
        slab_column: &VxlSlabColumn,
        slab_neighbors: [Option<&VxlSlabColumn>; 4],
    ) {
        // We'll need the range later for realloc so this access is split
        let old_column_range = self.columns[Self::get_index(x, y)];
        let old_column = &self.arena.data()[old_column_range.unpack()];

        // Grab existing color data
        let mut old_color_runs: SmallVec<[VxlCompiledColorRun<'_>; MAX_VERTICAL_STACK]> =
            SmallVec::new();
        // Self::get_column_color_runs(old_column, &mut old_color_runs);

        // Avoids doing the old color search from zero every time
        let mut color_cursor = 0;
        let mut last_air = 0;

        // Allocate enough space on the stack for the worst case scenario for the RLE
        let mut new_compiled: [VxlWord; MAX_VERTICAL_STACK * VxlCompiledSpan::MIN_WORDS] =
            [Default::default(); _];

        let mut out_cursor = 0;

        for slab in slab_column.slabs() {}
    }

    fn get_column_color_runs<'d>(
        column: &'d VxlDataSlice,
        color_runs: &mut SmallVec<[VxlCompiledColorRun<'d>; MAX_VERTICAL_STACK]>,
    ) {
        let mut cursor = 0;

        loop {
            let span = VxlCompiledSpan::new(&column[cursor..]);

            color_runs.push(span.top_colors);

            if span.header.is_last_span() {
                break;
            }

            color_runs.push(span.bottom_colors.unwrap());

            cursor += span.header.len as usize;
        }
    }
}

#[derive(Debug)]
struct VxlCompiledSpan<'d> {
    header: &'d VxlCompiledSpanHeader,
    top_colors: VxlCompiledColorRun<'d>,
    bottom_colors: Option<VxlCompiledColorRun<'d>>,
}

impl<'d> VxlCompiledSpan<'d> {
    const MIN_WORDS: usize = 2; // header + 1 color

    /// Assumes the header is at [0]. Use slices!
    fn new(data: &'d [VxlWord]) -> Self {
        let header: &VxlCompiledSpanHeader = bytemuck::cast_ref(&data[0]);
        const COLOR_DATA_START: usize = 1;

        let top_color_data_end = COLOR_DATA_START + header.top_color_len() as usize;

        let top_colors = VxlCompiledColorRun {
            start: header.top_color_start,
            end: header.top_color_end,
            colors: bytemuck::cast_slice(&data[COLOR_DATA_START..top_color_data_end]),
        };

        let bottom_colors = match header.is_last_span() {
            true => None,
            false => {
                let bottom_color_len = header.bottom_color_len();

                // To find the bottom color start and end z coords we need to read the next header
                let next_header: &VxlCompiledSpanHeader =
                    bytemuck::cast_ref(&data[header.len as usize]);

                let bottom_colors = VxlCompiledColorRun {
                    start: next_header.air_start - bottom_color_len,
                    end: next_header.air_start - 1,
                    colors: bytemuck::cast_slice(
                        &data[top_color_data_end..top_color_data_end + bottom_color_len as usize],
                    ),
                };

                Some(bottom_colors)
            }
        };

        Self {
            header,
            top_colors,
            bottom_colors,
        }
    }

    fn solid_start(&self) -> u8 {
        self.top_colors.start
    }

    fn solid_end(&self) -> u8 {
        self.bottom_colors
            .as_ref()
            .map(|s| s.end)
            .unwrap_or(MAXZDIM as u8 - 1)
    }
}

#[derive(Debug)]
struct VxlCompiledColorRun<'d> {
    start: u8, // inclusive
    end: u8,   // inclusive
    colors: &'d [VxlColor],
}

impl<'d> VxlCompiledColorRun<'d> {
    fn is_in_range(&self, z: u8) -> bool {
        self.start <= z && z <= self.end
    }

    fn at_z(&self, z: u8) -> VxlColor {
        assert!(self.is_in_range(z));

        let i = z - self.start;
        self.colors[i as usize]
    }
}

#[derive(Debug, Clone, Copy)]
#[repr(C, packed)]
struct VxlCompiledSpanHeader {
    /// Length of the slab data, including the header, in words
    ///
    /// Special case: `0` for end of column
    len: u8,
    top_color_start: u8, // inclusive
    top_color_end: u8,   // inclusive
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

    fn total_colors(&self) -> u8 {
        self.len - 1
    }

    fn top_color_len(&self) -> u8 {
        self.top_color_end - self.top_color_start + 1
    }

    fn bottom_color_len(&self) -> u8 {
        self.total_colors() - self.top_color_len()
    }
}

unsafe impl bytemuck::Pod for VxlCompiledSpanHeader {}

unsafe impl bytemuck::Zeroable for VxlCompiledSpanHeader {
    fn zeroed() -> Self {
        unsafe { core::mem::zeroed() }
    }
}
