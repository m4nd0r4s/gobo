//! The `gobo` command.
//!
//! ```text
//! gobo check FILE|DIR                  type-check and compile; print diagnostics (a directory, or a file
//!                                      under a `gobo.toml`, is a project: every `.gobo` file below the
//!                                      root is a module, see docs/guide/modules.md)
//! gobo schema FILE [--json]            the type table (RON, or JSON), no code is run
//! gobo run FILE|DIR FN [ARGS...] [--log LEVEL]  call a function with int, float, bool or string arguments;
//!                                      `print` goes to stdout, `log::*` to stderr (`GOBO_LOG` sets the level)
//! gobo validate FILE TYPE INSTANCE     run the type's validator on a .data.ron instance
//! gobo repl                            read-eval-print loop (`:help` inside)
//! gobo fmt [--check] FILE...           format in place (`--check`: list the files that would change)
//! gobo dap                      a debug adapter over stdio that runs a script or a test (VS Code)
//! gobo test FILE|DIR [FILTER] [--junit F] [--json] [--log LEVEL] [--show-output | --nocapture]
//!                                      run `test "..." { }` blocks and `@test` functions; what a test
//!                                      prints is shown under the failing ones (and the passing ones
//!                                      with `--show-output`; `--nocapture` streams it as it happens)
//! gobo migrate [--check] [--rust] PATH...  rewrite L4e scripts to the L4f syntax (keywords become attributes,
//!                                      `use ecs::..`/`use time::..` lines are added); a directory is walked for
//!                                      `.gobo` files; `--rust` rewrites the raw string literals of `.rs` files
//! gobo disasm FILE [FN]                the bytecode of the file's functions (or of FN)
//! gobo lsp                             the language server over stdio (the same as `gobo-lsp`)
//! ```
use gobo_core::log::LogLevel;
use gobo_core::project::ProjectSource;
use gobo_core::schema::{TypeRef, Value, type_table};
use gobo_core::vm::{Limits, Vm};
use gobo_core::{compile_source, render_diagnostics};
use std::io::{BufRead, Write};
use std::process::ExitCode;
use std::sync::Arc;

fn read(path: &str) -> Result<String, String> {
    std::fs::read_to_string(path).map_err(|e| format!("cannot read `{path}`: {e}"))
}

/// The sources a path names: a directory or a file of a project (several files), or a lone file.
fn open_sources(path: &str) -> Result<Vec<ProjectSource>, String> {
    gobo_core::project::open(std::path::Path::new(path))
}

/// The `.goboi` files of the project a path names (a directory, or a file inside a script root),
/// as one interface text: what a game writes with `GoboScriptsPlugin::write_interface`, so
/// `gobo check scripts` agrees with the editor about `Transform` and the game's own types.
fn interface_of(path: &str) -> Option<String> {
    let p = std::path::Path::new(path);
    let root = if p.is_dir() {
        std::fs::canonicalize(p).ok()?
    } else {
        gobo_core::project::find_root(p)?
    };
    fn walk(dir: &std::path::Path, depth: u32, out: &mut Vec<std::path::PathBuf>) {
        let Ok(rd) = std::fs::read_dir(dir) else {
            return;
        };
        for e in rd.flatten() {
            let q = e.path();
            if q.is_dir() && depth < 8 {
                walk(&q, depth + 1, out);
            } else if q.extension().is_some_and(|x| x == "goboi") {
                out.push(q);
            }
        }
    }
    let mut files = Vec::new();
    walk(&root, 0, &mut files);
    files.sort();
    let texts = files
        .iter()
        .filter_map(|f| Some((f.display().to_string(), std::fs::read_to_string(f).ok()?)))
        .collect();
    // an installed package brings its own interface, which the game's repeats
    let text: String = gobo_lsp::workspace::without_repeated_files(texts)
        .into_iter()
        .map(|(_, text)| text)
        .collect::<Vec<_>>()
        .join("\n");
    (!text.is_empty()).then_some(text)
}

