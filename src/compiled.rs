use std::io;

use smallvec::SmallVec;

use crate::{
    MAX_VERTICAL_STACK, MAXZDIM, VSID, VxlColor, VxlColorSet, VxlState,
    arena::{VXL_WORD_SIZE, VxlArena, VxlArenaSpanRangePacked, VxlData},
    slab::{VxlSlab, VxlSlabColumn, VxlSlabScanner},
};

type VxlCompiledColumns = [VxlArenaSpanRangePacked; VSID * VSID];

pub struct VxlCompiledRLE {
    arena: VxlArena,
    columns: Box<VxlCompiledColumns>,
}

impl VxlCompiledRLE {
    // Initialize
    pub fn new_flat_at_z(z: i32, color_set: &VxlColorSet) -> Self {
        assert!((0..MAXZDIM as i32).contains(&z));

        let mut arena = VxlArena::new();
        let mut columns = unsafe { Box::<VxlCompiledColumns>::new_zeroed().assume_init() };

        for (i, column) in columns.iter_mut().enumerate() {
            let x = (i % VSID) as i32;
            let y = (i / VSID) as i32;

            let color = match color_set {
                VxlColorSet::ColorFunc(func) => func(x, y, z),
                VxlColorSet::Color(vxl_color) => *vxl_color,
            };

            let column_data: [VxlData; 2] = [
                VxlCompiledSpanHeader {
                    len: 0,
                    top_color_start: z as u8,
                    top_color_end: z as u8,
                    air_start: 0,
                }
                .into(),
                color.into(),
            ];

            *column = arena.alloc(&column_data).into();
        }

        Self { arena, columns }
    }

    pub fn new_from_data(data: &[u8]) -> Self {
        assert!(
            data.len() > VXL_WORD_SIZE * VSID * VSID * 2,
            "not enough data for a valid map"
        );

        let arena = VxlArena::new();
        let columns = unsafe { Box::<VxlCompiledColumns>::new_zeroed().assume_init() };
        let mut map = Self { arena, columns };

        map.clear_and_load_data(data);

        map
    }

    pub fn clear_and_load_data(&mut self, data: &[u8]) {
        self.arena.clear();

        // Copy data into the arena
        let range = self.arena.populate_raw(data);

        // Now we populate the columns
        // Get a reference to the column data
        let data = self.arena.get(range);

        let mut cursor = 0;

        // Walk through every column...
        for i in 0..VSID * VSID {
            let len = Self::get_column_len(&data[cursor..]);
            self.columns[i] = (cursor..cursor + len).into();
            cursor += len;
        }
    }

    pub fn arena(&self) -> &VxlArena {
        &self.arena
    }

    pub fn write_columns<W: io::Write>(&self, writer: &mut W) -> Result<(), io::Error> {
        for column in self.columns.iter() {
            let data = self.arena.get_bytes(column.unpack());
            writer.write_all(data)?;
        }

        Ok(())
    }

    pub fn write_column<W: io::Write>(
        &self,
        writer: &mut W,
        x: i32,
        y: i32,
    ) -> Result<(), io::Error> {
        let column_range = self.columns[Self::get_index(x, y)];
        let data = self.arena.get_bytes(column_range.unpack());
        writer.write_all(data)?;

        Ok(())
    }

    pub fn write_column_index<W: io::Write>(
        &self,
        writer: &mut W,
        i: usize,
    ) -> Result<(), io::Error> {
        let column_range = self.columns[i];
        let data = self.arena.get_bytes(column_range.unpack());
        writer.write_all(data)?;

        Ok(())
    }

    fn get_index(x: i32, y: i32) -> usize {
        assert!((0..VSID as i32).contains(&x));
        assert!((0..VSID as i32).contains(&y));

        y as usize * VSID + x as usize
    }

    fn column_data(&self, x: i32, y: i32) -> &[VxlData] {
        let column_range = self.columns[Self::get_index(x, y)];
        self.arena.get(column_range.unpack())
    }

