//! `use asset "path" as name` (proposal §7.1): the schema of a project asset as types of the
//! script, checked when the script loads.
//!
//! The core knows nothing about Prism. A **host-supplied** [`AssetSchemaProvider`] answers one
//! question: *what is the schema of the asset at this path?* From the answer [`expand`] writes
//! ordinary struct declarations and the checker does the rest:
//!
//! | schema part | becomes |
//! |---|---|
//! | `instance` (the material's per-instance fields) | `struct name::Instance { glow: float, tint: Color }` |
//! | `params` (the VFX's or material's named parameters) | `struct name::Params { .. }` |
//! | each `events` entry | `struct name::Hit { .. }` (a typed GPU event) |
//!
//! A typo in a field is the checker's `E0122`/`E0124` with a *did you mean*; a missing asset is
//! `E0241` on the path; a type the asset does not provide is `E0122` with the list of what it does.
//! The dependency (path, alias, a fingerprint of the schema) is recorded in the compiled
//! [`crate::bytecode::Program`], so a host that sees the asset change can ask [`stale`] which
//! scripts to reload.
//!
//! Three providers ship here: [`TestAssets`] (in memory, for tests), [`RonAssets`] (reads a small
//! schema description in RON) and [`NoAssets`]. The real one, backed by Prism's asset database,
//! belongs to `prism_gobo` (see `docs/language-l4b.md` §1 for the contract).
use std::collections::HashMap;
use std::sync::RwLock;

/// The paths the VM has turned into `Asset<Kind>` words. An asset value is one word (a hash of the
/// path, never 0), so a host function that receives one asks here which path it was: `Asset<Audio>`
/// from `asset::audio("sfx/shoot.wav")`, or the string a scene wrote into an `export x: Asset<Prefab>`.
static PATHS: RwLock<Option<HashMap<u64, String>>> = RwLock::new(None);

/// The stable non-zero word of an asset path, remembered so that [`path_of`] can give the path back.
pub fn asset_id(path: &str) -> u64 {
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    for b in path.bytes() {
        h = (h ^ b as u64).wrapping_mul(0x100_0000_01b3);
    }
    let id = h | 1;
    if let Ok(g) = PATHS.read()
        && g.as_ref().is_some_and(|m| m.contains_key(&id))
    {
        return id;
    }
    if let Ok(mut g) = PATHS.write() {
        g.get_or_insert_with(HashMap::new)
            .insert(id, path.to_string());
    }
    id
}

/// The path an asset word came from (`None` for 0, the empty `Asset<Kind>?`, or a word the VM never saw).
pub fn path_of(id: u64) -> Option<String> {
    PATHS.read().ok()?.as_ref()?.get(&id).cloned()
}

use gobo_syntax::ast::{Item, Module};
use gobo_syntax::{Diagnostic, Span};
use std::collections::BTreeMap;
use std::sync::Arc;

/// One field of a generated struct: its name and its type **as Gobo writes it** (`float`,
/// `Color`, `Vec3`, `[float]`, `Entity`, a user enum).
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct AssetField {
    pub name: String,
    pub ty: String,
    /// A Gobo expression (`0.0`, `#a78bfa`, `Vec3(0.0, 1.0, 0.0)`): with it the field may be left
    /// out of a struct literal.
    pub default: Option<String>,
    pub doc: String,
}

impl AssetField {
    pub fn new(name: &str, ty: &str) -> AssetField {
        AssetField {
            name: name.into(),
            ty: ty.into(),
            ..AssetField::default()
        }
    }
    pub fn with_default(mut self, d: &str) -> AssetField {
        self.default = Some(d.into());
        self
    }
}

/// A typed event the asset produces (`beam_hit::Hit`).
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct AssetEvent {
    pub name: String,
    pub fields: Vec<AssetField>,
}

/// What an asset offers a script.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct AssetSchema {
    /// `material`, `vfx`, `scene`, ... (shown by the editor; the checker does not read it).
    pub kind: String,
    /// The per-instance fields (`name::Instance`); `None`: the asset has none.
    pub instance: Option<Vec<AssetField>>,
    /// The named parameters (`name::Params`).
    pub params: Option<Vec<AssetField>>,
    pub events: Vec<AssetEvent>,
}

