//! L1b, the Studio's view of the new types: enums as dropdowns (variant names, `@was`), tuples,
//! `Entity`, `Curve`, `Gradient`, the condition trees of `@visible_if` / `@enabled_if`,
//! `@enum_names`, `@on_edit`, and `.data.ron` read and write for enums.
use gobo_core::hir::{CmpOp, Cond};
use gobo_core::schema::{TypeRef, Value, type_table};
use gobo_core::vm::{Limits, Vm, live_objects};
use gobo_core::{compile_source, render_diagnostics};
use std::sync::Arc;

const SRC: &str = r#"use math
use ecs::Entity
use editor::{Curve, CurveKey, Gradient, GradientStop, Problem}
use math::Color
use editor::{@visible_if, @was}
use editor::@data
use editor::@validate
/// How the door reacts.
enum Mode {
    Closed,
    /// Open by this many degrees.
    Open(float),
    @was("Jammed")
    Stuck { reason: string, since: int },
}

@data struct Door {
    export mode: Mode = Mode::Closed
    @visible_if(mode == Mode::Closed) export locked: bool = false
    @enabled_if(locked and speed > 1.0) export code: string? = none
    @on_edit(snap) export angle: float = 90.0
    export speed: float = 2.0
    @enum_names("Low", "Medium", "High") export quality: int = 1
    export pair: (int, string) = (1, "one")
    export owner: Entity
    export fade: Curve = Curve { keys: [CurveKey { t: 0.0, value: 0.0 }, CurveKey { t: 1.0, value: 1.0 }] }
    export tint: Gradient = Gradient { stops: [GradientStop { t: 0.0, color: Color { r: 1.0, g: 0.0, b: 0.0, a: 1.0 } }] }
}

fn snap(a: float) -> float { math::clamp(a, 0.0, 180.0) }

@validate(Door) fn validate_door(self) -> [Problem] {
    var out: [Problem] = []
    match self.mode {
        Mode::Open(deg) => if deg > 170.0 { out.push(Problem::warn("almost fully open", "mode")) },
        Mode::Stuck { reason, .. } => out.push(Problem::error(reason, "mode")),
        Mode::Closed => {},
    }
    out
}
"#;

fn table() -> gobo_core::schema::TypeTable {
    match type_table("door", SRC, &[]) {
        Ok(t) => t,
        Err(d) => panic!("{}", render_diagnostics("door.gobo", SRC, &d)),
    }
}

#[test]
fn the_table_lists_enums_with_variants_docs_and_was() {
    let t = table();
    let m = t.find_enum("Mode").expect("Mode is in the table");
    assert_eq!(m.doc, "How the door reacts.");
    let names: Vec<&str> = m.variants.iter().map(|v| v.name.as_str()).collect();
    assert_eq!(names, ["Closed", "Open", "Stuck"]);
    assert_eq!(m.variants[1].doc, "Open by this many degrees.");
    assert_eq!(m.variants[1].fields, vec![("0".into(), TypeRef::Float)]);
    assert_eq!(m.variants[2].was.as_deref(), Some("Jammed"));
    assert!(m.variants[2].named);
    assert_eq!(
        m.variants[2].fields,
        vec![
            ("reason".into(), TypeRef::String),
            ("since".into(), TypeRef::Int)
        ]
    );
    // the field refers to the enum by name
    let d = t.find("Door").unwrap();
    let f = |n: &str| d.fields.iter().find(|f| f.name == n).unwrap();
    assert_eq!(f("mode").ty, TypeRef::Enum("Mode".into()));
    assert_eq!(
        f("mode").default,
        Some(Value::Enum {
            variant: "Closed".into(),
            fields: vec![],
            named: false
        })
    );
    assert_eq!(
        f("pair").ty,
        TypeRef::Tuple(vec![TypeRef::Int, TypeRef::String])
    );
    assert_eq!(f("owner").ty, TypeRef::Entity);
    assert_eq!(f("fade").ty, TypeRef::Curve);
    assert_eq!(f("tint").ty, TypeRef::Gradient);
    assert_eq!(
        f("fade").default,
        Some(Value::Curve(vec![(0.0, 0.0), (1.0, 1.0)]))
    );
    // and the text forms carry them
    let ron = t.to_ron();
    assert!(ron.contains("enums: ["), "{ron}");
    assert!(ron.contains("name: \"Stuck\""), "{ron}");
    assert!(ron.contains("was: Some(\"Jammed\")"), "{ron}");
    let json = t.to_json();
    // the prelude's `Ease` is listed too: a behaviour can export it (the Studio shows a dropdown)
    assert!(
        json.contains("{\"name\":\"Mode\",\"doc\":\"How the door reacts.\""),
        "{json}"
    );
    assert!(json.contains("{\"name\":\"Ease\""), "{json}");
    assert!(json.contains("{\"enum\":\"Mode\"}"), "{json}");
}