    pub fn is_voxel_solid(&self, x: i32, y: i32, z: i32) -> bool {
        if !(0..VSID as i32).contains(&x) || !(0..VSID as i32).contains(&y) {
            return false;
        }

        let column = self.column_data(x, y);
        Self::is_voxel_solid_inner(column, z)
    }

    fn is_voxel_solid_inner(column: &[VxlData], z: i32) -> bool {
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

    /// range is [z_start, z_end] - inclusive
    pub fn any_voxel_solid(&self, x: i32, y: i32, z_start: i32, z_end: i32) -> bool {
        if !(0..VSID as i32).contains(&x) || !(0..VSID as i32).contains(&y) {
            return false;
        }

        let column = self.column_data(x, y);
        Self::any_voxel_solid_inner(column, z_start, z_end)
    }

    fn any_voxel_solid_inner(column: &[VxlData], z_start: i32, z_end: i32) -> bool {
        if z_end < 0 {
            return false;
        }

        if z_start >= MAXZDIM as i32 {
            return true;
        }

        let mut cursor = 0;

        loop {
            let span = VxlCompiledSpan::new(&column[cursor..]);

            if z_end < span.solid_start() as i32 {
                return false;
            }

            if span.header.is_last_span() {
                return true;
            }

            if z_start <= span.solid_end() as i32 {
                return true;
            }

            cursor += span.header.len as usize;
        }
    }

    /// range is [z_start, z_end] - inclusive
    pub fn any_voxel_empty(&self, x: i32, y: i32, z_start: i32, z_end: i32) -> bool {
        if !(0..VSID as i32).contains(&x) || !(0..VSID as i32).contains(&y) {
            return true;
        }

        let column = self.column_data(x, y);
        Self::any_voxel_empty_inner(column, z_start, z_end)
    }

    fn any_voxel_empty_inner(column: &[VxlData], z_start: i32, z_end: i32) -> bool {
        if z_end >= MAXZDIM as i32 {
            return true;
        }

        if z_start >= MAXZDIM as i32 {
            return false;
        }

        let mut cursor = 0;

        loop {
            let span = VxlCompiledSpan::new(&column[cursor..]);

            if z_start < span.solid_start() as i32 {
                return true;
            }

            // Start of the range is below the last air voxel, all solid past that point
            if span.header.is_last_span() {
                return false;
            }

            if z_end <= span.solid_end() as i32 {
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

    fn get_floor_z_inner(column: &[VxlData], z: i32) -> i32 {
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

    fn get_voxel_inner(column: &[VxlData], z: i32) -> VxlState {
        if z >= MAXZDIM as i32 {
            return VxlState::Unexposed;
        }

        let mut cursor = 0;

        loop {
            let span = VxlCompiledSpan::new(&column[cursor..]);

            if let Some(top_colors) = span.top_colors()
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

            if let Some(bottom_colors) = span.bottom_colors() {
                if z <= bottom_colors.end as i32 {
                    if z < bottom_colors.start as i32 {
                        return VxlState::Unexposed;
                    }

                    return VxlState::Color(bottom_colors.at_z(z as u8));
                }
            } else if z <= span.solid_end() as i32 {
                return VxlState::Unexposed;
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

    fn populate_slabs_inner(compiled_column: &[VxlData], slab_column: &mut VxlSlabColumn) {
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
        color_set: &VxlColorSet,
    ) {
        assert!(
            slab_column.len() != 0,
            "VxlCompiledRLE tried to compile empty slab column"
        );

        let last_slab_end = slab_column.slabs()[slab_column.len() - 1].end;
        assert!(
            last_slab_end as usize == MAXZDIM,
            "VxlCompiledRLE last slab wasn't at world bottom, {last_slab_end}",
        );

        let column_index = Self::get_index(x, y);
        let old_column_range = self.columns[column_index];

        // Allocate enough space on the stack for the worst case scenario for the RLE
        let mut new_column: [VxlData; MAXZDIM * 2 + 1] = [Default::default(); _];

        let new_column_len = {
            // We'll need the range later for realloc so this access is split
            let old_column = self.arena.get(old_column_range.unpack());

            Self::compile_column_inner(
                slab_column,
                slab_neighbors,
                &mut new_column,
                old_column,
                x,
                y,
                color_set,
            )
        };

        let new_column_range = self
            .arena
            .realloc(old_column_range.unpack(), &new_column[..new_column_len]);

        self.columns[column_index] = new_column_range.into();
    }

    fn compile_column_inner(
        slab_column: &VxlSlabColumn,
        slab_neighbors: [Option<&VxlSlabColumn>; 4],
        new_column: &mut [VxlData],
        old_column: &[VxlData],
        x: i32,
        y: i32,
        color_set: &VxlColorSet,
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
            FinishSpan,
            Exit,
        }

        let mut state = CompileState::TopColorRun;

        'compile: loop {
            match state {
                CompileState::TopColorRun => {
                    while Self::compile_needs_color(slab, &mut neighbor_scanners, z) {
                        Self::compile_write_color(
                            new_column,
                            &mut cursor,
                            &mut old_color_run_cursor,
                            &old_color_runs,
                            x,
                            y,
                            z,
                            color_set,
                        );

                        z += 1;

                        if z >= slab.end as i32 {
                            state = CompileState::FinishSpan;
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

                    if z >= MAXZDIM as i32 - 1 {
                        // We reached the bottom of the map and there were no more colors to write.
                        state = CompileState::Exit;
                        continue 'compile;
                    }

                    state = CompileState::BottomColorRun;
                }
                CompileState::BottomColorRun => {
                    while Self::compile_needs_color(slab, &mut neighbor_scanners, z) {
                        Self::compile_write_color(
                            new_column,
                            &mut cursor,
                            &mut old_color_run_cursor,
                            &old_color_runs,
                            x,
                            y,
                            z,
                            color_set,
                        );

                        z += 1;

                        if z >= slab.end as i32 {
                            state = CompileState::FinishSpan;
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
                CompileState::FinishSpan => {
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
        new_column: &mut [VxlData],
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

        // Set cursor position past it so colors start after this
        if !column_end {
            // Set next header position
            *header_cursor = *cursor;
            *cursor += 1;
            // HCCCCH
            //      |^
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn compile_write_color(
        new_column: &mut [VxlData],
        cursor: &mut usize,
        color_run_cursor: &mut usize,
        color_runs: &ColorRunVec,
        x: i32,
        y: i32,
        z: i32,
        color_set: &VxlColorSet,
    ) {
        let color =
            Self::compile_get_old_color(color_run_cursor, color_runs, z).unwrap_or_else(|| {
                match color_set {
                    VxlColorSet::ColorFunc(func) => func(x, y, z),
                    VxlColorSet::Color(vxl_color) => *vxl_color,
                }
            });

        let write: &mut VxlColor = bytemuck::cast_mut(&mut new_column[*cursor]);
        *write = color;
        *cursor += 1;
    }

    fn compile_needs_color(
        slab: &VxlSlab,
        neighbor_scanners: &mut [Option<VxlSlabScanner<'_>>; 4],
        z: i32,
    ) -> bool {
        let top_exposed = z == slab.start as i32;

        let bottom_exposed = if (z as usize) == (MAXZDIM - 1) {
            false
        } else {
            z == slab.end as i32 - 1
        };

        let side_exposed = neighbor_scanners.iter_mut().any(|o| {
            !o.as_mut().map(|n| n.is_solid(z)).unwrap_or({
                // Ace of Spades' version of VOXLAP treats the edges of the map as empty columns
                false
            })
        });

        top_exposed || bottom_exposed || side_exposed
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

    fn compile_get_column_color_runs<'d>(column: &'d [VxlData], color_runs: &mut ColorRunVec<'d>) {
        let mut cursor = 0;

        loop {
            let span = VxlCompiledSpan::new(&column[cursor..]);

            if let Some(top_colors) = span.top_colors() {
                color_runs.push(top_colors);
            }

            if span.header.is_last_span() {
                break;
            }

            if let Some(bottom_colors) = span.bottom_colors() {
                color_runs.push(bottom_colors);
            }

            cursor += span.header.len as usize;
        }
    }

    fn get_column_len(column: &[VxlData]) -> usize {
        let mut cursor = 0;

        loop {
            let header = VxlCompiledSpanHeader::ref_from(&column[cursor]);

            cursor += header.true_len();

            if header.is_last_span() {
                break;
            }
        }

        cursor
    }
}

#[derive(Debug)]
struct VxlCompiledSpan<'d> {
    data: &'d [VxlData],
    header: &'d VxlCompiledSpanHeader,
}

impl<'d> VxlCompiledSpan<'d> {
    const MIN_WORDS: usize = 2; // header + 1 color
    const COLOR_DATA_START: usize = 1;

    /// Assumes the header is at [0]. Use slices!
    fn new(data: &'d [VxlData]) -> Self {
        let header = VxlCompiledSpanHeader::ref_from(&data[0]);

        Self { data, header }
    }

    fn top_colors(&self) -> Option<VxlCompiledColorRun<'d>> {
        let has_top_colors = self.header.top_color_len() != 0;
        let top_color_data_end = Self::COLOR_DATA_START + self.header.top_color_len() as usize;

        match has_top_colors {
            true => Some(VxlCompiledColorRun {
                start: self.header.top_color_start,
                end: self.header.top_color_end,
                colors: bytemuck::cast_slice(
                    &self.data[Self::COLOR_DATA_START..top_color_data_end],
                ),
            }),
            false => None,
        }
    }

    fn bottom_colors(&self) -> Option<VxlCompiledColorRun<'d>> {
        let top_color_data_end = Self::COLOR_DATA_START + self.header.top_color_len() as usize;
        let has_bottom_colors = !self.header.is_last_span() && self.header.bottom_color_len() != 0;

        // To find the bottom color start and end z coords we need to read the next header
        let next_header: Option<&VxlCompiledSpanHeader> = (!self.header.is_last_span())
            .then(|| VxlCompiledSpanHeader::ref_from(&self.data[self.header.len as usize]));

        match has_bottom_colors {
            true => {
                let bottom_color_len = self.header.bottom_color_len();

                let next_header = next_header.unwrap();

                Some(VxlCompiledColorRun {
                    start: next_header.air_start - bottom_color_len,
                    end: next_header.air_start - 1,
                    colors: bytemuck::cast_slice(
                        &self.data
                            [top_color_data_end..top_color_data_end + bottom_color_len as usize],
                    ),
                })
            }
            false => None,
        }
    }

    fn solid_start(&self) -> u8 {
        // If there's a top color run, this is the start of the solid region, plain and simple
        // If there's no top color run, this is still the start of the solid region, because of how
        // spans without top color runs are encoded. See recompile_column
        self.header.top_color_start
    }

    fn solid_end(&self) -> u8 {
        let next_header: Option<&VxlCompiledSpanHeader> = (!self.header.is_last_span())
            .then(|| VxlCompiledSpanHeader::ref_from(&self.data[self.header.len as usize]));

        next_header
            .map(|header| header.air_start - 1)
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
        assert!(std::mem::size_of::<Self>() == std::mem::size_of::<VxlData>());
        assert!(std::mem::align_of::<Self>() <= std::mem::align_of::<VxlData>());
    };

    fn ref_from(data: &VxlData) -> &Self {
        bytemuck::cast_ref(data)
    }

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

    fn true_len(&self) -> usize {
        if self.is_last_span() {
            let top_color_len = self.top_color_len();
            assert_ne!(top_color_len, 0, "something went really bad");
            (top_color_len + 1) as usize
        } else {
            self.len as usize
        }
    }
}

unsafe impl bytemuck::Pod for VxlCompiledSpanHeader {}

unsafe impl bytemuck::Zeroable for VxlCompiledSpanHeader {
    fn zeroed() -> Self {
        unsafe { core::mem::zeroed() }
    }
}

impl From<VxlCompiledSpanHeader> for VxlData {
    fn from(value: VxlCompiledSpanHeader) -> Self {
        bytemuck::cast(value)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::slab::VxlSlabColumnPriority;

    fn header_at(column: &[VxlData], i: usize) -> VxlCompiledSpanHeader {
        bytemuck::cast(column[i])
    }

    fn test_column() -> Vec<VxlData> {
        vec![
            // Air: 0..3, top colors: 3..=4, solid: 5..=7, bottom colors: 8..=10
            VxlCompiledSpanHeader {
                len: 6,
                top_color_start: 3,
                top_color_end: 4,
                air_start: 0,
            }
            .into(),
            VxlColor::new(3, 30, 0, 0x80).into(),
            VxlColor::new(4, 40, 0, 0x80).into(),
            VxlColor::new(8, 80, 0, 0x80).into(),
            VxlColor::new(9, 90, 0, 0x80).into(),
            VxlColor::new(10, 100, 0, 0x80).into(),
            // Air: 11..15, top color: 16, solid: 17..=18, no bottom colors
            VxlCompiledSpanHeader {
                len: 2,
                top_color_start: 16,
                top_color_end: 16,
                air_start: 11,
            }
            .into(),
            VxlColor::new(16, 160, 0, 0x80).into(),
            // No air, no top colors, solid: 19..=23, bottom colors: 24..=26
            VxlCompiledSpanHeader {
                len: 4,
                top_color_start: 19,
                top_color_end: 18,
                air_start: 19,
            }
            .into(),
            VxlColor::new(24, 240, 0, 0x80).into(),
            VxlColor::new(25, 250, 0, 0x80).into(),
            VxlColor::new(26, 255, 0, 0x80).into(),
            // Air: 27..31, top colors: 32..=33, unexposed solid: 34..=63
            VxlCompiledSpanHeader {
                len: 0,
                top_color_start: 32,
                top_color_end: 33,
                air_start: 27,
            }
            .into(),
            VxlColor::new(32, 250, 0, 0x80).into(),
            VxlColor::new(33, 255, 0, 0x80).into(),
        ]
    }

    fn all_empty_neighbors() -> [Option<&'static VxlSlabColumn>; 4] {
        [None, None, None, None]
    }

    fn full_neighbor() -> VxlSlabColumn {
        VxlSlabColumn::new(
            VxlSlabColumnPriority::Support,
            &[VxlSlab { start: 8, end: 64 }],
        )
    }

    fn gapped_neighbor() -> VxlSlabColumn {
        VxlSlabColumn::new(
            VxlSlabColumnPriority::Support,
            &[
                VxlSlab { start: 9, end: 13 },
                VxlSlab { start: 16, end: 64 },
            ],
        )
    }

    #[test]
    fn span_header_interprets_top_and_bottom_color_runs() {
        let column = test_column();
        let span = VxlCompiledSpan::new(&column);

        assert_eq!(span.solid_start(), 3);
        assert_eq!(span.solid_end(), 10);

        let top_colors = span.top_colors().unwrap();
        assert_eq!(top_colors.start, 3);
        assert_eq!(top_colors.end, 4);
        assert_eq!(top_colors.at_z(3), VxlColor::new(3, 30, 0, 0x80));
        assert_eq!(top_colors.at_z(4), VxlColor::new(4, 40, 0, 0x80));

        let bottom_colors = span.bottom_colors().unwrap();
        assert_eq!(bottom_colors.start, 8);
        assert_eq!(bottom_colors.end, 10);
        assert_eq!(bottom_colors.at_z(8), VxlColor::new(8, 80, 0, 0x80));
        assert_eq!(bottom_colors.at_z(10), VxlColor::new(10, 100, 0, 0x80));
    }

    #[test]
    fn voxel_state_inner_distinguishes_air_surface_and_unexposed() {
        let column = test_column();

        assert!(matches!(
            VxlCompiledRLE::get_voxel_inner(&column, 2),
            VxlState::Air
        ));
        assert!(matches!(
            VxlCompiledRLE::get_voxel_inner(&column, 5),
            VxlState::Unexposed
        ));
        assert!(matches!(
            VxlCompiledRLE::get_voxel_inner(&column, 12),
            VxlState::Air
        ));
        assert!(matches!(
            VxlCompiledRLE::get_voxel_inner(&column, 18),
            VxlState::Unexposed
        ));
        assert!(matches!(
            VxlCompiledRLE::get_voxel_inner(&column, 22),
            VxlState::Unexposed
        ));

        assert_eq!(
            VxlCompiledRLE::get_voxel_inner(&column, 8),
            VxlState::Color(VxlColor::new(8, 80, 0, 0x80))
        );
        assert_eq!(
            VxlCompiledRLE::get_voxel_inner(&column, 24),
            VxlState::Color(VxlColor::new(24, 240, 0, 0x80))
        );
    }

    #[test]
    fn solidity_queries_inner_use_inclusive_z_ranges() {
        let column = test_column();

        assert!(!VxlCompiledRLE::is_voxel_solid_inner(&column, 2));
        assert!(VxlCompiledRLE::is_voxel_solid_inner(&column, 3));
        assert!(VxlCompiledRLE::is_voxel_solid_inner(&column, 10));
        assert!(!VxlCompiledRLE::is_voxel_solid_inner(&column, 11));
        assert!(VxlCompiledRLE::is_voxel_solid_inner(&column, 16));
        assert!(VxlCompiledRLE::is_voxel_solid_inner(&column, 19));
        assert!(!VxlCompiledRLE::is_voxel_solid_inner(&column, 27));
        assert!(VxlCompiledRLE::is_voxel_solid_inner(&column, 25));

        assert!(!VxlCompiledRLE::any_voxel_solid_inner(&column, 0, 2));
        assert!(VxlCompiledRLE::any_voxel_solid_inner(&column, 2, 3));
        assert!(VxlCompiledRLE::any_voxel_solid_inner(&column, 10, 11));
        assert!(!VxlCompiledRLE::any_voxel_solid_inner(&column, 11, 13));
        assert!(VxlCompiledRLE::any_voxel_solid_inner(&column, 21, 22));

        assert!(VxlCompiledRLE::any_voxel_empty_inner(&column, 0, 2));
        assert!(VxlCompiledRLE::any_voxel_empty_inner(&column, 10, 11));
        assert!(!VxlCompiledRLE::any_voxel_empty_inner(&column, 3, 10));
        assert!(!VxlCompiledRLE::any_voxel_empty_inner(&column, 16, 18));
        assert!(!VxlCompiledRLE::any_voxel_empty_inner(&column, 22, 26));
        assert!(!VxlCompiledRLE::any_voxel_empty_inner(&column, 32, 63));
    }

    #[test]
    fn populate_slabs_inner_recovers_solid_ranges() {
        let column = test_column();
        let mut slabs = VxlSlabColumn::empty(VxlSlabColumnPriority::Support);

        VxlCompiledRLE::populate_slabs_inner(&column, &mut slabs);

        assert_eq!(slabs.len(), 3);
        assert_eq!(slabs.slabs()[0].start, 3);
        assert_eq!(slabs.slabs()[0].end, 11);
        assert_eq!(slabs.slabs()[1].start, 16);
        assert_eq!(slabs.slabs()[1].end, 27);
        assert_eq!(slabs.slabs()[2].start, 32);
        assert_eq!(slabs.slabs()[2].end, 64);
    }

    #[test]
    fn get_floor_z_inner_returns_first_solid_at_or_below_z() {
        let column = test_column();

        assert_eq!(VxlCompiledRLE::get_floor_z_inner(&column, 0), 3);
        assert_eq!(VxlCompiledRLE::get_floor_z_inner(&column, 3), 3);
        assert_eq!(VxlCompiledRLE::get_floor_z_inner(&column, 11), 16);
        assert_eq!(VxlCompiledRLE::get_floor_z_inner(&column, 19), 19);
        assert_eq!(VxlCompiledRLE::get_floor_z_inner(&column, 27), 32);
        assert_eq!(VxlCompiledRLE::get_floor_z_inner(&column, 32), 32);
        assert_eq!(VxlCompiledRLE::get_floor_z_inner(&column, 64), 64);
    }

    #[test]
    fn compile_get_column_color_runs_collects_runs_in_z_order() {
        let column = test_column();
        let mut runs = ColorRunVec::new();

        VxlCompiledRLE::compile_get_column_color_runs(&column, &mut runs);

        assert_eq!(runs.len(), 5);
        assert_eq!((runs[0].start, runs[0].end), (3, 4));
        assert_eq!((runs[1].start, runs[1].end), (8, 10));
        assert_eq!((runs[2].start, runs[2].end), (16, 16));
        assert_eq!((runs[3].start, runs[3].end), (24, 26));
        assert_eq!((runs[4].start, runs[4].end), (32, 33));
    }

    #[test]
    fn varied_column_handles_zero_bottom_color_run() {
        let column = test_column();
        let first = VxlCompiledSpan::new(&column);
        let second = VxlCompiledSpan::new(&column[first.header.len as usize..]);
        let third =
            VxlCompiledSpan::new(&column[first.header.len as usize + second.header.len as usize..]);

        assert_eq!(first.solid_start(), 3);
        assert_eq!(first.solid_end(), 10);
        assert_eq!(second.solid_start(), 16);
        assert_eq!(second.solid_end(), 18);
        assert!(second.bottom_colors().is_none());
        assert_eq!(third.solid_start(), 19);
        assert_eq!(third.solid_end(), 26);
        assert!(third.top_colors().is_none());
        assert_eq!(third.bottom_colors().unwrap().start, 24);
        assert_eq!(third.bottom_colors().unwrap().end, 26);

        assert!(matches!(
            VxlCompiledRLE::get_voxel_inner(&column, 15),
            VxlState::Air
        ));
        assert_eq!(
            VxlCompiledRLE::get_voxel_inner(&column, 16),
            VxlState::Color(VxlColor::new(16, 160, 0, 0x80))
        );
        assert!(matches!(
            VxlCompiledRLE::get_voxel_inner(&column, 18),
            VxlState::Unexposed
        ));
        assert!(matches!(
            VxlCompiledRLE::get_voxel_inner(&column, 19),
            VxlState::Unexposed
        ));
        assert_eq!(
            VxlCompiledRLE::get_voxel_inner(&column, 24),
            VxlState::Color(VxlColor::new(24, 240, 0, 0x80))
        );

        let mut runs = ColorRunVec::new();
        VxlCompiledRLE::compile_get_column_color_runs(&column, &mut runs);

        assert_eq!(runs.len(), 5);
        assert_eq!((runs[0].start, runs[0].end), (3, 4));
        assert_eq!((runs[1].start, runs[1].end), (8, 10));
        assert_eq!((runs[2].start, runs[2].end), (16, 16));
        assert_eq!((runs[3].start, runs[3].end), (24, 26));
        assert_eq!((runs[4].start, runs[4].end), (32, 33));
    }

    #[test]
    fn compile_column_inner_uses_old_colors_for_matching_surface_z() {
        let old_column = test_column();
        let new_slabs = VxlSlabColumn::new(
            VxlSlabColumnPriority::Support,
            &[VxlSlab { start: 8, end: 64 }],
        );
        let mut new_column = vec![0; MAX_VERTICAL_STACK * VxlCompiledSpan::MIN_WORDS + 1];

        let color_set = VxlColorSet::Color(VxlColor::new(1, 2, 3, 4));

        let len = VxlCompiledRLE::compile_column_inner(
            &new_slabs,
            all_empty_neighbors(),
            &mut new_column,
            &old_column,
            0,
            0,
            &color_set,
        );

        let new_column = &new_column[..len];
        let header = header_at(new_column, 0);
        assert!(header.is_last_span());
        assert_eq!(header.top_color_start, 8);
        assert_eq!(header.top_color_end, 63);
        assert_eq!(header.air_start, 0);

        let span = VxlCompiledSpan::new(new_column);
        let colors = span.top_colors().unwrap();
        assert_eq!(colors.at_z(8), VxlColor::new(8, 80, 0, 0x80));
        assert_eq!(colors.at_z(10), VxlColor::new(10, 100, 0, 0x80));
        assert_eq!(colors.at_z(12), VxlColor::new(1, 2, 3, 4));
        assert_eq!(colors.at_z(16), VxlColor::new(16, 160, 0, 0x80));
        assert_eq!(colors.at_z(13), VxlColor::new(1, 2, 3, 4));
    }

    #[test]
    fn compile_column_inner_splits_around_air_gap_after_modification() {
        let old_column = test_column();
        let new_slabs = VxlSlabColumn::new(
            VxlSlabColumnPriority::Support,
            &[
                VxlSlab { start: 10, end: 13 },
                VxlSlab { start: 20, end: 64 },
            ],
        );
        let mut new_column = vec![0; MAX_VERTICAL_STACK * VxlCompiledSpan::MIN_WORDS + 1];

        let color_set = VxlColorSet::Color(VxlColor::new(1, 2, 3, 4));

        let len = VxlCompiledRLE::compile_column_inner(
            &new_slabs,
            all_empty_neighbors(),
            &mut new_column,
            &old_column,
            0,
            0,
            &color_set,
        );

        let new_column = &new_column[..len];
        let first = header_at(new_column, 0);
        let second = header_at(new_column, first.len as usize);

        assert_eq!(first.len, 4);
        assert_eq!(first.top_color_start, 10);
        assert_eq!(first.top_color_end, 12);
        assert_eq!(first.air_start, 0);

        assert!(second.is_last_span());
        assert_eq!(second.top_color_start, 20);
        assert_eq!(second.top_color_end, 63);
        assert_eq!(second.air_start, 13);

        assert!(matches!(
            VxlCompiledRLE::get_voxel_inner(new_column, 19),
            VxlState::Air
        ));
        match VxlCompiledRLE::get_voxel_inner(new_column, 10) {
            VxlState::Color(actual) => assert_eq!(actual, VxlColor::new(10, 100, 0, 0x80)),
            _ => panic!("expected old color to be preserved at z=10"),
        }
    }

    #[test]
    fn compile_column_inner_uses_neighbor_solidity_to_limit_surface_colors() {
        let old_column = test_column();
        let new_slabs = VxlSlabColumn::new(
            VxlSlabColumnPriority::Support,
            &[VxlSlab { start: 8, end: 64 }],
        );
        let full_north = full_neighbor();
        let full_south = full_neighbor();
        let full_east = full_neighbor();
        let gapped_west = gapped_neighbor();
        let neighbors = [
            Some(&full_north),
            Some(&full_south),
            Some(&gapped_west),
            Some(&full_east),
        ];
        let mut new_column = vec![0; MAX_VERTICAL_STACK * VxlCompiledSpan::MIN_WORDS + 1];

        let color_set = VxlColorSet::Color(VxlColor::new(1, 2, 3, 4));

        let len = VxlCompiledRLE::compile_column_inner(
            &new_slabs,
            neighbors,
            &mut new_column,
            &old_column,
            0,
            0,
            &color_set,
        );

        let new_column = &new_column[..len];
        let first = header_at(new_column, 0);
        let second = header_at(new_column, first.len as usize);

        assert_eq!(first.len, 5);
        assert_eq!(first.top_color_start, 8);
        assert_eq!(first.top_color_end, 8);
        assert_eq!(first.air_start, 0);

        let first_span = VxlCompiledSpan::new(new_column);
        let top_colors = first_span.top_colors().unwrap();
        let bottom_colors = first_span.bottom_colors().unwrap();
        assert_eq!(top_colors.at_z(8), VxlColor::new(8, 80, 0, 0x80));
        assert_eq!((bottom_colors.start, bottom_colors.end), (13, 15));
        assert_eq!(bottom_colors.at_z(13), VxlColor::new(1, 2, 3, 4));
        assert_eq!(bottom_colors.at_z(15), VxlColor::new(1, 2, 3, 4));

        assert!(second.is_last_span());
        assert_eq!(second.top_color_start, 16);
        assert_eq!(second.top_color_end, 15);
        assert_eq!(second.air_start, 16);

        assert!(matches!(
            VxlCompiledRLE::get_voxel_inner(new_column, 12),
            VxlState::Unexposed
        ));
        assert_eq!(
            VxlCompiledRLE::get_voxel_inner(new_column, 14),
            VxlState::Color(VxlColor::new(1, 2, 3, 4))
        );
        assert!(matches!(
            VxlCompiledRLE::get_voxel_inner(new_column, 16),
            VxlState::Unexposed
        ));
    }
}
