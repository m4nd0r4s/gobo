//! How a Bevy component becomes a run of VM slots, and back.
//!
//! A [`ComponentCodec`] reads a component's bytes into slots (what a query row or a required
//! component of a behaviour holds) and writes slots back. Three kinds:
//!
//! * [`TypedCodec`]: a Rust component with `#[derive(GoboData)]`: direct field loads and stores,
//!   a few nanoseconds, no reflection (the fast path);
//! * [`ScriptCodec`]: a `component` declared in Gobo: a dynamic Bevy component whose bytes *are*
//!   the slots, so reading and writing are a copy;
//! * [`ReflectCodec`]: any reflected component of plain numbers, math types and `String`s (as `Str`), through
//!   `bevy_reflect` with the field indices resolved once: no derive and no Rust change, slower.
//!
//! `Transform` has a hand-written codec (it is Bevy's, so the derive cannot be put on it).
use bevy::ecs::component::{
    Component, ComponentCloneBehavior, ComponentDescriptor, ComponentId, StorageType,
};
use bevy::ecs::world::{EntityWorldMut, World};
use bevy::prelude::*;
use bevy::ptr::{OwningPtr, Ptr, PtrMut};
use bevy::reflect::{ReflectFromPtr, ReflectMut, ReflectRef, TypeInfo, TypeRegistry};
use gobo::GoboData;
use std::alloc::Layout;
use std::any::TypeId;

