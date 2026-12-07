//! `use asset "path" as name` (L4b): the schema of a project asset as types of the script, from a
//! host-supplied provider. Typed errors, dependencies for hot reload, the RON provider.
use gobo_core::analysis::analyze_with_assets;
use gobo_core::assets::{
    AssetEvent, AssetField, AssetSchema, AssetSchemaProvider, RonAssets, TestAssets, stale,
};
use gobo_core::schema::Value;
use gobo_core::vm::{Limits, Vm};
use gobo_core::{check_source_assets, compile_with_assets};
use gobo_syntax::{Diagnostic, parse_module};
use std::sync::Arc;

fn compile(
    src: &str,
    p: &dyn AssetSchemaProvider,
) -> Result<gobo_core::bytecode::Program, Vec<Diagnostic>> {
    compile_with_assets(src, "", &[], p)
}

fn errors(src: &str, p: &dyn AssetSchemaProvider) -> Vec<Diagnostic> {
    compile(src, p).expect_err("expected a compile error")
}

fn run(src: &str, p: &dyn AssetSchemaProvider, f: &str) -> Value {
    let prog = compile(src, p)
        .unwrap_or_else(|d| panic!("{}", gobo_core::render_diagnostics("t", src, &d)));
    let mut vm = Vm::new(Arc::new(prog), vec![], Limits::default()).unwrap();
    let id = vm.program().func_index(f).unwrap();
    vm.call_values_hostless(id, &[]).unwrap()
}

const SCRIPT: &str = r#"
use math::{Color, Vec3}
use asset "materials/crystal.mat.ron" as crystal
use asset "vfx/beam_hit.vfx.ron" as beam_hit

fn glow_of(k: float) -> float {
    let inst = crystal::Instance { glow: k * 4.0, tint: Color { r: 1.0, g: 0.0, b: 0.0, a: 1.0 } }
    inst.glow
}
fn intensity() -> float {
    // `intensity` has a default: the literal may leave it out
    let p = beam_hit::Params { tint: Color { r: 1.0, g: 1.0, b: 1.0, a: 1.0 } }
    p.intensity
}
fn energy(h: beam_hit::Hit) -> float { h.energy * 2.0 }
fn hit_energy() -> float { energy(beam_hit::Hit { energy: 1.5, at: Vec3::new(0.0, 1.0, 0.0) }) }
"#;

#[test]
fn the_syntax_is_accepted_and_lowered() {
    let p = parse_module(SCRIPT);
    assert!(p.diagnostics.is_empty(), "{:?}", p.diagnostics);
    let uses: Vec<_> = p
        .module
        .items
        .iter()
        .filter_map(|i| match i {
            gobo_syntax::ast::Item::UseAsset(u) => Some((u.path.clone(), u.alias.name.clone())),
            _ => None,
        })
        .collect();
    assert_eq!(
        uses,
        vec![
            (
                "materials/crystal.mat.ron".to_string(),
                "crystal".to_string()
            ),
            ("vfx/beam_hit.vfx.ron".to_string(), "beam_hit".to_string())
        ]
    );
}

#[test]
fn instance_params_and_events_are_typed_structs() {
    let p = TestAssets::demo();
    let src = format!("{SCRIPT}\nfn a() -> float {{ glow_of(0.5) }}\n");
    assert_eq!(run(&src, &p, "a"), Value::Float(2.0));
    assert_eq!(run(&src, &p, "intensity"), Value::Float(1.0));
    assert_eq!(run(&src, &p, "hit_energy"), Value::Float(3.0));
}

#[test]
fn two_assets_may_both_have_an_instance_type() {
    let p = TestAssets::demo();
    let src = r#"
use math::Color
use asset "materials/crystal.mat.ron" as crystal
use asset "materials/dissolve.mat.ron" as dissolve
fn f() -> float {
    let a = crystal::Instance { glow: 1.0, tint: Color { r: 0.0, g: 0.0, b: 0.0, a: 1.0 } }
    let b = dissolve::Instance { threshold: 2.0 }
    a.glow + b.threshold
}
"#;
    assert_eq!(run(src, &p, "f"), Value::Float(3.0));
}

#[test]
fn a_field_that_does_not_exist_is_a_typed_error_with_a_suggestion() {
    let p = TestAssets::demo();
    let src = r#"
use asset "materials/crystal.mat.ron" as crystal
fn f(i: crystal::Instance) -> float { i.glwo }
"#;
    let d = errors(src, &p);
    let e = d
        .iter()
        .find(|d| d.message.contains("glwo"))
        .expect("an error about glwo");
    assert!(e.help.as_deref().unwrap_or("").contains("glow"), "{e:?}");
    // and in a literal
    let src = r#"
use math::Color
use asset "materials/crystal.mat.ron" as crystal
fn f() -> crystal::Instance { crystal::Instance { glwo: 1.0, tint: Color { r: 0.0, g: 0.0, b: 0.0, a: 1.0 } } }
"#;
    let d = errors(src, &p);
    assert!(d.iter().any(|d| d.message.contains("glwo")), "{d:?}");
}

