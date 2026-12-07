//! L4d: half-written files never panic the linker or the checker. Bytes of the files of a project are
//! cut, inserted and dropped at random (a fixed seed) and the project is checked each time.
use gobo_core::check_project;
use gobo_core::project::ProjectSource;

const IFACE: &str = "use math::{Quat, Vec3}\n\n@component struct Transform { translation: Vec3, rotation: Quat, scale: Vec3 }\n";

const FILES: [(&str, &str); 3] = [
    (
        "bullets",
        "use ecs::@component\n\n@component struct Bullet { vx: float = 60.0 }\nenum Kind { Slow, Fast(n: int) }\nfn spawn(k: Kind) -> Bullet { Bullet { vx: 1.0 } }\nimpl Bullet { fn speed(self) -> float { self.vx } }\n",
    ),
    (
        "player",
        "use bullets::{Bullet, Kind, spawn}\nuse bullets\nuse ecs::{query, @system, @behaviour, @on}\n@system fn fly(dt: float) {\n    for b in query<mut Bullet>() { b.vx = bullets::spawn(Kind::Fast(2)).vx }\n}\n@behaviour\nstruct P { var k: Kind = Kind::Slow }\n\nimpl P {\n @on(update) fn update(var self, dt: float) { match self.k { Kind::Slow => {}, Kind::Fast(n) => { let x = n } } }\n}\n",
    ),
    (
        "enemies::formation",
        "use bullets::*\nuse player::P\nuse ecs::spawn\nfn wave() -> [Bullet] { var out: [Bullet] = []\n out.push(spawn(Kind::Slow))\n out }\n",
    ),
];

#[test]
fn mutated_projects_never_panic() {
    let mut seed = 0x2545F4914F6CDD1Du64;
    let mut next = move || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };
    for _ in 0..400 {
        let mut v: Vec<(String, String)> = FILES
            .iter()
            .map(|(m, t)| (m.to_string(), t.to_string()))
            .collect();
        for _ in 0..(1 + next() % 4) {
            let t = &mut v[(next() % 3) as usize].1;
            if t.is_empty() {
                continue;
            }
            let mut at = (next() as usize) % t.len();
            while !t.is_char_boundary(at) {
                at -= 1;
            }
            match next() % 3 {
                0 => {
                    let mut end = (at + 1 + (next() % 6) as usize).min(t.len());
                    while !t.is_char_boundary(end) {
                        end += 1;
                    }
                    t.replace_range(at..end, "");
                }
                1 => t.insert_str(
                    at,
                    ["::", "use ", "{", "}", "*", "Bullet", " "][(next() % 7) as usize],
                ),
                _ => t.replace_range(at.., ""),
            }
        }
        let sources: Vec<ProjectSource> = v
            .iter()
            .map(|(m, t)| ProjectSource {
                path: format!("{m}.gobo"),
                module: m.clone(),
                text: t.clone(),
            })
            .collect();
        let _ = check_project(&sources, Some(IFACE), &[], true, None);
    }
}
