use crate::{
    MAX_VERTICAL_STACK, MAXZDIM, VSID, VxlColorSet, VxlDirection, compiled::VxlCompiledRLE,
};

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

    pub fn start_edits<'c, T: VxlRLETarget>(
        &'c mut self,
        compiled: &'c mut T,
        mut x_start: i32,
        mut x_end: i32,
        mut y_start: i32,
        mut y_end: i32,
        color_set: &'c VxlColorSet,
    ) -> VxlSlabCacheCtx<'c, T> {
        x_start = x_start.max(0);
        x_end = x_end.min(VSID as i32 - 1);
        y_start = y_start.max(0);
        y_end = y_end.min(VSID as i32 - 1);

        let flush_x_start = i32::max(0, x_start - 1);
        let flush_x_end = i32::min(VSID as i32 - 1, x_end + 1);

        let support_x_start = i32::max(0, flush_x_start - 1);
        let support_x_end = i32::min(VSID as i32 - 1, flush_x_end + 1);

        let mut ctx = VxlSlabCacheCtx {
            columns: self.columns.as_mut_slice(),
            compiled,
            color_set,
            base_slot: 0,
            edit_x_start: x_start,
            edit_x_end: x_end,
            flush_x_start,
            flush_x_end,
            support_x_start,
            support_x_end,
            y_end,
            current_y: y_start,
        };

        ctx.init();

        ctx
    }
}

pub(crate) trait VxlRLETarget {
    fn populate_slabs(&self, x: i32, y: i32, slab_column: &mut VxlSlabColumn);
    fn recompile_column(
        &mut self,
        x: i32,
        y: i32,
        slab_column: &VxlSlabColumn,
        slab_neighbors: [Option<&VxlSlabColumn>; 4],
        color_set: &VxlColorSet,
    );
}

impl VxlRLETarget for VxlCompiledRLE {
    fn populate_slabs(&self, x: i32, y: i32, slab_column: &mut VxlSlabColumn) {
        self.populate_slabs(x, y, slab_column);
    }

    fn recompile_column(
        &mut self,
        x: i32,
        y: i32,
        slab_column: &VxlSlabColumn,
        slab_neighbors: [Option<&VxlSlabColumn>; 4],
        color_set: &VxlColorSet,
    ) {
        self.recompile_column(x, y, slab_column, slab_neighbors, color_set);
    }
}

/// Example usage:
///
/// ```rust,ignore
/// let x_start = 0;
/// let x_end = 32;
/// let y_start = 0;
/// let y_end = 32;
///
/// let mut ctx = self.slab_cache.start_edits(&mut self.compiled, x_start, x_end, y_start, y_end);
///
/// for y in y_start..=y_end {
///     for x in x_start..=x_end {
///         if let Some(column) = ctx.edit_column(x) {
///             column.insert(VxlSlab {
///                 start: 0,
///                 end: 32,
///             });
///         }
///     }
///
///     ctx.advance_and_flush();
/// }
///
/// ctx.finish();
/// ```
pub(crate) struct VxlSlabCacheCtx<'c, T: VxlRLETarget> {
    columns: &'c mut [Option<VxlSlabColumn>],
    compiled: &'c mut T,
    color_set: &'c VxlColorSet,

    base_slot: usize,

    edit_x_start: i32,
    edit_x_end: i32,
    flush_x_start: i32,
    flush_x_end: i32,
    support_x_start: i32,
    support_x_end: i32,
    y_end: i32,

    current_y: i32,
}

impl<'c, T: VxlRLETarget> VxlSlabCacheCtx<'c, T> {
    const STALE_ROW: usize = 0;
    const FLUSH_ROW: usize = 1;
    const EDIT_ROW: usize = 2;

    fn get_slot(base_slot: usize, slot: usize) -> usize {
        assert!((0..3).contains(&slot));

        (base_slot + slot) % 3
    }

    fn get_index_slot(base_slot: usize, x: i32, slot: usize) -> Option<usize> {
        if !(0..VSID as i32).contains(&x) {
            return None;
        }

        Some(x as usize * VxlSlabCache::WIDTH + Self::get_slot(base_slot, slot))
    }

    fn get_stale_y(base_y: i32) -> i32 {
        base_y - 2
    }

    fn get_flush_y(base_y: i32) -> i32 {
        base_y - 1
    }

    fn get_edit_y(base_y: i32) -> i32 {
        base_y
    }

