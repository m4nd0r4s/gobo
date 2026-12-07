//! The protocol layer: JSON-RPC messages in, responses and notifications out. [`Server::handle`]
//! takes one message and returns what to send, so the tests (and the Studio, if it wants the
//! protocol in-process) drive it without a pipe; [`run_stdio`] is the loop for `gobo-lsp`.
use crate::diag;
use crate::json::{Json, obj};
use crate::text::{Encoding, LineIndex, Pos};
use crate::workspace::{DirAssets, Document, Workspace, path_to_uri, uri_to_path};
use crate::{complete, hints, nav, taskview::TaskView, tokens};
use std::collections::{BTreeSet, HashMap};
use std::io::{BufRead, Read, Write};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::time::Instant;

pub struct Stats {
    /// The last analysis (diagnostics) of a document, in microseconds, and what the last
    /// re-parse did.
    pub last_analysis_us: u128,
    pub last_reparse_bytes: usize,
    pub last_reparse_incremental: bool,
    pub analyses: u64,
}

pub struct Server {
    pub ws: Workspace,
    shutdown: bool,
    /// Set by `exit`: the process exit code (0 after `shutdown`).
    pub exit: Option<i32>,
    pending_diag: BTreeSet<String>,
    /// Other open files of a project that changed: published when the editor is quiet.
    pending_mates: BTreeSet<String>,
    tokens: HashMap<String, (String, Vec<u32>)>,
    next_id: u64,
    refresh_hints: bool,
    pub stats: Stats,
}

fn response(id: &Json, result: Json) -> Json {
    obj([
        ("jsonrpc", "2.0".into()),
        ("id", id.clone()),
        ("result", result),
    ])
}

fn error(id: &Json, code: i64, message: &str) -> Json {
    obj([
        ("jsonrpc", "2.0".into()),
        ("id", id.clone()),
        (
            "error",
            obj([("code", code.into()), ("message", message.into())]),
        ),
    ])
}

fn notification(method: &str, params: Json) -> Json {
    obj([
        ("jsonrpc", "2.0".into()),
        ("method", method.into()),
        ("params", params),
    ])
}

fn uri_of(p: &Json) -> Option<&str> {
    p.path("textDocument.uri").and_then(Json::as_str)
}

fn pos_of(j: &Json) -> Option<Pos> {
    Some(Pos {
        line: j.get("line")?.as_u32()?,
        character: j.get("character")?.as_u32()?,
    })
}

/// Apply the content changes of one `didChange` in order.
pub fn apply_changes(mut text: String, changes: &[Json], enc: Encoding) -> String {
    for c in changes {
        let new = c.get("text").and_then(Json::as_str).unwrap_or("");
        match c.get("range") {
            Some(r) if !r.is_null() => {
                let lines = LineIndex::new(&text, enc);
                let a = r.get("start").and_then(pos_of).unwrap_or(Pos {
                    line: 0,
                    character: 0,
                });
                let b = r.get("end").and_then(pos_of).unwrap_or(a);
                let (s, e) = (
                    lines.offset(&text, a) as usize,
                    lines.offset(&text, b) as usize,
                );
                let (s, e) = (s.min(text.len()), e.min(text.len()).max(s.min(text.len())));
                text.replace_range(s..e, new);
            }
            _ => text = new.to_string(),
        }
    }
    text
}

impl Default for Server {
    fn default() -> Self {
        Server::new()
    }
}

impl Server {
    pub fn new() -> Server {
        Server {
            ws: Workspace::new(),
            shutdown: false,
            exit: None,
            pending_diag: BTreeSet::new(),
            pending_mates: BTreeSet::new(),
            tokens: HashMap::new(),
            next_id: 1,
            refresh_hints: false,
            stats: Stats {
                last_analysis_us: 0,
                last_reparse_bytes: 0,
                last_reparse_incremental: false,
                analyses: 0,
            },
        }
    }

