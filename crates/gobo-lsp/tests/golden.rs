//! Golden tests on the guide's example scripts (the coroutine section: guard, boss, turret,
//! platform, spawner): diagnostics, hover on every declaration and completion inside every hook.
//! `GOBO_BLESS=1 cargo test -p gobo-lsp --test golden` rewrites the files in `tests/golden/`.
mod common;
use common::*;
use gobo_lsp::json::{Json, obj};

const NAMES: &[&str] = &["guard", "boss", "turret", "platform", "spawner"];

fn dir() -> String {
    env!("CARGO_MANIFEST_DIR").to_string()
}

fn check(name: &str, kind: &str, got: &str) {
    let path = format!("{}/tests/golden/{name}.{kind}.txt", dir());
    if std::env::var("GOBO_BLESS").is_ok() {
        std::fs::write(&path, got).unwrap();
        return;
    }
    let want = std::fs::read_to_string(&path)
        .unwrap_or_else(|_| panic!("missing golden {path}: run with GOBO_BLESS=1"));
    assert_eq!(
        got, want,
        "golden {name}.{kind} differs (GOBO_BLESS=1 to accept)"
    );
}

fn client_with(name: &str) -> (Client, String, String) {
    let text = std::fs::read_to_string(format!("{}/tests/examples/{name}.gobo", dir())).unwrap();
    let iface = std::fs::read_to_string(format!("{}/tests/examples/game.goboi", dir())).unwrap();
    let mut c = Client::new();
    c.server.ws.set_interface("game.goboi", &iface);
    (c, format!("file:///p/{name}.gobo"), text)
}

fn s(j: &Json, k: &str) -> String {
    j.get(k).and_then(Json::as_str).unwrap_or("").to_string()
}

#[test]
fn diagnostics_golden() {
    for name in NAMES {
        let (mut c, uri, text) = client_with(name);
        let ds = c.open(&uri, &text);
        let mut out = String::new();
        for d in &ds {
            out.push_str(&format!(
                "{} {}:{} {}\n",
                s(d, "code"),
                d.path("range.start.line").and_then(Json::as_i64).unwrap() + 1,
                d.path("range.start.character")
                    .and_then(Json::as_i64)
                    .unwrap()
                    + 1,
                s(d, "message").lines().next().unwrap_or("")
            ));
        }
        // the same scripts with one typical mistake each
        let broken = text.replacen("wait(", "waitt(", 1);
        let ds = c.edit(&uri, 2, None, &broken);
        out.push_str("-- a typo in a call --\n");
        for d in &ds {
            out.push_str(&format!(
                "{} {}:{} {} | fixes: {}\n",
                s(d, "code"),
                d.path("range.start.line").and_then(Json::as_i64).unwrap() + 1,
                d.path("range.start.character")
                    .and_then(Json::as_i64)
                    .unwrap()
                    + 1,
                s(d, "message").lines().next().unwrap_or(""),
                d.path("data.fixes")
                    .and_then(Json::as_array)
                    .map_or(String::new(), |f| f
                        .iter()
                        .map(|x| s(x, "title"))
                        .collect::<Vec<_>>()
                        .join(", "))
            ));
        }
        check(name, "diagnostics", &out);
    }
}

fn flatten<'a>(syms: &'a [Json], out: &mut Vec<&'a Json>) {
    for s in syms {
        out.push(s);
        if let Some(k) = s.get("children").and_then(Json::as_array) {
            flatten(k, out);
        }
    }
}

#[test]
fn hover_golden() {
    for name in NAMES {
        let (mut c, uri, text) = client_with(name);
        c.open(&uri, &text);
        let syms = c.request(
            "textDocument/documentSymbol",
            obj([("textDocument", obj([("uri", uri.as_str().into())]))]),
        );
        let mut flat = Vec::new();
        flatten(syms.as_array().unwrap(), &mut flat);
        let mut out = String::new();
        for sym in flat {
            let (l, ch) = (
                sym.path("selectionRange.start.line")
                    .and_then(Json::as_u32)
                    .unwrap(),
                sym.path("selectionRange.start.character")
                    .and_then(Json::as_u32)
                    .unwrap(),
            );
            let h = c.at("textDocument/hover", &uri, l, ch);
            let v = s(h.get("contents").unwrap_or(&Json::Null), "value");
            out.push_str(&format!(
                "{}:{} {} [{}]\n",
                l + 1,
                ch + 1,
                s(sym, "name"),
                s(sym, "detail")
            ));
            for line in v
                .lines()
                .filter(|x| !x.is_empty() && *x != "```gobo" && *x != "```")
            {
                out.push_str(&format!("    {line}\n"));
            }
        }
        check(name, "hover", &out);
    }
}

#[test]
fn completion_golden() {
    for name in NAMES {
        let (mut c, uri, text) = client_with(name);
        c.open(&uri, &text);
        let mut out = String::new();
        // inside every hook and method: what is in scope that belongs to the behaviour or the
        // function (locals, parameters, fields, methods, members after `self.`)
        let mut at = 0;
        let mut version = 1;
        while let Some(i) = text[at..]
            .find("\n    on ")
            .or_else(|| text[at..].find("\n    coro "))
            .map(|i| i + at)
        {
            let eol = text[i + 1..].find('\n').map(|n| n + i + 1).unwrap();
            if !text[i + 1..eol].trim_end().ends_with('{') {
                at = eol;
                continue;
            }
            let head = text[i + 1..eol].trim().to_string();
            let patched = format!("{}\n        self.{}", &text[..eol], &text[eol..]);
            version += 1;
            c.edit(&uri, version, None, &patched);
            let line = patched[..eol].matches('\n').count() as u32 + 1;
            let v = labels(&c.at("textDocument/completion", &uri, line, 13));
            out.push_str(&format!("{head}  `self.`: {}\n", v.join(" ")));
            version += 1;
            let patched = format!("{}\n        \n{}", &text[..eol], &text[eol + 1..]);
            c.edit(&uri, version, None, &patched);
            let items = c.at("textDocument/completion", &uri, line, 8);
            let near: Vec<String> = items
                .get("items")
                .and_then(Json::as_array)
                .unwrap()
                .iter()
                .filter(|i| matches!(s(i, "sortText").chars().next(), Some('0' | '1')))
                .map(|i| s(i, "label"))
                .collect();
            let mut near = near;
            near.sort();
            out.push_str(&format!("{head}  scope: {}\n", near.join(" ")));
            at = eol;
        }
        check(name, "completion", &out);
    }
}