fn module_name(path: &str) -> String {
    std::path::Path::new(path)
        .file_stem()
        .map_or("module".into(), |s| s.to_string_lossy().into_owned())
}

/// `--log LEVEL` (anywhere in `args`, removed) or the `GOBO_LOG` environment variable: the least
/// severe `log::*` level that is shown. Default `info`.
fn take_log_level(args: &mut Vec<String>) -> Result<LogLevel, String> {
    let mut from_flag = None;
    while let Some(i) = args.iter().position(|a| a == "--log") {
        let v = (i + 1 < args.len())
            .then(|| args.remove(i + 1))
            .ok_or("`--log` needs a level: trace, debug, info, warn, error or off")?;
        args.remove(i);
        from_flag = Some(v);
    }
    let text = from_flag.or_else(|| std::env::var("GOBO_LOG").ok());
    match text {
        None => Ok(LogLevel::Info),
        Some(t) => LogLevel::parse(&t).ok_or_else(|| {
            format!("`{t}` is not a log level (trace, debug, info, warn, error, off)")
        }),
    }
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
    let mut args = args.to_vec();
    let level = take_log_level(&mut args)?;
    let [file, func, rest @ ..] = args.as_slice() else {
        return Err("usage: gobo run FILE|DIR FN [ARGS...]".into());
    };
    let sources = open_sources(file)?;
    let (hir, map) =
        gobo_core::check_project(&sources, interface_of(file).as_deref(), &[], true, None)
            .map_err(|e| e.render())?;
    let table = gobo_core::schema::TypeTable::from_hir(&module_name(file), &hir);
    // a project's functions are `module::name`: a bare name works when only one has it
    let exact = table.fns.iter().find(|f| &f.name == func);
    let suffix = format!("::{func}");
    let mut by_suffix = table.fns.iter().filter(|f| f.name.ends_with(&suffix));
    let desc = match (exact, by_suffix.next(), by_suffix.next()) {
        (Some(f), _, _) => f,
        (None, Some(f), None) => f,
        (None, Some(a), Some(b)) => {
            return Err(format!(
                "`{func}` is ambiguous in {file}: `{}` or `{}`",
                a.name, b.name
            ));
        }
        (None, None, _) => return Err(format!("no function `{func}` in {file}")),
    };
    let func = &desc.name;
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
    let prog = gobo_core::compile::compile(&hir).map_err(|d| {
        gobo_core::ProjectError {
            map: map.clone(),
            diagnostics: d,
        }
        .render()
    })?;
    let mut vm = Vm::new(Arc::new(prog), vec![], Limits::default()).map_err(|e| e.to_string())?;
    vm.set_log_level(level);
    let map = Arc::new(map);
    vm.set_source_map(map.clone());
    let id = vm.program().func_index(func).unwrap();
    let v = vm
        .call_values_hostless(id, &vals)
        .map_err(|e| e.render_map(&map))?;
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

/// `gobo fmt [--check] FILE...`: exit code 1 when `--check` finds a file that is not formatted, or
/// a file does not parse.
/// The string literals of a Rust source: `(start, end, raw)` of their contents.
fn string_literals(src: &str) -> Vec<(usize, usize, bool)> {
    let b = src.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'/' if b.get(i + 1) == Some(&b'/') => {
                while i < b.len() && b[i] != b'\n' {
                    i += 1;
                }
            }
            b'/' if b.get(i + 1) == Some(&b'*') => {
                i += 2;
                while i + 1 < b.len() && !(b[i] == b'*' && b[i + 1] == b'/') {
                    i += 1;
                }
                i += 2;
            }
            b'\'' => {
                // a char literal, or a lifetime
                if b.get(i + 1) == Some(&b'\\') {
                    i += 2;
                    while i < b.len() && b[i] != b'\'' {
                        i += 1;
                    }
                    i += 1;
                } else if b.get(i + 2) == Some(&b'\'') {
                    i += 3;
                } else {
                    i += 1;
                }
            }
            b'r' if (i == 0 || !(b[i - 1].is_ascii_alphanumeric() || b[i - 1] == b'_'))
                && let Some(hashes) = b[i + 1..].iter().position(|&c| c != b'#')
                && b.get(i + 1 + hashes) == Some(&b'"') =>
            {
                let start = i + 2 + hashes;
                let end_pat: String = std::iter::once('"')
                    .chain(std::iter::repeat_n('#', hashes))
                    .collect();
                match src[start..].find(&end_pat) {
                    Some(len) => {
                        out.push((start, start + len, true));
                        i = start + len + end_pat.len();
                    }
                    None => i += 1,
                }
            }
            b'"' => {
                let start = i + 1;
                let mut j = start;
                while j < b.len() && b[j] != b'"' {
                    j += if b[j] == b'\\' { 2 } else { 1 };
                }
                out.push((start, j.min(b.len()), false));
                i = j + 1;
            }
            _ => i += 1,
        }
    }
    out
}

