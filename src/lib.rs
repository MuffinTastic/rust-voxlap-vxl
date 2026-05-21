mod arena;
mod compiled;
mod generator;
mod slab;

use std::io;

use crate::{
    arena::VxlData,
    compiled::VxlCompiledRLE,
    slab::{VxlSlab, VxlSlabCache},
};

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
pub struct VxlMap {
    compiled: VxlCompiledRLE,

    /// For caching solidity edits
    slab_cache: VxlSlabCache,
}

impl VxlMap {
    pub fn new_flat_at_z(z: i32, set: &VxlColorSet) -> Self {
        let compiled = VxlCompiledRLE::new_flat_at_z(z, set);
        let slab_cache = VxlSlabCache::new();

        Self {
            compiled,
            slab_cache,
        }
    }

    pub fn new_from_data(data: &[u8]) -> Self {
        let compiled = VxlCompiledRLE::new_from_data(data);
        let slab_cache = VxlSlabCache::new();

        Self {
            compiled,
            slab_cache,
        }
    }

    pub fn clear_and_load_data(&mut self, data: &[u8]) {
        self.compiled.clear_and_load_data(data);
    }

    pub fn write_columns<W: io::Write>(&self, writer: &mut W) -> Result<(), io::Error> {
        self.compiled.write_columns(writer)
    }

    pub fn write_column<W: io::Write>(
        &self,
        writer: &mut W,
        x: i32,
        y: i32,
    ) -> Result<(), io::Error> {
        self.compiled.write_column(writer, x, y)
    }

    pub fn used_bytes_count(&self) -> usize {
        self.compiled.arena().used_bytes_count()
    }

    pub fn free_bytes_count(&self) -> usize {
        self.compiled.arena().free_bytes_count()
    }

    pub fn write_column_index<W: io::Write>(
        &self,
        writer: &mut W,
        i: usize,
    ) -> Result<(), io::Error> {
        self.compiled.write_column_index(writer, i)
    }

    /// Checks if a given voxel is solid.
    pub fn is_voxel_solid(&self, x: i32, y: i32, z: i32) -> bool {
        self.compiled.is_voxel_solid(x, y, z)
    }

    /// Checks if any voxels are solid within the inclusive range [z_start, z_end]
    pub fn any_voxel_solid(&self, x: i32, y: i32, z_start: i32, z_end: i32) -> bool {
        self.compiled.any_voxel_solid(x, y, z_start, z_end)
    }

    /// Checks if any voxels are empty within the inclusive z range [z_start, z_end]
    pub fn any_voxel_empty(&self, x: i32, y: i32, z_start: i32, z_end: i32) -> bool {
        self.compiled.any_voxel_empty(x, y, z_start, z_end)
    }

    // Gets the solid surface z position directly below x, y, z.
    pub fn get_floor_z(&self, x: i32, y: i32, z: i32) -> i32 {
        self.compiled.get_floor_z(x, y, z)
    }

    // Gets the state of a given voxel.
    pub fn get_voxel(&self, x: i32, y: i32, z: i32) -> VxlState {
        self.compiled.get_voxel(x, y, z)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn set_rect(
        &mut self,
        x_start: i32,
        x_end: i32,
        y_start: i32,
        y_end: i32,
        z_start: i32,
        z_end: i32,
        set: Option<&VxlColorSet>,
    ) {
        let color_set = set.unwrap_or(&VxlColorSet::DEFAULT);

        let mut ctx = self.slab_cache.start_edits(
            &mut self.compiled,
            x_start,
            x_end,
            y_start,
            y_end,
            color_set,
        );

        let slab = VxlSlab {
            start: z_start as u8,
            end: z_end as u8 + 1,
        };

        for _y in y_start..=y_end {
            for x in x_start..=y_end {
                if let Some(column) = ctx.edit_column(x) {
                    match set.is_some() {
                        true => column.insert(slab),
                        false => column.remove(slab),
                    }
                }
            }

            ctx.advance_and_flush();
        }

        ctx.finish();
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(C, packed)]
pub struct VxlColor {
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
        assert!(std::mem::size_of::<Self>() == std::mem::size_of::<VxlData>());
        assert!(std::mem::align_of::<Self>() <= std::mem::align_of::<VxlData>());
    };

    pub const fn new(r: u8, g: u8, b: u8, shade: u8) -> Self {
        VxlColor { b, g, r, shade }
    }
}

impl From<VxlColor> for arena::VxlData {
    fn from(value: VxlColor) -> Self {
        bytemuck::cast(value)
    }
}

unsafe impl bytemuck::Pod for VxlColor {}

unsafe impl bytemuck::Zeroable for VxlColor {
    fn zeroed() -> Self {
        unsafe { core::mem::zeroed() }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VxlState {
    Air,
    Unexposed,
    Color(VxlColor),
}

pub enum VxlColorSet {
    ColorFunc(Box<dyn Fn(i32, i32, i32) -> VxlColor>),
    Color(VxlColor),
}

impl VxlColorSet {
    const DEFAULT: VxlColorSet = VxlColorSet::Color(VxlColor::new(0, 0, 0, 0));

    pub fn color_func<F>(color_func: F) -> Self
    where
        F: Fn(i32, i32, i32) -> VxlColor + 'static,
    {
        let boxed_func = Box::new(color_func);
        Self::ColorFunc(boxed_func)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(usize)]
pub enum VxlDirection {
    North = 0,
    South,
    West,
    East,
}

impl VxlDirection {
    pub const ARRAY: [VxlDirection; 4] = [Self::North, Self::South, Self::West, Self::East];

    pub fn from_offset(x: i32, y: i32) -> Option<Self> {
        match (x, y) {
            (0, -1) => Some(Self::North),
            (0, 1) => Some(Self::South),
            (-1, 0) => Some(Self::West),
            (1, 0) => Some(Self::East),
            _ => None,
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