/// Slots of a component of Rust or Gobo type `name`.
pub trait ComponentCodec: Send + Sync {
    fn name(&self) -> &str;
    fn slots(&self) -> usize;
    fn component_id(&self) -> ComponentId;
    /// The `.goboi` declaration scripts are compiled against (with its role attribute).
    fn goboi(&self) -> String;
    /// # Safety
    /// `ptr` points at a live component of this codec's type.
    unsafe fn read(&self, ptr: Ptr<'_>, out: &mut [u64]);
    /// # Safety
    /// `ptr` points at a live component of this codec's type.
    unsafe fn write(&self, ptr: PtrMut<'_>, words: &[u64]);
    /// Insert the component built from `words`.
    fn insert(&self, em: &mut EntityWorldMut, words: &[u64]);
    /// Insert the component with its default value if the entity lacks it (a required component).
    fn insert_default(&self, em: &mut EntityWorldMut);
    fn remove(&self, em: &mut EntityWorldMut);
    /// A script component's declared default value, as words (a reload may change it). Rust
    /// components have `Default` and ignore this.
    fn set_defaults(&self, _words: Vec<u64>) {}
}

// ---- typed (derive) ------------------------------------------------------------------------

/// A Rust component with `#[derive(GoboData)]`.
pub struct TypedCodec<T> {
    id: ComponentId,
    _t: std::marker::PhantomData<fn() -> T>,
}

impl<T: Component + GoboData + Default> TypedCodec<T> {
    pub fn new(world: &mut World) -> TypedCodec<T> {
        TypedCodec {
            id: world.register_component::<T>(),
            _t: std::marker::PhantomData,
        }
    }
}

impl<T: Component<Mutability = bevy::ecs::component::Mutable> + GoboData + Default> ComponentCodec
    for TypedCodec<T>
{
    fn name(&self) -> &str {
        T::NAME
    }
    fn slots(&self) -> usize {
        T::SLOTS
    }
    fn component_id(&self) -> ComponentId {
        self.id
    }
    fn goboi(&self) -> String {
        T::goboi()
    }
    unsafe fn read(&self, ptr: Ptr<'_>, out: &mut [u64]) {
        unsafe { ptr.deref::<T>() }.to_words(out)
    }
    unsafe fn write(&self, ptr: PtrMut<'_>, words: &[u64]) {
        unsafe { ptr.deref_mut::<T>() }.apply_words(words)
    }
    fn insert(&self, em: &mut EntityWorldMut, words: &[u64]) {
        let mut v = T::default();
        v.apply_words(words);
        em.insert(v);
    }
    fn insert_default(&self, em: &mut EntityWorldMut) {
        em.insert_if_new(T::default());
    }
    fn remove(&self, em: &mut EntityWorldMut) {
        em.remove::<T>();
    }
}

// ---- Transform -----------------------------------------------------------------------------

/// `Transform` as `translation: Vec3, rotation: Quat, scale: Vec3`: eight slots.
pub struct TransformCodec {
    id: ComponentId,
}
impl TransformCodec {
    pub fn new(world: &mut World) -> TransformCodec {
        TransformCodec {
            id: world.register_component::<Transform>(),
        }
    }
}
impl ComponentCodec for TransformCodec {
    fn name(&self) -> &str {
        "Transform"
    }
    fn slots(&self) -> usize {
        8
    }
    fn component_id(&self) -> ComponentId {
        self.id
    }
    fn goboi(&self) -> String {
        "@component @module(\"bevy\") struct Transform {\n    translation: Vec3 = Vec3::new(0.0, 0.0, 0.0),\n    rotation: Quat = Quat { x: 0.0, y: 0.0, z: 0.0, w: 1.0 },\n    scale: Vec3 = Vec3::new(1.0, 1.0, 1.0),\n}\n"
            .to_string()
    }
    #[inline]
    unsafe fn read(&self, ptr: Ptr<'_>, out: &mut [u64]) {
        let t = unsafe { ptr.deref::<Transform>() };
        gobo::codec::write_vec3(t.translation.to_array(), &mut out[0..2]);
        gobo::codec::write_quat(t.rotation.to_array(), &mut out[2..6]);
        gobo::codec::write_vec3(t.scale.to_array(), &mut out[6..8]);
    }
    #[inline]
    unsafe fn write(&self, ptr: PtrMut<'_>, w: &[u64]) {
        let t = unsafe { ptr.deref_mut::<Transform>() };
        t.translation = Vec3::from_array(gobo::codec::read_vec3(&w[0..2]));
        t.rotation = Quat::from_array(gobo::codec::read_quat(&w[2..6]));
        t.scale = Vec3::from_array(gobo::codec::read_vec3(&w[6..8]));
    }
    fn insert(&self, em: &mut EntityWorldMut, w: &[u64]) {
        em.insert(Transform {
            translation: Vec3::from_array(gobo::codec::read_vec3(&w[0..2])),
            rotation: Quat::from_array(gobo::codec::read_quat(&w[2..6])),
            scale: Vec3::from_array(gobo::codec::read_vec3(&w[6..8])),
        });
    }
    fn insert_default(&self, em: &mut EntityWorldMut) {
        em.insert_if_new(Transform::default());
    }
    fn remove(&self, em: &mut EntityWorldMut) {
        em.remove::<Transform>();
    }
}

// ---- script components (dynamic) -----------------------------------------------------------

/// A `component` declared in Gobo: a dynamic Bevy component of `slots` 64-bit words.
pub struct ScriptCodec {
    name: String,
    id: ComponentId,
    slots: usize,
    goboi: String,
    /// The default value of the component (a required component is inserted with it).
    defaults: std::sync::Mutex<Vec<u64>>,
}

impl ScriptCodec {
    /// Register the dynamic component (once per name and layout).
    pub fn register(world: &mut World, name: &str, slots: usize, goboi: String) -> ScriptCodec {
        let layout = Layout::from_size_align(slots * 8, 8).expect("layout");
        // SAFETY: plain words: no drop glue, safe to send and share
        let desc = unsafe {
            ComponentDescriptor::new_with_layout(
                format!("gobo::{name}"),
                StorageType::Table,
                layout,
                None,
                true,
                false,
                ComponentCloneBehavior::Default,
                None,
            )
        };
        ScriptCodec {
            name: name.to_string(),
            id: world.register_component_with_descriptor(desc),
            slots,
            goboi,
            defaults: std::sync::Mutex::new(vec![0; slots]),
        }
    }
}

/// Insert a component of `id` whose bytes are `words`.
pub(crate) fn insert_words(em: &mut EntityWorldMut, id: ComponentId, words: &[u64]) {
    let mut buf: Vec<u64> = words.to_vec();
    if buf.is_empty() {
        buf.push(0);
    }
    // SAFETY: the component has the layout of `words.len()` u64s and no drop glue; the buffer
    // outlives the call and is not used after it.
    unsafe {
        let ptr = OwningPtr::new(std::ptr::NonNull::new_unchecked(
            buf.as_mut_ptr().cast::<u8>(),
        ));
        em.insert_by_id(id, ptr);
    }
}

impl ComponentCodec for ScriptCodec {
    fn name(&self) -> &str {
        &self.name
    }
    fn slots(&self) -> usize {
        self.slots
    }
    fn component_id(&self) -> ComponentId {
        self.id
    }
    fn goboi(&self) -> String {
        self.goboi.clone()
    }
    #[inline]
    unsafe fn read(&self, ptr: Ptr<'_>, out: &mut [u64]) {
        unsafe {
            std::ptr::copy_nonoverlapping(ptr.as_ptr().cast::<u64>(), out.as_mut_ptr(), self.slots)
        }
    }
    #[inline]
    unsafe fn write(&self, ptr: PtrMut<'_>, words: &[u64]) {
        unsafe {
            std::ptr::copy_nonoverlapping(words.as_ptr(), ptr.as_ptr().cast::<u64>(), self.slots)
        }
    }
    fn insert(&self, em: &mut EntityWorldMut, words: &[u64]) {
        insert_words(em, self.id, words);
    }
    fn insert_default(&self, em: &mut EntityWorldMut) {
        if !em.contains_id(self.id) {
            let w = self.defaults.lock().map(|d| d.clone()).unwrap_or_default();
            insert_words(em, self.id, &w);
        }
    }
    fn remove(&self, em: &mut EntityWorldMut) {
        em.remove_by_id(self.id);
    }
    fn set_defaults(&self, words: Vec<u64>) {
        if words.len() == self.slots
            && let Ok(mut d) = self.defaults.lock()
        {
            *d = words;
        }
    }
}

// ---- reflection ----------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FieldKind {
    F32,
    F64,
    Bool,
    I32,
    I64,
    U32,
    U64,
    Usize,
    Vec3,
    Vec2,
    Quat,
    Entity,
    /// A `String`: one slot, the id of the text in [`crate::text`]'s table (`Str` in Gobo).
    Str,
}

impl FieldKind {
    fn of(t: TypeId) -> Option<FieldKind> {
        Some(if t == TypeId::of::<f32>() {
            FieldKind::F32
        } else if t == TypeId::of::<f64>() {
            FieldKind::F64
        } else if t == TypeId::of::<bool>() {
            FieldKind::Bool
        } else if t == TypeId::of::<i32>() {
            FieldKind::I32
        } else if t == TypeId::of::<i64>() {
            FieldKind::I64
        } else if t == TypeId::of::<u32>() {
            FieldKind::U32
        } else if t == TypeId::of::<u64>() {
            FieldKind::U64
        } else if t == TypeId::of::<usize>() {
            FieldKind::Usize
        } else if t == TypeId::of::<Vec3>() {
            FieldKind::Vec3
        } else if t == TypeId::of::<Vec2>() {
            FieldKind::Vec2
        } else if t == TypeId::of::<Quat>() {
            FieldKind::Quat
        } else if t == TypeId::of::<Entity>() {
            FieldKind::Entity
        } else if t == TypeId::of::<String>() {
            FieldKind::Str
        } else {
            return None;
        })
    }
    fn gobo(self) -> &'static str {
        match self {
            FieldKind::F32 | FieldKind::F64 => "float",
            FieldKind::Bool => "bool",
            FieldKind::I32
            | FieldKind::I64
            | FieldKind::U32
            | FieldKind::U64
            | FieldKind::Usize => "int",
            FieldKind::Vec3 => "Vec3",
            FieldKind::Vec2 => "Vec2",
            FieldKind::Quat => "Quat",
            FieldKind::Entity => "Entity",
            FieldKind::Str => "Str",
        }
    }
    fn slots(self) -> usize {
        match self {
            FieldKind::Vec3 | FieldKind::Vec2 => 2,
            FieldKind::Quat => 4,
            _ => 1,
        }
    }
}

