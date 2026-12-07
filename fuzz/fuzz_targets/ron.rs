//! The exported value grammar: any text read against a schema is a value or an error.
#![no_main]
use libfuzzer_sys::fuzz_target;
use std::sync::OnceLock;

const SRC: &str = "use ecs::Entity\nuse editor::{Curve, Gradient}\nuse math::{Color, Vec3}\nuse editor::@data\n\nenum M { A, B(float), C { x: int, s: string } }\n@data struct W { export a: float = 1.0\n export b: [Vec3] = []\n export c: string? = none\n export d: Color = Color { r: 1.0, g: 1.0, b: 1.0, a: 1.0 }\n export p: Asset<Vfx>\n export m: M = M::A\n export t: (int, string) = (1, \"a\")\n export e: Entity\n export k: Curve = Curve { keys: [] }\n export g: Gradient = Gradient { stops: [] }\n export mm: Map<string, int> = {}\n export ss: Set<int> = {} }";

fuzz_target!(|data: &[u8]| {
    static T: OnceLock<gobo_core::schema::TypeTable> = OnceLock::new();
    let t = T.get_or_init(|| gobo_core::schema::type_table("w", SRC, &[]).unwrap());
    let text = String::from_utf8_lossy(data);
    if let Ok(v) = t.read_instance("W", &text) {
        let w = t.write_instance("W", &v).unwrap();
        assert_eq!(t.read_instance("W", &w).unwrap(), v);
    }
});
