//! Direct access to component bytes, one table at a time (bead `gobo-i2v.43`).
//!
//! Bevy's dynamic access (`EntityRef::get_by_id`, `EntityWorldMut::get_mut_by_id`) looks the
//! entity up, then the component in the archetype's map, then the column in the table's map,
//! for every item: about 16 ns per behaviour with two components in L2. Here the lookups happen
//! once per **table** (the columns of the requested components are cached by table id), and
//! each entity costs one location lookup (an array index) and one pointer computation. The
//! write path sets the change tick of the row itself, which is all `Mut` does on a write.
//!
//! Components in a sparse-set storage have no table column: [`Columns::locate`] returns `None`
//! for such an entity and the caller falls back to the dynamic path.
use bevy::ecs::change_detection::Tick;
use bevy::ecs::component::ComponentId;
use bevy::ecs::storage::{Column, TableRow};
use bevy::prelude::*;
use bevy::ptr::{Ptr, PtrMut};
use std::ptr::NonNull;

/// Where one entity's wanted components are: a table (by its cached index) and a row.
#[derive(Clone, Copy)]
pub(crate) struct Loc {
    table: u32,
    row: TableRow,
}

/// The columns of the wanted components in one table.
struct TableCols {
    cols: Vec<NonNull<Column>>,
}

/// A per-call cache: for each table the entities touched live in, the columns of `cids`.
pub(crate) struct Columns<'w> {
    world: &'w World,
    cids: Vec<ComponentId>,
    /// Indexed by table id: `Some(Some(..))` resolved, `Some(None)` unusable, `None` not seen.
    tables: Vec<Option<Option<TableCols>>>,
    this_run: Tick,
}

impl<'w> Columns<'w> {
    pub(crate) fn new(world: &'w World, cids: &[ComponentId], this_run: Tick) -> Columns<'w> {
        Columns {
            world,
            cids: cids.to_vec(),
            tables: Vec::new(),
            this_run,
        }
    }

    /// The table and row of `e`, if it has every wanted component in table storage.
    #[inline]
    pub(crate) fn locate(&mut self, e: Entity) -> Option<Loc> {
        let loc = self.world.entities().get_spawned(e).ok()?;
        let t = loc.table_id.as_u32() as usize;
        if t >= self.tables.len() {
            self.tables.resize_with(t + 1, || None);
        }
        if self.tables[t].is_none() {
            let table = self.world.storages().tables.get(loc.table_id);
            let cols = table.and_then(|table| {
                self.cids
                    .iter()
                    .map(|c| table.get_column(*c).map(NonNull::from))
                    .collect::<Option<Vec<_>>>()
            });
            self.tables[t] = Some(cols.map(|cols| TableCols { cols }));
        }
        match &self.tables[t] {
            Some(Some(_)) => Some(Loc {
                table: t as u32,
                row: loc.table_row,
            }),
            _ => None,
        }
    }

    #[inline]
    fn column(&self, at: Loc, item: usize) -> &Column {
        match &self.tables[at.table as usize] {
            // SAFETY: the column belongs to a table of `self.world`, which is borrowed for 'w
            Some(Some(t)) => unsafe { t.cols[item].as_ref() },
            _ => unreachable!("a located entity has resolved columns"),
        }
    }

    /// The bytes of wanted component `item` (the index in the `cids` given to [`Columns::new`]).
    ///
    /// # Safety
    /// `at` came from [`Columns::locate`] on this cache and no structural change happened since.
    #[inline]
    pub(crate) unsafe fn read(&self, at: Loc, item: usize) -> Ptr<'_> {
        // SAFETY: the row is a live row of that table
        unsafe { self.column(at, item).get_data_unchecked(at.row) }
    }

    /// The bytes of wanted component `item`, to be written by the caller, whose row is marked
    /// as changed at `this_run` (what `Mut` does on a write).
    ///
    /// # Safety
    /// As [`Columns::read`]; the caller holds `&mut World` for the cache's whole life, so
    /// nothing else reads or writes the column.
    #[inline]
    pub(crate) unsafe fn write(&self, at: Loc, item: usize) -> PtrMut<'_> {
        let col = self.column(at, item);
        // SAFETY: as above; the tick cell is an `UnsafeCell`, the data is a raw allocation
        unsafe {
            *col.get_changed_tick_unchecked(at.row).get() = self.this_run;
            if let Some(s) = col.get_summary_tick() {
                s.set(self.this_run);
            }
            let p = col.get_data_unchecked(at.row).as_ptr();
            PtrMut::new(NonNull::new_unchecked(p as *mut u8))
        }
    }
}
