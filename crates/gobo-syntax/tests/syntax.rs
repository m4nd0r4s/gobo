use gobo_syntax::{ast::*, parse_module};

const SAMPLE: &str = r#"// a comment
struct Body { x: float, y: float, mass: float }

fn fib(n: int) -> int {
    if n < 2 { n } else { fib(n - 1) + fib(n - 2) }
}

fn run(var b: Body, dt: float) {
    let g = Vec3::new(0.0, -9.8, 0.0)  // trailing comment
    var i = 0
    while i < 10 {
        b.x += dt * 2.0
        i = i + 1
    }
    return
}
"#;

#[test]
fn lossless_roundtrip() {
    let p = parse_module(SAMPLE);
    assert!(p.diagnostics.is_empty(), "{:?}", p.diagnostics);
    assert_eq!(p.tree.text_from_tokens(), SAMPLE);
}

#[test]
fn lossless_with_errors() {
    let src = "fn f( { let = 3 ) \n struct\n fn g() -> { 1 + }\n @@ 12";
    let p = parse_module(src);
    assert!(!p.diagnostics.is_empty());
    assert_eq!(p.tree.text_from_tokens(), src);
}

#[test]
fn ast_shape() {
    let p = parse_module(SAMPLE);
    assert_eq!(p.module.items.len(), 3);
    let Item::Fn(fib) = &p.module.items[1] else {
        panic!()
    };
    assert_eq!(fib.name.name, "fib");
    assert!(fib.body.tail.is_some() && fib.body.stmts.is_empty());
    let Item::Fn(run) = &p.module.items[2] else {
        panic!()
    };
    assert!(run.params[0].var && !run.params[1].var);
    assert_eq!(run.body.stmts.len(), 3);
    assert!(matches!(
        run.body.tail.as_ref().unwrap().kind,
        ExprKind::Return(None)
    ));
}

#[test]
fn newline_ends_statements() {
    let p = parse_module("fn f() -> int {\n let a = 1\n -a\n}\n");
    assert!(p.diagnostics.is_empty());
    let Item::Fn(f) = &p.module.items[0] else {
        panic!()
    };
    // `-a` is a new statement (the tail), not `1 - a`
    assert_eq!(f.body.stmts.len(), 1);
    assert!(f.body.tail.is_some());
}

#[test]
fn operator_at_line_end_continues() {
    let p = parse_module("fn f() -> int {\n 1 +\n 2\n}\n");
    assert!(p.diagnostics.is_empty());
    let Item::Fn(f) = &p.module.items[0] else {
        panic!()
    };
    assert!(matches!(
        f.body.tail.as_ref().unwrap().kind,
        ExprKind::Binary(BinOp::Add, ..)
    ));
}

#[test]
fn precedence() {
    let p = parse_module("fn f() -> bool { 1 + 2 * 3 < 4 and not true or false }");
    assert!(p.diagnostics.is_empty(), "{:?}", p.diagnostics);
    let Item::Fn(f) = &p.module.items[0] else {
        panic!()
    };
    let e = f.body.tail.as_ref().unwrap();
    // or( and( <(1 + 2*3, 4), not true ), false )
    let ExprKind::Binary(BinOp::Or, l, _) = &e.kind else {
        panic!("{:?}", e.kind)
    };
    let ExprKind::Binary(BinOp::And, ll, _) = &l.kind else {
        panic!()
    };
    let ExprKind::Binary(BinOp::Lt, a, _) = &ll.kind else {
        panic!()
    };
    let ExprKind::Binary(BinOp::Add, _, m) = &a.kind else {
        panic!()
    };
    assert!(matches!(m.kind, ExprKind::Binary(BinOp::Mul, ..)));
}

#[test]
fn struct_literal_vs_block_after_condition() {
    let src =
        "struct P { x: int }\nfn f(a: int) -> P {\n if a < 3 { P { x: 1 } } else { P { x: 2 } }\n}";
    let p = parse_module(src);
    assert!(p.diagnostics.is_empty(), "{:?}", p.diagnostics);
}

#[test]
fn errors_have_spans_and_render() {
    let src = "fn f() -> int {\n let x = (1 + 2\n x\n}\n";
    let p = parse_module(src);
    let d = &p.diagnostics[0];
    assert_eq!(d.code, "E0002");
    // the missing `)` is blamed right after `2`, on line 2
    let r = d.render("t.gobo", src);
    assert!(r.contains("t.gobo:2:"), "{r}");
    assert!(r.contains("expected `)`"), "{r}");
}

