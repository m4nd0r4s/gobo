//! 32-bit instructions: `op:8 a:8 b:8 c:8` or `op:8 a:8 bx:16`.
//!
//! Registers are `u8` indices into the current frame. Prim registers address the primitive
//! stack, rc registers the rc stack (only the `List*` and `Rc*` instructions take rc registers).
//! Jump offsets count instructions from the **next** instruction.
use crate::ty::{HostSig, StructInfo, Ty, TyTable};

macro_rules! ops {
    ($($name:ident),* $(,)?) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        #[repr(u8)]
        pub enum Op { $($name),* }
        impl Op {
            pub const COUNT: usize = [$(Op::$name),*].len();
            pub const ALL: [Op; Op::COUNT] = [$(Op::$name),*];
            pub fn from_u8(b: u8) -> Option<Op> { Op::ALL.get(b as usize).copied() }
            pub fn name(self) -> &'static str { match self { $(Op::$name => stringify!($name)),* } }
        }
    };
}

ops! {
    Nop,
    // loads and moves
    LoadI, LoadK, Move, Move2, MoveN,
    // int arithmetic (checked: overflow and division by zero trap)
    AddI, SubI, MulI, DivI, RemI, NegI, AddImm,
    // float arithmetic
    AddF, SubF, MulF, DivF, NegF, SqrtF, AbsF, MinF, MaxF,
    I2F, F2I,
    // comparisons into a bool register
    EqI, NeI, LtI, LeI, EqF, NeF, LtF, LeF, Not,
    // jumps
    Jmp, JmpT, JmpF,
    // fused compare-and-jump (c = signed 8-bit offset)
    JltI, JleI, JeqI, JneI,
    JltF, JleF, JnltF, JnleF, JeqF, JneF,
    // fused compare-with-immediate-and-jump (b = i8 immediate, c = signed 8-bit offset)
    JltImm, JleImm, JgtImm, JgeImm, JeqImm, JneImm,
    // calls
    Call, CallHost, CallClosure, Ret, RetRc, Unreachable, Panic,
    // Vec3 (two slots: x | y << 32, then z, all f32)
    V3New, V3Add, V3Sub, V3MulS, V3DivS, V3Neg, V3Dot, V3Len, V3Get, V3Set,
    // lists (rc registers). `P`: elements are prim words, `R`: elements are object pointers
    ListNewP, ListNewR, ListPushP, ListPushR, ListGetP, ListGetR, ListSetP, ListSetR, ListLen, ListTrunc,
    // move an element out of / back into a uniquely owned list (copy-on-write paths)
    ListTake, ListPutR,
    // refcounts and registers
    RcCopy, RcClear, RcMove, RcArg, RcRet, RcUnique,
    // heap structs: allocate, initialize, read, write (copy-on-write), take and put back
    ObjNew, ObjInitR, ObjInitP, ObjGetR, ObjGetP, ObjSetR, ObjSetP, ObjTake, ObjPut,
    // strings
    StrK, StrCat, StrEq, StrLen, StrFromI, StrFromF, StrFromB,
    // the string library (L4h): find, slice, byte, map (trim/upper/lower), parse, fixed-decimals text,
    // padding to a width, int in another radix
    StrFind, StrSlice, StrByte, StrMap, StrParse, StrFixed, StrPad, StrRadix,
    // options of rc values: null is `none`
    IsNull, UnwrapR, AssertSome,
    // maps and sets (`P`/`R`: a word or an object pointer, key first then value)
    MapNew, MapSetPP, MapSetPR, MapSetRP, MapSetRR, SetAddP, SetAddR,
    MapGetPP, MapGetPR, MapGetRP, MapGetRR, MapHasP, MapHasR, MapRemoveP, MapRemoveR,
    MapLen, MapKeys, MapValues,
    // conditional jumps on an rc register (a = rc register, sbx = offset)
    JmpNull, JmpNotNull,
    // coroutines: `Suspend a b c` suspends the task (`c` is the kind, `b` the prim register
    // holding the seconds or the frames, `a` the register that receives the frame's `dt` when
    // the task resumes); `Spawn a` moves the closure in rc register `a` into the list of child
    // tasks the next join starts
    Suspend, Spawn,
    // logging: `LogGate a sbx` jumps `sbx` when level `a` is below the VM's minimum; `Log a b` hands
    // the string in rc register `a` to the sink as kind `b` (a level, or `log::KIND_PRINT`)
    LogGate, Log,
    // std (L4e): `MathF a b c` (c: function of `stdlib::UNARY`), `PowF`, `Atan2F`; `RandF a`, `RandI a b c` (lo..=hi), `RandSeed a`
    MathF, PowF, Atan2F, RandF, RandI, RandSeed,
}

/// What a `Suspend` waits for (its `c` operand).
pub mod susp {
    /// `b` holds seconds (a float).
    pub const TIME: u8 = 0;
    /// `b` holds a number of frames (an int).
    pub const FRAMES: u8 = 1;
    /// The next frame.
    pub const YIELD: u8 = 2;
    /// Start the spawned children and wait for the first one to finish.
    pub const JOIN_RACE: u8 = 3;
    /// Start the spawned children and wait for all of them.
    pub const JOIN_ALL: u8 = 4;
}

