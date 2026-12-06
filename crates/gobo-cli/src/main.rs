//! The `gobo` command.
//!
//! ```text
//! gobo check FILE                      type-check and compile; print diagnostics
//! gobo schema FILE [--json]            the type table (RON, or JSON), no code is run
//! gobo run FILE FN [ARGS...]           call a function with int, float, bool or string arguments
//! gobo validate FILE TYPE INSTANCE     run the type's validator on a .data.ron instance
//! gobo repl                            read-eval-print loop (`:help` inside)
//! ```
//! `gobo fmt` and `gobo test` arrive with the formatter (L4a) and the test runner (L4b).
use gobo_core::schema::{TypeRef, Value, type_table};
use gobo_core::vm::{Limits, Vm};
use gobo_core::{compile_source, render_diagnostics};
use std::io::{BufRead, Write};
use std::process::ExitCode;
use std::sync::Arc;

fn read(path: &str) -> Result<String, String> {
    std::fs::read_to_string(path).map_err(|e| format!("cannot read `{path}`: {e}"))
}

fn module_name(path: &str) -> String {
    std::path::Path::new(path)
        .file_stem()
        .map_or("module".into(), |s| s.to_string_lossy().into_owned())
}

fn arg_value(ty: &TypeRef, text: &str) -> Result<Value, String> {
    let bad = |what: &str| format!("`{text}` is not {what}");
    Ok(match ty {
        TypeRef::Int => Value::Int(text.parse().map_err(|_| bad("an int"))?),
        TypeRef::Float => Value::Float(text.parse().map_err(|_| bad("a float"))?),
        TypeRef::Bool => Value::Bool(text.parse().map_err(|_| bad("a bool"))?),
        TypeRef::String => Value::Str(text.to_string()),
        other => {
            return Err(format!(
                "`gobo run` cannot take an argument of type {other:?}"
            ));
        }
    })
}

fn run_cmd(args: &[String]) -> Result<(), String> {
    let [file, func, rest @ ..] = args else {
        return Err("usage: gobo run FILE FN [ARGS...]".into());
    };
    let src = read(file)?;
    let table = type_table(&module_name(file), &src, &[])
        .map_err(|d| render_diagnostics(file, &src, &d))?;
    let desc = table
        .fns
        .iter()
        .find(|f| &f.name == func)
        .ok_or_else(|| format!("no function `{func}` in {file}"))?;
    if desc.params.len() != rest.len() {
        return Err(format!(
            "`{func}` takes {} arguments, got {}",
            desc.params.len(),
            rest.len()
        ));
    }
    let vals: Vec<Value> = desc
        .params
        .iter()
        .zip(rest)
        .map(|((_, t), a)| arg_value(t, a))
        .collect::<Result<_, _>>()?;
    let prog = compile_source(&src, &[]).map_err(|d| render_diagnostics(file, &src, &d))?;
    let mut vm = Vm::new(Arc::new(prog), vec![], Limits::default()).map_err(|e| e.to_string())?;
    let id = vm.program().func_index(func).unwrap();
    let v = vm
        .call_values_hostless(id, &vals)
        .map_err(|e| e.render(file, &src))?;
    println!("{}", v.display());
    Ok(())
}