#[test]
fn attribute_vocabulary_is_compiled_not_kept_as_text() {
    let t = table();
    let d = t.find("Door").unwrap();
    let f = |n: &str| d.fields.iter().find(|f| f.name == n).unwrap();
    assert_eq!(
        f("locked").attrs.visible_if,
        Some(Cond::Cmp(
            CmpOp::Eq,
            Box::new(Cond::Field("mode".into())),
            Box::new(Cond::Variant {
                en: "Mode".into(),
                variant: "Closed".into()
            })
        ))
    );
    assert!(matches!(f("code").attrs.enabled_if, Some(Cond::And(..))));
    assert_eq!(f("angle").attrs.on_edit.as_deref(), Some("snap"));
    assert_eq!(
        f("quality").attrs.enum_names,
        Some(vec!["Low".into(), "Medium".into(), "High".into()])
    );
    let ron = t.to_ron();
    assert!(
        ron.contains("visible_if: Cmp(Eq, Field(\"mode\"), Variant(\"Mode\", \"Closed\"))"),
        "{ron}"
    );
    assert!(ron.contains("on_edit: \"snap\""), "{ron}");
    assert!(
        ron.contains("enum_names: [\"Low\", \"Medium\", \"High\"]"),
        "{ron}"
    );
}

fn inst(t: &gobo_core::schema::TypeTable, text: &str) -> Value {
    t.read_instance("Door", text)
        .unwrap_or_else(|e| panic!("{e}: {text}"))
}

#[test]
fn the_editor_evaluates_conditions_without_a_vm() {
    let t = table();
    let d = t.find("Door").unwrap();
    let f = |n: &str| d.fields.iter().find(|f| f.name == n).unwrap();
    let closed = inst(&t, "(owner: Ref(\"a\"))");
    let open = inst(&t, "(owner: Ref(\"a\"), mode: Open(45.0))");
    let visible = f("locked").attrs.visible_if.as_ref().unwrap();
    assert!(t.eval_cond(visible, &closed));
    assert!(
        !t.eval_cond(visible, &open),
        "`locked` hides while the door is open"
    );
    let enabled = f("code").attrs.enabled_if.as_ref().unwrap();
    let unlocked = inst(&t, "(owner: Ref(\"a\"), speed: 5.0)");
    let locked_fast = inst(&t, "(owner: Ref(\"a\"), speed: 5.0, locked: true)");
    let locked_slow = inst(&t, "(owner: Ref(\"a\"), speed: 0.5, locked: true)");
    assert!(!t.eval_cond(enabled, &unlocked));
    assert!(t.eval_cond(enabled, &locked_fast));
    assert!(!t.eval_cond(enabled, &locked_slow));
}

#[test]
fn enums_round_trip_through_data_ron() {
    let t = table();
    let text = "(owner: Ref(\"door.hinge\"), mode: Stuck(reason: \"rust\", since: 3), pair: (2, \"two\"), quality: 2)";
    let v = inst(&t, text);
    let Value::Struct(fs) = &v else { panic!() };
    let get = |n: &str| fs.iter().find(|(k, _)| k == n).unwrap().1.clone();
    assert_eq!(
        get("mode"),
        Value::Enum {
            variant: "Stuck".into(),
            fields: vec![
                ("reason".into(), Value::Str("rust".into())),
                ("since".into(), Value::Int(3))
            ],
            named: true
        }
    );
    assert_eq!(
        get("pair"),
        Value::Tuple(vec![Value::Int(2), Value::Str("two".into())])
    );
    assert_eq!(get("owner"), Value::Str("door.hinge".into()));
    let out = t.write_instance("Door", &v).unwrap();
    // sparse: only what differs from the defaults is written
    assert_eq!(
        out,
        "(mode: Stuck(reason: \"rust\", since: 3), quality: 2, pair: (2, \"two\"), owner: Ref(\"door.hinge\"))"
    );
    assert_eq!(inst(&t, &out), v, "read(write(v)) == v");
    // positional payloads and the unit variants
    let v = inst(&t, "(owner: Ref(\"x\"), mode: Open(12.5))");
    assert!(
        t.write_instance("Door", &v)
            .unwrap()
            .contains("mode: Open(12.5)")
    );
    // a renamed variant still loads through its `@was` name, and is written with the new name
    let v = inst(
        &t,
        "(owner: Ref(\"x\"), mode: Jammed(reason: \"a\", since: 1))",
    );
    assert!(
        t.write_instance("Door", &v)
            .unwrap()
            .contains("mode: Stuck(")
    );
    // unknown variants list the right ones
    let e = t
        .read_instance("Door", "(owner: Ref(\"x\"), mode: Ajar)")
        .unwrap_err();
    assert!(
        e.contains("no variant `Ajar`") && e.contains("Closed, Open, Stuck"),
        "{e}"
    );
}

