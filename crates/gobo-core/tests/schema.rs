//! The Studio-facing slice of L1: attributes, the type table, `data` types, validators and the
//! exported value grammar (RON read and write).
use gobo_core::hir::ColorSpace;
use gobo_core::schema::{TypeRef, Value, type_table};
use gobo_core::vm::{Limits, Vm, live_objects};
use gobo_core::{compile_source, render_diagnostics};
use std::sync::Arc;

const WEAPON: &str = r#"
use editor::Problem
use math::{Color, Vec3}
use editor::{@group, @range, @unit}
use editor::@data
use editor::@validate
/// Balance numbers for one weapon.
@data struct WeaponStats {
    /// Damage dealt per hit.
    export @group("Damage") @range(1, 500) @tooltip("Damage per hit")
    damage: float = 10.0
    export @group("Damage") @range(0.05, 5) @unit("s")
    cooldown: float = 0.8
    export @group("Damage") @asset_filter("vfx")
    projectile: Asset<Vfx>
    export @group("Ammo") @range(0, 100) mana_cost: int = 5
    export @group("Ammo") @range(1, 12) burst: int = 1
    export @color(hdr) tint: Color = Color { r: 1.0, g: 0.5, b: 0.2, a: 1.0 }
    export label: string = "sword"
    export offsets: [Vec3] = [Vec3::new(0, 1, 0)]
    export owner: string? = none
    internal: int = 0
}

/// Run by the Studio on save.
@validate(WeaponStats) fn validate_weapon_stats(self) -> [Problem] {
    var out: [Problem] = []
    if self.damage / self.cooldown > 400.0 {
        out.push(Problem::warn("DPS above 400: is this the final boss?", "damage"))
    }
    if self.burst > 1 and self.cooldown < 0.2 {
        out.push(Problem::error("A burst with a cooldown under 0.2 s cannot be balanced", "cooldown"))
    }
    out
}

/// Not part of any type.
fn helper(x: float) -> float { x * 2.0 }
"#;

fn table() -> gobo_core::schema::TypeTable {
    match type_table("weapon", WEAPON, &[]) {
        Ok(t) => t,
        Err(d) => panic!("{}", render_diagnostics("weapon.gobo", WEAPON, &d)),
    }
}

#[test]
fn the_type_table_describes_fields_attributes_and_defaults_without_running_code() {
    let t = table();
    assert_eq!(t.types.len(), 1);
    let w = t.find("WeaponStats").unwrap();
    assert!(w.data);
    assert_eq!(w.doc, "Balance numbers for one weapon.");
    assert_eq!(w.validator.as_deref(), Some("validate$WeaponStats"));
    let f = |n: &str| w.fields.iter().find(|f| f.name == n).unwrap();

    let damage = f("damage");
    assert_eq!(damage.ty, TypeRef::Float);
    assert_eq!(damage.default, Some(Value::Float(10.0)));
    assert_eq!(damage.attrs.range, Some((1.0, 500.0, None)));
    assert_eq!(damage.attrs.group.as_deref(), Some("Damage"));
    assert_eq!(damage.attrs.tooltip.as_deref(), Some("Damage per hit"));
    assert_eq!(damage.doc, "Damage dealt per hit.");
    assert!(damage.export);

    assert_eq!(f("cooldown").attrs.unit.as_deref(), Some("s"));
    assert_eq!(f("cooldown").attrs.range, Some((0.05, 5.0, None)));
    // an asset field with no default is required
    assert_eq!(f("projectile").ty, TypeRef::Asset("Vfx".into()));
    assert_eq!(f("projectile").default, None);
    assert_eq!(f("projectile").attrs.asset_filter.as_deref(), Some("vfx"));
    assert_eq!(f("mana_cost").ty, TypeRef::Int);
    assert_eq!(f("tint").ty, TypeRef::Color);
    assert_eq!(f("tint").attrs.color, Some(ColorSpace::Hdr));
    assert_eq!(f("tint").default, Some(Value::Color([1.0, 0.5, 0.2, 1.0])));
    assert_eq!(f("label").default, Some(Value::Str("sword".into())));
    assert_eq!(f("offsets").ty, TypeRef::List(Box::new(TypeRef::Vec3)));
    assert_eq!(
        f("offsets").default,
        Some(Value::List(vec![Value::Vec(vec![0.0, 1.0, 0.0])]))
    );
    assert_eq!(f("owner").ty, TypeRef::Option(Box::new(TypeRef::String)));
    assert_eq!(f("owner").default, Some(Value::None));
    assert!(
        !f("internal").export,
        "a field without `export` is not edited"
    );
    // functions: the helper only (validators belong to their type, the prelude is hidden)
    assert_eq!(t.fns.len(), 1);
    assert_eq!(t.fns[0].name, "helper");

    // the text forms
    let ron = t.to_ron();
    assert!(ron.contains("Data("), "{ron}");
    assert!(ron.contains("range: (1.0, 500.0)"), "{ron}");
    assert!(ron.contains("ty: Option(String), default: None"), "{ron}");
    assert!(ron.contains("ty: Asset(\"Vfx\")"), "{ron}");
    assert!(ron.contains("color: Hdr"), "{ron}");
    let json = t.to_json();
    assert!(json.contains("\"range\":[1.0,500.0,null]"), "{json}");
    assert!(json.contains("{\"asset\":\"Vfx\"}"), "{json}");
    assert!(json.starts_with("{\"version\":2,"), "{json}");
}