impl AssetSchema {
    /// A stable number for the schema (FNV-1a over its contents): equal schemas, equal numbers.
    pub fn fingerprint(&self) -> u64 {
        fn mix(h: &mut u64, s: &str) {
            for b in s.bytes().chain([0xff]) {
                *h ^= b as u64;
                *h = h.wrapping_mul(0x100_0000_01b3);
            }
        }
        let mut h = 0xcbf2_9ce4_8422_2325u64;
        let fields = |h: &mut u64, tag: &str, fs: &[AssetField]| {
            mix(h, tag);
            for f in fs {
                mix(h, &f.name);
                mix(h, &f.ty);
                mix(h, f.default.as_deref().unwrap_or("\u{1}"));
            }
        };
        mix(&mut h, &self.kind);
        if let Some(i) = &self.instance {
            fields(&mut h, "instance", i);
        }
        if let Some(p) = &self.params {
            fields(&mut h, "params", p);
        }
        for e in &self.events {
            fields(&mut h, &e.name, &e.fields);
        }
        h
    }

    /// The names of the types `use asset .. as alias` makes: `Instance`, `Params`, the events.
    pub fn type_names(&self) -> Vec<String> {
        let mut v = Vec::new();
        if self.instance.is_some() {
            v.push("Instance".to_string());
        }
        if self.params.is_some() {
            v.push("Params".to_string());
        }
        v.extend(self.events.iter().map(|e| e.name.clone()));
        v
    }

