use std::ops::Range;

use crate::{MAX_VERTICAL_STACK, MAXZDIM, VSID, compiled::VxlCompiledRLE};

pub type VxlSlabNeighbors<'c> = [(i32, i32, Option<&'c VxlSlabColumn>); 4];

/// Rolling cache of edited voxel columns
///
/// Only solidity information is stored, and colors are copied back from
/// the original compiled span, so this is pretty cheap
pub struct VxlSlabCache {
    columns: Box<[Option<VxlSlabColumn>; Self::COLUMN_COUNT]>,
}

impl VxlSlabCache {
    const WIDTH: usize = 3;
    const COLUMN_COUNT: usize = VSID * Self::WIDTH;

    pub fn new() -> Self {
        let columns = boxarray::boxarray(None);

        Self { columns }
    }

    pub fn start_edits<'c>(
        &'c mut self,
        compiled: &'c mut VxlCompiledRLE,
        mut x_range: Range<i32>,
        mut y_range: Range<i32>,
    ) -> VxlSlabCacheCtx<'c> {
        x_range.start = x_range.start.max(0);
        x_range.end = x_range.end.min(VSID as i32);
        y_range.start = y_range.start.max(0);
        y_range.end = y_range.end.min(VSID as i32);

        let mut ctx = VxlSlabCacheCtx {
            columns: self.columns.as_mut_slice(),
            compiled,
            x_range,
            current_y: y_range.start,
            y_range_end: y_range.end,
        };

        ctx.init();

        ctx
    }
}

pub(crate) struct VxlSlabCacheCtx<'c> {
    columns: &'c mut [Option<VxlSlabColumn>],
    compiled: &'c mut VxlCompiledRLE,

    x_range: Range<i32>,

    current_y: i32,
    y_range_end: i32,
}

impl<'c> VxlSlabCacheCtx<'c> {
    fn get_index(base_y: i32, x: i32, y: i32) -> Option<usize> {
        // ex: base = 16
        //     y = 15 -> i = 0
        //     y = 16 -> i = 1
        //     y = 17 -> i = 2

        if x < 0 || y < 0 || x as usize >= VSID || y as usize >= VSID {
            return None;
        }

        let y_offset = y - base_y;
        let y_wrapped = (y_offset + 1) as usize % VxlSlabCache::WIDTH;
        Some(x as usize * VxlSlabCache::WIDTH + y_wrapped)
    }

    fn init(&mut self) {
        for i in (self.x_range.start as usize * VxlSlabCache::WIDTH)
            ..(self.x_range.end as usize * VxlSlabCache::WIDTH)
        {
            self.columns[i] = None;
        }
    }

    fn reset_stale_row(&mut self) {
        if self.current_y < 2 {
            return;
        }

        for x in self.x_range.clone() {
            if let Some(i) = Self::get_index(self.current_y, x, self.current_y - 1) {
                self.columns[i] = None;
            }
        }
    }

    fn populate_column(&mut self, x: i32, y: i32, mark_dirty: bool) {
        if let Some(i) = Self::get_index(self.current_y, x, y) {
            // Valid index

            if self.columns[i].is_none() {
                // Unloaded, load it

                // Init in-place
                self.columns[i] = Some(VxlSlabColumn::new());
                let column = self.columns[i].as_mut().unwrap();

                self.compiled.populate_slabs(x, self.current_y, column);

                if mark_dirty {
                    column.mark_dirty();
                }
            }
        }
    }

