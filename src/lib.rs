mod arena;
mod compiled;
mod slab;

use std::ops::{Range, RangeInclusive};

use crate::{arena::VxlWord, compiled::VxlCompiledRLE, slab::{VxlSlab, VxlSlabCache}};

// ----- //

/// Maximum .VXL dimensions in both x & y directions
pub const VSID: usize = 512;

/// Maximum .VXL dimensions in z direction (height)
pub const MAXZDIM: usize = 64;

// ----- //

const MAX_VERTICAL_STACK: usize = MAXZDIM / 2;

/// Arena-backed voxel storage
///
/// The map is stored as a 2D array
struct VxlMap {
    compiled: VxlCompiledRLE,

    /// For caching solidity edits
    slab_cache: VxlSlabCache,
}

impl VxlMap {
    fn build() -> VxlMapBuilder {
        let compiled = VxlCompiledRLE::new();
        let slab_cache = VxlSlabCache::new();

        let map = Self { compiled, slab_cache };

        VxlMapBuilder { map }
    }

    /// Checks if a given voxel is solid.
    fn is_voxel_solid(&self, x: i32, y: i32, z: i32) -> bool {
        self.compiled.is_voxel_solid(x, y, z)
    }

    /// Checks if any voxels are solid within the inclusive range [z0, z1]
    fn any_voxel_solid(&self, x: i32, y: i32, z_range: RangeInclusive<i32>) -> bool {
        self.compiled.any_voxel_solid(x, y, z_range)
    }

    /// Checks if any voxels are empty within the inclusive z range [z0, z1]
    fn any_voxel_empty(&self, x: i32, y: i32, z_range: RangeInclusive<i32>) -> bool {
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

    fn test(&mut self) {

        let edit_x_range = 0..32;
        let edit_y_range = 0..32;

        let mut ctx = self.slab_cache.start_edits(&mut self.compiled, edit_x_range.clone(), edit_y_range.clone());

        for y in edit_y_range {
            for x in edit_x_range.clone() {
                if let Some(column) = ctx.edit_column(x) {
                    column.insert(VxlSlab {
                        start: 0,
                        end: 32,
                    });
                }
            }

            ctx.advance_and_flush();
        }

        ctx.finish();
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(usize)]
enum VxlDirection {
    North = 0,
    South,
    West,
    East,
}

impl VxlDirection {
    const ARRAY: [VxlDirection; 4] = [
        Self::North,
        Self::South,
        Self::West,
        Self::East,
    ];

    fn from_offset(x: i32, y: i32) -> Option<Self> {
        match (x, y) {
            (0, -1) => Some(Self::North),
            (0, 1) => Some(Self::South),
            (-1, 0) => Some(Self::West),
            (1, 0) => Some(Self::East),
            _ => None
        }
    }
}

impl From<VxlDirection> for (i32, i32) {
    fn from(value: VxlDirection) -> Self {
        match value {
            VxlDirection::North => (0, -1),
            VxlDirection::South => (0, 1),
            VxlDirection::West => (-1, 0),
            VxlDirection::East => (1, 0),
        }
    }
}