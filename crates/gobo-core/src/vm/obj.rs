//! Heap objects: the header, the three object kinds, copy-on-write and the iterative drop.
//!
//! Every rc-shaped value is a pointer to an object that starts with an [`ObjHeader`] (16 bytes):
//! the reference count, the kind and layout in `meta`, and a `link` word that is only used while
//! an object waits to be freed. Freeing never recurses: an object whose count reaches zero is put
//! on an intrusive worklist (through its own `link`), and its children are released in a loop, so
//! dropping a list of a million nodes uses constant native stack (`DropQueue` of the proposal).
//!
//! Kinds: a **struct** (header, then `nrc` rc words, then `nprim` prim words, one allocation), a
//! **list** (`Vec<u64>` of prim words or of object pointers) and a **string** (`Box<str>`).
//! The interpreter never trusts the object it is handed: every heap op checks the kind, the null
//! pointer and the index, so a bytecode bug becomes `Trap::BadObject`, not undefined behaviour.
// Objects are only reachable through the VM, which is single-threaded per `Vm`: the `&mut`
// borrows of the `Vec` inside a list object never overlap with another access.
#![allow(dangerous_implicit_autorefs)]
// The safety contract of every `unsafe fn` here is the one in the module docs: pointers are live
// objects of this module (or null where stated).
#![allow(clippy::missing_safety_doc)]
use super::Trap;
use std::alloc::{Layout, alloc_zeroed, dealloc};
use std::ptr::null_mut;

pub const KIND_STRUCT: u8 = 1;
pub const KIND_LIST_P: u8 = 2;
pub const KIND_LIST_R: u8 = 3;
pub const KIND_STR: u8 = 4;
pub const KIND_MAP: u8 = 5;

pub const MAX_LIST_LEN: usize = 1 << 24;
pub const MAX_STR_LEN: usize = 1 << 24;

#[repr(C)]
pub struct ObjHeader {
    pub rc: u32,
    /// `kind | nrc << 8 | nprim << 16` (the counts are only meaningful for structs).
    pub meta: u32,
    pub link: *mut ObjHeader,
}

/// The element width in words of a list object (1 unless the elements are multi-slot values).
#[inline(always)]
pub fn stride_of(meta: u32) -> usize {
    (((meta >> 8) & 0xff) as usize).max(1)
}

/// The most words a list of this stride may hold: a multiple of the stride, so that pushing an
/// element word by word either fits entirely or is refused at its first word.
#[inline(always)]
pub fn max_words(stride: usize) -> usize {
    MAX_LIST_LEN - MAX_LIST_LEN % stride
}

/// A list of 64-bit prim words (`KIND_LIST_P`) or of object pointers (`KIND_LIST_R`).
#[repr(C)]
pub struct ListObj {
    pub hdr: ObjHeader,
    pub data: Vec<u64>,
}

/// A key of a map: a word (`int`, `bool`, a variant number, a handle) or the text of a string.
#[derive(Clone, PartialEq, Eq, Hash)]
pub enum HKey {
    W(u64),
    S(Box<str>),
}

/// Map flags in `meta >> 8`: the keys are strings; the values are object pointers.
pub const MAP_KEY_STR: u32 = 1;
pub const MAP_VAL_RC: u32 = 2;
/// A `Set<T>`: keys only.
pub const MAP_SET: u32 = 4;

/// A `Map<K, V>` or `Set<T>`: entries in **insertion order** (`keys` and `vals` are parallel;
/// a set has no `vals`) plus a hash index from key to position. Removal keeps the order of the
/// other entries (it is O(n): the index is rebuilt).
#[repr(C)]
pub struct MapObj {
    pub hdr: ObjHeader,
    pub keys: Vec<u64>,
    pub vals: Vec<u64>,
    pub index: std::collections::HashMap<HKey, u32>,
}

