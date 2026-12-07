//! `#[derive(GoboData)]`: Rust structs as runs of VM slots, with their `.goboi` declaration.
extern crate gobo_host as gobo;
use gobo_host::GoboData;

#[derive(Default, Clone, PartialEq, Debug)]
struct V3(f32, f32, f32);
impl From<V3> for [f32; 3] {
    fn from(v: V3) -> Self {
        [v.0, v.1, v.2]
    }
}
impl From<[f32; 3]> for V3 {
    fn from(a: [f32; 3]) -> Self {
        V3(a[0], a[1], a[2])
    }
}
#[derive(Default, Clone, Copy, PartialEq, Debug)]
struct Id(u64);
impl Id {
    fn to_bits(self) -> u64 {
        self.0
    }
    fn from_bits(b: u64) -> Id {
        Id(b)
    }
}

#[derive(GoboData, Default, Clone, PartialEq, Debug)]
struct Stats {
    hp: f32,
    level: i32,
    alive: bool,
}

#[derive(GoboData, Default, Clone, PartialEq, Debug)]
#[gobo(component, name = "Body")]
struct BodyRs {
    #[gobo(vec3)]
    pos: V3,
    #[gobo(entity)]
    owner: Id,
    #[gobo(nested)]
    stats: Stats,
    #[gobo(skip)]
    cache: Vec<u8>,
}

#[test]
fn slots_goboi_and_round_trip() {
    assert_eq!(Stats::SLOTS, 3);
    assert_eq!(BodyRs::SLOTS, 2 + 1 + 3);
    assert_eq!(
        Stats::goboi(),
        "@module(\"derive\") struct Stats {\n    hp: float,\n    level: int,\n    alive: bool,\n}\n"
    );
    assert_eq!(
        BodyRs::goboi(),
        "@module(\"derive\") struct Stats {\n    hp: float,\n    level: int,\n    alive: bool,\n}\n@component @module(\"derive\") struct Body {\n    pos: Vec3,\n    owner: Entity,\n    stats: Stats,\n}\n"
    );
    let b = BodyRs {
        pos: V3(1.0, -2.5, 3.0),
        owner: Id(0xABCD_0000_0001),
        stats: Stats {
            hp: 12.5,
            level: -3,
            alive: true,
        },
        cache: vec![1, 2, 3],
    };
    let mut w = [0u64; 6];
    b.to_words(&mut w);
    let mut back = BodyRs::default();
    back.apply_words(&w);
    assert_eq!(back.pos, b.pos);
    assert_eq!(back.owner, b.owner);
    assert_eq!(back.stats, b.stats);
    assert!(back.cache.is_empty(), "a skipped field is not touched");
}

#[test]
fn the_generated_declaration_compiles_in_gobo() {
    let iface = BodyRs::goboi(); // the nested `Stats` comes with it
    let src = "use derive::Body\nfn f(b: Body) -> float { b.stats.hp + b.pos.x }";
    let prog = gobo_host::gobo_core::compile_with_interface(src, &iface, &[]).unwrap();
    assert!(prog.func_index("f").is_some());
    assert!(
        prog.ecs
            .components
            .iter()
            .any(|c| c.name == "Body" && c.host)
    );
}
