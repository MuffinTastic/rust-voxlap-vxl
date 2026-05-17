use std::ops::Range;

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
            let header: &VxlCompiledSpanHeader = bytemuck::cast_ref(&column[cursor]);

            if z < header.top_color_start as i32 {
                return false;
            }

            // Everything inside and below the last span's top color run is solid
            if header.is_last_span() {
                return true;
            }

            cursor += header.len as usize;
            let header: &VxlCompiledSpanHeader = bytemuck::cast_ref(&column[cursor]);

            // Check if we're inside the bottom color run
            if z < header.air_start as i32 {
                return true;
            }
        }
    }

    pub fn any_voxel_solid(&self, x: i32, y: i32, z_range: Range<i32>) -> bool {
        if x < 0 || y < 0 || x as usize >= VSID || y as usize >= VSID {
            return false;
        }

        let column = self.column(x, y);
        let mut cursor = 0;

        loop {
            let header: &VxlCompiledSpanHeader = bytemuck::cast_ref(&column[cursor]);

            if z_range.end <= header.top_color_start as i32 {
                return false;
            }

            if header.is_last_span() {
                return true;
            }

            cursor += header.len as usize;
            let header: &VxlCompiledSpanHeader = bytemuck::cast_ref(&column[cursor]);

            if z_range.start < header.air_start as i32 {
                return true;
            }
        }
    }

    pub fn any_voxel_empty(&self, x: i32, y: i32, z_range: Range<i32>) -> bool {
        if x < 0 || y < 0 || x as usize >= VSID || y as usize >= VSID {
            return true;
        }

        let column = self.column(x, y);
        let mut cursor = 0;

        loop {
            let header: &VxlCompiledSpanHeader = bytemuck::cast_ref(&column[cursor]);

            if z_range.start < header.top_color_start as i32 {
                return true;
            }

            // Start of the range is below the last air voxel, all solid past that point
            if header.is_last_span() {
                return false;
            }

            cursor += header.len as usize;
            let header: &VxlCompiledSpanHeader = bytemuck::cast_ref(&column[cursor]);

            if z_range.end <= header.air_start as i32 {
                return false;
            }
        }
    }

    pub fn get_floor_z(&self, x: i32, y: i32, z: i32) -> i32 {
        if x < 0 || y < 0 || x as usize >= VSID || y as usize >= VSID {
            return z;
        }

        let column = self.column(x, y);
        let mut cursor = 0;

        loop {
            let header: &VxlCompiledSpanHeader = bytemuck::cast_ref(&column[cursor]);

            if z <= header.top_color_start as i32 {
                return header.top_color_start as i32;
            }

            if header.is_last_span() {
                break;
            }

            cursor += header.len as usize;
            let header: &VxlCompiledSpanHeader = bytemuck::cast_ref(&column[cursor]);

            if z < header.air_start as i32 {
                break;
            }
        }

        return z;
    }

    pub fn get_voxel(&self, x: i32, y: i32, z: i32) -> VxlState {
        if x < 0 || y < 0 || x as usize >= VSID || y as usize >= VSID {
            return VxlState::Air;
        }

        let column = self.column(x, y);
        let mut cursor = 0;

        loop {
            let header: &VxlCompiledSpanHeader = bytemuck::cast_ref(&column[cursor]);

            if z <= header.top_color_end as i32 {
                if z < header.top_color_start as i32 {
                    return VxlState::Air;
                }

                // We're in the top color run, grab the color from there
                let cursor_top_color_start = cursor + 1;
                let offset = z as usize - header.top_color_start as usize;
                let color: &VxlColor = bytemuck::cast_ref(&column[cursor_top_color_start + offset]);
                return VxlState::Color(*color);
            }

            if header.is_last_span() {
                return VxlState::Unexposed;
            }

            let top_color_length =
                header.top_color_end as usize - header.top_color_start as usize + 1;
            let bottom_color_length = (header.len as usize - 1) - top_color_length as usize;

            cursor += header.len as usize;
            let header: &VxlCompiledSpanHeader = bytemuck::cast_ref(&column[cursor]);

            if z < header.air_start as i32 {
                // In the bottom color run we grab the color by calculating its penetration into the ceiling
                let z_ceiling_depth = header.air_start as i32 - z;

                if z_ceiling_depth > bottom_color_length as i32 {
                    return VxlState::Unexposed;
                }

                let color: &VxlColor =
                    bytemuck::cast_ref(&column[cursor - z_ceiling_depth as usize]);
                return VxlState::Color(*color);
            }
        }
    }

    pub(crate) fn populate_slabs(&self, x: i32, y: i32, slab_column: &mut VxlSlabColumn) {
        if x < 0 || y < 0 || x as usize >= VSID || y as usize >= VSID {
            return;
        }

        let compiled_column = self.column(x, y);
        let mut cursor = 0;

        loop {
            let header: &VxlCompiledSpanHeader = bytemuck::cast_ref(&compiled_column[cursor]);

            let slab = if header.is_last_span() {
                VxlSlab {
                    start: header.top_color_start,
                    end: MAXZDIM as u8,
                }
            } else {
                cursor += header.len as usize;
                let next_header: &VxlCompiledSpanHeader =
                    bytemuck::cast_ref(&compiled_column[cursor]);

                VxlSlab {
                    start: header.top_color_start,
                    end: next_header.air_start,
                }
            };

            slab_column.append_raw(slab);
        }
    }

    pub(crate) fn compile_column(&mut self, x: i32, y: i32, slab_column: &VxlSlabColumn, slab_neighbors: [(i32, i32, Option<&VxlSlabColumn>); 4]) {
        // Allocate enough space on the stack for the worst case scenario for the RLE
        let mut new_compiled: [VxlWord; MAX_VERTICAL_STACK * VxlCompiledSpan::MIN_WORDS] =
            [Default::default(); _];

        let old_column_range = self.columns[Self::get_index(x, y)];
        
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