impl MapObj {
    #[inline(always)]
    pub fn flags(&self) -> u32 {
        (self.hdr.meta >> 8) & 7
    }
    /// The position of `k`, if present.
    pub fn find(&self, k: &HKey) -> Option<usize> {
        self.index.get(k).map(|&i| i as usize)
    }
    /// Remove the entry at `i`, returning its key and value words.
    pub fn remove_at(&mut self, i: usize, hk: &HKey) -> (u64, Option<u64>) {
        self.index.remove(hk);
        let k = self.keys.remove(i);
        let v = if self.flags() & MAP_SET == 0 {
            Some(self.vals.remove(i))
        } else {
            None
        };
        // positions after `i` moved down by one
        for pos in self.index.values_mut() {
            if *pos as usize > i {
                *pos -= 1;
            }
        }
        (k, v)
    }
}

pub fn new_map(flags: u32) -> *mut ObjHeader {
    track(1);
    charge(OBJ_OVERHEAD);
    Box::into_raw(Box::new(MapObj {
        hdr: ObjHeader {
            rc: 1,
            meta: KIND_MAP as u32 | (flags & 7) << 8,
            link: null_mut(),
        },
        keys: Vec::new(),
        vals: Vec::new(),
        index: std::collections::HashMap::new(),
    })) as *mut ObjHeader
}

/// The index key of the string object `p` (checked by the caller to be a string).
pub unsafe fn str_key(p: usize) -> HKey {
    unsafe { HKey::S((*(p as *mut StrObj)).s.clone()) }
}

#[repr(C)]
pub struct StrObj {
    pub hdr: ObjHeader,
    pub s: Box<str>,
}

thread_local! {
    static LIVE: std::cell::Cell<isize> = const { std::cell::Cell::new(0) };
    /// Approximate bytes held by live objects on this thread, and the ceiling of the call that is
    /// running (`usize::MAX` when none): the per-VM heap budget (`Limits::heap_bytes`).
    static BYTES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static LIMIT: std::cell::Cell<usize> = const { std::cell::Cell::new(usize::MAX) };
}
/// Approximate live heap bytes on this thread.
pub fn heap_bytes() -> usize {
    BYTES.with(|c| c.get())
}
/// Set the byte ceiling for the call about to run.
pub fn set_heap_limit(limit: usize) {
    LIMIT.with(|c| c.set(limit));
}
/// Has the running call used more than its budget?
#[inline(always)]
pub fn over_budget() -> bool {
    BYTES.with(|b| b.get()) > LIMIT.with(|l| l.get())
}
/// Charge `n` bytes (a list gaining words, a map gaining an entry).
#[inline(always)]
pub fn charge(n: usize) {
    BYTES.with(|b| b.set(b.get() + n));
}
/// Give `n` bytes back (a map losing an entry).
#[inline(always)]
pub fn obj_uncharge(n: usize) {
    uncharge(n)
}
#[inline(always)]
fn uncharge(n: usize) {
    BYTES.with(|b| b.set(b.get().saturating_sub(n)));
}
/// Bytes charged for an object's header (and the allocator's rounding).
const OBJ_OVERHEAD: usize = 48;
/// Bytes charged per map entry.
pub const MAP_ENTRY_BYTES: usize = 64;
/// Number of heap objects currently alive on this thread (a leak check for tests).
pub fn live_objects() -> isize {
    LIVE.with(|c| c.get())
}
/// Reset the leak counter (tests that deliberately leak, e.g. cyclic bytecode).
pub fn reset_live_objects(v: isize) {
    LIVE.with(|c| c.set(v));
}
/// Old name of [`live_objects`].
pub fn live_lists() -> isize {
    live_objects()
}
#[inline(always)]
fn track(delta: isize) {
    LIVE.with(|c| c.set(c.get() + delta));
}

#[inline(always)]
pub unsafe fn kind_of(o: *const ObjHeader) -> u8 {
    unsafe { (*o).meta as u8 }
}
#[inline(always)]
pub fn nrc_of(meta: u32) -> usize {
    ((meta >> 8) & 0xff) as usize
}
#[inline(always)]
pub fn nprim_of(meta: u32) -> usize {
    ((meta >> 16) & 0xff) as usize
}

const HDR_WORDS: usize = std::mem::size_of::<ObjHeader>() / 8;

#[inline(always)]
fn struct_layout(words: usize) -> Layout {
    Layout::from_size_align((HDR_WORDS + words) * 8, 8).expect("object layout")
}