    fn get_index_y(base_slot: usize, base_y: i32, x: i32, y: i32) -> Option<usize> {
        if !(0..VSID as i32).contains(&y) {
            return None;
        }

        let y_offset = y - base_y;

        if !(-2..=0).contains(&y_offset) {
            return None;
        }

        let slot = (y_offset + 2) as usize;

        Self::get_index_slot(base_slot, x, slot)
    }

    fn init(&mut self) {
        for i in (self.support_x_start as usize * VxlSlabCache::WIDTH)
            ..(self.support_x_end as usize * VxlSlabCache::WIDTH)
        {
            self.columns[i] = None;
        }
    }

    fn reset_stale_row(&mut self) {
        for x in self.support_x_start..=self.support_x_end {
            if let Some(i) = Self::get_index_slot(self.base_slot, x, Self::STALE_ROW) {
                self.columns[i] = None;
            }
        }
    }

    fn cache_column(&mut self, x: i32, y: i32, priority: VxlSlabColumnPriority) {
        if let Some(i) = Self::get_index_y(self.base_slot, self.current_y, x, y) {
            // Valid index

            if let Some(existing_column) = self.columns[i].as_mut() {
                if priority > existing_column.priority() {
                    // Column type is of higher priority (e.g. user edit is higher priority than support)
                    existing_column.set_priority(priority);
                }
            } else {
                // Unloaded, load it

                // Init in-place
                self.columns[i] = Some(VxlSlabColumn::empty(priority));
                let column = self.columns[i].as_mut().unwrap();

                self.compiled.populate_slabs(x, y, column);
            }
        }
    }

    fn cache_neighbors(&mut self, x: i32, y: i32) {
        let Some(i) = Self::get_index_y(self.base_slot, self.current_y, x, y) else {
            return;
        };

        let column = self.columns[i]
            .as_ref()
            .expect("VxlSlabCacheCtx prepare_neighbors has no center");

        let neighbor_priority = column.priority().decrease();

        for dir in VxlDirection::ARRAY {
            let (x_offset, y_offset) = dir.into();
            let x = x + x_offset;
            let y = y + y_offset;

            self.cache_column(x, y, neighbor_priority);
        }
    }

    fn flush(&mut self) {
        let flush_y = Self::get_flush_y(self.current_y);

        if !(0..VSID as i32).contains(&flush_y) {
            return;
        }

        for flush_x in self.flush_x_start..=self.flush_x_end {
            let i = Self::get_index_y(self.base_slot, self.current_y, flush_x, flush_y)
                .unwrap_or_else(|| panic!("VxlSlabCacheCtx current row flush OOB, flush_x {flush_x} flush_x_start {} flush_x_end {} flush_y {flush_y} current_y {}", self.flush_x_start, self.flush_x_end, self.current_y));

            let should_flush = self.columns[i]
                .as_ref()
                .map(|c| c.priority() > VxlSlabColumnPriority::Support)
                .unwrap_or(false);

            if !should_flush {
                continue;
            }

            // We're going to recompile this column, make sure its neighbors are loaded

            self.cache_neighbors(flush_x, flush_y);

            // Gather columns

            let column = self.columns[i]
                .as_ref()
                .expect("VxlSlabCacheCtx flush dirty column disappeared");

            let neighbors = VxlDirection::ARRAY.map(|dir| {
                let (x_offset, y_offset) = dir.into();
                let neighbor_x = flush_x + x_offset;
                let neighbor_y = flush_y + y_offset;

                Self::get_index_y(self.base_slot, self.current_y, neighbor_x, neighbor_y).map(
                    |ni| {
                        self.columns[ni]
                            .as_ref()
                            .expect("VxlSlabCacheCtx flush in-bounds neighbor unloaded")
                    },
                )
            });

            // Do it

            self.compiled
                .recompile_column(flush_x, flush_y, column, neighbors, self.color_set);

            // I don't think this is even necessary, rows only get flushed once and then the cache advances
            // But just to be sure...
            let column = self.columns[i]
                .as_mut()
                .expect("VxlSlabCacheCtx flush compiled column disappeared");
            column.set_priority(VxlSlabColumnPriority::Support);
        }
    }

    pub fn edit_column(&mut self, x: i32) -> Option<&mut VxlSlabColumn> {
        if !(self.edit_x_start..=self.edit_x_end).contains(&x) {
            return None;
        }

        // Get i here for an early return
        let i = Self::get_index_y(self.base_slot, self.current_y, x, self.current_y)?;

        self.cache_column(x, self.current_y, VxlSlabColumnPriority::Edit);

        // Since the edit row is at the edge of the cache, one of the 4 neighbors won't be immediately loaded
        // But this is okay, it'll get loaded as a neighbor as part of the flush
        self.cache_neighbors(x, self.current_y);

        self.columns[i].as_mut()
    }

