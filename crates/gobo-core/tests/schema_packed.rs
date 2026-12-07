//! `gobo-i2v.38`: the packed math and colour types in the type table (in lists, options, maps,
//! tuples, behaviours), their text forms, and the Euler form of a `Quat` for the Details panel.
use gobo_core::schema::{TypeRef, Value, quat_from_euler_deg, quat_to_euler_deg, type_table};

const SRC: &str = r#"
use math::{Color, Quat, Vec2, Vec4}
use editor::@data
@data struct Look {
    export size: Vec2 = Vec2 { x: 1.0, y: 2.0 }
    export tints: [Color] = [Color { r: 1.0, g: 0.5, b: 0.0, a: 1.0 }]
    export maybe: Vec4? = none
    export rot: Quat = Quat { x: 0.0, y: 0.0, z: 0.0, w: 1.0 }
    export by_name: Map<string, Vec2> = { "a": Vec2 { x: 0.0, y: 1.0 } }
    export pair: (Quat, Color) = (Quat { x: 0.0, y: 0.0, z: 0.0, w: 1.0 }, Color { r: 0.0, g: 0.0, b: 0.0, a: 1.0 })
}
"#;

#[test]
fn packed_types_are_builtin_in_every_position() {
    let t = type_table("look", SRC, &[]).unwrap();
    let look = t.find("Look").unwrap();
    let ty = |n: &str| look.fields.iter().find(|f| f.name == n).unwrap().ty.clone();
    assert_eq!(ty("size"), TypeRef::Vec2);
    assert_eq!(ty("tints"), TypeRef::List(Box::new(TypeRef::Color)));
    assert_eq!(ty("maybe"), TypeRef::Option(Box::new(TypeRef::Vec4)));
    assert_eq!(ty("rot"), TypeRef::Quat);
    assert_eq!(
        ty("by_name"),
        TypeRef::Map(Box::new(TypeRef::String), Box::new(TypeRef::Vec2))
    );
    assert_eq!(
        ty("pair"),
        TypeRef::Tuple(vec![TypeRef::Quat, TypeRef::Color])
    );
    // defaults are packed values, not structs
    let d = |n: &str| {
        look.fields
            .iter()
            .find(|f| f.name == n)
            .unwrap()
            .default
            .clone()
    };
    assert_eq!(d("size"), Some(Value::Vec(vec![1.0, 2.0])));
    assert_eq!(d("rot"), Some(Value::Vec(vec![0.0, 0.0, 0.0, 1.0])));
    assert_eq!(
        d("tints"),
        Some(Value::List(vec![Value::Color([1.0, 0.5, 0.0, 1.0])]))
    );
}

#[test]
fn packed_values_round_trip_through_the_text_form() {
    let t = type_table("look", SRC, &[]).unwrap();
    let v = t.default_instance("Look").unwrap();
    let text = t.write_instance("Look", &v).unwrap();
    let back = t.read_instance("Look", &text).unwrap();
    assert_eq!(v, back, "{text}");
}

#[test]
fn a_quat_can_be_written_as_euler_degrees() {
    let t = type_table("look", SRC, &[]).unwrap();
    let v = t.read_instance("Look", "(rot: Euler(0, 90, 0))").unwrap();
    let q = v.field("rot").unwrap();
    let Value::Vec(q) = q else { panic!("{q:?}") };
    let s = std::f64::consts::FRAC_1_SQRT_2;
    assert!(
        (q[1] - s).abs() < 1e-12 && (q[3] - s).abs() < 1e-12,
        "{q:?}"
    );
    assert_eq!(
        v.field("rot").unwrap().quat_euler_deg().unwrap()[1].round(),
        90.0
    );
}

#[test]
fn euler_angles_round_trip() {
    for (x, y, z) in [
        (0.0, 0.0, 0.0),
        (30.0, 45.0, 60.0),
        (-80.0, 170.0, -10.0),
        (10.0, -120.0, 175.0),
        (89.0, 5.0, 5.0),
    ] {
        let q = quat_from_euler_deg(x, y, z);
        let e = quat_to_euler_deg(q);
        let q2 = quat_from_euler_deg(e[0], e[1], e[2]);
        // the same rotation (q and -q are the same)
        let dot: f64 = q.iter().zip(q2).map(|(a, b)| a * b).sum();
        assert!(dot.abs() > 1.0 - 1e-12, "({x}, {y}, {z}) -> {e:?}");
        for (a, b) in [x, y, z].iter().zip(e) {
            assert!((a - b).abs() < 1e-6, "({x}, {y}, {z}) -> {e:?}");
        }
    }
    // the identity, and a quarter turn about Y
    assert_eq!(quat_to_euler_deg([0.0, 0.0, 0.0, 1.0]), [0.0, 0.0, 0.0]);
    let q = quat_from_euler_deg(0.0, 90.0, 0.0);
    assert!((q[1] - std::f64::consts::FRAC_1_SQRT_2).abs() < 1e-12);
    // the pole: roll folds into yaw, the rotation is the same
    let e = quat_to_euler_deg(quat_from_euler_deg(90.0, 20.0, 30.0));
    let q = quat_from_euler_deg(e[0], e[1], e[2]);
    let r = quat_from_euler_deg(90.0, 20.0, 30.0);
    let dot: f64 = q.iter().zip(r).map(|(a, b)| a * b).sum();
    assert!(dot.abs() > 1.0 - 1e-9, "{e:?}");
}