/// The text a normal Rust string literal holds (None for a line continuation or unknown escape).
fn unescape(s: &str) -> Option<String> {
    let mut out = String::new();
    let mut it = s.chars();
    while let Some(c) = it.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match it.next()? {
            'n' => out.push('\n'),
            't' => out.push('\t'),
            '"' => out.push('"'),
            '\\' => out.push('\\'),
            '\'' => out.push('\''),
            '{' => out.push('{'),
            _ => return None,
        }
    }
    Some(out)
}

fn escape(s: &str) -> String {
    let mut out = String::new();
    for c in s.chars() {
        match c {
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            c => out.push(c),
        }
    }
    out
}

fn migrate_paths(path: &std::path::Path, rust: bool, out: &mut Vec<std::path::PathBuf>) {
    if path.is_dir() {
        let Ok(rd) = std::fs::read_dir(path) else {
            return;
        };
        let mut entries: Vec<_> = rd.flatten().map(|e| e.path()).collect();
        entries.sort();
        for q in entries {
            if q.file_name().is_some_and(|n| n == "target" || n == ".git") {
                continue;
            }
            migrate_paths(&q, rust, out);
        }
    } else if path
        .extension()
        .is_some_and(|x| x == if rust { "rs" } else { "gobo" })
    {
        out.push(path.to_path_buf());
    }
}

/// A `.goboi` in the directory of `file` or above it (the project's host interface).
fn find_goboi(file: &std::path::Path) -> Option<std::path::PathBuf> {
    let mut dir = file.parent()?.canonicalize().ok()?;
    for _ in 0..4 {
        if let Ok(rd) = std::fs::read_dir(&dir) {
            let mut found: Vec<_> = rd
                .flatten()
                .map(|e| e.path())
                .filter(|p| p.extension().is_some_and(|x| x == "goboi"))
                .collect();
            found.sort();
            if let Some(p) = found.into_iter().next() {
                return Some(p);
            }
        }
        dir = dir.parent()?.to_path_buf();
    }
    None
}

