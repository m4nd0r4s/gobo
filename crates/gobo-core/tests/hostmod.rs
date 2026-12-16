//! L4f: the ECS vocabulary and `wait` come from host modules (`use ecs::..`, `use time::..`), the
//! L4e keywords are errors with a migration fix, and `gobo migrate` rewrites them losslessly.
use gobo_core::{compile_with_interface, migrate};

const IFACE: &str =
    "@component struct Transform { translation: Vec3, rotation: Quat, scale: Vec3 }\n";

fn codes(src: &str) -> Vec<String> {
    match compile_with_interface(src, IFACE, &[]) {
        Ok(_) => vec![],
        Err(d) => d.into_iter().map(|d| d.code.to_string()).collect(),
    }
}

const OLD: &str = "// a door\ncomponent Hp { cur: float = 1.0 }\n\nbehaviour Door requires Transform {\n    export speed: float = 2.0\n    var t: float = 0.0\n    // each frame\n    on update(dt: float) { t += dt * speed }\n    coro run() { loop { wait(1.0) } }\n}\n\n@schedule(FixedUpdate) @after(other)\nsystem heal(dt: float) {\n    for (var h) in query<mut Hp>() { h.cur += dt }\n}\n\nsystem other(dt: float) { }\n";

#[test]
fn the_old_keywords_are_an_error_with_a_migration_fix() {
    let d = compile_with_interface(OLD, IFACE, &[]).unwrap_err();
    assert!(d.iter().all(|d| d.code == "E0260"), "{d:?}");
    let fix = &d[0].fixes[0];
    assert!(fix.title.contains("Migrate"));
    let fixed = migrate::apply(OLD, &fix.edits);
    assert_eq!(codes(&fixed), Vec::<String>::new(), "{fixed}");
}

#[test]
fn migration_is_lossless_and_idempotent() {
    let new = migrate::migrate(OLD);
    assert!(new.contains("// a door"), "{new}");
    assert!(
        new.contains("    // each frame\n    @on(update) fn update(var self, dt: float)"),
        "{new}"
    );
    assert!(
        new.contains("@behaviour(requires: [Transform])\nstruct Door"),
        "{new}"
    );
    assert!(new.contains("@on(run) coro run(var self)"), "{new}");
    assert!(
        new.contains("use ecs::{query, @component, @system, @behaviour, @on}"),
        "{new}"
    );
    assert!(new.contains("use time::wait"), "{new}");
    assert!(
        new.contains("@system(FixedUpdate, after: [other]) fn heal(dt: float)"),
        "{new}"
    );
    assert_eq!(codes(&new), Vec::<String>::new(), "{new}");
    assert!(new.contains("for (h) in query<mut Hp>()"), "{new}");
    assert_eq!(migrate::migrate(&new), new);
}

#[test]
fn a_variant_may_be_called_like_a_type_of_a_module() {
    let src = "enum Page { Entity, Color }\nfn first() -> Page { Page::Color }\n";
    if let Err(d) = compile_with_interface(src, IFACE, &[]) {
        panic!("{:?}", d.iter().map(|d| &d.message).collect::<Vec<_>>());
    }
}

#[test]
fn host_names_need_their_import() {
    let src =
        "@component struct A { x: float = 0.0 }\n@system fn s() { for a in query<A>() { } }\n";
    let d = compile_with_interface(src, IFACE, &[]).unwrap_err();
    let msgs: Vec<_> = d.iter().map(|d| (d.code, d.message.clone())).collect();
    assert!(
        msgs.iter()
            .any(|(c, m)| *c == "E0258" && m.contains("component")),
        "{msgs:?}"
    );
    assert!(msgs.iter().any(|(_, m)| m.contains("system")), "{msgs:?}");
    assert!(msgs.iter().any(|(_, m)| m.contains("query")), "{msgs:?}");
    // the quick fix adds the line
    let fix = &d[0].fixes[0];
    assert!(fix.edits[0].1.contains("use ecs::"), "{:?}", fix.edits);
    // `wait` is `time`'s
    let w = "coro fn c() { wait(1.0) }\n";
    let d = compile_with_interface(w, IFACE, &[]).unwrap_err();
    assert!(d[0].message.contains("time"), "{d:?}");
    assert_eq!(
        codes("use time::wait\ncoro fn c() { wait(1.0) }\n"),
        Vec::<String>::new()
    );
}

#[test]
fn a_glob_import_and_companion_attributes() {
    let src = "use ecs::*\n@component struct A { x: float = 0.0 }\n@system(PostUpdate) \nfn s() { for a in query<A>() { } }\n";
    assert_eq!(codes(src), Vec::<String>::new());
    // the schedule and the order are arguments of `@system`
    let src = "use ecs::{@component, @system, query}\n@component struct A { x: float = 0.0 }\n@system(PostUpdate) \nfn s() { for a in query<A>() { } }\n";
    assert_eq!(codes(src), Vec::<String>::new());
}

