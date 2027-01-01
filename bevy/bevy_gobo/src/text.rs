//! `Str`: a host string carried in one VM slot.
//!
//! A reflected component's `String` field (`register_gobo_reflected`) cannot live in the flat run
//! of slots a component is, because a Gobo `string` is a heap object. It crosses instead as a
//! `Str { id: int }`: the id of the string in a process-wide intern table. The id is a stable
//! hash of the text (never 0; 0 is the empty string), so two `Str`s have the same `id` exactly when their
//! texts are, and `str::of("walk")` is the same word in every run.
//!
//! ```gobo
//! use str
//! for f in query<mut Flipbook>() {
//!     if str::get(f.clip) == "idle" { f.clip = str::of("walk") }
//! }
//! ```
//!
//! Interned texts are never forgotten: fine for names (clips, sheets, tags), not for text that
//! changes every frame.
use gobo::Value;
use std::collections::HashMap;
use std::sync::RwLock;

static TABLE: RwLock<Option<HashMap<u64, String>>> = RwLock::new(None);

/// The `.goboi` declaration of `Str` (in scope without a `use`).
pub(crate) const GOBOI: &str = "/// A host string in one slot: `str::of(\"..\")` makes one, `str::get(s)` reads it.\nstruct Str {\n    id: int,\n}\n";

/// The id of `s` (0 for the empty string), remembered so that [`resolve`] gives it back.
pub fn intern(s: &str) -> u64 {
    if s.is_empty() {
        return 0;
    }
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    for b in s.bytes() {
        h = (h ^ b as u64).wrapping_mul(0x100_0000_01b3);
    }
    // keep it a non-negative, non-zero Gobo `int`
    let id = (h >> 1) | 1;
    if let Ok(g) = TABLE.read()
        && g.as_ref().is_some_and(|m| m.contains_key(&id))
    {
        return id;
    }
    if let Ok(mut g) = TABLE.write() {
        g.get_or_insert_with(HashMap::new)
            .insert(id, s.to_string());
    }
    id
}

/// The text of an id ([`intern`]); the empty string for 0 or an id never interned.
pub fn resolve(id: u64) -> String {
    if id == 0 {
        return String::new();
    }
    TABLE
        .read()
        .ok()
        .and_then(|g| g.as_ref()?.get(&id).cloned())
        .unwrap_or_default()
}

fn id_of(v: &Value) -> u64 {
    match v {
        Value::Struct(fs) => fs
            .iter()
            .find(|(n, _)| n == "id")
            .and_then(|(_, v)| v.as_i64())
            .unwrap_or(0) as u64,
        other => other.as_i64().unwrap_or(0) as u64,
    }
}

pub struct StrApi;
#[gobo::module(name = "str", ctx = crate::host::HostCtx)]
impl StrApi {
    /// The `Str` of a string (what a reflected component's `String` field holds).
    #[gobo(values, sig = "(s: string) -> Str")]
    pub fn of(_ctx: &mut crate::host::HostCtx, s: Value) -> Value {
        let id = intern(s.as_str().unwrap_or(""));
        Value::Struct(vec![("id".to_string(), Value::Int(id as i64))])
    }
    /// The string a `Str` holds.
    #[gobo(values, sig = "(s: Str) -> string")]
    pub fn get(_ctx: &mut crate::host::HostCtx, s: Value) -> Value {
        Value::Str(resolve(id_of(&s)))
    }
}