fn migrate_cmd(args: &[String]) -> ExitCode {
    let check = args.iter().any(|a| a == "--check");
    let rust = args.iter().any(|a| a == "--rust");
    // `--interface FILE`: the host interface (types in modules); without it a `.goboi` next to the
    // script is used
    let iface_arg = args
        .iter()
        .position(|a| a == "--interface")
        .and_then(|i| args.get(i + 1))
        .cloned();
    let paths: Vec<&String> = args
        .iter()
        .filter(|a| !a.starts_with("--") && Some(*a) != iface_arg.as_ref())
        .collect();
    if paths.is_empty() {
        eprintln!("usage: gobo migrate [--check] [--rust] [--interface FILE.goboi] PATH...");
        return ExitCode::FAILURE;
    }
    let mut files = Vec::new();
    for p in paths {
        migrate_paths(std::path::Path::new(p), rust, &mut files);
    }
    let mut dirty = false;
    for f in files {
        let shown = f.display().to_string();
        let src = match read(&shown) {
            Ok(s) => s,
            Err(e) => {
                eprintln!("{e}");
                return ExitCode::FAILURE;
            }
        };
        let out = if rust {
            let mut out = String::with_capacity(src.len());
            let mut at = 0;
            for (a, b, raw) in string_literals(&src) {
                out.push_str(&src[at..a]);
                if raw {
                    out.push_str(&gobo_core::migrate::migrate(&src[a..b]));
                } else if let Some(text) = unescape(&src[a..b]) {
                    let new = gobo_core::migrate::migrate(&text);
                    if new == text {
                        out.push_str(&src[a..b]);
                    } else {
                        out.push_str(&escape(&new));
                    }
                } else {
                    out.push_str(&src[a..b]);
                }
                at = b;
            }
            out.push_str(&src[at..]);
            out
        } else {
            let iface = iface_arg
                .clone()
                .map(std::path::PathBuf::from)
                .or_else(|| find_goboi(&f));
            let homes = match iface.and_then(|p| std::fs::read_to_string(p).ok()) {
                Some(text) => gobo_core::hostgate::type_homes(
                    &gobo_syntax::parse_interface(&text).module.items,
                ),
                None => gobo_core::hostgate::type_homes(&[]),
            };
            gobo_core::migrate::migrate_with(&src, &homes)
        };
        if out != src {
            dirty = true;
            if check {
                println!("would migrate {shown}");
            } else if let Err(e) = std::fs::write(&f, out) {
                eprintln!("cannot write `{shown}`: {e}");
                return ExitCode::FAILURE;
            } else {
                println!("migrated {shown}");
            }
        }
    }
    if check && dirty {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    }
}

fn fmt_cmd(args: &[String]) -> ExitCode {
    let check = args.iter().any(|a| a == "--check");
    let files: Vec<&String> = args.iter().filter(|a| *a != "--check").collect();
    if files.is_empty() {
        eprintln!("usage: gobo fmt [--check] FILE...");
        return ExitCode::FAILURE;
    }
    let mut dirty = false;
    for file in files {
        let src = match read(file) {
            Ok(s) => s,
            Err(e) => {
                eprintln!("{e}");
                return ExitCode::FAILURE;
            }
        };
        match gobo_core::syntax::fmt::format(&src) {
            Err(d) => {
                eprintln!("{}", render_diagnostics(file, &src, &d));
                return ExitCode::FAILURE;
            }
            Ok(out) if out == src => {}
            Ok(out) => {
                dirty = true;
                if check {
                    println!("would reformat {file}");
                } else if let Err(e) = std::fs::write(file, out) {
                    eprintln!("cannot write `{file}`: {e}");
                    return ExitCode::FAILURE;
                } else {
                    println!("formatted {file}");
                }
            }
        }
    }
    if check && dirty {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    }
}