    /// The fields of one of the types (`Instance`, `Params` or an event's name).
    pub fn fields_of(&self, ty: &str) -> Option<&[AssetField]> {
        match ty {
            "Instance" => self.instance.as_deref(),
            "Params" => self.params.as_deref(),
            _ => self
                .events
                .iter()
                .find(|e| e.name == ty)
                .map(|e| e.fields.as_slice()),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AssetError {
    /// There is no asset at the path.
    NotFound,
    /// The asset exists but its schema cannot be read (the message says why).
    Invalid(String),
}

/// The host's side of `use asset`. Implement it over a project's asset database; the core never
/// looks at files.
pub trait AssetSchemaProvider: Send + Sync {
    /// The schema of the asset at `path` (forward slashes, relative to the project).
    fn schema(&self, path: &str) -> Result<AssetSchema, AssetError>;
    /// Asset paths that start with `prefix`: offered by completion and by the *did you mean* of a
    /// missing asset. The default offers none.
    fn paths(&self, _prefix: &str) -> Vec<String> {
        Vec::new()
    }
}

/// A provider with no assets: every `use asset` is `E0241`.
pub struct NoAssets;
impl AssetSchemaProvider for NoAssets {
    fn schema(&self, _: &str) -> Result<AssetSchema, AssetError> {
        Err(AssetError::NotFound)
    }
}

/// An in-memory provider for tests and tools.
#[derive(Clone, Default)]
pub struct TestAssets {
    pub assets: BTreeMap<String, AssetSchema>,
}

impl TestAssets {
    pub fn new() -> TestAssets {
        TestAssets::default()
    }
    pub fn with(mut self, path: &str, schema: AssetSchema) -> TestAssets {
        self.assets.insert(path.to_string(), schema);
        self
    }
    /// A small project: a crystal material with `glow` and `tint` per instance, a dissolve
    /// material, a beam VFX with `intensity` and `tint` parameters and a typed `Hit` event.
    pub fn demo() -> TestAssets {
        TestAssets::new()
            .with(
                "materials/crystal.mat.ron",
                AssetSchema {
                    kind: "material".into(),
                    instance: Some(vec![
                        AssetField::new("glow", "float").with_default("0.0"),
                        AssetField::new("tint", "Color"),
                    ]),
                    params: Some(vec![
                        AssetField::new("roughness", "float").with_default("0.5"),
                    ]),
                    events: vec![],
                },
            )
            .with(
                "materials/dissolve.mat.ron",
                AssetSchema {
                    kind: "material".into(),
                    instance: Some(vec![
                        AssetField::new("threshold", "float").with_default("0.0"),
                    ]),
                    ..AssetSchema::default()
                },
            )
            .with(
                "vfx/beam_hit.vfx.ron",
                AssetSchema {
                    kind: "vfx".into(),
                    instance: None,
                    params: Some(vec![
                        AssetField::new("tint", "Color"),
                        AssetField::new("intensity", "float").with_default("1.0"),
                    ]),
                    events: vec![AssetEvent {
                        name: "Hit".into(),
                        fields: vec![
                            AssetField::new("energy", "float"),
                            AssetField::new("at", "Vec3"),
                        ],
                    }],
                },
            )
    }
}

impl AssetSchemaProvider for TestAssets {
    fn schema(&self, path: &str) -> Result<AssetSchema, AssetError> {
        self.assets.get(path).cloned().ok_or(AssetError::NotFound)
    }
    fn paths(&self, prefix: &str) -> Vec<String> {
        self.assets
            .keys()
            .filter(|k| k.starts_with(prefix))
            .cloned()
            .collect()
    }
}

impl<T: AssetSchemaProvider + ?Sized> AssetSchemaProvider for Arc<T> {
    fn schema(&self, path: &str) -> Result<AssetSchema, AssetError> {
        (**self).schema(path)
    }
    fn paths(&self, prefix: &str) -> Vec<String> {
        (**self).paths(prefix)
    }
}

// ---- the RON schema provider ---------------------------------------------------------------

/// The shape of a schema description, as Gobo declarations: the RON file is read with the same
/// typed reader that reads scenes.
const DESCRIPTION_TYPES: &str = r#"
use editor::@data
@data struct FieldDesc { export name: string, export ty: string, export default: string = "", export doc: string = "" }
@data struct AssetDesc {
    export kind: string = "",
    export instance: [FieldDesc] = [],
    export params: [FieldDesc] = [],
    export events: Map<string, [FieldDesc]> = {},
}
@data struct AssetsFile { export assets: Map<string, AssetDesc> = {} }
"#;

/// Reads a small RON description of the project's assets (the shape a Prism build can write next
/// to its asset catalogue):
///
/// ```ron
/// (assets: {
///     "materials/crystal.mat.ron": (
///         kind: "material",
///         instance: [(name: "glow", ty: "float", default: "0.0"), (name: "tint", ty: "Color")],
///     ),
///     "vfx/beam_hit.vfx.ron": (
///         kind: "vfx",
///         params: [(name: "intensity", ty: "float", default: "1.0")],
///         events: { "Hit": [(name: "energy", ty: "float")] },
///     ),
/// })
/// ```
///
/// `instance` and `params` are present when the list is not empty.
#[derive(Clone, Default)]
pub struct RonAssets {
    assets: BTreeMap<String, AssetSchema>,
}

impl RonAssets {
    pub fn from_text(text: &str) -> Result<RonAssets, String> {
        use crate::schema::Value;
        let table = crate::schema::type_table("assetdesc", DESCRIPTION_TYPES, &[])
            .map_err(|d| format!("internal: the description types do not compile: {d:?}"))?;
        let v = table
            .read_instance("AssetsFile", text)
            .map_err(|e| format!("asset schema file: {e}"))?;
        let mut assets = BTreeMap::new();
        let Some(Value::Map(kv)) = v.field("assets").cloned() else {
            return Err("asset schema file: `assets` is not a map".into());
        };
        let fields = |v: Option<&Value>| -> Vec<AssetField> {
            let Some(Value::List(xs)) = v else {
                return Vec::new();
            };
            xs.iter()
                .map(|f| {
                    let s = |n: &str| {
                        f.field(n)
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string()
                    };
                    AssetField {
                        name: s("name"),
                        ty: s("ty"),
                        default: Some(s("default")).filter(|d| !d.is_empty()),
                        doc: s("doc"),
                    }
                })
                .collect()
        };
        for (k, desc) in kv {
            let Some(path) = k.as_str().map(String::from) else {
                continue;
            };
            let inst = fields(desc.field("instance"));
            let params = fields(desc.field("params"));
            let mut events = Vec::new();
            if let Some(Value::Map(es)) = desc.field("events") {
                for (name, fs) in es {
                    events.push(AssetEvent {
                        name: name.as_str().unwrap_or("").into(),
                        fields: fields(Some(fs)),
                    });
                }
            }
            assets.insert(
                path,
                AssetSchema {
                    kind: desc
                        .field("kind")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .into(),
                    instance: (!inst.is_empty()).then_some(inst),
                    params: (!params.is_empty()).then_some(params),
                    events,
                },
            );
        }
        Ok(RonAssets { assets })
    }
    /// Read the description from a file.
    pub fn from_file(path: &std::path::Path) -> Result<RonAssets, String> {
        let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
        RonAssets::from_text(&text)
    }
    pub fn len(&self) -> usize {
        self.assets.len()
    }
    pub fn is_empty(&self) -> bool {
        self.assets.is_empty()
    }
}

impl AssetSchemaProvider for RonAssets {
    fn schema(&self, path: &str) -> Result<AssetSchema, AssetError> {
        self.assets.get(path).cloned().ok_or(AssetError::NotFound)
    }
    fn paths(&self, prefix: &str) -> Vec<String> {
        self.assets
            .keys()
            .filter(|k| k.starts_with(prefix))
            .cloned()
            .collect()
    }
}

// ---- dependencies ---------------------------------------------------------------------------

/// What a compiled script recorded about one `use asset`: the asset browser's *Used by* and the
/// reload trigger.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AssetDep {
    pub path: String,
    pub alias: String,
    /// [`AssetSchema::fingerprint`] when the script was compiled.
    pub fingerprint: u64,
    /// The types it provided (`Instance`, `Params`, `Hit`).
    pub provides: Vec<String>,
}

/// The dependencies whose asset changed (or vanished) since they were recorded: the script
/// needs a reload.
pub fn stale<'a>(deps: &'a [AssetDep], provider: &dyn AssetSchemaProvider) -> Vec<&'a AssetDep> {
    deps.iter()
        .filter(|d| match provider.schema(&d.path) {
            Ok(s) => s.fingerprint() != d.fingerprint,
            Err(_) => true,
        })
        .collect()
}