#[test]
fn the_table_survives_an_error_in_a_function_body() {
    let src = "use editor::@data\n\n@data struct D { export x: int = 1 }\nfn broken() -> int { missing(1) }";
    let t = type_table("m", src, &[]).expect("declarations are fine");
    assert_eq!(t.types[0].fields[0].name, "x");
    // ... but compiling the same source reports the error
    assert!(compile_source(src, &[]).is_err());
}

fn validator_problems(instance: &str) -> Vec<(i64, String, String)> {
    let t = table();
    let inst = t.read_instance("WeaponStats", instance).expect(instance);
    let prog = Arc::new(compile_source(WEAPON, &[]).unwrap());
    let before = live_objects();
    let out = {
        let mut vm = Vm::new(prog, vec![], Limits::default()).unwrap();
        let id = vm.program().func_index("validate$WeaponStats").unwrap();
        unsafe { vm.call_values(std::ptr::null_mut(), id, &[inst]).unwrap() }
    };
    assert_eq!(live_objects(), before, "the call leaked objects");
    let Value::List(items) = out else {
        panic!("a list of problems, got {out:?}")
    };
    items
        .into_iter()
        .map(|p| {
            let Value::Struct(f) = p else { panic!() };
            let get = |n: &str| f.iter().find(|(k, _)| k == n).unwrap().1.clone();
            let (Value::Int(s), Value::Str(m), Value::Str(a)) =
                (get("severity"), get("message"), get("at"))
            else {
                panic!()
            };
            (s, m, a)
        })
        .collect()
}

#[test]
fn validators_run_on_an_instance_read_from_ron() {
    // a clean instance: no problems
    assert!(validator_problems("(projectile: \"vfx/beam.vfx.ron\")").is_empty());
    // 450 / 1.0 > 400: a warning on `damage`
    let p = validator_problems("(damage: 450.0, cooldown: 1.0, projectile: \"vfx/beam.vfx.ron\")");
    assert_eq!(p.len(), 1);
    assert_eq!(p[0].0, 0);
    assert!(p[0].1.starts_with("DPS above 400"));
    assert_eq!(p[0].2, "damage");
    // a burst with a short cooldown: an error on `cooldown`
    let p = validator_problems("(burst: 4, cooldown: 0.1, projectile: \"vfx/x.vfx.ron\")");
    assert_eq!(p.len(), 1);
    assert_eq!((p[0].0, p[0].2.as_str()), (1, "cooldown"));
}

#[test]
fn instances_are_written_sparse_and_read_back_with_defaults_and_clamping() {
    let t = table();
    // `projectile` is required: the default instance does not exist until it is given
    assert!(t.default_instance("WeaponStats").is_none());
    let v = t
        .read_instance(
            "WeaponStats",
            "(damage: 9999.0, mana_cost: 7, owner: \"ada\", projectile: \"vfx/a.vfx.ron\")",
        )
        .unwrap();
    let Value::Struct(f) = &v else { panic!() };
    let get = |n: &str| f.iter().find(|(k, _)| k == n).unwrap().1.clone();
    assert_eq!(get("damage"), Value::Float(500.0), "@range clamps on load");
    assert_eq!(get("mana_cost"), Value::Int(7));
    assert_eq!(
        get("owner"),
        Value::Some(Box::new(Value::Str("ada".into())))
    );
    assert_eq!(
        get("label"),
        Value::Str("sword".into()),
        "missing fields take their default"
    );
    // written back: only what differs from the default is stored
    let text = t.write_instance("WeaponStats", &v).unwrap();
    assert_eq!(
        text,
        "(damage: 500.0, projectile: \"vfx/a.vfx.ron\", mana_cost: 7, owner: Some(\"ada\"))"
    );
    let again = t.read_instance("WeaponStats", &text).unwrap();
    assert_eq!(again, v, "read(write(v)) == v");
    // errors say what is wrong
    let e = t.read_instance("WeaponStats", "(speed: 1.0)").unwrap_err();
    assert!(e.contains("no exported field `speed`"), "{e}");
    let e = t
        .read_instance("WeaponStats", "(damage: \"hi\")")
        .unwrap_err();
    assert!(e.contains("expected a number"), "{e}");
    let e = t.read_instance("WeaponStats", "(damage: 1.0)").unwrap_err();
    assert!(e.contains("projectile"), "{e}");
    // `Srgb(..)` is accepted on read and stored linear
    let c = t
        .read_instance(
            "WeaponStats",
            "(tint: Srgb(1.0, 1.0, 1.0, 1.0), projectile: \"a\")",
        )
        .unwrap();
    let Value::Struct(f) = c else { panic!() };
    assert_eq!(
        f.iter().find(|(k, _)| k == "tint").unwrap().1,
        Value::Color([1.0, 1.0, 1.0, 1.0])
    );
}