#[test]
fn an_import_of_a_name_the_module_lacks_is_an_error() {
    let d = compile_with_interface("use ecs::spwan\n", IFACE, &[]).unwrap_err();
    assert_eq!(d[0].code, "E0257");
    assert!(d[0].help.as_deref().unwrap_or("").contains("spawn"));
}

#[test]
fn hooks_get_injected_parameters() {
    let src = "use ecs::{@behaviour, @on, Entity}\n\n@behaviour(requires: [Transform])\nstruct B {\n    export speed: float = 1.0\n    var angle: float = 0.0\n}\n\nimpl B {\n    @on(update)\n    fn update(var self, dt: float, var t: Transform, e: Entity) {\n        t.translation.x += dt * self.speed\n    }\n    @on(despawn) fn cleanup(self) { }\n}\n";
    assert_eq!(codes(src), Vec::<String>::new(), "{src}");
    // a component the behaviour does not require cannot be injected
    let bad = src.replace("requires: [Transform]", "requires: []");
    assert!(!codes(&bad).is_empty());
}

#[test]
fn a_script_resource_must_be_plain_data() {
    // bead .101: a `string` field in a script resource used to crash the VM
    let src = "use ecs::{@resource, res}\n@resource struct Names { who: string = \"a\" }\nfn f() -> int { 1 }\n";
    let d = compile_with_interface(src, IFACE, &[]).unwrap_err();
    assert!(
        d.iter()
            .any(|d| d.code == "E0226" && d.message.contains("resource `Names`")),
        "{d:?}"
    );
    let ok = "use ecs::@resource\n@resource struct Score { n: int = 0 }\n";
    assert!(compile_with_interface(ok, IFACE, &[]).is_ok());
}

#[test]
fn a_system_is_one_attribute_with_arguments() {
    let head = "use ecs::{@component, @system, query}\n@component struct A { x: float = 0.0 }\n";
    let ok = format!(
        "{head}@system fn a() {{ for x in query<A>() {{ }} }}\n@system(FixedUpdate, before: [a]) fn b() {{ for x in query<A>() {{ }} }}\n@system(PostUpdate, after: [a, b]) fn c() {{ for x in query<A>() {{ }} }}\n"
    );
    assert_eq!(codes(&ok), Vec::<String>::new());
    // a schedule the host does not have, an unknown argument, a system that does not exist
    assert!(
        !codes(&format!(
            "{head}@system(Sometimes) fn a() {{ for x in query<A>() {{ }} }}\n"
        ))
        .is_empty()
    );
    let d = compile_with_interface(
        &format!("{head}@system(Update, wait: 1) fn a() {{ }}\n"),
        IFACE,
        &[],
    )
    .unwrap_err();
    assert!(d.iter().any(|d| d.code == "E0262"), "{d:?}");
    // the old companion attributes are an error with the migration fix
    let old =
        format!("{head}@schedule(PostUpdate)\n@system fn a() {{ for x in query<A>() {{ }} }}\n");
    let d = compile_with_interface(&old, IFACE, &[]).unwrap_err();
    assert_eq!(d[0].code, "E0260");
    let fixed = migrate::apply(&old, &d[0].fixes[0].edits);
    assert!(fixed.contains("@system(PostUpdate) fn a()"), "{fixed}");
    assert_eq!(codes(&fixed), Vec::<String>::new());
}

#[test]
fn l4g_migration_rewrites_the_moved_free_functions() {
    let old = "use ecs::{res, set_res, system, component, insert, remove}\n\n@component struct A { x: float = 0.0 }\n@resource struct G { n: int = 0 }\n@system fn s(dt: float) {\n    let xs = [3, 1, 2]\n    let ys = sort_by(filter(xs, |x| x > 1), |x| x)\n    var g = res<G>()\n    g.n = math::imin(g.n, 4) + range(3).len() + ys.len()\n    set_res(g)\n    for e in query<Entity>(with: A) { insert(e, A { x: 1.0 }); remove(e, A); trigger(e, Ping {}) }\n}\n";
    let new = migrate::migrate(old);
    assert!(
        new.contains("xs.filter(|x| x > 1).sorted_by(|x| x)"),
        "{new}"
    );
    assert!(new.contains("var g = res<mut G>()"), "{new}");
    assert!(!new.contains("set_res"), "{new}");
    assert!(new.contains("math::min(g.n, 4)"), "{new}");
    assert!(new.contains("math::range(3).len()"), "{new}");
    assert!(new.contains("use math"), "{new}");
    assert!(new.contains("e.insert(A { x: 1.0 })"), "{new}");
    assert!(new.contains("e.remove<A>()"), "{new}");
    assert!(new.contains("e.trigger(Ping {})"), "{new}");
    assert!(
        new.contains("use ecs::{res, insert_res, @system, @component}"),
        "{new}"
    );
    assert_eq!(migrate::migrate(&new), new, "idempotent");
    // the old spelling is an error with the migration as its fix
    let d = gobo_core::compile_with_interface(old, IFACE, &[]).unwrap_err();
    assert!(d.iter().any(|d| d.code == "E0261"), "{d:?}");
}