type InsertFrom = Box<dyn Fn(&mut EntityWorldMut, &dyn Fn(&mut dyn Reflect)) + Send + Sync>;

/// A reflected struct component whose fields are all plain numbers and math types.
pub struct ReflectCodec {
    name: String,
    /// The module scripts import it from: `bevy` for Bevy's own types, else the type's crate.
    module: String,
    id: ComponentId,
    from_ptr: ReflectFromPtr,
    /// `(field index, name, kind, offset in slots)`
    fields: Vec<(usize, String, FieldKind, usize)>,
    slots: usize,
    default: Box<dyn Fn(&mut EntityWorldMut) + Send + Sync>,
    remove: Box<dyn Fn(&mut EntityWorldMut) + Send + Sync>,
    insert_from: InsertFrom,
}

impl ReflectCodec {
    /// Build the codec of the registered component `type_id` (a type with `#[reflect(Component,
    /// Default)]`), or say why it cannot cross.
    pub fn from_registry(
        world: &mut World,
        registry: &TypeRegistry,
        type_id: TypeId,
    ) -> Result<ReflectCodec, String> {
        let reg = registry
            .get(type_id)
            .ok_or_else(|| "the type is not registered".to_string())?;
        let short = reg.type_info().type_path_table().short_path().to_string();
        let TypeInfo::Struct(s) = reg.type_info() else {
            return Err(format!("`{short}` is not a struct"));
        };
        let rc = reg
            .data::<bevy::ecs::reflect::ReflectComponent>()
            .ok_or_else(|| format!("`{short}` is not a reflected component"))?
            .clone();
        let from_ptr = reg
            .data::<ReflectFromPtr>()
            .ok_or_else(|| format!("`{short}` has no ReflectFromPtr"))?
            .clone();
        let rd = reg
            .data::<bevy::reflect::std_traits::ReflectDefault>()
            .cloned();
        let mut fields = Vec::new();
        let mut slots = 0;
        for (i, f) in s.iter().enumerate() {
            let Some(kind) = FieldKind::of(f.type_id()) else {
                return Err(format!(
                    "`{short}.{}` has the type `{}`, which does not cross into Gobo yet",
                    f.name(),
                    f.type_path()
                ));
            };
            fields.push((i, f.name().to_string(), kind, slots));
            slots += kind.slots();
        }
        let id = world.components().get_valid_id(type_id).ok_or_else(|| {
            format!("`{short}` is registered for reflection but not as a component")
        })?;
        let (rc_remove, rc_insert, rc_default) = (rc.clone(), rc.clone(), rc);
        let (rd_default, rd_insert) = (rd.clone(), rd);
        let default_fn: Box<dyn Fn(&mut EntityWorldMut) + Send + Sync> = Box::new(move |em| {
            if let Some(rd) = &rd_default {
                if em.contains_type_id(type_id) {
                    return;
                }
                let v = rd.default();
                let registry = em.world().resource::<AppTypeRegistry>().clone();
                rc_default.insert(em, &*v, &registry.read());
            }
        });
        let remove_fn: Box<dyn Fn(&mut EntityWorldMut) + Send + Sync> = Box::new(move |em| {
            rc_remove.remove(em);
        });
        let insert_from: InsertFrom = Box::new(move |em, fill| {
            if let Some(rd) = &rd_insert {
                let mut v = rd.default();
                fill(&mut *v);
                let registry = em.world().resource::<AppTypeRegistry>().clone();
                rc_insert.insert(em, &*v, &registry.read());
            }
        });
        Ok(ReflectCodec {
            module: module_of(registry, type_id),
            name: short,
            id,
            from_ptr,
            fields,
            slots,
            default: default_fn,
            remove: remove_fn,
            insert_from,
        })
    }