    /// *Always* call this after a row has been edited
    ///
    /// See example code in VxlSlabCacheCtx doc.
    pub fn advance_and_flush(&mut self) {
        // Compile
        self.flush();

        // Clear stale data, now that we're done with it
        self.reset_stale_row();

        // Advance
        self.current_y += 1;
        self.base_slot = (self.base_slot + 1) % 3;
    }

    /// *Always* call this after edits are done.
    ///
    /// See example code in VxlSlabCacheCtx doc.
    pub fn finish(mut self) {
        // Clear cache by advancing twice
        self.advance_and_flush();
        self.advance_and_flush();
    }
}

#[derive(Clone)]
/// A sorted stack of non-overlapping, non-touching slabs,
/// representing solidity information for a column of the vxl map
pub(crate) struct VxlSlabColumn {
    len: usize,
    priority: VxlSlabColumnPriority,
    slabs: [VxlSlab; MAX_VERTICAL_STACK],
}

impl VxlSlabColumn {
    pub(crate) fn empty(priority: VxlSlabColumnPriority) -> Self {
        let mut column = VxlSlabColumn {
            len: 0,
            priority,
            slabs: [Default::default(); _],
        };

        column.insert(VxlSlab { start: 63, end: 64 });

        column
    }

    pub(crate) fn new(priority: VxlSlabColumnPriority, slabs: &[VxlSlab]) -> Self {
        let mut column = Self::empty(priority);

        for slab in slabs {
            column.insert(*slab);
        }

        column
    }