#[test]
fn recovery_keeps_later_items() {
    let src = "fn broken( {\nfn ok() -> int { 7 }\n";
    let p = parse_module(src);
    assert!(!p.diagnostics.is_empty());
    assert!(
        p.module
            .items
            .iter()
            .any(|i| matches!(i, Item::Fn(f) if f.name.name == "ok"))
    );
}

#[test]
fn deep_nesting_is_rejected_not_crashed() {
    let src = format!(
        "fn f() -> int {{ {}1{} }}",
        "(".repeat(5000),
        ")".repeat(5000)
    );
    let p = parse_module(&src);
    assert!(p.diagnostics.iter().any(|d| d.code == "E0010"));
    assert_eq!(p.tree.text_from_tokens(), src);
}

#[test]
fn int_literal_overflow() {
    let p = parse_module("fn f() -> int { 99999999999999999999 }");
    assert!(p.diagnostics.iter().any(|d| d.code == "E0011"));
}

#[test]
fn token_at_offset() {
    let p = parse_module("fn f() {}");
    let t = p.tree.token_at(3).unwrap();
    assert_eq!(t.text(), "f");
    assert_eq!(t.parent().unwrap().kind(), gobo_syntax::SyntaxKind::FnDef);
}

#[test]
fn long_chain_is_rejected_not_crashed() {
    let body = vec!["1"; 5000].join(" + ");
    let src = format!("fn f() -> int {{ {body} }}");
    let p = parse_module(&src);
    assert!(p.diagnostics.iter().any(|d| d.code == "E0010"));
    assert_eq!(p.tree.text_from_tokens(), src);
}

#[test]
fn root_covers_every_byte_including_trailing_trivia() {
    let src = "// leading\nfn f() {}\n\n  // trailing comment\n\n";
    let p = parse_module(src);
    let root = p.tree.root();
    assert_eq!(root.span().start, 0);
    assert_eq!(root.span().end as usize, src.len());
    assert!(p.tree.root().parent().is_none());
    // every token has a parent (there are no loose top-level tokens)
    for c in root.children() {
        assert!(c.parent().is_some());
    }
}

// ---- L1: the promoted tree ---------------------------------------------------------------

mod l1_tree {
    use gobo_syntax::edit::{TextEdit, apply_edits};
    use gobo_syntax::{SyntaxKind as K, parse_module, typed};

    const CORPUS: [(&str, &str); 5] = [
        ("weapon", include_str!("corpus/weapon.gobo")),
        ("trees", include_str!("corpus/trees.gobo")),
        ("strings", include_str!("corpus/strings.gobo")),
        ("recover", include_str!("corpus/recover.gobo")),
        ("l2", include_str!("corpus/l2.gobo")),
    ];

    #[test]
    fn every_corpus_file_is_lossless_and_the_clean_ones_have_no_errors() {
        for (name, src) in CORPUS {
            let p = parse_module(src);
            assert_eq!(p.tree.text_from_tokens(), src, "{name} is not lossless");
            let errors = p
                .diagnostics
                .iter()
                .filter(|d| d.severity == gobo_syntax::Severity::Error)
                .count();
            assert_eq!(errors > 0, name == "recover", "{name}: {:?}", p.diagnostics);
        }
    }

    #[test]
    fn entries_are_twelve_bytes_and_the_builder_is_exact() {
        for (name, src) in CORPUS {
            let p = parse_module(src);
            assert_eq!(
                p.tree.heap_bytes(),
                src.len() + p.tree.len() * 12,
                "{name}: the tree must hold exactly its entries (12 bytes each) and a copy of the source"
            );
        }
    }

    #[test]
    fn trivia_policy_trailing_comment_stays_with_its_field_leading_comment_goes_to_the_next() {
        let src = include_str!("corpus/weapon.gobo");
        let p = parse_module(src);
        let m = typed::module(&p.tree);
        let t = m.types().next().unwrap();
        assert_eq!(t.name(), Some("WeaponStats"));
        // the `// trailing comment` token sits inside the `damage` field node
        let c = src.find("// trailing comment").unwrap() as u32;
        let tok = p.tree.token_at(c).unwrap();
        assert_eq!(tok.kind(), K::Comment);
        let mut owner = tok.parent();
        while let Some(n) = owner {
            if n.kind() == K::FieldDef {
                break;
            }
            owner = n.parent();
        }
        let field = typed::module(&p.tree)
            .types()
            .next()
            .unwrap()
            .fields()
            .find(|f| f.name() == Some("damage"))
            .unwrap();
        assert_eq!(owner.unwrap().content_span(), {
            // the field's own span ends at the default expression, the comment is trivia after it
            let sp = field.default_span().unwrap();
            gobo_syntax::Span::new(owner.unwrap().content_span().start, sp.end)
        });
        // the `/// Damage dealt per hit.` doc comment is the damage field's doc (leading trivia)
        let d = p
            .module
            .items
            .iter()
            .find_map(|i| match i {
                gobo_syntax::ast::Item::Struct(s) => Some(s),
                _ => None,
            })
            .unwrap();
        assert_eq!(d.doc, "Balance numbers for one weapon.");
        assert_eq!(d.fields[0].doc, "Damage dealt per hit.");
        assert_eq!(
            d.fields[1].doc, "",
            "the trailing comment of field 0 is not field 1's doc"
        );
        assert_eq!(d.fields[0].attrs.len(), 3);
        assert_eq!(d.fields[0].attrs[1].text, "@range(1, 500)");
    }