#[test]
fn curves_and_gradients_round_trip() {
    let t = table();
    let text = "(owner: Ref(\"x\"), fade: Curve(keys: [(0.0, 1.0), (0.5, 0.25)]), tint: Gradient(stops: [(0.0, Rgba(1.0, 0.0, 0.0, 1.0)), (1.0, Srgb(1.0, 1.0, 1.0, 1.0))]))";
    let v = inst(&t, text);
    let Value::Struct(fs) = &v else { panic!() };
    let get = |n: &str| fs.iter().find(|(k, _)| k == n).unwrap().1.clone();
    assert_eq!(get("fade"), Value::Curve(vec![(0.0, 1.0), (0.5, 0.25)]));
    let Value::Gradient(stops) = get("tint") else {
        panic!()
    };
    assert_eq!(stops.len(), 2);
    for (got, want) in stops[1].1.iter().zip([1.0, 1.0, 1.0, 1.0]) {
        assert!((got - want).abs() < 1e-9, "Srgb white is linear white");
    }
    let out = t.write_instance("Door", &v).unwrap();
    assert_eq!(inst(&t, &out), v);
}

#[test]
fn validators_run_on_instances_with_enums() {
    let t = table();
    let prog = Arc::new(compile_source(SRC, &[]).unwrap());
    let run = |text: &str| -> Vec<(i64, String)> {
        let v = inst(&t, text);
        let before = live_objects();
        let out = {
            let mut vm = Vm::new(prog.clone(), vec![], Limits::default()).unwrap();
            let id = vm.program().func_index("validate$Door").unwrap();
            unsafe { vm.call_values(std::ptr::null_mut(), id, &[v]).unwrap() }
        };
        assert_eq!(live_objects(), before, "the call leaked objects");
        let Value::List(items) = out else {
            panic!("{out:?}")
        };
        items
            .into_iter()
            .map(|p| {
                let Value::Struct(f) = p else { panic!() };
                let get = |n: &str| f.iter().find(|(k, _)| k == n).unwrap().1.clone();
                let (Value::Int(s), Value::Str(m)) = (get("severity"), get("message")) else {
                    panic!()
                };
                (s, m)
            })
            .collect()
    };
    assert!(run("(owner: Ref(\"x\"))").is_empty());
    assert_eq!(
        run("(owner: Ref(\"x\"), mode: Open(175.0))"),
        [(0, "almost fully open".into())]
    );
    assert_eq!(
        run("(owner: Ref(\"x\"), mode: Stuck(reason: \"rusted shut\", since: 9))"),
        [(1, "rusted shut".into())]
    );
}

#[test]
fn bad_attribute_arguments_are_reported() {
    let bad = |src: &str, code: &str, needle: &str| {
        let d = type_table("m", src, &[]).unwrap_err();
        assert!(
            d.iter()
                .any(|d| d.code == code && d.message.contains(needle)),
            "wanted {code} `{needle}`, got {:?}",
            d.iter()
                .map(|d| (d.code, d.message.clone()))
                .collect::<Vec<_>>()
        );
    };
    bad(
        "use editor::@visible_if\nuse editor::@data\n\n@data struct D { export a: int = 1\n @visible_if(missing > 1) export b: int = 2 }",
        "E0167",
        "not a field",
    );
    bad(
        "use editor::@visible_if\nuse editor::@data\n\n@data struct D { export a: int = 1\n @visible_if(a) export b: int = 2 }",
        "E0167",
        "`bool`",
    );
    bad(
        "use editor::@data\n\n@data struct D { export a: int = 1\n @on_edit(nope) export b: int = 2 }",
        "E0168",
        "not a function",
    );
    bad(
        "use editor::@data\n\nfn f(x: int) -> int { x } @data struct D { @on_edit(f) export b: float = 2.0 }",
        "E0168",
        "signature",
    );
    bad(
        "use editor::@data\n\n@data struct D { @enum_names(\"a\") export b: float = 2.0 }",
        "E0164",
        "`int` and `string`",
    );
    bad(
        "use editor::@data\n\nenum E { A, A } @data struct D { }",
        "E0184",
        "defined twice",
    );
    bad(
        "use editor::@data\n\nenum E { A(int), B } @data struct D { export e: E = E::A }",
        "E0186",
        "carries data",
    );
}