    fn reset(&mut self) {
        *self = Self::empty(self.priority);
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn slabs(&self) -> &[VxlSlab] {
        &self.slabs[..self.len]
    }

    fn priority(&self) -> VxlSlabColumnPriority {
        self.priority
    }

    fn set_priority(&mut self, priority: VxlSlabColumnPriority) {
        self.priority = priority;
    }

    pub fn insert(&mut self, mut slab: VxlSlab) {
        if slab.start >= slab.end {
            return;
        }

        if slab.end as usize > MAXZDIM {
            slab.end = MAXZDIM as u8;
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

    pub fn remove(&mut self, mut slab: VxlSlab) {
        if slab.start >= slab.end {
            return;
        }

        if slab.end as usize >= MAXZDIM {
            slab.end = MAXZDIM as u8 - 1;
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

    pub fn is_z_solid_cursor(&self, cursor: &mut usize, z: u8) -> bool {
        while *cursor < self.len && self.slabs[*cursor].end <= z {
            *cursor += 1;
        }

        if *cursor == self.len {
            return false;
        }

        let slab = &self.slabs[*cursor];
        (slab.start..slab.end).contains(&z)
    }

    pub fn is_z_solid(&self, z: i32) -> bool {
        if !(0..MAXZDIM as i32).contains(&z) {
            return false;
        }

        let mut cursor = 0;
        self.is_z_solid_cursor(&mut cursor, z as u8)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
#[repr(u8)]
pub(crate) enum VxlSlabColumnPriority {
    // Sorted in order of priority
    Support = 0, // read-only, clean
    Neighbor,    // dirty
    Edit,        // dirty
}

impl VxlSlabColumnPriority {
    fn decrease(self) -> Self {
        match self {
            Self::Edit => Self::Neighbor,
            Self::Neighbor => Self::Support,
            Self::Support => unreachable!(),
        }
    }
}

#[derive(Debug, Clone, Copy, Default)]
/// A single solid region in a column
pub(crate) struct VxlSlab {
    pub start: u8,
    pub end: u8, // exclusive
}

pub(crate) struct VxlSlabScanner<'c> {
    column: &'c VxlSlabColumn,
    cursor: usize,
}

impl<'c> VxlSlabScanner<'c> {
    pub fn new(column: &'c VxlSlabColumn) -> Self {
        Self { column, cursor: 0 }
    }

    pub fn is_solid(&mut self, z: i32) -> bool {
        self.advance_to(z);

        self.column
            .slabs()
            .get(self.cursor)
            .map(|s| (s.start as i32..s.end as i32).contains(&z))
            .unwrap_or(false)
    }

    pub fn advance_to(&mut self, z: i32) {
        while self.cursor < self.column.len() && self.column.slabs()[self.cursor].end as i32 <= z {
            self.cursor += 1;
        }
    }

    pub fn next_boundary_from(&self, z: i32) -> Option<i32> {
        let slabs = self.column.slabs();
        let slab = slabs.get(self.cursor)?;

        if z < slab.start as i32 {
            Some(slab.start as i32)
        } else if z < slab.end as i32 {
            Some(slab.end as i32)
        } else {
            slabs.get(self.cursor + 1).map(|s| s.start as i32)
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::VxlColor;

    use super::*;

    #[derive(Debug, Clone, PartialEq, Eq)]
    struct RecompileCall {
        x: i32,
        y: i32,
        column: Vec<(u8, u8)>,
        neighbors: [Option<Vec<(u8, u8)>>; 4],
    }

    #[derive(Default)]
    struct MockRleTarget {
        source_columns: Vec<((i32, i32), Vec<(u8, u8)>)>,
        recompile_calls: Vec<RecompileCall>,
    }

    impl MockRleTarget {
        fn with_source(mut self, x: i32, y: i32, slabs: &[(u8, u8)]) -> Self {
            self.source_columns.push(((x, y), slabs.to_vec()));
            self
        }

        fn source_slabs(&self, x: i32, y: i32) -> &[(u8, u8)] {
            self.source_columns
                .iter()
                .find(|((sx, sy), _)| *sx == x && *sy == y)
                .map(|(_, slabs)| slabs.as_slice())
                .unwrap_or(&[])
        }
    }

    impl VxlRLETarget for MockRleTarget {
        fn populate_slabs(&self, x: i32, y: i32, slab_column: &mut VxlSlabColumn) {
            for &(start, end) in self.source_slabs(x, y) {
                slab_column.insert(VxlSlab { start, end });
            }
        }

        fn recompile_column(
            &mut self,
            x: i32,
            y: i32,
            slab_column: &VxlSlabColumn,
            slab_neighbors: [Option<&VxlSlabColumn>; 4],
            _color_set: &VxlColorSet,
        ) {
            self.recompile_calls.push(RecompileCall {
                x,
                y,
                column: slab_snapshot(slab_column),
                neighbors: slab_neighbors.map(|neighbor| neighbor.map(slab_snapshot)),
            });
        }
    }

    fn slab_snapshot(column: &VxlSlabColumn) -> Vec<(u8, u8)> {
        column.slabs().iter().map(|s| (s.start, s.end)).collect()
    }

    fn call_for(target: &MockRleTarget, x: i32, y: i32) -> &RecompileCall {
        target
            .recompile_calls
            .iter()
            .find(|call| call.x == x && call.y == y)
            .expect("missing recompile call")
    }

    #[test]
    fn slab_cache_flushes_edit_and_dirty_neighbors_through_target() {
        let mut cache = VxlSlabCache::new();
        let mut target = MockRleTarget::default()
            .with_source(10, 10, &[(20, 30)])
            .with_source(10, 9, &[(4, 8)])
            .with_source(10, 11, &[(40, 44)])
            .with_source(9, 10, &[(12, 14)])
            .with_source(11, 10, &[(50, 54)]);

        let color_set = VxlColorSet::Color(VxlColor::new(1, 2, 3, 4));

        {
            let mut ctx = cache.start_edits(&mut target, 10, 10, 10, 10, &color_set);
            let column = ctx.edit_column(10).expect("edit column should load");
            column.insert(VxlSlab { start: 24, end: 36 });

            ctx.advance_and_flush();
            ctx.finish();
        }

        let mut recompiled: Vec<_> = target
            .recompile_calls
            .iter()
            .map(|call| (call.x, call.y))
            .collect();
        recompiled.sort();

        assert_eq!(
            recompiled,
            vec![(9, 10), (10, 9), (10, 10), (10, 11), (11, 10)]
        );

        let center = call_for(&target, 10, 10);
        assert_eq!(center.column, vec![(20, 36)]);
        assert_eq!(
            center.neighbors,
            [
                Some(vec![(4, 8)]),
                Some(vec![(40, 44)]),
                Some(vec![(12, 14)]),
                Some(vec![(50, 54)]),
            ]
        );
    }

    #[test]
    fn slab_cache_only_allows_edit_columns_inside_requested_x_range() {
        let mut cache = VxlSlabCache::new();
        let mut target = MockRleTarget::default().with_source(5, 7, &[(10, 12)]);

        let color_set = VxlColorSet::Color(VxlColor::new(1, 2, 3, 4));

        {
            let mut ctx = cache.start_edits(&mut target, 5, 6, 7, 7, &color_set);

            assert!(ctx.edit_column(4).is_none());
            assert!(ctx.edit_column(7).is_none());

            let column = ctx.edit_column(5).expect("x=5 should be editable");
            assert_eq!(slab_snapshot(column), vec![(10, 12)]);
        }
    }
}