/// First word of a struct object.
#[inline(always)]
pub unsafe fn words(o: *mut ObjHeader) -> *mut u64 {
    unsafe { (o as *mut u64).add(HDR_WORDS) }
}

/// A zeroed struct object with `nrc` rc words and `nprim` prim words, reference count 1.
#[inline(always)]
pub unsafe fn new_struct(nrc: usize, nprim: usize) -> *mut ObjHeader {
    unsafe {
        let layout = struct_layout(nrc + nprim);
        let o = alloc_zeroed(layout) as *mut ObjHeader;
        if o.is_null() {
            std::alloc::handle_alloc_error(layout);
        }
        (*o).rc = 1;
        (*o).meta = KIND_STRUCT as u32 | (nrc as u32) << 8 | (nprim as u32) << 16;
        track(1);
        charge((HDR_WORDS + nrc + nprim) * 8);
        o
    }
}

/// A list of `kind` whose elements are `stride` words wide (1 for pointers and single words).
pub fn new_list(kind: u8, cap: usize) -> *mut ObjHeader {
    new_list_stride(kind, 1, cap)
}

pub fn new_list_stride(kind: u8, stride: usize, cap: usize) -> *mut ObjHeader {
    track(1);
    charge(OBJ_OVERHEAD);
    Box::into_raw(Box::new(ListObj {
        hdr: ObjHeader {
            rc: 1,
            meta: kind as u32 | (stride.clamp(1, 255) as u32) << 8,
            link: null_mut(),
        },
        data: Vec::with_capacity(cap.min(1 << 16)),
    })) as *mut ObjHeader
}

pub fn new_str(s: impl Into<Box<str>>) -> *mut ObjHeader {
    let s: Box<str> = s.into();
    track(1);
    charge(OBJ_OVERHEAD + s.len());
    Box::into_raw(Box::new(StrObj {
        hdr: ObjHeader {
            rc: 1,
            meta: KIND_STR as u32,
            link: null_mut(),
        },
        s,
    })) as *mut ObjHeader
}

/// The text of the string object `ptr`, if it is one.
pub unsafe fn str_text(ptr: usize) -> Option<String> {
    unsafe {
        let o = ptr as *mut ObjHeader;
        if o.is_null() || kind_of(o) != KIND_STR {
            return None;
        }
        Some((*(o as *mut StrObj)).s.to_string())
    }
}

/// Check that `ptr` is a live object of `kind`.
#[inline(always)]
pub unsafe fn expect(ptr: usize, kind: u8) -> Result<*mut ObjHeader, Trap> {
    let o = ptr as *mut ObjHeader;
    if o.is_null() || unsafe { kind_of(o) } != kind {
        return Err(Trap::BadObject);
    }
    Ok(o)
}

#[inline(always)]
pub unsafe fn retain(ptr: usize) {
    if ptr != 0 {
        unsafe { (*(ptr as *mut ObjHeader)).rc += 1 };
    }
}

#[inline(always)]
pub unsafe fn release(ptr: usize) {
    if ptr != 0 {
        unsafe {
            let o = ptr as *mut ObjHeader;
            (*o).rc -= 1;
            if (*o).rc == 0 {
                free_chain(o);
            }
        }
    }
}

#[inline(always)]
unsafe fn dec_child(c: usize, head: &mut *mut ObjHeader) {
    if c != 0 {
        unsafe {
            let c = c as *mut ObjHeader;
            (*c).rc -= 1;
            if (*c).rc == 0 {
                (*c).link = *head;
                *head = c;
            }
        }
    }
}