    /// The `.goboi` text of a reflected component, or why it does not cross.
    pub fn goboi_of(registry: &TypeRegistry, type_id: TypeId) -> Result<String, String> {
        let reg = registry
            .get(type_id)
            .ok_or_else(|| "the type is not registered".to_string())?;
        let short = reg.type_info().type_path_table().short_path();
        let TypeInfo::Struct(s) = reg.type_info() else {
            return Err(format!("`{short}` is not a struct"));
        };
        if reg.data::<bevy::ecs::reflect::ReflectComponent>().is_none() {
            return Err(format!("`{short}` is not a reflected component"));
        }
        let mut out = format!(
            "@component @module(\"{}\") struct {short} {{\n",
            module_of(registry, type_id)
        );
        for f in s.iter() {
            let Some(k) = FieldKind::of(f.type_id()) else {
                return Err(format!(
                    "`{short}.{}` has the type `{}`, which does not cross into Gobo yet",
                    f.name(),
                    f.type_path()
                ));
            };
            out.push_str(&format!("    {}: {},\n", f.name(), k.gobo()));
        }
        out.push_str("}\n");
        Ok(out)
    }
}

/// The module a reflected type is imported from in scripts: `bevy` for Bevy's crates, else the
/// crate that declares it (the game's).
fn module_of(registry: &TypeRegistry, type_id: TypeId) -> String {
    let krate = registry
        .get(type_id)
        .and_then(|r| r.type_info().type_path_table().crate_name())
        .unwrap_or("bevy");
    if krate.starts_with("bevy") {
        "bevy".to_string()
    } else {
        krate.to_string()
    }
}