#[inline(always)]
pub const fn abc(op: Op, a: u8, b: u8, c: u8) -> u32 {
    op as u32 | (a as u32) << 8 | (b as u32) << 16 | (c as u32) << 24
}
#[inline(always)]
pub const fn abx(op: Op, a: u8, bx: u16) -> u32 {
    op as u32 | (a as u32) << 8 | (bx as u32) << 16
}
#[inline(always)]
pub const fn op_of(i: u32) -> u8 {
    i as u8
}
#[inline(always)]
pub const fn a_of(i: u32) -> usize {
    ((i >> 8) & 0xff) as usize
}
#[inline(always)]
pub const fn b_of(i: u32) -> usize {
    ((i >> 16) & 0xff) as usize
}
#[inline(always)]
pub const fn c_of(i: u32) -> usize {
    (i >> 24) as usize
}
#[inline(always)]
pub const fn bx_of(i: u32) -> usize {
    (i >> 16) as usize
}
#[inline(always)]
pub const fn sbx_of(i: u32) -> i32 {
    ((i >> 16) as u16 as i16) as i32
}
#[inline(always)]
pub const fn sb_of(i: u32) -> i64 {
    ((i >> 16) as u8 as i8) as i64
}
#[inline(always)]
pub const fn sc_of(i: u32) -> i32 {
    ((i >> 24) as u8 as i8) as i32
}

#[derive(Clone, Debug)]
pub struct Function {
    pub name: String,
    pub code: Vec<u32>,
    pub consts: Vec<u64>,
    /// Source byte offset of every instruction (for trap locations).
    pub spans: Vec<u32>,
    pub param_tys: Vec<Ty>,
    pub ret_ty: Ty,
    /// Slots taken by the parameters (prim) and by the result.
    pub param_slots: u16,
    pub ret_slots: u16,
    /// The result is an rc value (one pointer in the rc stack).
    pub ret_rc: bool,
    /// Prim frame size.
    pub prim_regs: u16,
    /// Leading rc registers that hold rc parameters.
    pub rc_params: u16,
    /// First rc register of the outgoing area: the callee's rc frame starts here.
    pub rc_locals: u16,
    /// Total rc frame size (locals plus the outgoing area).
    pub rc_regs: u16,
    /// A closure body: the index of its closure type. `CallClosure` checks it at run time.
    pub closure_sig: Option<u32>,
    /// The function may suspend (`Suspend`, `Spawn`, or a call to one that may).
    pub may_yield: bool,
    /// Slots of the leading `var self` parameter when it is a behaviour instance: a task
    /// refreshes these from the host's instance on every resume and writes them back when it
    /// suspends (0: none).
    pub self_stride: u16,
    /// Debug info: the locals of the function (parameters first), with where each lives and while
    /// the code is inside its scope. Data only: the VM never reads it (the debugger does).
    pub locals: Vec<LocalVar>,
}

/// A local variable as the debugger shows it.
#[derive(Clone, Debug, PartialEq)]
pub struct LocalVar {
    pub name: String,
    pub ty: Ty,
    /// The first register of the value: a prim register (the value takes `width(ty)` slots) or,
    /// for a heap value, an rc register (`rc`).
    pub reg: u8,
    pub rc: bool,
    /// In scope for `start <= pc < end` (instruction indices).
    pub start: u32,
    pub end: u32,
    /// A parameter.
    pub param: bool,
}

#[derive(Clone, Debug, Default)]
pub struct Program {
    pub funcs: Vec<Function>,
    pub host: Vec<HostSig>,
    pub structs: Vec<StructInfo>,
    /// Interned `[T]` and `T?` types (the verifier and the type table read them).
    pub tab: TyTable,
    /// String literals, loaded by `StrK`.
    pub strings: Vec<String>,
    /// The ECS side: behaviours and their hooks, components, systems, queries.
    pub ecs: crate::ecs::EcsInfo,
    /// The assets the script's `use asset` declarations named, with the schema each had when the
    /// script was compiled (a host reloads the script when one changes: `assets::stale`).
    pub asset_deps: Vec<crate::assets::AssetDep>,
    /// The first `prelude_fns` functions come from the prelude (their spans are offsets in the
    /// prelude's text, not the user's: a debugger leaves them out).
    pub prelude_fns: u32,
}

impl Program {
    /// Is function `i` the user's code (not the prelude, nor an instance of a prelude generic)?
    pub fn is_user_fn(&self, i: usize) -> bool {
        if i < self.prelude_fns as usize {
            return false;
        }
        match self.funcs.get(i) {
            // an instance of a generic is named `base<args>`: the prelude's generics are not the user's
            Some(f) => match f.name.split_once('<') {
                Some((base, _)) => !self.funcs[..self.prelude_fns as usize]
                    .iter()
                    .any(|p| p.name == base),
                None => true,
            },
            None => false,
        }
    }

    pub fn func_index(&self, name: &str) -> Option<u32> {
        self.funcs
            .iter()
            .position(|f| f.name == name)
            .map(|i| i as u32)
    }
    /// A function by the name a person types: exact, or (for a project, where every name is
    /// `module::name`) a bare `name` that exactly one user function has.
    pub fn resolve_fn(&self, name: &str) -> Option<u32> {
        if let Some(i) = self.func_index(name) {
            return Some(i);
        }
        let suffix = format!("::{name}");
        let mut found = None;
        for (i, f) in self.funcs.iter().enumerate() {
            if f.name.ends_with(&suffix) && !f.name.contains('<') && self.is_user_fn(i) {
                if found.is_some() {
                    return None;
                }
                found = Some(i as u32);
            }
        }
        found
    }
    pub fn code_bytes(&self) -> usize {
        self.funcs
            .iter()
            .map(|f| f.code.len() * 4 + f.consts.len() * 8)
            .sum()
    }
}