// ---- expansion ------------------------------------------------------------------------------

/// The result of expanding the `use asset` items of a module.
#[derive(Default)]
pub struct Expansion {
    pub deps: Vec<AssetDep>,
    pub diags: Vec<Diagnostic>,
    /// The generated text lives at offsets from here on (past the end of the user's source);
    /// diagnostics there are moved onto the `use asset` that caused them.
    user_len: u32,
    /// `(generated range, the use declaration's path span, asset path)`.
    regions: Vec<(Span, Span, String)>,
    /// `(alias, asset path, types provided)`.
    aliases: Vec<(String, String, Vec<String>)>,
}

impl Expansion {
    /// Where the generated text of the `use asset`s ends (other generated text goes past it).
    pub fn generated_end(&self) -> u32 {
        self.regions.last().map_or(self.user_len, |(r, ..)| r.end)
    }
}

fn field_text(f: &AssetField) -> String {
    match &f.default {
        Some(d) => format!("{}: {} = {}", f.name, f.ty, d),
        None => format!("{}: {}", f.name, f.ty),
    }
}

fn struct_text(name: &str, fields: &[AssetField]) -> String {
    let body: Vec<String> = fields.iter().map(field_text).collect();
    format!("struct {name} {{ {} }}\n", body.join(", "))
}

/// Replace every `use asset "path" as name` of `module` by the structs of the asset's schema.
/// `user_len` is the length of the user's source text (generated declarations are placed past
/// it so that a diagnostic inside one can be told apart and moved to the `use asset`).
pub fn expand(
    module: &mut Module,
    user_len: u32,
    provider: Option<&dyn AssetSchemaProvider>,
) -> Expansion {
    let mut ex = Expansion {
        user_len,
        ..Expansion::default()
    };
    if !module.items.iter().any(|i| matches!(i, Item::UseAsset(_))) {
        return ex;
    }
    let mut offset = user_len.saturating_add(1);
    let mut items = Vec::with_capacity(module.items.len());
    for item in std::mem::take(&mut module.items) {
        let Item::UseAsset(u) = item else {
            items.push(item);
            continue;
        };
        if ex.aliases.iter().any(|(a, ..)| *a == u.alias.name) {
            ex.diags.push(Diagnostic::error(
                "E0242",
                format!(
                    "the name `{}` is already used by another `use asset`",
                    u.alias.name
                ),
                u.alias.span,
            ));
            continue;
        }
        let Some(provider) = provider else {
            ex.diags.push(
                Diagnostic::error(
                    "E0241",
                    format!(
                        "cannot resolve asset \"{}\": this host has no asset provider",
                        u.path
                    ),
                    u.path_span,
                )
                .with_help("the host supplies asset schemas (`AssetSchemaProvider`); the language server reads them from `assets.schema.ron` in the project"),
            );
            continue;
        };
        let schema = match provider.schema(&u.path) {
            Ok(s) => s,
            Err(AssetError::NotFound) => {
                let dir = u.path.rsplit_once('/').map_or("", |(d, _)| d);
                let near = provider.paths(dir);
                let mut d = Diagnostic::error(
                    "E0241",
                    format!("asset \"{}\" does not exist", u.path),
                    u.path_span,
                );
                let dist = |p: &String| crate::check::edit_distance(p, &u.path);
                if let Some(best) = near.iter().min_by_key(|p| dist(p))
                    && dist(best) <= (u.path.len() / 3).max(2)
                {
                    d = d.with_help(format!("a similar asset exists: \"{best}\""));
                } else if !near.is_empty() {
                    d = d.with_help(format!(
                        "assets next to it: {}",
                        near.iter()
                            .take(5)
                            .map(|p| format!("\"{p}\""))
                            .collect::<Vec<_>>()
                            .join(", ")
                    ));
                }
                ex.diags.push(d);
                continue;
            }
            Err(AssetError::Invalid(why)) => {
                ex.diags.push(Diagnostic::error(
                    "E0243",
                    format!("the schema of asset \"{}\" cannot be read: {why}", u.path),
                    u.path_span,
                ));
                continue;
            }
        };
        let mut text = String::new();
        let mut parts: Vec<(String, &[AssetField])> = Vec::new();
        if let Some(i) = &schema.instance {
            parts.push(("Instance".into(), i));
        }
        if let Some(p) = &schema.params {
            parts.push(("Params".into(), p));
        }
        for e in &schema.events {
            parts.push((e.name.clone(), &e.fields));
        }
        for (name, fields) in &parts {
            text.push_str(&struct_text(name, fields));
        }
        // padded, so every span of the generated items is past the user's text
        let padded = format!("{}{}", " ".repeat(offset as usize), text);
        let parsed = gobo_syntax::parse_module(&padded);
        if let Some(d) = parsed
            .diagnostics
            .iter()
            .find(|d| d.severity == gobo_syntax::Severity::Error)
        {
            ex.diags.push(Diagnostic::error(
                "E0243",
                format!(
                    "the schema of asset \"{}\" is not valid Gobo: {}",
                    u.path, d.message
                ),
                u.path_span,
            ));
            continue;
        }
        let end = offset + text.len() as u32;
        ex.regions
            .push((Span::new(offset, end + 1), u.path_span, u.path.clone()));
        offset = end + 1;
        let mut provides = Vec::new();
        for it in parsed.module.items {
            if let Item::Struct(mut s) = it {
                provides.push(s.name.name.clone());
                s.name.name = format!("{}::{}", u.alias.name, s.name.name);
                s.doc = format!("From the asset \"{}\".", u.path);
                items.push(Item::Struct(s));
            }
        }
        ex.aliases
            .push((u.alias.name.clone(), u.path.clone(), provides.clone()));
        ex.deps.push(AssetDep {
            path: u.path.clone(),
            alias: u.alias.name.clone(),
            fingerprint: schema.fingerprint(),
            provides,
        });
    }
    module.items = items;
    ex
}