fn read_field(kind: FieldKind, v: &dyn PartialReflect, out: &mut [u64]) {
    macro_rules! get {
        ($t:ty) => {
            v.try_downcast_ref::<$t>().copied().unwrap_or_default()
        };
    }
    match kind {
        FieldKind::F32 => out[0] = (get!(f32) as f64).to_bits(),
        FieldKind::F64 => out[0] = get!(f64).to_bits(),
        FieldKind::Bool => out[0] = get!(bool) as u64,
        FieldKind::I32 => out[0] = get!(i32) as i64 as u64,
        FieldKind::I64 => out[0] = get!(i64) as u64,
        FieldKind::U32 => out[0] = get!(u32) as u64,
        FieldKind::U64 => out[0] = get!(u64),
        FieldKind::Usize => out[0] = get!(usize) as u64,
        FieldKind::Vec3 => gobo::codec::write_vec3(get!(Vec3).to_array(), out),
        FieldKind::Vec2 => {
            let v = get!(Vec2);
            out[0] = v.x.to_bits() as u64 | (v.y.to_bits() as u64) << 32;
            out[1] = 0;
        }
        FieldKind::Quat => gobo::codec::write_quat(get!(Quat).to_array(), out),
        FieldKind::Entity => {
            out[0] = v
                .try_downcast_ref::<Entity>()
                .copied()
                .unwrap_or(Entity::PLACEHOLDER)
                .to_bits()
        }
        FieldKind::Str => {
            out[0] = v
                .try_downcast_ref::<String>()
                .map_or(0, |s| crate::text::intern(s))
        }
    }
}