#[test]
fn types_are_imported_from_their_module() {
    // the language's own value types come from `math`, `time`, `editor` and `ecs`
    let src = "fn f(e: Entity, t: Timer) -> Vec3 { Vec3::new(1, 2, 3) }\n";
    let d = compile_with_interface(src, IFACE, &[]).unwrap_err();
    let names: Vec<_> = d.iter().map(|d| d.message.clone()).collect();
    assert!(
        names
            .iter()
            .any(|m| m.contains("`Vec3` comes from the module `math`")),
        "{names:?}"
    );
    assert!(
        names
            .iter()
            .any(|m| m.contains("`Entity` comes from the module `ecs`"))
    );
    assert!(
        names
            .iter()
            .any(|m| m.contains("`Timer` comes from the module `time`"))
    );
    let ok = "use math::Vec3\nuse ecs::Entity\nuse time::Timer\nfn f(e: Entity, t: Timer) -> Vec3 { Vec3::new(1, 2, 3) }\n";
    compile_with_interface(ok, IFACE, &[]).unwrap_or_else(|d| panic!("{d:?}"));
    // a type the interface places in a module (`@module("bevy")`) is imported from it too
    let iface = format!("{IFACE}\n@component @module(\"bevy\") struct Name {{ id: int }}\n");
    let uses = "use ecs::@behaviour\n@behaviour(requires: [Name])\nstruct B { }\n";
    let d = compile_with_interface(uses, &iface, &[]).unwrap_err();
    assert!(
        d.iter()
            .any(|d| d.message.contains("`Name` comes from the module `bevy`")),
        "{d:?}"
    );
    let fixed = format!("use bevy::Name\n{uses}");
    compile_with_interface(&fixed, &iface, &[]).unwrap_or_else(|d| panic!("{d:?}"));
    // the migration adds the line
    let new = migrate::migrate("fn f() -> Vec3 { Vec3::new(1, 2, 3) }\n");
    assert!(new.starts_with("use math::Vec3"), "{new}");
}

#[test]
fn data_validate_and_test_are_attributes_of_the_editor_module() {
    let old = "data Weapon { @range(0, 10) export dmg: float = 1.0 }\nvalidate Weapon(self) -> [Problem] { [] }\ntest \"it works\" { assert(1 == 1) }\n";
    let d = compile_with_interface(old, IFACE, &[]).unwrap_err();
    assert!(d.iter().any(|d| d.code == "E0261"), "{d:?}");
    let new = migrate::migrate(old);
    assert!(new.contains("@data struct Weapon"), "{new}");
    assert!(
        new.contains("@validate(Weapon) fn validate_weapon(self) -> [Problem]"),
        "{new}"
    );
    assert!(new.contains("@test(\"it works\") fn it_works()"), "{new}");
    assert!(new.contains("use editor::{@range, Problem}"), "{new}");
    assert!(
        new.contains("use editor::{@data, @test, @validate}"),
        "{new}"
    );
    compile_with_interface(&new, IFACE, &[]).unwrap_or_else(|d| panic!("{d:?}\n{new}"));
    assert_eq!(migrate::migrate(&new), new, "idempotent");
    // without the import the attributes are errors with a fix
    let d = compile_with_interface("@test fn t() { }\n", IFACE, &[]).unwrap_err();
    assert!(
        d.iter().any(|d| d
            .message
            .contains("`@test` comes from the host module `editor`")),
        "{d:?}"
    );
}

#[test]
fn a_host_module_can_be_used_by_a_qualified_path() {
    let ok = "use time\nuse ecs\nuse ecs::@component\n\n@component struct A { x: float = 0.0 }\ncoro fn c() { time::wait(1.0)\n ecs::spawn(A { x: 1.0 }) }\n";
    compile_with_interface(ok, IFACE, &[]).unwrap_or_else(|d| panic!("{d:?}"));
    // without the `use` it is the usual error
    let bad = "coro fn c() { time::wait(1.0) }\n";
    let d = compile_with_interface(bad, IFACE, &[]).unwrap_err();
    assert!(d.iter().any(|d| d.code == "E0256"), "{d:?}");
}