#[test]
fn a_wrongly_typed_field_is_a_type_error() {
    let p = TestAssets::demo();
    let src = r#"
use math::Color
use asset "materials/crystal.mat.ron" as crystal
fn f() -> float {
    let i = crystal::Instance { glow: "bright", tint: Color { r: 0.0, g: 0.0, b: 0.0, a: 1.0 } }
    i.glow
}
"#;
    let d = errors(src, &p);
    assert!(d.iter().any(|d| d.message.contains("float")), "{d:?}");
}

#[test]
fn a_missing_asset_is_e0241_on_the_path_with_a_near_miss() {
    let p = TestAssets::demo();
    let src = "use asset \"materials/cristal.mat.ron\" as c\nfn f() {}\n";
    let d = errors(src, &p);
    let e = d.iter().find(|d| d.code == "E0241").unwrap();
    assert!(e.message.contains("does not exist"), "{e:?}");
    assert!(
        e.help
            .as_deref()
            .unwrap()
            .contains("materials/crystal.mat.ron"),
        "{e:?}"
    );
    // the span is the path literal
    assert_eq!(
        &src[e.span.start as usize..e.span.end as usize],
        "\"materials/cristal.mat.ron\""
    );
}

#[test]
fn a_type_the_asset_does_not_provide_says_what_it_does() {
    let p = TestAssets::demo();
    let src = r#"
use asset "materials/crystal.mat.ron" as crystal
fn f(h: crystal::Hit) {}
"#;
    let d = errors(src, &p);
    let e = d.iter().find(|d| d.code == "E0122").expect("E0122");
    assert!(e.message.contains("has no `Hit`"), "{e:?}");
    let help = e.help.as_deref().unwrap();
    assert!(
        help.contains("crystal::Instance") && help.contains("crystal::Params"),
        "{e:?}"
    );
}

#[test]
fn without_a_provider_use_asset_is_an_error_not_a_crash() {
    let src = "use asset \"materials/crystal.mat.ron\" as crystal\nfn f() {}\n";
    let d = check_source_assets(src, None, &[], true, None)
        .err()
        .unwrap();
    assert!(
        d.iter()
            .any(|d| d.code == "E0241" && d.message.contains("no asset provider")),
        "{d:?}"
    );
}

#[test]
fn a_duplicate_alias_is_e0242() {
    let p = TestAssets::demo();
    let src = "use asset \"materials/crystal.mat.ron\" as a\nuse asset \"materials/dissolve.mat.ron\" as a\nfn f() {}\n";
    let d = errors(src, &p);
    assert!(d.iter().any(|d| d.code == "E0242"), "{d:?}");
}

#[test]
fn a_schema_that_is_not_valid_gobo_is_reported_on_the_use() {
    let p = TestAssets::new().with(
        "m.ron",
        AssetSchema {
            kind: "material".into(),
            instance: Some(vec![AssetField::new("glow", "flot")]),
            ..AssetSchema::default()
        },
    );
    let src = "use asset \"m.ron\" as m\nfn f(i: m::Instance) {}\n";
    let d = errors(src, &p);
    let e = d
        .iter()
        .find(|d| d.message.contains("flot"))
        .expect("an error about flot");
    assert!(
        e.message.contains("in the schema of asset \"m.ron\""),
        "{e:?}"
    );
    // moved onto the path literal, inside the user's text
    assert!((e.span.end as usize) <= src.len(), "{e:?}");

    let p = TestAssets::new().with(
        "m.ron",
        AssetSchema {
            instance: Some(vec![AssetField::new("a b", "float")]),
            ..AssetSchema::default()
        },
    );
    let d = errors(src, &p);
    assert!(d.iter().any(|d| d.code == "E0243"), "{d:?}");
}