    fn capabilities(&self) -> Json {
        let enc = match self.ws.enc {
            Encoding::Utf16 => "utf-16",
            Encoding::Utf8 => "utf-8",
        };
        obj([
            ("positionEncoding", enc.into()),
            (
                "textDocumentSync",
                obj([
                    ("openClose", true.into()),
                    ("change", 2u32.into()),
                    ("save", obj([("includeText", false.into())])),
                ]),
            ),
            ("hoverProvider", true.into()),
            (
                "completionProvider",
                obj([
                    (
                        "triggerCharacters",
                        Json::Arr(vec![
                            ".".into(),
                            ":".into(),
                            "<".into(),
                            "@".into(),
                            "(".into(),
                            " ".into(),
                            "\"".into(),
                        ]),
                    ),
                    ("resolveProvider", false.into()),
                ]),
            ),
            (
                "signatureHelpProvider",
                obj([("triggerCharacters", Json::Arr(vec!["(".into(), ",".into()]))]),
            ),
            ("definitionProvider", true.into()),
            ("referencesProvider", true.into()),
            ("documentHighlightProvider", true.into()),
            ("documentSymbolProvider", true.into()),
            ("workspaceSymbolProvider", true.into()),
            ("renameProvider", obj([("prepareProvider", true.into())])),
            (
                "codeActionProvider",
                obj([(
                    "codeActionKinds",
                    Json::Arr(vec!["quickfix".into(), "refactor".into()]),
                )]),
            ),
            ("codeLensProvider", obj([("resolveProvider", false.into())])),
            ("inlayHintProvider", true.into()),
            ("documentFormattingProvider", true.into()),
            (
                "semanticTokensProvider",
                obj([
                    ("legend", tokens::legend()),
                    ("full", obj([("delta", true.into())])),
                    ("range", false.into()),
                ]),
            ),
            (
                "workspace",
                obj([(
                    "workspaceFolders",
                    obj([
                        ("supported", true.into()),
                        ("changeNotifications", true.into()),
                    ]),
                )]),
            ),
        ])
    }

    fn init(&mut self, p: &Json) {
        // position encoding: UTF-16 unless the client only speaks UTF-8
        if let Some(encs) = p
            .path("capabilities.general.positionEncodings")
            .and_then(Json::as_array)
        {
            let has = |n: &str| encs.iter().any(|e| e.as_str() == Some(n));
            if has("utf-8") && !has("utf-16") {
                self.ws.enc = Encoding::Utf8;
            }
        }
        self.refresh_hints = p
            .path("capabilities.workspace.inlayHint.refreshSupport")
            .and_then(Json::as_bool)
            .unwrap_or(false);
        let mut roots: Vec<String> = Vec::new();
        if let Some(fs) = p.get("workspaceFolders").and_then(Json::as_array) {
            roots.extend(
                fs.iter()
                    .filter_map(|f| f.get("uri").and_then(Json::as_str))
                    .map(String::from),
            );
        } else if let Some(r) = p.get("rootUri").and_then(Json::as_str) {
            roots.push(r.to_string());
        }
        for r in roots {
            if let Some(path) = uri_to_path(&r) {
                self.add_root(&path);
            }
        }
        if let Some(o) = p.get("initializationOptions") {
            self.configure(o);
        }
    }

    fn add_root(&mut self, path: &std::path::Path) {
        self.ws.add_root(path);
        if self.ws.schemas.is_none() {
            self.ws.load_asset_schemas();
        }
        if self.ws.roots.len() == 1 {
            let dir = path.join("assets");
            self.ws.assets = Box::new(DirAssets {
                root: if dir.is_dir() {
                    dir
                } else {
                    path.to_path_buf()
                },
                extensions: vec![],
            });
        }
    }