    #[test]
    fn the_details_write_back_edits_only_what_it_changes() {
        let src = include_str!("corpus/weapon.gobo");
        let p = parse_module(src);
        let t = typed::module(&p.tree).types().next().unwrap();
        let damage = t.fields().find(|f| f.name() == Some("damage")).unwrap();
        let cooldown = t.fields().find(|f| f.name() == Some("cooldown")).unwrap();
        let internal = t.fields().find(|f| f.name() == Some("internal")).unwrap();
        let edits = vec![
            damage.set_default_edit("12.5").unwrap(),
            cooldown.add_attr_edit("@was(\"delay\")"),
            // a field without a default gets one
            t.fields()
                .find(|f| f.name() == Some("projectile"))
                .unwrap()
                .set_default_edit("none")
                .unwrap(),
            internal.set_default_edit("7").unwrap(),
        ];
        let out = apply_edits(src, &edits).unwrap();
        assert!(
            out.contains("damage: float = 12.5 // trailing comment"),
            "{out}"
        );
        assert!(
            out.contains("export @was(\"delay\") @group(\"Damage\") @range(0.05, 5)"),
            "{out}"
        );
        assert!(out.contains("projectile: Asset<Vfx> = none"), "{out}");
        assert!(out.contains("internal: int = 7"), "{out}");
        // everything else is byte for byte the same
        let q = parse_module(&out);
        assert!(q.diagnostics.is_empty(), "{:?}", q.diagnostics);
        assert_eq!(q.tree.text_from_tokens(), out);
        // overlapping edits are refused
        let r = apply_edits(
            "abcdef",
            &[
                TextEdit::replace(gobo_syntax::Span::new(1, 4), "x"),
                TextEdit::replace(gobo_syntax::Span::new(3, 5), "y"),
            ],
        );
        assert!(r.is_err());
        assert_eq!(
            apply_edits("abc", &[TextEdit::insert(1, "X"), TextEdit::insert(1, "Y")]).unwrap(),
            "aXYbc"
        );
    }

    #[test]
    fn string_errors_and_the_size_limit() {
        let d = parse_module("fn f() -> string { \"abc }").diagnostics;
        assert!(d.iter().any(|d| d.code == "E0012"), "{d:?}");
        let d = parse_module("fn f() -> string { \"a\\qb\" }").diagnostics;
        assert!(d.iter().any(|d| d.code == "E0014"), "{d:?}");
        let big = "// x\n".repeat(gobo_syntax::MAX_SOURCE_LEN / 5 + 10);
        let d = parse_module(&big).diagnostics;
        assert!(d.iter().any(|d| d.code == "E0015"), "{:?}", d.len());
    }
}

#[test]
fn use_as_renames() {
    let src = "use pkg::x::lib as fx\nuse a::{b as c, d}\nuse e::f\n";
    let p = parse_module(src);
    assert!(p.diagnostics.is_empty(), "{:?}", p.diagnostics);
    assert_eq!(p.tree.text_from_tokens(), src);
    let uses: Vec<&UseDecl> = p
        .module
        .items
        .iter()
        .filter_map(|i| if let Item::Use(u) = i { Some(u) } else { None })
        .collect();
    let r = |u: &UseDecl| -> Vec<Option<String>> {
        u.renames
            .iter()
            .map(|r| r.as_ref().map(|i| i.name.clone()))
            .collect()
    };
    assert_eq!(uses[0].names[0].name, "lib");
    assert_eq!(r(uses[0]), vec![Some("fx".to_string())]);
    assert_eq!(r(uses[1]), vec![Some("c".to_string()), None]);
    assert_eq!(r(uses[2]), vec![None]);
    // a name must follow `as`
    assert!(!parse_module("use a::b as\n").diagnostics.is_empty());
}