fn validate_cmd(args: &[String]) -> Result<bool, String> {
    let [file, ty, inst] = args else {
        return Err("usage: gobo validate FILE TYPE INSTANCE.data.ron".into());
    };
    let src = read(file)?;
    let table = type_table(&module_name(file), &src, &[])
        .map_err(|d| render_diagnostics(file, &src, &d))?;
    let desc = table
        .find(ty)
        .ok_or_else(|| format!("no type `{ty}` in {file}"))?;
    let validator = desc
        .validator
        .clone()
        .ok_or_else(|| format!("`{ty}` has no validator"))?;
    let text = read(inst)?;
    let value = table
        .read_instance(ty, &text)
        .map_err(|e| format!("{inst}: {e}"))?;
    let prog = compile_source(&src, &[]).map_err(|d| render_diagnostics(file, &src, &d))?;
    let mut vm = Vm::new(Arc::new(prog), vec![], Limits::default()).map_err(|e| e.to_string())?;
    let id = vm.program().func_index(&validator).unwrap();
    let out = vm
        .call_values_hostless(id, &[value])
        .map_err(|e| e.render(file, &src))?;
    let Value::List(problems) = out else {
        return Err("the validator did not return a list".into());
    };
    let mut errors = 0;
    for p in &problems {
        let Value::Struct(f) = p else { continue };
        let get = |n: &str| f.iter().find(|(k, _)| k == n).map(|(_, v)| v.clone());
        let (Some(Value::Int(sev)), Some(Value::Str(msg)), Some(Value::Str(at))) =
            (get("severity"), get("message"), get("at"))
        else {
            continue;
        };
        errors += (sev == 1) as usize;
        let level = if sev == 1 { "error" } else { "warning" };
        println!("{level}: {inst}: {at}: {msg}");
    }
    println!("{} problem(s), {errors} error(s)", problems.len());
    Ok(errors == 0)
}

fn repl() {
    let mut r = gobo_core::repl::Repl::new();
    let stdin = std::io::stdin();
    let interactive = std::env::var("GOBO_REPL_QUIET").is_err();
    if interactive {
        println!("Gobo REPL (L1). `:help` for commands, `:quit` to leave.");
    }
    loop {
        if interactive {
            print!("gobo> ");
            let _ = std::io::stdout().flush();
        }
        let mut line = String::new();
        if stdin.lock().read_line(&mut line).unwrap_or(0) == 0 {
            break;
        }
        let t = line.trim();
        match t {
            ":quit" | ":q" => break,
            ":help" => println!(
                ":quit  leave\n:reset forget every definition\n:defined list definitions\nA line starting with fn, struct, data, validate or @ defines; any other line is an expression."
            ),
            ":reset" => r.reset(),
            ":defined" => println!("{}", r.defined().join(", ")),
            _ => match r.eval(t) {
                Ok(s) if s.is_empty() => {}
                Ok(s) => println!("{s}"),
                Err(e) => println!("{e}"),
            },
        }
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let fail = |m: String| {
        eprintln!("{m}");
        ExitCode::FAILURE
    };
    match args.first().map(String::as_str) {
        Some("check") => {
            let Some(file) = args.get(1) else {
                return fail("usage: gobo check FILE".into());
            };
            match read(file) {
                Err(e) => fail(e),
                Ok(src) => match compile_source(&src, &[]) {
                    Ok(_) => {
                        println!("ok: {file}");
                        ExitCode::SUCCESS
                    }
                    Err(d) => fail(render_diagnostics(file, &src, &d)),
                },
            }
        }
        Some("schema") => {
            let Some(file) = args.get(1) else {
                return fail("usage: gobo schema FILE [--json]".into());
            };
            match read(file) {
                Err(e) => fail(e),
                Ok(src) => match type_table(&module_name(file), &src, &[]) {
                    Ok(t) => {
                        print!(
                            "{}",
                            if args.iter().any(|a| a == "--json") {
                                t.to_json() + "\n"
                            } else {
                                t.to_ron()
                            }
                        );
                        ExitCode::SUCCESS
                    }
                    Err(d) => fail(render_diagnostics(file, &src, &d)),
                },
            }
        }
        Some("run") => match run_cmd(&args[1..]) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => fail(e),
        },
        Some("validate") => match validate_cmd(&args[1..]) {
            Ok(true) => ExitCode::SUCCESS,
            Ok(false) => ExitCode::FAILURE,
            Err(e) => fail(e),
        },
        Some("repl") => {
            repl();
            ExitCode::SUCCESS
        }
        Some("fmt" | "test") => {
            fail("`gobo fmt` and `gobo test` arrive in L4 (see the roadmap)".into())
        }
        _ => fail("usage: gobo check|schema|run|validate|repl ... (see the crate docs)".into()),
    }
}