    /// Settings, from `initializationOptions` or `workspace/didChangeConfiguration`
    /// (`{interfaces: [{name, text}], renameAddsWas, hints: {types, parameters, mutation,
    /// suspends}}`).
    fn configure(&mut self, o: &Json) {
        if let Some(list) = o.get("interfaces").and_then(Json::as_array) {
            for i in list {
                if let (Some(n), Some(t)) = (
                    i.get("name").and_then(Json::as_str),
                    i.get("text").and_then(Json::as_str),
                ) {
                    self.ws.set_interface(n, t);
                }
            }
            self.touch_all();
        }
        if let Some(b) = o.get("renameAddsWas").and_then(Json::as_bool) {
            self.ws.rename_adds_was = b;
        }
        if let Some(h) = o.get("hints") {
            let get = |k: &str, d: bool| h.get(k).and_then(Json::as_bool).unwrap_or(d);
            let c = &mut self.ws.hints;
            c.types = get("types", c.types);
            c.parameters = get("parameters", c.parameters);
            c.mutation = get("mutation", c.mutation);
            c.suspends = get("suspends", c.suspends);
        }
        if let Some(a) = o.get("assetsRoot").and_then(Json::as_str) {
            self.ws.assets = Box::new(DirAssets {
                root: std::path::PathBuf::from(a),
                extensions: vec![],
            });
        }
    }

    /// Every open script is analysed again (the interfaces changed).
    fn touch_all(&mut self) {
        let uris: Vec<String> = self.ws.docs().map(|d| d.uri.clone()).collect();
        self.pending_diag.extend(uris);
    }

    /// Are there open files of a project whose diagnostics are waiting for a quiet moment?
    pub fn has_deferred(&self) -> bool {
        !self.pending_mates.is_empty()
    }

    /// Publish the diagnostics of the other open files of the projects a change touched: they are
    /// checked again after the keystroke has been answered, when the editor is quiet.
    pub fn flush_deferred(&mut self) -> Vec<Json> {
        let mates = std::mem::take(&mut self.pending_mates);
        self.pending_diag.extend(mates);
        self.flush()
    }

    /// Publish the diagnostics of the documents that changed since the last flush.
    pub fn flush(&mut self) -> Vec<Json> {
        // a file asked for now needs no second round
        self.pending_mates
            .retain(|u| !self.pending_diag.contains(u));
        let uris: Vec<String> = std::mem::take(&mut self.pending_diag).into_iter().collect();
        let mut out = Vec::new();
        for uri in uris {
            let Some(doc) = self.ws.doc(&uri) else {
                continue;
            };
            let t0 = Instant::now();
            let shown = catch_unwind(AssertUnwindSafe(|| diag::diagnostics(&self.ws, doc)));
            self.stats.last_analysis_us = t0.elapsed().as_micros();
            self.stats.analyses += 1;
            if let Some(i) = doc.last_reparse {
                self.stats.last_reparse_bytes = i.reparsed_bytes;
                self.stats.last_reparse_incremental = i.incremental;
            }
            match shown {
                Ok(v) => out.push(notification(
                    "textDocument/publishDiagnostics",
                    obj([
                        ("uri", uri.clone().into()),
                        ("version", (doc.version as i64).into()),
                        (
                            "diagnostics",
                            Json::Arr(v.into_iter().map(|s| s.json).collect()),
                        ),
                    ]),
                )),
                Err(_) => out.push(notification(
                    "window/logMessage",
                    obj([
                        ("type", 1u32.into()),
                        (
                            "message",
                            format!("gobo-lsp: internal error analysing {uri}").into(),
                        ),
                    ]),
                )),
            }
        }
        out
    }

