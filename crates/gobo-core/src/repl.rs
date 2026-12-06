//! The REPL engine (proposal §11.4): evaluates one line at a time against the definitions made so
//! far. It is a library type, so the Studio's console and `gobo repl` share it.
//!
//! * a line that starts a definition (`fn`, `struct`, `data`, `validate`, an attribute) is
//!   compiled together with the earlier definitions and **remembered** if it compiles;
//! * any other line is an expression: its type is found by the checker, it is run under the
//!   default limits (fuel and heap included) and its value is printed.
//!
//! The session has no variables of its own: bind a value by defining a function (`fn limit() ->
//! int { 10 }`). Every evaluation compiles the session afresh (a few microseconds per definition).
use crate::schema::Value;
use crate::ty::Types;
use crate::vm::{Limits, Vm};
use gobo_syntax::{Diagnostic, Severity};
use std::sync::Arc;

#[derive(Default)]
pub struct Repl {
    items: String,
    names: Vec<String>,
}

fn first_error(src: &str, d: &[Diagnostic]) -> String {
    let e = d
        .iter()
        .find(|d| d.severity == Severity::Error)
        .or(d.first())
        .expect("a failed compile has a diagnostic");
    let (line, col) = gobo_syntax::diag::line_col(src, e.span.start);
    let mut s = format!("error[{}]: {} (at {line}:{col})", e.code, e.message);
    if let Some(h) = &e.help {
        s.push_str(&format!("\n  help: {h}"));
    }
    s
}

impl Value {
    /// A short human form (used by the REPL and the debugger's value formatter).
    pub fn display(&self) -> String {
        match self {
            Value::Bool(b) => b.to_string(),
            Value::Int(i) => i.to_string(),
            Value::Float(f) => {
                if f.is_finite() && *f == f.trunc() && f.abs() < 1e15 {
                    format!("{f:.1}")
                } else {
                    format!("{f}")
                }
            }
            Value::Str(s) => format!("{s:?}"),
            Value::None => "none".into(),
            Value::Some(v) => format!("Some({})", v.display()),
            Value::List(xs) => format!(
                "[{}]",
                xs.iter().map(Value::display).collect::<Vec<_>>().join(", ")
            ),
            Value::Vec(xs) => format!(
                "Vec({})",
                xs.iter()
                    .map(|x| Value::Float(*x).display())
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
            Value::Color(c) => format!("Color({}, {}, {}, {})", c[0], c[1], c[2], c[3]),
            Value::Struct(fs) if fs.is_empty() => "()".into(),
            Value::Struct(fs) => format!(
                "{{ {} }}",
                fs.iter()
                    .map(|(n, v)| format!("{n}: {}", v.display()))
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
            Value::Enum {
                variant,
                fields,
                named,
            } => {
                if fields.is_empty() {
                    variant.clone()
                } else if *named {
                    format!(
                        "{variant} {{ {} }}",
                        fields
                            .iter()
                            .map(|(n, v)| format!("{n}: {}", v.display()))
                            .collect::<Vec<_>>()
                            .join(", ")
                    )
                } else {
                    format!(
                        "{variant}({})",
                        fields
                            .iter()
                            .map(|(_, v)| v.display())
                            .collect::<Vec<_>>()
                            .join(", ")
                    )
                }
            }
            Value::Tuple(xs) if xs.is_empty() => "()".into(),
            Value::Tuple(xs) => format!(
                "({})",
                xs.iter().map(Value::display).collect::<Vec<_>>().join(", ")
            ),
            Value::Map(kv) => format!(
                "{{{}}}",
                kv.iter()
                    .map(|(k, v)| format!("{}: {}", k.display(), v.display()))
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
            Value::Set(xs) => format!(
                "Set({})",
                xs.iter().map(Value::display).collect::<Vec<_>>().join(", ")
            ),
            Value::Ref(p) => format!("Ref({p:?})"),
            Value::Curve(ks) => format!("Curve({} keys)", ks.len()),
            Value::Gradient(ss) => format!("Gradient({} stops)", ss.len()),
        }
    }
}

impl Repl {
    pub fn new() -> Repl {
        Repl::default()
    }

    /// Names of the functions and types defined in this session.
    pub fn defined(&self) -> &[String] {
        &self.names
    }

    pub fn reset(&mut self) {
        *self = Repl::default();
    }

    /// Evaluate one input. `Ok` is what to print, `Err` is a diagnostic to print.
    pub fn eval(&mut self, input: &str) -> Result<String, String> {
        let t = input.trim();
        if t.is_empty() {
            return Ok(String::new());
        }
        let is_item = ["fn ", "struct ", "data ", "validate ", "@"]
            .iter()
            .any(|p| t.starts_with(p));
        if is_item {
            let candidate = format!("{}\n{t}\n", self.items);
            return match crate::compile_source(&candidate, &[]) {
                Ok(_) => {
                    let name = t
                        .split(|c: char| !(c.is_alphanumeric() || c == '_'))
                        .find(|w| {
                            !w.is_empty() && !matches!(*w, "fn" | "struct" | "data" | "validate")
                        })
                        .unwrap_or("?")
                        .to_string();
                    self.items = candidate;
                    self.names.push(name.clone());
                    Ok(format!("defined `{name}`"))
                }
                Err(d) => Err(first_error(&candidate, &d)),
            };
        }
        // an expression: first its type, then its value
        let probe = format!("{}\nfn __probe() {{ let __v = ({t}) }}\n", self.items);
        let hir = crate::check_source(&probe, &[], true).map_err(|d| first_error(&probe, &d))?;
        let f = hir
            .fns
            .iter()
            .find(|f| f.name == "__probe")
            .ok_or("internal: no probe")?;
        let ty = f.locals.iter().find(|l| l.name == "__v").map(|l| l.ty);
        let tys = Types {
            structs: &hir.structs,
            tab: &hir.tab,
        };
        let name = ty.map(|t| tys.name(t)).ok_or("internal: no type")?;
        let body = if name == "()" {
            "".to_string()
        } else if name == "none" {
            return Err(
                "error: cannot infer the type of `none` here; write `let x: T? = none`".into(),
            );
        } else {
            format!(" -> {name}")
        };
        let src = format!("{}\nfn __repl(){body} {{ {t} }}\n", self.items);
        let prog = crate::compile_source(&src, &[]).map_err(|d| first_error(&src, &d))?;
        let mut vm = Vm::new(
            Arc::new(prog),
            vec![],
            Limits {
                fuel: 50_000_000,
                ..Limits::default()
            },
        )
        .map_err(|e| e.to_string())?;
        let id = vm
            .program()
            .func_index("__repl")
            .ok_or("internal: no entry")?;
        let v = vm.call_values_hostless(id, &[]).map_err(|e| {
            format!(
                "{e}\n  at {}",
                e.frames.first().map_or("?", |f| f.func.as_str())
            )
        })?;
        Ok(v.display())
    }
}
