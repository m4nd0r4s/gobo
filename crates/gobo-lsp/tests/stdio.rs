//! The real binary over real pipes: framing, the initialize handshake, a document, diagnostics,
//! a request, shutdown and exit.
use gobo_lsp::json::{Json, obj};
use gobo_lsp::server::{read_message, write_message};
use std::io::BufReader;
use std::process::{Command, Stdio};

#[test]
fn the_binary_speaks_lsp_over_stdio() {
    let mut child = Command::new(env!("CARGO_BIN_EXE_gobo-lsp"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let mut out = BufReader::new(child.stdout.take().unwrap());
    let msg = |id: Option<i64>, method: &str, params: Json| {
        let mut m = obj([
            ("jsonrpc", "2.0".into()),
            ("method", method.into()),
            ("params", params),
        ]);
        if let Some(id) = id {
            m.set("id", id.into());
        }
        m
    };
    write_message(
        &mut stdin,
        &msg(Some(1), "initialize", obj([("capabilities", obj([]))])),
    )
    .unwrap();
    let r = read_message(&mut out).unwrap().unwrap();
    assert_eq!(
        r.path("result.serverInfo.name").and_then(Json::as_str),
        Some("gobo-lsp")
    );
    write_message(&mut stdin, &msg(None, "initialized", obj([]))).unwrap();
    write_message(
        &mut stdin,
        &msg(
            None,
            "textDocument/didOpen",
            obj([(
                "textDocument",
                obj([
                    ("uri", "file:///x/a.gobo".into()),
                    ("languageId", "gobo".into()),
                    ("version", 1i64.into()),
                    ("text", "fn f() -> int { \"no\" }\n".into()),
                ]),
            )]),
        ),
    )
    .unwrap();
    let d = read_message(&mut out).unwrap().unwrap();
    assert_eq!(
        d.get("method").and_then(Json::as_str),
        Some("textDocument/publishDiagnostics")
    );
    assert_eq!(
        d.path("params.diagnostics")
            .and_then(Json::as_array)
            .map(|a| a.len()),
        Some(1)
    );
    write_message(
        &mut stdin,
        &msg(
            Some(2),
            "textDocument/hover",
            obj([
                ("textDocument", obj([("uri", "file:///x/a.gobo".into())])),
                (
                    "position",
                    obj([("line", 0u32.into()), ("character", 4u32.into())]),
                ),
            ]),
        ),
    )
    .unwrap();
    let h = read_message(&mut out).unwrap().unwrap();
    assert!(
        h.path("result.contents.value")
            .and_then(Json::as_str)
            .unwrap()
            .contains("fn f() -> int")
    );
    write_message(&mut stdin, &msg(Some(3), "shutdown", Json::Null)).unwrap();
    let s = read_message(&mut out).unwrap().unwrap();
    assert!(s.get("result").is_some());
    write_message(&mut stdin, &msg(None, "exit", Json::Null)).unwrap();
    let status = child.wait().unwrap();
    assert!(status.success(), "{status:?}");
}