    fn doc_and_offset<'a>(&'a self, p: &Json) -> Option<(&'a Document, u32)> {
        let doc = self.ws.doc(uri_of(p)?)?;
        let pos = pos_of(p.get("position")?)?;
        Some((doc, doc.offset(pos)))
    }

    /// Handle one message; the result is every message to send back (the response first).
    pub fn handle(&mut self, msg: &Json) -> Vec<Json> {
        let method = msg.get("method").and_then(Json::as_str).unwrap_or("");
        let id = msg.get("id");
        let params = msg.get("params").cloned().unwrap_or(Json::Null);
        let mut out = Vec::new();
        if method.is_empty() {
            return out; // a response to a request of ours
        }
        match id {
            Some(id) => {
                let r = catch_unwind(AssertUnwindSafe(|| self.request(method, &params)));
                match r {
                    Ok(Ok(v)) => out.push(response(id, v)),
                    Ok(Err((code, m))) => out.push(error(id, code, &m)),
                    Err(_) => out.push(error(id, -32603, "internal error")),
                }
            }
            None => {
                let r = catch_unwind(AssertUnwindSafe(|| self.notify(method, &params)));
                if r.is_err() {
                    out.push(notification(
                        "window/logMessage",
                        obj([
                            ("type", 1u32.into()),
                            (
                                "message",
                                format!("gobo-lsp: internal error in {method}").into(),
                            ),
                        ]),
                    ));
                }
                if self.refresh_hints && method == "gobo/taskView" {
                    for m in ["workspace/inlayHint/refresh", "workspace/codeLens/refresh"] {
                        self.next_id += 1;
                        out.push(obj([
                            ("jsonrpc", "2.0".into()),
                            ("id", (self.next_id as i64).into()),
                            ("method", m.into()),
                        ]));
                    }
                }
            }
        }
        out
    }

    fn notify(&mut self, method: &str, p: &Json) {
        match method {
            "initialized" | "$/setTrace" | "$/cancelRequest" | "textDocument/didSave" => {}
            "exit" => self.exit = Some(if self.shutdown { 0 } else { 1 }),
            "textDocument/didOpen" => {
                if let Some(d) = p.get("textDocument") {
                    let uri = d.get("uri").and_then(Json::as_str).unwrap_or("");
                    let text = d
                        .get("text")
                        .and_then(Json::as_str)
                        .unwrap_or("")
                        .to_string();
                    let version = d.get("version").and_then(Json::as_i64).unwrap_or(0) as i32;
                    let lang = d.get("languageId").and_then(Json::as_str);
                    self.ws.open(uri, lang, text, version);
                    self.pending_diag.insert(uri.to_string());
                    // the other open files of a project see this one
                    self.pending_mates.extend(self.ws.project_mates(uri));
                    if uri.ends_with(".goboi") {
                        self.touch_all();
                    }
                }
            }
            "textDocument/didChange" => {
                let Some(uri) = uri_of(p) else { return };
                let Some(doc) = self.ws.doc(uri) else { return };
                let changes = p
                    .get("contentChanges")
                    .and_then(Json::as_array)
                    .unwrap_or(&[]);
                let text = apply_changes(doc.text.clone(), changes, self.ws.enc);
                let version = p
                    .path("textDocument.version")
                    .and_then(Json::as_i64)
                    .unwrap_or(0) as i32;
                let was_iface = uri.ends_with(".goboi");
                let uri = uri.to_string();
                self.ws.change(&uri, version, text);
                self.pending_mates.extend(self.ws.project_mates(&uri));
                self.pending_diag.insert(uri);
                if was_iface {
                    self.touch_all();
                }
            }
            "textDocument/didClose" => {
                if let Some(uri) = uri_of(p) {
                    let uri = uri.to_string();
                    self.ws.close(&uri);
                    self.pending_diag.remove(&uri);
                    self.pending_mates.extend(self.ws.project_mates(&uri));
                    self.tokens.remove(&uri);
                }
            }
            "workspace/didChangeWatchedFiles" => {
                for c in p.get("changes").and_then(Json::as_array).unwrap_or(&[]) {
                    let uri = c.get("uri").and_then(Json::as_str).unwrap_or("");
                    let deleted = c.get("type").and_then(Json::as_u32) == Some(3);
                    self.ws.file_changed(uri, deleted);
                    if uri.ends_with("assets.schema.ron") {
                        // the project's asset schemas changed: every `use asset` is checked again
                        self.ws.load_asset_schemas();
                    }
                }
                self.touch_all();
            }
            "workspace/didChangeWorkspaceFolders" => {
                for f in p
                    .path("event.added")
                    .and_then(Json::as_array)
                    .unwrap_or(&[])
                {
                    if let Some(path) = f.get("uri").and_then(Json::as_str).and_then(uri_to_path) {
                        self.add_root(&path);
                    }
                }
                self.touch_all();
            }
            "workspace/didChangeConfiguration" => {
                if let Some(s) = p.get("settings") {
                    self.configure(s.get("gobo").unwrap_or(s));
                }
            }
            // the running game's tasks (see docs/guide/editor.md)
            "gobo/taskView" => {
                self.ws.tasks = TaskView::from_json(p);
            }
            // `{name, text}`: register (or with `text: null` remove) an interface in memory
            "gobo/setInterface" => {
                if let Some(n) = p.get("name").and_then(Json::as_str) {
                    match p.get("text").and_then(Json::as_str) {
                        Some(t) => self.ws.set_interface(n, t),
                        None => self.ws.remove_interface(n),
                    }
                    self.touch_all();
                }
            }
            _ => {}
        }
    }

    fn request(&mut self, method: &str, p: &Json) -> Result<Json, (i64, String)> {
        let bad = |m: &str| (-32602, m.to_string());
        match method {
            "initialize" => {
                self.init(p);
                Ok(obj([
                    ("capabilities", self.capabilities()),
                    (
                        "serverInfo",
                        obj([("name", "gobo-lsp".into()), ("version", "0.0.0".into())]),
                    ),
                ]))
            }
            "shutdown" => {
                self.shutdown = true;
                Ok(Json::Null)
            }
            "textDocument/hover" => {
                let (doc, off) = self
                    .doc_and_offset(p)
                    .ok_or_else(|| bad("unknown document"))?;
                let Some(a) = self.ws.analysis(&doc.uri) else {
                    return Ok(Json::Null);
                };
                Ok(nav::hover(doc, &a, off))
            }
            "textDocument/definition" => {
                let (doc, off) = self
                    .doc_and_offset(p)
                    .ok_or_else(|| bad("unknown document"))?;
                let Some(a) = self.ws.analysis(&doc.uri) else {
                    return Ok(Json::Null);
                };
                Ok(nav::definition(&self.ws, doc, &a, off))
            }
            "textDocument/references" => {
                let (doc, off) = self
                    .doc_and_offset(p)
                    .ok_or_else(|| bad("unknown document"))?;
                let Some(a) = self.ws.analysis(&doc.uri) else {
                    return Ok(Json::Arr(vec![]));
                };
                let inc = p
                    .path("context.includeDeclaration")
                    .and_then(Json::as_bool)
                    .unwrap_or(true);
                Ok(nav::references(&self.ws, doc, &a, off, inc))
            }
            "textDocument/documentHighlight" => {
                let (doc, off) = self
                    .doc_and_offset(p)
                    .ok_or_else(|| bad("unknown document"))?;
                let Some(a) = self.ws.analysis(&doc.uri) else {
                    return Ok(Json::Arr(vec![]));
                };
                Ok(nav::highlights(doc, &a, off))
            }
            "textDocument/prepareRename" => {
                let (doc, off) = self
                    .doc_and_offset(p)
                    .ok_or_else(|| bad("unknown document"))?;
                let a = self
                    .ws
                    .analysis(&doc.uri)
                    .ok_or_else(|| bad("not a script"))?;
                nav::prepare_rename(doc, &a, off).map_err(|m| (-32803, m))
            }
            "textDocument/rename" => {
                let (doc, off) = self
                    .doc_and_offset(p)
                    .ok_or_else(|| bad("unknown document"))?;
                let a = self
                    .ws
                    .analysis(&doc.uri)
                    .ok_or_else(|| bad("not a script"))?;
                let name = p.get("newName").and_then(Json::as_str).unwrap_or("");
                nav::rename(&self.ws, doc, &a, off, name).map_err(|m| (-32803, m))
            }
            "textDocument/documentSymbol" => {
                let doc = self
                    .ws
                    .doc(uri_of(p).unwrap_or(""))
                    .ok_or_else(|| bad("unknown document"))?;
                Ok(nav::document_symbols(doc))
            }
            "workspace/symbol" => Ok(nav::workspace_symbols(
                &self.ws,
                p.get("query").and_then(Json::as_str).unwrap_or(""),
            )),
            "textDocument/completion" => {
                let (doc, off) = self
                    .doc_and_offset(p)
                    .ok_or_else(|| bad("unknown document"))?;
                Ok(complete::complete(&self.ws, doc, off))
            }
            "textDocument/signatureHelp" => {
                let (doc, off) = self
                    .doc_and_offset(p)
                    .ok_or_else(|| bad("unknown document"))?;
                let Some(a) = self.ws.analysis(&doc.uri) else {
                    return Ok(Json::Null);
                };
                Ok(hints::signature_help(&self.ws, doc, &a, off))
            }
            "textDocument/inlayHint" => {
                let doc = self
                    .ws
                    .doc(uri_of(p).unwrap_or(""))
                    .ok_or_else(|| bad("unknown document"))?;
                let Some(a) = self.ws.analysis(&doc.uri) else {
                    return Ok(Json::Arr(vec![]));
                };
                let r = p.get("range");
                let start = r
                    .and_then(|r| r.get("start"))
                    .and_then(pos_of)
                    .map_or(0, |q| doc.offset(q));
                let end = r
                    .and_then(|r| r.get("end"))
                    .and_then(pos_of)
                    .map_or(u32::MAX, |q| doc.offset(q));
                Ok(hints::inlay_hints(
                    &self.ws,
                    doc,
                    &a,
                    gobo_syntax::Span::new(start, end),
                ))
            }
            "textDocument/codeLens" => {
                let doc = self
                    .ws
                    .doc(uri_of(p).unwrap_or(""))
                    .ok_or_else(|| bad("unknown document"))?;
                let Some(a) = self.ws.analysis(&doc.uri) else {
                    return Ok(Json::Arr(vec![]));
                };
                Ok(hints::code_lenses(&self.ws, doc, &a))
            }
            "textDocument/codeAction" => {
                let doc = self
                    .ws
                    .doc(uri_of(p).unwrap_or(""))
                    .ok_or_else(|| bad("unknown document"))?;
                let r = p.get("range");
                let a = r
                    .and_then(|r| r.get("start"))
                    .and_then(pos_of)
                    .map_or(0, |q| doc.offset(q));
                let b = r
                    .and_then(|r| r.get("end"))
                    .and_then(pos_of)
                    .map_or(a, |q| doc.offset(q));
                Ok(Json::Arr(diag::code_actions(
                    &self.ws,
                    doc,
                    gobo_syntax::Span::new(a, b),
                )))
            }
            "textDocument/formatting" => {
                let doc = self
                    .ws
                    .doc(uri_of(p).unwrap_or(""))
                    .ok_or_else(|| bad("unknown document"))?;
                Ok(diag::formatting(doc))
            }
            "textDocument/semanticTokens/full" => {
                let uri = uri_of(p).unwrap_or("").to_string();
                let doc = self.ws.doc(&uri).ok_or_else(|| bad("unknown document"))?;
                let Some(a) = self.ws.analysis(&uri) else {
                    return Ok(Json::Null);
                };
                let data = tokens::encode(doc, &a);
                self.next_id += 1;
                let rid = format!("t{}", self.next_id);
                let j = obj([
                    ("resultId", rid.clone().into()),
                    (
                        "data",
                        Json::Arr(data.iter().map(|v| Json::from(*v)).collect()),
                    ),
                ]);
                self.tokens.insert(uri, (rid, data));
                Ok(j)
            }
            "textDocument/semanticTokens/full/delta" => {
                let uri = uri_of(p).unwrap_or("").to_string();
                let doc = self.ws.doc(&uri).ok_or_else(|| bad("unknown document"))?;
                let Some(a) = self.ws.analysis(&uri) else {
                    return Ok(Json::Null);
                };
                let data = tokens::encode(doc, &a);
                self.next_id += 1;
                let rid = format!("t{}", self.next_id);
                let prev = p
                    .get("previousResultId")
                    .and_then(Json::as_str)
                    .unwrap_or("");
                let j = match self.tokens.get(&uri) {
                    Some((old_id, old)) if old_id == prev => tokens::delta(old, &data, &rid),
                    _ => obj([
                        ("resultId", rid.clone().into()),
                        (
                            "data",
                            Json::Arr(data.iter().map(|v| Json::from(*v)).collect()),
                        ),
                    ]),
                };
                self.tokens.insert(uri, (rid, data));
                Ok(j)
            }
            // custom: the static coroutine data of a document (docs/guide/editor.md)
            "gobo/coroutines" => {
                let doc = self
                    .ws
                    .doc(uri_of(p).unwrap_or(""))
                    .ok_or_else(|| bad("unknown document"))?;
                Ok(diag::coroutines(&self.ws, doc))
            }
            // custom: what the last task view contained, and the cost of the last analysis
            "gobo/stats" => Ok(obj([
                ("analyses", (self.stats.analyses as i64).into()),
                (
                    "lastAnalysisMicros",
                    (self.stats.last_analysis_us as i64).into(),
                ),
                ("lastReparseBytes", self.stats.last_reparse_bytes.into()),
                (
                    "lastReparseIncremental",
                    self.stats.last_reparse_incremental.into(),
                ),
                ("tasks", self.ws.tasks.to_json()),
            ])),
            _ => Err((-32601, format!("method not found: {method}"))),
        }
    }
}

