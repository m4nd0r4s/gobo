//! The plain numbers of script components, read and written from Rust by name without going through `Value`: what a game that
//! copies the state of its creatures over a network, or to a file, does many times a second.
use crate::runtime::GoboRuntime;
use bevy::ecs::component::ComponentId;
use bevy::prelude::*;
use gobo_core::ty::Ty;

/// Where one number of a flat component is, and how it is kept.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fact {
    /// An `int`, a `bool`, an entity (read and write its word as it is: the bits do not fit a number) or an enum without payloads (the number of its variant).
    Whole(usize),
    Float(usize),
    /// A coordinate of a `Vec3` (0 x, 1 y, 2 z).
    Axis(usize, u8),
}

impl Fact {
    pub fn get(self, words: &[u64]) -> f64 {
        match self {
            Fact::Whole(at) => words[at] as i64 as f64,
            Fact::Float(at) => f64::from_bits(words[at]),
            Fact::Axis(at, axis) => {
                let half = words[at + axis as usize / 2] >> (32 * (axis % 2));
                f32::from_bits(half as u32) as f64
            }
        }
    }
    pub fn set(self, words: &mut [u64], value: f64) {
        match self {
            Fact::Whole(at) => words[at] = value.round() as i64 as u64,
            Fact::Float(at) => words[at] = value.to_bits(),
            Fact::Axis(at, axis) => {
                let (at, shift) = (at + axis as usize / 2, 32 * (axis % 2));
                let half = ((value as f32).to_bits() as u64) << shift;
                words[at] = words[at] & !(0xffff_ffff << shift) | half;
            }
        }
    }
}

impl GoboRuntime {
    /// The number `field` of the script component `component` (`core::Mover`, `speed`; `knock.x` for a coordinate).
    pub fn fact(&self, component: &str, field: &str) -> Option<Fact> {
        let prog = self.program()?;
        let Ty::Struct(id) = prog.struct_ty(component)? else {
            return None;
        };
        let (field, axis) = match field.split_once('.') {
            Some((field, axis)) => (field, ["x", "y", "z"].iter().position(|a| *a == axis)),
            None => (field, None),
        };
        let info = prog.structs[id as usize]
            .fields
            .iter()
            .find(|f| f.name == field)?;
        let at = info.offset as usize;
        match (info.ty, axis) {
            (Ty::Int | Ty::Bool | Ty::Entity, None) => Some(Fact::Whole(at)),
            (Ty::Enum(e), None) if !prog.tab.enums[e as usize].payload => Some(Fact::Whole(at)),
            (Ty::Float, None) => Some(Fact::Float(at)),
            (Ty::Vec3, Some(axis)) => Some(Fact::Axis(at, axis as u8)),
            _ => None,
        }
    }
    /// The words of the script component `name` of `e`.
    pub fn words(&self, world: &World, e: Entity, name: &str) -> Option<Vec<u64>> {
        let codec = self.codec(name)?;
        let at = world.get_entity(e).ok()?;
        let at = at.get_by_id(codec.component_id()).ok()?;
        let mut words = vec![0u64; codec.slots()];
        // SAFETY: a live component of the codec's type
        unsafe { codec.read(at, &mut words) };
        Some(words)
    }
    /// Puts back words read with [`GoboRuntime::words`] and changed by [`Fact::set`]. False when `e` has no such component.
    pub fn set_words(&self, world: &mut World, e: Entity, name: &str, words: &[u64]) -> bool {
        let Some(codec) = self.codec(name) else {
            return false;
        };
        let id: ComponentId = codec.component_id();
        let Ok(mut body) = world.get_entity_mut(e) else {
            return false;
        };
        if words.len() != codec.slots() || !body.contains_id(id) {
            return false;
        }
        codec.insert(&mut body, words);
        true
    }
    /// Takes the script component `name` off `e`.
    pub fn remove_component(&self, world: &mut World, e: Entity, name: &str) {
        if let Some(codec) = self.codec(name)
            && let Ok(mut body) = world.get_entity_mut(e)
        {
            body.remove_by_id(codec.component_id());
        }
    }
}