fn write_field(kind: FieldKind, v: &mut dyn PartialReflect, w: &[u64]) {
    macro_rules! set {
        ($t:ty, $val:expr) => {
            if let Some(x) = v.try_downcast_mut::<$t>() {
                *x = $val;
            }
        };
    }
    match kind {
        FieldKind::F32 => set!(f32, f64::from_bits(w[0]) as f32),
        FieldKind::F64 => set!(f64, f64::from_bits(w[0])),
        FieldKind::Bool => set!(bool, w[0] != 0),
        FieldKind::I32 => set!(i32, w[0] as i64 as i32),
        FieldKind::I64 => set!(i64, w[0] as i64),
        FieldKind::U32 => set!(u32, w[0] as u32),
        FieldKind::U64 => set!(u64, w[0]),
        FieldKind::Usize => set!(usize, w[0] as usize),
        FieldKind::Vec3 => set!(Vec3, Vec3::from_array(gobo::codec::read_vec3(w))),
        FieldKind::Vec2 => set!(
            Vec2,
            Vec2::new(
                f32::from_bits(w[0] as u32),
                f32::from_bits((w[0] >> 32) as u32)
            )
        ),
        FieldKind::Quat => set!(Quat, Quat::from_array(gobo::codec::read_quat(w))),
        FieldKind::Entity => set!(Entity, Entity::from_bits(w[0])),
        FieldKind::Str => {
            if let Some(x) = v.try_downcast_mut::<String>() {
                let id = w[0];
                // unchanged: no allocation, no table lookup
                if crate::text::intern(x) != id {
                    *x = crate::text::resolve(id);
                }
            }
        }
    }
}

impl ComponentCodec for ReflectCodec {
    fn name(&self) -> &str {
        &self.name
    }
    fn slots(&self) -> usize {
        self.slots
    }
    fn component_id(&self) -> ComponentId {
        self.id
    }
    fn goboi(&self) -> String {
        let mut out = format!(
            "@component @module(\"{}\") struct {} {{\n",
            self.module, self.name
        );
        for (_, n, k, _) in &self.fields {
            out.push_str(&format!("    {n}: {},\n", k.gobo()));
        }
        out.push_str("}\n");
        out
    }
    unsafe fn read(&self, ptr: Ptr<'_>, out: &mut [u64]) {
        let r: &dyn Reflect =
            unsafe { &*(self.from_ptr.raw_pointer_cast())(ptr.as_ptr().cast::<()>().cast_mut()) };
        if let ReflectRef::Struct(s) = r.reflect_ref() {
            for (i, _, k, off) in &self.fields {
                if let Some(f) = s.field_at(*i) {
                    read_field(*k, f, &mut out[*off..*off + k.slots()]);
                }
            }
        }
    }
    unsafe fn write(&self, ptr: PtrMut<'_>, words: &[u64]) {
        let r: &mut dyn Reflect =
            unsafe { &mut *(self.from_ptr.raw_pointer_cast())(ptr.as_ptr().cast::<()>()) };
        if let ReflectMut::Struct(s) = r.reflect_mut() {
            for (i, _, k, off) in &self.fields {
                if let Some(f) = s.field_at_mut(*i) {
                    write_field(*k, f, &words[*off..*off + k.slots()]);
                }
            }
        }
    }
    fn insert(&self, em: &mut EntityWorldMut, words: &[u64]) {
        let fields = self.fields.clone();
        (self.insert_from)(em, &|v: &mut dyn Reflect| {
            if let ReflectMut::Struct(s) = v.reflect_mut() {
                for (i, _, k, off) in &fields {
                    if let Some(f) = s.field_at_mut(*i) {
                        write_field(*k, f, &words[*off..*off + k.slots()]);
                    }
                }
            }
        });
    }
    fn insert_default(&self, em: &mut EntityWorldMut) {
        (self.default)(em);
    }
    fn remove(&self, em: &mut EntityWorldMut) {
        (self.remove)(em);
    }
}
