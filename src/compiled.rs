use std::ops::{Range, RangeInclusive};

use smallvec::SmallVec;

use crate::{
    MAX_VERTICAL_STACK, MAXZDIM, VSID, VxlColor, VxlDirection, VxlState,
    arena::{VxlArena, VxlArenaSpanRangePacked, VxlDataSlice, VxlWord},
    slab::{self, VxlSlab, VxlSlabColumn, VxlSlabScanner},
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

    fn column_data(&self, x: i32, y: i32) -> &VxlDataSlice {
        let column_range = self.columns[Self::get_index(x, y)];
        &self.arena.data()[column_range.unpack()]
    }

    pub fn is_voxel_solid(&self, x: i32, y: i32, z: i32) -> bool {
        if !(0..VSID as i32).contains(&x) || !(0..VSID as i32).contains(&y) {
            return false;
        }

        let column = self.column_data(x, y);
        Self::is_voxel_solid_inner(column, z)
    }

    fn is_voxel_solid_inner(column: &[VxlWord], z: i32) -> bool {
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

    /// z_range is [z0, z1] - inclusive
    pub fn any_voxel_solid(&self, x: i32, y: i32, z_range: RangeInclusive<i32>) -> bool {
        if !(0..VSID as i32).contains(&x) || !(0..VSID as i32).contains(&y) {
            return false;
        }

        let column = self.column_data(x, y);
        Self::any_voxel_solid_inner(column, z_range)
    }

    fn any_voxel_solid_inner(column: &[VxlWord], z_range: RangeInclusive<i32>) -> bool {
        if *z_range.end() < 0 {
            return false;
        }

        if *z_range.start() >= MAXZDIM as i32 {
            return true;
        }

        let mut cursor = 0;

        loop {
            let span = VxlCompiledSpan::new(&column[cursor..]);

            if *z_range.end() < span.solid_start() as i32 {
                return false;
            }

            if span.header.is_last_span() {
                return true;
            }

            if *z_range.start() <= span.solid_end() as i32 {
                return true;
            }

            cursor += span.header.len as usize;
        }
    }

    /// z_range is [z0, z1] - inclusive
    pub fn any_voxel_empty(&self, x: i32, y: i32, z_range: RangeInclusive<i32>) -> bool {
        if !(0..VSID as i32).contains(&x) || !(0..VSID as i32).contains(&y) {
            return true;
        }

        let column = self.column_data(x, y);
        Self::any_voxel_empty_inner(column, z_range)
    }

    fn any_voxel_empty_inner(column: &[VxlWord], z_range: RangeInclusive<i32>) -> bool {
        if *z_range.end() >= MAXZDIM as i32 {
            return true;
        }

        if *z_range.start() >= MAXZDIM as i32 {
            return false;
        }

        let mut cursor = 0;

        loop {
            let span = VxlCompiledSpan::new(&column[cursor..]);

            if *z_range.start() < span.solid_start() as i32 {
                return true;
            }

            // Start of the range is below the last air voxel, all solid past that point
            if span.header.is_last_span() {
                return false;
            }

            if *z_range.end() <= span.solid_end() as i32 {
                return false;
            }

            cursor += span.header.len as usize;
        }
    }

    pub fn get_floor_z(&self, x: i32, y: i32, z: i32) -> i32 {
        if !(0..VSID as i32).contains(&x) || !(0..VSID as i32).contains(&y) {
            return z;
        }

        let column = self.column_data(x, y);
        Self::get_floor_z_inner(column, z)
    }

    fn get_floor_z_inner(column: &[VxlWord], z: i32) -> i32 {
        if z >= MAXZDIM as i32 {
            return z;
        }

        let mut cursor = 0;

        loop {
            let span = VxlCompiledSpan::new(&column[cursor..]);

            if z <= span.solid_start() as i32 {
                return span.solid_start() as i32;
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
        if !(0..VSID as i32).contains(&x) || !(0..VSID as i32).contains(&y) {
            return VxlState::Air;
        }

        let column = self.column_data(x, y);
        Self::get_voxel_inner(column, z)
    }

    fn get_voxel_inner(column: &[VxlWord], z: i32) -> VxlState {
        if z >= MAXZDIM as i32 {
            return VxlState::Unexposed;
        }

        let mut cursor = 0;

        loop {
            let span = VxlCompiledSpan::new(&column[cursor..]);

            if let Some(top_colors) = span.top_colors.as_ref()
                && z <= top_colors.end as i32
            {
                if z < top_colors.start as i32 {
                    return VxlState::Air;
                }

                return VxlState::Color(top_colors.at_z(z as u8));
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
        if !(0..VSID as i32).contains(&x) || !(0..VSID as i32).contains(&y) {
            return;
        }

        let compiled_column = self.column_data(x, y);
        Self::populate_slabs_inner(compiled_column, slab_column);
    }

    fn populate_slabs_inner(compiled_column: &[VxlWord], slab_column: &mut VxlSlabColumn) {
        let mut cursor = 0;

        loop {
            let span = VxlCompiledSpan::new(&compiled_column[cursor..]);

            slab_column.insert(VxlSlab {
                start: span.solid_start(),
                end: span.solid_end() + 1, // exclusive
            });

            if span.header.is_last_span() {
                break;
            }

            cursor += span.header.len as usize;
        }
    }

    pub(crate) fn recompile_column(
        &mut self,
        x: i32,
        y: i32,
        slab_column: &VxlSlabColumn,
        slab_neighbors: [Option<&VxlSlabColumn>; 4],
    ) {
        assert!(
            slab_column.len() != 0,
            "VxlCompiledRLE tried to compile empty slab column"
        );

        let column_index = Self::get_index(x, y);
        let old_column_range = self.columns[column_index];

        // Allocate enough space on the stack for the worst case scenario for the RLE
        let mut new_column: [VxlWord; MAX_VERTICAL_STACK * VxlCompiledSpan::MIN_WORDS + 1] =
            [Default::default(); _];

        let new_column_len = {
            // We'll need the range later for realloc so this access is split
            let old_column = &self.arena.data()[old_column_range.unpack()];

            Self::compile_column_inner(slab_column, slab_neighbors, &mut new_column, old_column)
        };

        let new_column_range = self
            .arena
            .realloc(old_column_range.unpack(), &new_column[..new_column_len]);

        self.columns[column_index] = new_column_range.into();
    }

    fn compile_column_inner(
        slab_column: &VxlSlabColumn,
        slab_neighbors: [Option<&VxlSlabColumn>; 4],
        new_column: &mut [VxlWord],
        old_column: &[VxlWord],
    ) -> usize {
        // Grab existing color data
        let mut old_color_runs: ColorRunVec<'_> = SmallVec::new();
        Self::compile_get_column_color_runs(old_column, &mut old_color_runs);

        // Avoids doing the old color search from zero every time
        let mut old_color_run_cursor = 0;

        let slabs = slab_column.slabs();
        let mut neighbor_scanners = slab_neighbors.map(|n| n.map(VxlSlabScanner::new));

        let mut z = slabs[0].start as i32;

        let mut header_cursor = 0;
        let mut cursor = header_cursor + 1;

        let mut slab_iter = slab_column.slabs().iter();

        let mut slab = slab_iter
            .next()
            .expect("VxlCompiledRLE no slabs in column to compile");

        const UNKNOWN: u8 = 0;

        // We don't know the length of the span until we're done, so we store this work-in-progress header data
        let mut unfinished_header = VxlCompiledSpanHeader {
            len: UNKNOWN,
            top_color_start: z as u8,
            top_color_end: slab.end - 1,
            air_start: 0,
        };

        #[derive(Debug, Clone, Copy)]
        enum CompileState {
            TopColorRun,
            Unexposed,
            BottomColorRun,
            FinishSlab,
            Exit,
        }

        let mut state = CompileState::TopColorRun;

        'compile: loop {
            match state {
                CompileState::TopColorRun => {
                    while Self::compile_needs_color(slab.end as i32, &mut neighbor_scanners, z) {
                        Self::compile_write_color(
                            new_column,
                            &mut cursor,
                            &mut old_color_run_cursor,
                            &old_color_runs,
                            z,
                        );

                        z += 1;

                        if z >= slab.end as i32 {
                            state = CompileState::FinishSlab;
                            continue 'compile;
                        }
                    }

                    // Top color run has finished and the state machine
                    // has reached an unexposed interior region

                    // - = AIR   S = SURFACE   U = UNEXPOSED
                    // ---SUUU         or         ---SUUUS--
                    //     ^                          ^

                    // Set the end of the top color run appropriately
                    unfinished_header.top_color_end = z as u8 - 1;

                    state = CompileState::Unexposed;
                }
                CompileState::Unexposed => {
                    // Skip past all the unexposed voxels
                    z = Self::compile_next_possible_surface_z(
                        slab.end as i32,
                        &mut neighbor_scanners,
                        z,
                    );

                    for neighbor in neighbor_scanners.iter_mut().flatten() {
                        neighbor.advance_to(z);
                    }

                    if z == MAXZDIM as i32 - 1 {
                        // We reached the bottom of the map and there were no more colors to write.
                        state = CompileState::Exit;
                        continue 'compile;
                    }

                    state = CompileState::BottomColorRun;
                }
                CompileState::BottomColorRun => {
                    while Self::compile_needs_color(slab.end as i32, &mut neighbor_scanners, z) {
                        Self::compile_write_color(
                            new_column,
                            &mut cursor,
                            &mut old_color_run_cursor,
                            &old_color_runs,
                            z,
                        );

                        z += 1;

                        if z >= slab.end as i32 {
                            state = CompileState::FinishSlab;
                            continue 'compile;
                        }
                    }

                    // Bottom color run has finished and the state machine
                    // has reached an unexposed interior region

                    // This is a situation where we have a stack of spans with no air gaps
                    // - = AIR   S = SURFACE   U = UNEXPOSED
                    // ---SUUSUU       or         ---SUUSUUS-
                    //        ^                          ^
                    // It needs special treatment...

                    // Finish the previous span and start a new one
                    Self::compile_write_header(
                        new_column,
                        &mut header_cursor,
                        &mut cursor,
                        unfinished_header,
                        false,
                    );

                    // Prime new header data
                    // if end == start - 1, then length = (end - start + 1) = 0
                    // so this span has no top color run
                    unfinished_header = VxlCompiledSpanHeader {
                        len: UNKNOWN,
                        top_color_start: z as u8,
                        top_color_end: z as u8 - 1,
                        air_start: z as u8,
                    };

                    state = CompileState::Unexposed;
                }
                CompileState::FinishSlab => {
                    if slab.end as i32 >= MAXZDIM as i32 {
                        state = CompileState::Exit;
                        continue 'compile;
                    }

                    let last_slab = match slab_iter.next() {
                        Some(new_slab) => {
                            let last_slab = slab;
                            slab = new_slab;
                            last_slab
                        }
                        None => {
                            state = CompileState::Exit;
                            continue 'compile;
                        }
                    };

                    Self::compile_write_header(
                        new_column,
                        &mut header_cursor,
                        &mut cursor,
                        unfinished_header,
                        false,
                    );

                    unfinished_header = VxlCompiledSpanHeader {
                        len: UNKNOWN,
                        top_color_start: slab.start,
                        top_color_end: slab.end - 1,
                        air_start: last_slab.end,
                    };

                    // Start next slab
                    z = slab.start as i32;

                    state = CompileState::TopColorRun;
                }
                CompileState::Exit => {
                    Self::compile_write_header(
                        new_column,
                        &mut header_cursor,
                        &mut cursor,
                        unfinished_header,
                        true,
                    );

                    break 'compile;
                }
            }
        }

        cursor
    }

    fn compile_write_header(
        new_column: &mut [VxlWord],
        header_cursor: &mut usize,
        cursor: &mut usize,
        mut header: VxlCompiledSpanHeader,
        column_end: bool,
    ) {
        // Write to header position (which is before the colors we wrote)
        // HCCCC
        // |    ^
        let write: &mut VxlCompiledSpanHeader = bytemuck::cast_mut(&mut new_column[*header_cursor]);
        header.len = if column_end {
            0
        } else {
            (*cursor - *header_cursor) as u8
        };
        *write = header;
        // Set next header position
        *header_cursor = *cursor;
        // Set cursor position past it so colors start after this
        *cursor += 1;
        // HCCCCH
        //      |^
    }

    fn compile_write_color(
        new_column: &mut [VxlWord],
        cursor: &mut usize,
        color_run_cursor: &mut usize,
        color_runs: &ColorRunVec,
        z: i32,
    ) {
        let color = Self::compile_get_old_color(color_run_cursor, color_runs, z);
        let color = color.unwrap_or(VxlColor {
            // PLACEHOLDER - will call a function later
            b: 255,
            g: 0,
            r: 255,
            shade: 0x80,
        });

        let write: &mut VxlColor = bytemuck::cast_mut(&mut new_column[*cursor]);
        *write = color;
        *cursor += 1;
    }

    fn compile_needs_color(
        slab_end: i32,
        neighbor_scanners: &mut [Option<VxlSlabScanner<'_>>; 4],
        z: i32,
    ) -> bool {
        // Top isn't considered because the first voxel in the run will always need a color
        // and every voxel after that will always be covered on the top
        // It's functionally not a factor

        let bottom_exposed = if (z as usize) == (MAXZDIM - 1) {
            false
        } else {
            z == slab_end - 1
        };

        let side_exposed = neighbor_scanners
            .iter_mut()
            .any(|o| !o.as_mut().map(|n| n.is_solid(z)).unwrap_or({
                // Ace of Spades' version of VOXLAP treats the edges of the map as empty columns
                false
            }));

        bottom_exposed || side_exposed
    }

    fn compile_next_possible_surface_z(
        slab_end: i32,
        neighbor_scanners: &mut [Option<VxlSlabScanner<'_>>; 4],
        z: i32,
    ) -> i32 {
        let mut next = slab_end - 1;

        for neighbor in neighbor_scanners.iter_mut().flatten() {
            if let Some(boundary) = neighbor.next_boundary_from(z)
                && boundary < next
            {
                next = boundary;
            }
        }

        next
    }

    fn compile_get_old_color(
        cursor: &mut usize,
        color_runs: &ColorRunVec,
        z: i32,
    ) -> Option<VxlColor> {
        while *cursor < color_runs.len() && (color_runs[*cursor].end as i32) < z {
            *cursor += 1;
        }

        if *cursor == color_runs.len() {
            return None;
        }

        if color_runs[*cursor].start as i32 <= z && z <= color_runs[*cursor].end as i32 {
            Some(color_runs[*cursor].at_z(z as u8))
        } else {
            None
        }
    }

    fn compile_get_column_color_runs<'d>(
        column: &'d VxlDataSlice,
        color_runs: &mut ColorRunVec<'d>,
    ) {
        let mut cursor = 0;

        loop {
            let span = VxlCompiledSpan::new(&column[cursor..]);

            if let Some(top_colors) = span.top_colors {
                color_runs.push(top_colors);
            }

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
    top_colors: Option<VxlCompiledColorRun<'d>>,
    bottom_colors: Option<VxlCompiledColorRun<'d>>,
}

impl<'d> VxlCompiledSpan<'d> {
    const MIN_WORDS: usize = 2; // header + 1 color

    /// Assumes the header is at [0]. Use slices!
    fn new(data: &'d [VxlWord]) -> Self {
        let header: &VxlCompiledSpanHeader = bytemuck::cast_ref(&data[0]);
        const COLOR_DATA_START: usize = 1;

        let top_color_data_end = COLOR_DATA_START + header.top_color_len() as usize;

        let has_top_colors = header.top_color_len() != 0;
        let has_bottom_colors = !header.is_last_span() && header.bottom_color_len() != 0;

        let top_colors = match has_top_colors {
            true => Some(VxlCompiledColorRun {
                start: header.top_color_start,
                end: header.top_color_end,
                colors: bytemuck::cast_slice(&data[COLOR_DATA_START..top_color_data_end]),
            }),
            false => None,
        };

        let bottom_colors = match has_bottom_colors {
            true => {
                let bottom_color_len = header.bottom_color_len();

                // To find the bottom color start and end z coords we need to read the next header
                let next_header: &VxlCompiledSpanHeader =
                    bytemuck::cast_ref(&data[header.len as usize]);

                Some(VxlCompiledColorRun {
                    start: next_header.air_start - bottom_color_len,
                    end: next_header.air_start - 1,
                    colors: bytemuck::cast_slice(
                        &data[top_color_data_end..top_color_data_end + bottom_color_len as usize],
                    ),
                })
            }
            false => None,
        };

        Self {
            header,
            top_colors,
            bottom_colors,
        }
    }

    fn solid_start(&self) -> u8 {
        // If there's a top color run, this is the start of the solid region, plain and simple
        // If there's no top color run, this is still the start of the solid region, because of how
        // spans without top color runs are encoded. See recompile_column
        self.header.top_color_start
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

type ColorRunVec<'d> = SmallVec<[VxlCompiledColorRun<'d>; MAX_VERTICAL_STACK]>;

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
        if self.top_color_end < self.top_color_start {
            0
        } else {
            self.top_color_end - self.top_color_start + 1
        }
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