fn codes(src: &str) -> Vec<&'static str> {
    match type_table("t", src, &[]) {
        Ok(_) => vec![],
        Err(d) => d.iter().map(|d| d.code).collect(),
    }
}

#[test]
fn attribute_and_declaration_errors() {
    assert_eq!(
        codes(
            "use editor::@range\nuse editor::@data\n\n@data struct D { export @range(0, 1) s: string = \"\" }"
        ),
        vec!["E0164"]
    );
    assert_eq!(
        codes("use editor::@data\n\n@data struct D { export @rangee(0, 1) x: float = 0.0 }"),
        vec!["E0162"]
    );
    assert_eq!(codes("struct S { export x: int = 0 }"), vec!["E0160"]);
    assert_eq!(
        codes("use editor::@data\n\nfn f() -> int { 1 }\n@data struct D { export x: int = f() }"),
        vec!["E0161"]
    );
    assert_eq!(
        codes(
            "use editor::@range\nuse editor::@data\n\n@data struct D { @range(0, 1) x: float = 0.0 }"
        ),
        vec!["E0166"]
    );
    assert_eq!(
        codes(
            "use editor::@range\nuse editor::@data\n\n@data struct D { export @range(5, 1) x: float = 0.0 }"
        ),
        vec!["E0163"]
    );
    assert_eq!(
        codes("use editor::@data\n\n@data struct D { export @color(hdr) x: float = 0.0 }"),
        vec!["E0164"]
    );
    assert_eq!(
        codes("use editor::@data\n\n@data struct D { export @asset_filter(\"a\") x: int = 0 }"),
        vec!["E0164"]
    );
    assert_eq!(
        codes(
            "use editor::@data\nuse editor::@validate\n\n@data struct D { export x: int = 0 }\n@validate(Nope) fn validate_nope(self) { [] }"
        ),
        vec!["E0170"]
    );
    assert_eq!(
        codes(
            "use editor::@data\nuse editor::@validate\n\n@data struct D { export x: int = 0 }\n@validate(D) fn validate_d(self) -> int { 1 }"
        ),
        vec!["E0171"]
    );
    assert_eq!(
        codes(
            "use editor::@data\nuse editor::@validate\n\n@data struct D { export x: int = 0 }\n@validate(D) fn validate_d(self) { [] }\n@validate(D) fn validate_d_2(self) { [] }"
        ),
        vec!["E0172"]
    );
    // the did-you-mean for an attribute
    let d = type_table(
        "t",
        "use editor::@data\n\n@data struct D { export @tooltp(\"a\") x: int = 0 }",
        &[],
    )
    .unwrap_err();
    assert!(
        d[0].help.as_deref().unwrap_or("").contains("@tooltip"),
        "{:?}",
        d[0]
    );
}

#[test]
fn struct_defaults_fill_omitted_fields_in_literals() {
    let src = r#"
struct Cfg { n: int = 3, name: string = "x", tags: [string] = [] }
fn f() -> int {
    let c = Cfg { n: 10 }
    c.n + c.name.len() + c.tags.len()
}
"#;
    let prog = Arc::new(compile_source(src, &[]).unwrap());
    let mut vm = Vm::new(prog, vec![], Limits::default()).unwrap();
    let id = vm.program().func_index("f").unwrap();
    let mut ret = [0u64];
    unsafe { vm.call(std::ptr::null_mut(), id, &[], &mut ret).unwrap() };
    assert_eq!(ret[0], 11);
}

#[test]
fn a_string_with_a_control_character_round_trips() {
    let t = type_table(
        "w",
        "use editor::@data\n@data struct W { export c: string = \"\" }",
        &[],
    )
    .unwrap();
    let v = t.read_instance("W", "(c: \"a\u{0}b\u{1f}\")").unwrap();
    let text = t.write_instance("W", &v).unwrap();
    assert!(text.contains("a\\u{0}b\\u{1f}"), "{text}");
    assert_eq!(t.read_instance("W", &text).unwrap(), v);
    for bad in ["\\u{", "\\u{zz}", "\\u{d800}", "\\u{41", "\\u{}", "\\u"] {
        assert!(
            t.read_instance("W", &format!("(c: \"{bad}\")")).is_err(),
            "{bad}"
        );
    }
}