/// `gobo test FILE [FILTER] [--junit PATH]`: the exit code is 1 when a test fails.
fn test_cmd(args: &[String]) -> ExitCode {
    let mut args = args.to_vec();
    let level = match take_log_level(&mut args) {
        Ok(l) => l,
        Err(e) => {
            eprintln!("{e}");
            return ExitCode::FAILURE;
        }
    };
    let mut junit_path = None;
    let mut json = false;
    let mut show_output = false;
    let mut nocapture = false;
    let mut positional = Vec::new();
    let mut it = args.iter();
    while let Some(a) = it.next() {
        if a == "--junit" {
            junit_path = it.next().cloned();
        } else if a == "--json" {
            json = true;
        } else if a == "--show-output" {
            show_output = true;
        } else if a == "--nocapture" {
            nocapture = true;
        } else {
            positional.push(a.clone());
        }
    }
    let Some(file) = positional.first() else {
        eprintln!(
            "usage: gobo test FILE [FILTER] [--junit PATH] [--json] [--log LEVEL] [--show-output | --nocapture]"
        );
        return ExitCode::FAILURE;
    };
    let sources = match open_sources(file) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("{e}");
            return ExitCode::FAILURE;
        }
    };
    let filter = positional.get(1).map(String::as_str);
    // `--json`: one JSON object per line on stdout as the tests run (the Studio's Tests panel);
    // the plain-text report then goes to stderr so both can be had at once
    // `--nocapture` lets the tests write to the terminal as they run; it is ignored with `--json`
    // (stdout carries the JSON lines then, and the output is in each `test_result`)
    let opts = gobo_core::testing::TestOptions {
        file,
        log_level: level,
        capture: json || !nocapture,
    };
    let results = match gobo_core::testing::run_project_tests(&sources, filter, &opts, &mut |e| {
        if json {
            println!("{}", gobo_core::testing::json_line(file, e));
        }
    }) {
        Ok(r) => r,
        Err(e) => {
            if json {
                println!("{}", gobo_core::testing::json_project_error(file, &e));
            }
            eprintln!("{}", e.render());
            return ExitCode::FAILURE;
        }
    };
    let text = gobo_core::testing::report_with(file, &results, show_output);
    if json {
        eprint!("{text}");
    } else {
        print!("{text}");
    }
    if let Some(p) = junit_path
        && let Err(e) = std::fs::write(&p, gobo_core::testing::junit(file, &results))
    {
        eprintln!("cannot write `{p}`: {e}");
        return ExitCode::FAILURE;
    }
    if results.iter().all(|r| r.passed) {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

/// Is `name` a function of the standard prelude (hidden from `gobo disasm` unless asked for)?
fn is_prelude_fn(name: &str) -> bool {
    gobo_core::PRELUDE.lines().any(|l| {
        l.strip_prefix("fn ")
            .is_some_and(|rest| rest.split(['(', '<']).next() == Some(name))
    })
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
                return fail("usage: gobo check FILE|DIR".into());
            };
            match open_sources(file) {
                Err(e) => fail(e),
                Ok(srcs) => match gobo_core::compile_project(
                    &srcs,
                    interface_of(file).as_deref(),
                    &[],
                    None,
                ) {
                    Ok(_) if srcs.len() > 1 => {
                        println!("ok: {file} ({} files)", srcs.len());
                        ExitCode::SUCCESS
                    }
                    Ok(_) => {
                        println!("ok: {file}");
                        ExitCode::SUCCESS
                    }
                    Err(e) => fail(e.render()),
                },
            }
        }
        Some("schema") => {
            let Some(file) = args.get(1) else {
                return fail("usage: gobo schema FILE [--json]".into());
            };
            match open_sources(file) {
                Err(e) => fail(e),
                Ok(srcs) => match gobo_core::check_project(
                    &srcs,
                    interface_of(file).as_deref(),
                    &[],
                    false,
                    None,
                )
                .map(|(h, _)| gobo_core::schema::TypeTable::from_hir(&module_name(file), &h))
                {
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
                    Err(e) => fail(e.render()),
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
        Some("disasm") => {
            let Some(file) = args.get(1) else {
                return fail("usage: gobo disasm FILE [FN]".into());
            };
            match open_sources(file).and_then(|srcs| {
                gobo_core::compile_project(&srcs, None, &[], None)
                    .map(|(p, _)| p)
                    .map_err(|e| e.render())
            }) {
                Err(e) => fail(e),
                Ok(prog) => {
                    // the prelude's functions come first: show only the file's own unless named
                    for f in &prog.funcs {
                        let show = match args.get(2) {
                            Some(n) => &f.name == n,
                            None => !is_prelude_fn(&f.name),
                        };
                        if show {
                            print!("{}", gobo_core::disasm::disassemble(f));
                        }
                    }
                    ExitCode::SUCCESS
                }
            }
        }
        Some("lsp") => ExitCode::from(gobo_lsp::server::run_stdio() as u8),
        Some("fmt") => fmt_cmd(&args[1..]),
        Some("migrate") => migrate_cmd(&args[1..]),
        Some("test") => test_cmd(&args[1..]),
        Some("dap") => ExitCode::from(gobo_dap::standalone::run_stdio() as u8),
        _ => fail(
            "usage: gobo check|schema|run|validate|repl|fmt|test ... (see the crate docs)".into(),
        ),
    }
}
