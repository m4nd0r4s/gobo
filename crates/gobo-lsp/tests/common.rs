//! A client for the tests: it drives `Server::handle` in-process, the same messages a client
//! would send over the pipe.
#![allow(dead_code)]
use gobo_lsp::Server;
use gobo_lsp::json::{Json, obj};

pub struct Client {
    pub server: Server,
    id: i64,
    /// The notifications the server sent and the test has not read.
    pub inbox: Vec<Json>,
}

pub fn pos(line: u32, character: u32) -> Json {
    obj([("line", line.into()), ("character", character.into())])
}

pub fn range(l1: u32, c1: u32, l2: u32, c2: u32) -> Json {
    obj([("start", pos(l1, c1)), ("end", pos(l2, c2))])
}

impl Default for Client {
    fn default() -> Self {
        Client::new()
    }
}

impl Client {
    pub fn new() -> Client {
        let mut c = Client {
            server: Server::new(),
            id: 0,
            inbox: Vec::new(),
        };
        let r = c.request("initialize", obj([("capabilities", obj([]))]));
        assert!(r.get("capabilities").is_some(), "{r}");
        c.notify("initialized", obj([]));
        c
    }

    pub fn request(&mut self, method: &str, params: Json) -> Json {
        self.try_request(method, params)
            .unwrap_or_else(|e| panic!("{method}: {e}"))
    }

    pub fn try_request(&mut self, method: &str, params: Json) -> Result<Json, Json> {
        self.id += 1;
        let msg = obj([
            ("jsonrpc", "2.0".into()),
            ("id", self.id.into()),
            ("method", method.into()),
            ("params", params),
        ]);
        let mut out = self.server.handle(&msg);
        // a request sees the changes before it
        let flushed = self.server.flush();
        self.inbox.extend(flushed);
        assert!(!out.is_empty(), "no response to {method}");
        let first = out.remove(0);
        self.inbox.extend(out);
        match first.get("error") {
            Some(e) => Err(e.clone()),
            None => Ok(first.get("result").cloned().unwrap_or(Json::Null)),
        }
    }

    pub fn notify(&mut self, method: &str, params: Json) {
        let msg = obj([
            ("jsonrpc", "2.0".into()),
            ("method", method.into()),
            ("params", params),
        ]);
        let out = self.server.handle(&msg);
        self.inbox.extend(out);
        let flushed = self.server.flush();
        self.inbox.extend(flushed);
    }

    pub fn open(&mut self, uri: &str, text: &str) -> Vec<Json> {
        let lang = if uri.ends_with(".goboi") {
            "goboi"
        } else {
            "gobo"
        };
        self.notify(
            "textDocument/didOpen",
            obj([(
                "textDocument",
                obj([
                    ("uri", uri.into()),
                    ("languageId", lang.into()),
                    ("version", 1i64.into()),
                    ("text", text.into()),
                ]),
            )]),
        );
        self.diagnostics(uri)
    }

    /// Replace a range (or everything, with `None`).
    pub fn edit(&mut self, uri: &str, version: i64, r: Option<Json>, text: &str) -> Vec<Json> {
        let mut change = obj([("text", text.into())]);
        if let Some(r) = r {
            change.set("range", r);
        }
        self.notify(
            "textDocument/didChange",
            obj([
                (
                    "textDocument",
                    obj([("uri", uri.into()), ("version", version.into())]),
                ),
                ("contentChanges", Json::Arr(vec![change])),
            ]),
        );
        self.diagnostics(uri)
    }

    /// The last diagnostics the server published for `uri` (taken from the inbox).
    pub fn diagnostics(&mut self, uri: &str) -> Vec<Json> {
        let mut last = None;
        for m in &self.inbox {
            if m.get("method").and_then(Json::as_str) == Some("textDocument/publishDiagnostics")
                && m.path("params.uri").and_then(Json::as_str) == Some(uri)
            {
                last = m
                    .path("params.diagnostics")
                    .and_then(Json::as_array)
                    .map(|a| a.to_vec());
            }
        }
        self.inbox.clear();
        last.unwrap_or_default()
    }

    pub fn at(&mut self, method: &str, uri: &str, line: u32, ch: u32) -> Json {
        self.request(
            method,
            obj([
                ("textDocument", obj([("uri", uri.into())])),
                ("position", pos(line, ch)),
            ]),
        )
    }
}

pub fn codes(ds: &[Json]) -> Vec<String> {
    ds.iter()
        .filter_map(|d| d.get("code").and_then(Json::as_str))
        .map(String::from)
        .collect()
}

/// `(line, character)` of the first occurrence of `needle` plus `skip` characters.
pub fn find(text: &str, needle: &str, skip: usize) -> (u32, u32) {
    let at = text
        .find(needle)
        .unwrap_or_else(|| panic!("`{needle}` not in the text"))
        + skip;
    let before = &text[..at];
    let line = before.matches('\n').count() as u32;
    let col = before.rsplit('\n').next().unwrap().encode_utf16().count() as u32;
    (line, col)
}

pub fn labels(completion: &Json) -> Vec<String> {
    completion
        .get("items")
        .and_then(Json::as_array)
        .unwrap_or(&[])
        .iter()
        .filter_map(|i| i.get("label").and_then(Json::as_str))
        .map(String::from)
        .collect()
}