/// Free `root` (whose count reached zero) and everything it alone kept alive, iteratively.
#[inline(never)]
unsafe fn free_chain(root: *mut ObjHeader) {
    unsafe {
        (*root).link = null_mut();
        let mut head = root;
        while !head.is_null() {
            let o = head;
            head = (*o).link;
            track(-1);
            match kind_of(o) {
                KIND_STRUCT => {
                    let meta = (*o).meta;
                    let (nrc, np) = (nrc_of(meta), nprim_of(meta));
                    let w = words(o);
                    for i in 0..nrc {
                        dec_child(*w.add(i) as usize, &mut head);
                    }
                    uncharge((HDR_WORDS + nrc + np) * 8);
                    dealloc(o as *mut u8, struct_layout(nrc + np));
                }
                KIND_LIST_R => {
                    let l = o as *mut ListObj;
                    for &c in (*l).data.iter() {
                        dec_child(c as usize, &mut head);
                    }
                    uncharge(OBJ_OVERHEAD + (*l).data.len() * 8);
                    drop(Box::from_raw(l));
                }
                KIND_LIST_P => {
                    uncharge(OBJ_OVERHEAD + (*(o as *mut ListObj)).data.len() * 8);
                    drop(Box::from_raw(o as *mut ListObj))
                }
                KIND_MAP => {
                    let m = o as *mut MapObj;
                    let fl = (*m).flags();
                    if fl & MAP_KEY_STR != 0 {
                        for &c in (*m).keys.iter() {
                            dec_child(c as usize, &mut head);
                        }
                    }
                    if fl & MAP_VAL_RC != 0 {
                        for &c in (*m).vals.iter() {
                            dec_child(c as usize, &mut head);
                        }
                    }
                    uncharge(OBJ_OVERHEAD + (*m).keys.len() * MAP_ENTRY_BYTES);
                    drop(Box::from_raw(m));
                }
                _ => {
                    uncharge(OBJ_OVERHEAD + (*(o as *mut StrObj)).s.len());
                    drop(Box::from_raw(o as *mut StrObj))
                }
            }
        }
    }
}

/// Release every slot in `[base, base + n)` and zero it.
pub unsafe fn sweep(base: *mut usize, n: usize) {
    for i in 0..n {
        unsafe {
            let slot = base.add(i);
            let v = *slot;
            if v != 0 {
                *slot = 0;
                release(v);
            }
        }
    }
}

/// A shallow copy of `o` (its children gain a reference), with reference count 1.
unsafe fn clone_obj(o: *mut ObjHeader) -> *mut ObjHeader {
    unsafe {
        match kind_of(o) {
            KIND_STRUCT => {
                let meta = (*o).meta;
                let (nrc, np) = (nrc_of(meta), nprim_of(meta));
                let c = new_struct(nrc, np);
                let (src, dst) = (words(o), words(c));
                for i in 0..nrc {
                    retain(*src.add(i) as usize);
                }
                std::ptr::copy_nonoverlapping(src, dst, nrc + np);
                c
            }
            KIND_LIST_P | KIND_LIST_R => {
                let l = o as *mut ListObj;
                let c = new_list_stride(kind_of(o), stride_of((*o).meta), (*l).data.len());
                let cl = c as *mut ListObj;
                if kind_of(o) == KIND_LIST_R {
                    for &p in (*l).data.iter() {
                        retain(p as usize);
                    }
                }
                (*cl).data.extend_from_slice(&(*l).data);
                charge((*l).data.len() * 8);
                c
            }
            KIND_MAP => {
                let m = o as *mut MapObj;
                let fl = (*m).flags();
                let c = new_map(fl) as *mut MapObj;
                if fl & MAP_KEY_STR != 0 {
                    for &k in (*m).keys.iter() {
                        retain(k as usize);
                    }
                }
                if fl & MAP_VAL_RC != 0 {
                    for &v in (*m).vals.iter() {
                        retain(v as usize);
                    }
                }
                (*c).keys = (*m).keys.clone();
                (*c).vals = (*m).vals.clone();
                (*c).index = (*m).index.clone();
                charge((*m).keys.len() * MAP_ENTRY_BYTES);
                c as *mut ObjHeader
            }
            _ => {
                let s = o as *mut StrObj;
                new_str(Box::<str>::from(&*(*s).s))
            }
        }
    }
}

/// Make the object in `slot` uniquely owned (copy-on-write) and return it. The kind is checked
/// against `kind`.
#[inline(always)]
pub unsafe fn unique(slot: *mut usize, kind: u8) -> Result<*mut ObjHeader, Trap> {
    unsafe {
        let o = expect(*slot, kind)?;
        if (*o).rc == 1 {
            return Ok(o);
        }
        let c = clone_obj(o);
        (*o).rc -= 1;
        *slot = c as usize;
        if over_budget() {
            return Err(Trap::OutOfMemory);
        }
        Ok(c)
    }
}