    fn flush_current_row(&mut self) {
        for x in self.x_range.clone() {
            let i = Self::get_index(self.current_y, x, self.current_y)
                .expect("VxlSlabCacheCtx current row flush OOB");

            let dirty = self.columns[i]
                .as_ref()
                .map(VxlSlabColumn::dirty)
                .unwrap_or(false);

            if !dirty {
                continue;
            }

            // We're going to compile this column, make sure its neighbors are loaded

            #[rustfmt::skip]
            const OFFSETS: [(i32, i32); 4] = [
                         (-1, 0),
                (0, -1),          (0, 1),
                         ( 1, 0)
            ];

            for (x_offset, y_offset) in OFFSETS {
                let x = x + x_offset;
                let y = self.current_y + y_offset;

                // DON'T mark these dirty - we don't want a cascade
                self.populate_column(x, y, false);
            }

            // Edits are done, gather columns

            let column = self.columns[i]
                .as_ref()
                .expect("VxlSlabCacheCtx flush dirty column disappeared");

            let neighbors = OFFSETS.map(|(x_offset, y_offset)| {
                let x = x + x_offset;
                let y = self.current_y + y_offset;

                let neighbor = Self::get_index(self.current_y, x, y).map(|ni| {
                    self.columns[ni]
                        .as_ref()
                        .expect("VxlSlabCacheCtx flush in-bounds neighbor unloaded")
                });

                (x_offset, y_offset, neighbor)
            });

            // Do it

            self.compiled
                .compile_column(x, self.current_y, column, neighbors);
        }
    }

    pub fn prepare_column_for_edit(&mut self, x: i32, y: i32) {
        // Lazily cache the current column and its neighbors

        #[rustfmt::skip]
        // Sorted by X for best ordering
        const OFFSETS: [(i32, i32); 5] = [
                     (-1, 0),
            (0, -1), ( 0, 0), (0, 1),
                     ( 1, 0)
        ];

        for (offset_x, offset_y) in OFFSETS {
            let x = x + offset_x;
            let y = y + offset_y;

            // Neighbors of edited columns get marked dirty too
            self.populate_column(x, y, true);
        }
    }

    pub fn advance_row(&mut self) {
        debug_assert!(
            self.current_y < self.y_range_end,
            "VxlSlabCacheCtx tried to advance past end row"
        );

        // Compile
        self.flush_current_row();

        // Clear stale data, now that we're done with it
        self.reset_stale_row();

        // Advance
        self.current_y += 1;
    }

    // Still an option because x might be OOB
    pub fn edit_column(&mut self, x: i32) -> Option<&mut VxlSlabColumn> {
        // Get i here for an early return
        let i = Self::get_index(self.current_y, x, self.current_y)?;

        self.prepare_column_for_edit(x, self.current_y);

        self.columns[i].as_mut()
    }

    pub fn finish(self) {}
}

#[derive(Clone)]
/// A sorted stack of non-overlapping, non-touching slabs,
/// representing solidity information for a column of the vxl map
pub(crate) struct VxlSlabColumn {
    len: usize,
    dirty: bool,
    slabs: [VxlSlab; MAX_VERTICAL_STACK],
}

impl VxlSlabColumn {
    pub const TEST: usize = std::mem::size_of::<Option<VxlSlabColumn>>();

    pub const FULL: VxlSlabColumn = {
        const FULL_SLAB: VxlSlab = VxlSlab {
            start: 0,
            end: MAXZDIM as u8,
        };
        let slabs = [FULL_SLAB; _];

        VxlSlabColumn {
            len: 1,
            dirty: false,
            slabs,
        }
    };

    fn new() -> VxlSlabColumn {
        VxlSlabColumn {
            len: 0,
            dirty: false,
            slabs: [Default::default(); _],
        }
    }

    fn reset(&mut self) {
        self.len = 0;
        self.dirty = false;
    }

    fn len(&self) -> usize {
        self.len
    }

    fn dirty(&self) -> bool {
        self.dirty
    }

    fn mark_dirty(&mut self) {
        self.dirty = true;
    }

    /// For use from VxlCompiledRLE, for quickly generating slabs from compiled RLE columns.
    pub fn append_raw(&mut self, slab: VxlSlab) {
        if slab.start >= slab.end {
            return;
        }

        debug_assert!(
            self.len < self.slabs.len(),
            "VxlSlabColumn overflow in append_raw"
        );

        self.slabs[self.len] = slab;
        self.len += 1;
    }

    pub fn insert(&mut self, mut slab: VxlSlab) {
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

    pub fn remove(&mut self, slab: VxlSlab) {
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
pub(crate) struct VxlSlab {
    pub start: u8,
    pub end: u8, // half-open
}