#[test]
fn dependencies_are_recorded_and_a_changed_schema_is_stale() {
    let p = TestAssets::demo();
    let prog = compile(SCRIPT, &p).unwrap();
    assert_eq!(prog.asset_deps.len(), 2);
    let d = &prog.asset_deps[0];
    assert_eq!(
        (d.path.as_str(), d.alias.as_str()),
        ("materials/crystal.mat.ron", "crystal")
    );
    assert_eq!(d.provides, vec!["Instance", "Params"]);
    assert!(stale(&prog.asset_deps, &p).is_empty());

    // rename a field of the crystal material: the script needs a reload
    let mut changed = TestAssets::demo();
    changed
        .assets
        .get_mut("materials/crystal.mat.ron")
        .unwrap()
        .instance = Some(vec![
        AssetField::new("shine", "float").with_default("0.0"),
        AssetField::new("tint", "Color"),
    ]);
    let s = stale(&prog.asset_deps, &changed);
    assert_eq!(s.len(), 1);
    assert_eq!(s[0].alias, "crystal");
    // and the reload now fails with the field's name in the error
    let d = errors(SCRIPT, &changed);
    assert!(d.iter().any(|d| d.message.contains("glow")), "{d:?}");
    // an asset that vanished is stale too
    let gone = TestAssets::new();
    assert_eq!(stale(&prog.asset_deps, &gone).len(), 2);
}

#[test]
fn the_analysis_keeps_going_and_reports_in_user_offsets() {
    let p = TestAssets::demo();
    let src = "use asset \"nope.ron\" as n\nuse asset \"materials/crystal.mat.ron\" as c\nfn f(i: c::Instance) -> float { i.glwo }\n";
    let parsed = parse_module(src);
    let a = analyze_with_assets(&parsed, None, &[], true, Some(&p));
    assert!(a.diagnostics.iter().any(|d| d.code == "E0241"));
    assert!(a.diagnostics.iter().any(|d| d.message.contains("glwo")));
    for d in &a.diagnostics {
        assert!(
            (d.span.end as usize) <= src.len(),
            "{d:?} is outside the file"
        );
    }
    // the dependency of the asset that resolved is recorded even though another failed
    assert_eq!(a.hir.asset_deps.len(), 1);
}

#[test]
fn the_ron_provider_reads_a_schema_description() {
    let text = r#"
(assets: {
    "materials/crystal.mat.ron": (
        kind: "material",
        instance: [(name: "glow", ty: "float", default: "0.0"), (name: "tint", ty: "Color")],
    ),
    "vfx/beam_hit.vfx.ron": (
        kind: "vfx",
        params: [(name: "intensity", ty: "float", default: "1.0"), (name: "tint", ty: "Color")],
        events: { "Hit": [(name: "energy", ty: "float"), (name: "at", ty: "Vec3")] },
    ),
})
"#;
    let ron = RonAssets::from_text(text).unwrap();
    assert_eq!(ron.len(), 2);
    let s = ron.schema("vfx/beam_hit.vfx.ron").unwrap();
    assert_eq!(s.kind, "vfx");
    assert_eq!(s.events.len(), 1);
    assert_eq!(
        s.events[0],
        AssetEvent {
            name: "Hit".into(),
            fields: vec![
                AssetField::new("energy", "float"),
                AssetField::new("at", "Vec3")
            ],
        }
    );
    assert!(s.instance.is_none());
    assert_eq!(
        ron.paths("materials/"),
        vec!["materials/crystal.mat.ron".to_string()]
    );
    // it is the same schema the test provider has, so the same script compiles and runs
    let src = format!("{SCRIPT}\nfn a() -> float {{ glow_of(0.5) }}\n");
    assert_eq!(run(&src, &ron, "a"), Value::Float(2.0));
    assert_eq!(run(&src, &ron, "intensity"), Value::Float(1.0));
    // a broken file is an error with a message, not a panic
    assert!(RonAssets::from_text("(assets: 3)").is_err());
    assert!(RonAssets::from_text("nonsense").is_err());
    assert!(RonAssets::from_text("").is_err());
}

#[test]
fn the_fingerprint_changes_with_any_part_of_the_schema() {
    let base = TestAssets::demo().schema("vfx/beam_hit.vfx.ron").unwrap();
    let f0 = base.fingerprint();
    let mut s = base.clone();
    s.events[0].fields[0].ty = "int".into();
    assert_ne!(s.fingerprint(), f0);
    let mut s = base.clone();
    s.params.as_mut().unwrap()[1].default = None;
    assert_ne!(s.fingerprint(), f0);
    assert_eq!(base.clone().fingerprint(), f0);
}

#[test]
fn an_asset_type_resolves_inside_a_behaviour() {
    let p = TestAssets::demo();
    let src = r#"
use ecs::{@component, @behaviour}
use math::{Quat, Vec3}
@component struct Transform { translation: Vec3, rotation: Quat, scale: Vec3 }
use asset "vfx/beam_hit.vfx.ron" as beam_hit
@behaviour
struct Target {
    var charge: float = 0.0
}

impl Target {
    fn absorb(var self, hit: beam_hit::Hit) { self.charge += hit.energy }
}
"#;
    let d = compile(src, &p);
    if let Err(d) = d {
        assert!(
            !d.iter().any(|d| d.message.contains("beam_hit::Hit")),
            "{d:?}"
        );
    }
}