impl Expansion {
    /// Make the checker's diagnostics speak about assets: a diagnostic inside generated text moves
    /// onto its `use asset` (the message names the asset), and *cannot find type `a::X`* for an
    /// alias lists what the asset provides.
    pub fn adjust(&self, diags: &mut [Diagnostic]) {
        if self.aliases.is_empty() && self.regions.is_empty() {
            return;
        }
        let region_of = |at: u32| {
            self.regions
                .iter()
                .find(|(r, ..)| at >= r.start && at < r.end)
        };
        for d in diags.iter_mut() {
            if d.span.start >= self.user_len
                && let Some((_, at, path)) = region_of(d.span.start)
            {
                d.message = format!("in the schema of asset \"{path}\": {}", d.message);
                d.span = *at;
                d.fixes.clear();
            }
            for l in &mut d.labels {
                if l.span.start >= self.user_len
                    && let Some((_, at, _)) = region_of(l.span.start)
                {
                    l.span = *at;
                }
            }
            let missing = (d.code == "E0122")
                .then(|| {
                    d.message
                        .strip_prefix("cannot find type `")
                        .and_then(|m| m.split('`').next())
                        .and_then(|n| n.split_once("::"))
                        .map(|(a, t)| (a.to_string(), t.to_string()))
                })
                .flatten();
            if let Some((alias, ty)) = missing
                && let Some((_, path, provides)) = self.aliases.iter().find(|(a, ..)| *a == alias)
            {
                let (alias, ty) = (alias.as_str(), ty.as_str());
                let list = if provides.is_empty() {
                    "nothing".to_string()
                } else {
                    provides
                        .iter()
                        .map(|p| format!("`{alias}::{p}`"))
                        .collect::<Vec<_>>()
                        .join(", ")
                };
                d.message = format!("the asset \"{path}\" has no `{ty}`");
                d.help = Some(format!("`use asset \"{path}\" as {alias}` provides {list}"));
                if let Some(best) = provides
                    .iter()
                    .min_by_key(|p| crate::check::edit_distance(p, ty))
                    && crate::check::edit_distance(best, ty) <= 2
                {
                    d.help = Some(format!(
                        "did you mean `{alias}::{best}`? the asset provides {list}"
                    ));
                }
                d.fixes.clear();
            }
        }
    }
}