// ---- stdio ----------------------------------------------------------------------------------

/// Read one `Content-Length` framed message.
pub fn read_message(r: &mut impl BufRead) -> std::io::Result<Option<Json>> {
    let mut len = None;
    loop {
        let mut line = String::new();
        if r.read_line(&mut line)? == 0 {
            return Ok(None);
        }
        let l = line.trim_end();
        if l.is_empty() {
            break;
        }
        if let Some(v) = l.strip_prefix("Content-Length:") {
            len = v.trim().parse::<usize>().ok();
        }
    }
    let Some(len) = len else { return Ok(None) };
    let mut buf = vec![0u8; len];
    r.read_exact(&mut buf)?;
    Ok(Json::parse(&String::from_utf8_lossy(&buf)).ok())
}

pub fn write_message(w: &mut impl Write, j: &Json) -> std::io::Result<()> {
    let body = j.to_string();
    write!(w, "Content-Length: {}\r\n\r\n{body}", body.len())?;
    w.flush()
}

/// The `gobo-lsp` main loop: a reader thread feeds messages in; every message that is already
/// waiting is applied before the (single) analysis, so typing fast costs one check, not one per
/// keystroke.
pub fn run_stdio() -> i32 {
    let (tx, rx) = std::sync::mpsc::channel::<Json>();
    std::thread::spawn(move || {
        let stdin = std::io::stdin();
        let mut r = std::io::BufReader::new(stdin.lock());
        while let Ok(Some(m)) = read_message(&mut r) {
            if tx.send(m).is_err() {
                break;
            }
        }
    });
    let stdout = std::io::stdout();
    let mut w = stdout.lock();
    let mut server = Server::new();
    loop {
        // the other open files of a project are checked once the editor has been quiet a moment
        let first = if server.has_deferred() {
            match rx.recv_timeout(std::time::Duration::from_millis(120)) {
                Ok(m) => m,
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                    for o in server.flush_deferred() {
                        if write_message(&mut w, &o).is_err() {
                            return 1;
                        }
                    }
                    continue;
                }
                Err(_) => break,
            }
        } else {
            match rx.recv() {
                Ok(m) => m,
                Err(_) => break,
            }
        };
        let mut batch = vec![first];
        while let Ok(m) = rx.try_recv() {
            batch.push(m);
        }
        for m in &batch {
            for o in server.handle(m) {
                if write_message(&mut w, &o).is_err() {
                    return 1;
                }
            }
            // a request must see the changes before it
            if m.get("id").is_some() {
                for o in server.flush() {
                    let _ = write_message(&mut w, &o);
                }
            }
            if let Some(code) = server.exit {
                return code;
            }
        }
        for o in server.flush() {
            if write_message(&mut w, &o).is_err() {
                return 1;
            }
        }
    }
    let _ = path_to_uri;
    let _ = std::io::stdin().read(&mut []);
    0
}
