#![allow(non_snake_case)]
//! The `input` host module (G1): named actions from an action map, read in scripts.
//!
//! `assets/input/game.input.ron` declares the actions and what drives them:
//!
//! ```ron
//! (
//!     actions: [
//!         (name: "move", kind: Vec2, bindings: [
//!             Keys(up: ["W", "ArrowUp"], down: ["S", "ArrowDown"], left: ["A", "ArrowLeft"], right: ["D", "ArrowRight"]),
//!             Stick("Left"),
//!         ]),
//!         (name: "fire", kind: Button, bindings: [Key("Space"), Mouse("Left"), Pad("South")]),
//!         (name: "zoom", kind: Axis, bindings: [KeyAxis(neg: ["Q"], pos: ["E"]), PadAxis("RightStickY")]),
//!     ],
//! )
//! ```
//!
//! [`GoboInputPlugin`] reads the file, writes the interface scripts compile against (an
//! `enum Action { Move, Fire, Zoom }` in the module `input`, so a misspelt action is a compile
//! error and an LSP completion), and evaluates every action once a frame after Bevy's own input
//! systems, from `ButtonInput<KeyCode>`, `ButtonInput<MouseButton>`, the `Gamepad` entities and
//! the primary window's cursor. The embedded Play of the Studio feeds those same resources (its
//! virtual window turns forwarded events into Bevy's input messages), so scripts see no
//! difference.
//!
//! ```gobo
//! use input::Action
//! if input::just_pressed(Action::Fire) { .. }
//! let dir = input::vec2(Action::Move)       // Vec2, at most length 1
//! ```
//!
//! Rust can drive an action instead of a device ([`GoboInput::inject`], for tests and an
//! autoplay) and rebinding is [`GoboInput::rebind`] / `input::rebind(Action::Fire, "key:KeyF")`.
use crate::HostCtx;
use bevy::input::ButtonInput;
use bevy::input::gamepad::{Gamepad, GamepadAxis, GamepadButton};
use bevy::input::keyboard::KeyCode;
use bevy::input::mouse::{
    AccumulatedMouseMotion, AccumulatedMouseScroll, MouseButton, MouseScrollUnit,
};
use bevy::prelude::*;
use bevy::window::PrimaryWindow;
use gobo_core::schema::Value;
use serde::Deserialize;
use std::path::PathBuf;

// ---- the file ------------------------------------------------------------------------------

#[derive(Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum ActionKind {
    Button,
    Axis,
    Vec2,
}

/// What can drive an action. Key, mouse and pad button names are Bevy's (`"Space"`, `"KeyW"`,
/// `"ArrowLeft"`, `"Left"`, `"South"`); a bare letter or digit is a key (`"W"`, `"1"`).
#[derive(Deserialize, Clone, Debug, PartialEq)]
pub enum Binding {
    Key(String),
    Mouse(String),
    Pad(String),
    /// A gamepad axis as a value (`"LeftStickX"`, `"RightZ"`).
    PadAxis(String),
    /// A gamepad stick as a vec2 (`"Left"` or `"Right"`).
    Stick(String),
    /// The mouse wheel (or two fingers), `"Y"` or `"X"`: how many notches it turned this frame, up
    /// and right positive. Not clamped, and zero again on the next frame.
    Wheel(String),
    /// Two sets of keys that push an axis to -1 and +1.
    KeyAxis {
        neg: Vec<String>,
        pos: Vec<String>,
    },
    /// Four sets of keys that make a vec2 (the composite WASD).
    Keys {
        up: Vec<String>,
        down: Vec<String>,
        left: Vec<String>,
        right: Vec<String>,
    },
    /// A gamepad button with another gamepad button held: `PadChord(hold: "LeftTrigger", button: "DPadLeft")`.
    /// While the chord is down, a plain `Pad` binding of the same button does not fire (LB + D-pad left is not D-pad left).
    PadChord {
        hold: String,
        button: String,
    },
    /// A key with modifiers held: `Chord(mods: ["Shift"], key: "W")`. The modifiers are `Shift`,
    /// `Ctrl`, `Alt` and `Cmd` (either side of the keyboard) and must be exactly the ones held;
    /// while a chord is down, a plain binding of the same key does not fire (Shift+W is not W).
    Chord {
        mods: Vec<String>,
        key: String,
    },
}

/// The modifier a name stands for (0 Shift, 1 Ctrl, 2 Alt, 3 Cmd).
pub fn modifier_id(name: &str) -> Option<usize> {
    match name {
        "Shift" => Some(0),
        "Ctrl" | "Control" => Some(1),
        "Alt" | "Option" => Some(2),
        "Cmd" | "Super" | "Meta" => Some(3),
        _ => None,
    }
}

/// The two keys of a modifier (by its id).
fn modifier_keys(id: usize) -> [KeyCode; 2] {
    match id {
        0 => [KeyCode::ShiftLeft, KeyCode::ShiftRight],
        1 => [KeyCode::ControlLeft, KeyCode::ControlRight],
        2 => [KeyCode::AltLeft, KeyCode::AltRight],
        _ => [KeyCode::SuperLeft, KeyCode::SuperRight],
    }
}

const MODIFIER_NAMES: [&str; 4] = ["Shift", "Ctrl", "Alt", "Cmd"];

/// The modifier a key is (`ShiftLeft` -> 0), if it is one.
fn modifier_of_key(k: KeyCode) -> Option<usize> {
    (0..4).find(|&i| modifier_keys(i).contains(&k))
}

#[derive(Deserialize, Clone, Debug)]
pub struct ActionDef {
    pub name: String,
    pub kind: ActionKind,
    #[serde(default)]
    pub bindings: Vec<Binding>,
    /// Sticks and axes of this action under this are zero (`deadzone: Some(0.2)`); the game's
    /// [`GoboInput::deadzone`] when absent.
    #[serde(default)]
    pub deadzone: Option<f32>,
    /// Negates an axis (the y of a vec2): `invert: true`.
    #[serde(default)]
    pub invert: bool,
    /// The group the action belongs to (`context: "menu"`). The Studio's input editor counts a
    /// shared key as a conflict only inside one context; in the game every context is on until a
    /// script switches it off (`input::disable_context("menu")`, usually from an `@on(enter(..))`
    /// state hook): the actions of a context that is off read as released.
    #[serde(default)]
    pub context: String,
}

#[derive(Deserialize, Debug)]
struct MapFile {
    actions: Vec<ActionDef>,
}

/// `fire_missile` -> `FireMissile`: the variant of the generated `Action` enum.
pub fn variant_name(action: &str) -> String {
    action
        .split(['_', '-', ' '])
        .filter(|p| !p.is_empty())
        .map(|p| {
            let mut c = p.chars();
            c.next()
                .map(|f| f.to_uppercase().collect::<String>() + c.as_str())
                .unwrap_or_default()
        })
        .collect()
}

macro_rules! keys {
    ($name:expr, $($k:ident),* $(,)?) => {
        match $name {
            $( stringify!($k) => Some(KeyCode::$k), )*
            _ => None,
        }
    };
}

/// A key by name: Bevy's `KeyCode` variant (`KeyW`, `Space`, `ArrowUp`, `Digit1`, `ShiftLeft`,
/// `Enter`, `Escape`, `F5`, ..), or a bare letter or digit.
pub fn parse_key(name: &str) -> Option<KeyCode> {
    let mut cs = name.chars();
    if let (Some(c), None) = (cs.next(), cs.next()) {
        let full = if c.is_ascii_alphabetic() {
            format!("Key{}", c.to_ascii_uppercase())
        } else if c.is_ascii_digit() {
            format!("Digit{c}")
        } else {
            String::new()
        };
        if !full.is_empty() {
            return parse_key(&full);
        }
    }
    keys!(
        name,
        KeyA,
        KeyB,
        KeyC,
        KeyD,
        KeyE,
        KeyF,
        KeyG,
        KeyH,
        KeyI,
        KeyJ,
        KeyK,
        KeyL,
        KeyM,
        KeyN,
        KeyO,
        KeyP,
        KeyQ,
        KeyR,
        KeyS,
        KeyT,
        KeyU,
        KeyV,
        KeyW,
        KeyX,
        KeyY,
        KeyZ,
        Digit0,
        Digit1,
        Digit2,
        Digit3,
        Digit4,
        Digit5,
        Digit6,
        Digit7,
        Digit8,
        Digit9,
        ArrowUp,
        ArrowDown,
        ArrowLeft,
        ArrowRight,
        Space,
        Enter,
        Escape,
        Tab,
        Backspace,
        ShiftLeft,
        ShiftRight,
        ControlLeft,
        ControlRight,
        AltLeft,
        AltRight,
        F1,
        F2,
        F3,
        F4,
        F5,
        F6,
        F7,
        F8,
        F9,
        F10,
        F11,
        F12,
        Home,
        End,
        PageUp,
        PageDown,
        Insert,
        Delete,
        Comma,
        Period,
        Slash,
        Semicolon,
        Quote,
        Minus,
        Equal,
        Backquote,
        BracketLeft,
        BracketRight,
        Backslash,
        Numpad0,
        Numpad1,
        Numpad2,
        Numpad3,
        Numpad4,
        Numpad5,
        Numpad6,
        Numpad7,
        Numpad8,
        Numpad9,
    )
}

fn parse_mouse(name: &str) -> Option<MouseButton> {
    match name {
        "Left" => Some(MouseButton::Left),
        "Right" => Some(MouseButton::Right),
        "Middle" => Some(MouseButton::Middle),
        "Back" => Some(MouseButton::Back),
        "Forward" => Some(MouseButton::Forward),
        _ => None,
    }
}

fn parse_pad(name: &str) -> Option<GamepadButton> {
    Some(match name {
        "South" => GamepadButton::South,
        "East" => GamepadButton::East,
        "North" => GamepadButton::North,
        "West" => GamepadButton::West,
        "LeftTrigger" => GamepadButton::LeftTrigger,
        "LeftTrigger2" => GamepadButton::LeftTrigger2,
        "RightTrigger" => GamepadButton::RightTrigger,
        "RightTrigger2" => GamepadButton::RightTrigger2,
        "Select" => GamepadButton::Select,
        "Start" => GamepadButton::Start,
        "Mode" => GamepadButton::Mode,
        "LeftThumb" => GamepadButton::LeftThumb,
        "RightThumb" => GamepadButton::RightThumb,
        "DPadUp" => GamepadButton::DPadUp,
        "DPadDown" => GamepadButton::DPadDown,
        "DPadLeft" => GamepadButton::DPadLeft,
        "DPadRight" => GamepadButton::DPadRight,
        _ => return None,
    })
}

fn parse_pad_axis(name: &str) -> Option<GamepadAxis> {
    Some(match name {
        "LeftStickX" => GamepadAxis::LeftStickX,
        "LeftStickY" => GamepadAxis::LeftStickY,
        "LeftZ" => GamepadAxis::LeftZ,
        "RightStickX" => GamepadAxis::RightStickX,
        "RightStickY" => GamepadAxis::RightStickY,
        "RightZ" => GamepadAxis::RightZ,
        _ => return None,
    })
}

impl Binding {
    /// Does every name in the binding mean something?
    pub fn check(&self) -> Result<(), String> {
        let key = |n: &String| {
            parse_key(n)
                .map(|_| ())
                .ok_or_else(|| format!("`{n}` is not a key"))
        };
        match self {
            Binding::Key(n) => key(n),
            Binding::Mouse(n) => parse_mouse(n).map(|_| ()).ok_or_else(|| {
                format!("`{n}` is not a mouse button (Left, Right, Middle, Back, Forward)")
            }),
            Binding::Pad(n) => parse_pad(n).map(|_| ()).ok_or_else(|| {
                format!("`{n}` is not a gamepad button (South, East, North, West, LeftTrigger, .., DPadUp, ..)")
            }),
            Binding::PadAxis(n) => parse_pad_axis(n).map(|_| ()).ok_or_else(|| {
                format!("`{n}` is not a gamepad axis (LeftStickX, LeftStickY, RightStickX, RightStickY, LeftZ, RightZ)")
            }),
            Binding::PadChord { hold, button } => {
                for n in [hold, button] {
                    if parse_pad(n).is_none() {
                        return Err(format!("`{n}` is not a gamepad button (South, East, North, West, LeftTrigger, .., DPadUp, ..)"));
                    }
                }
                Ok(())
            }
            Binding::Stick(n) if n == "Left" || n == "Right" => Ok(()),
            Binding::Stick(n) => Err(format!("`{n}` is not a stick (Left or Right)")),
            Binding::Wheel(n) if n == "X" || n == "Y" => Ok(()),
            Binding::Wheel(n) => Err(format!("`{n}` is not a direction of the wheel (X or Y)")),
            Binding::KeyAxis { neg, pos } => neg.iter().chain(pos).try_for_each(key),
            Binding::Keys {
                up,
                down,
                left,
                right,
            } => up
                .iter()
                .chain(down)
                .chain(left)
                .chain(right)
                .try_for_each(key),
            Binding::Chord { mods, key: k } => {
                if mods.is_empty() {
                    return Err("a chord needs a modifier (Shift, Ctrl, Alt or Cmd)".into());
                }
                for m in mods {
                    if modifier_id(m).is_none() {
                        return Err(format!("`{m}` is not a modifier (Shift, Ctrl, Alt, Cmd)"));
                    }
                }
                key(k)
            }
        }
    }

    /// `key:Space`, `mouse:Left`, `pad:South`, `padaxis:LeftStickX`, `stick:Left`,
    /// `chord:Shift+KeyW`, and the composites `keys:W,ArrowUp/S/A/D` (up/down/left/right, each a
    /// comma list) and `keyaxis:Q/E` (neg/pos): the one-binding spelling of `input::rebind` and
    /// `input::bindings`.
    pub fn parse(spec: &str) -> Result<Binding, String> {
        let (kind, name) = spec.split_once(':').ok_or_else(|| {
            format!("a binding is written `key:Space`, `mouse:Left`, `pad:South`, `padaxis:LeftStickX`, `stick:Left` or `chord:Shift+KeyW`, not `{spec}`")
        })?;
        let list = |s: &str| -> Vec<String> {
            s.split(',')
                .filter(|p| !p.is_empty())
                .map(String::from)
                .collect()
        };
        let b = match kind {
            "key" => Binding::Key(name.into()),
            "mouse" => Binding::Mouse(name.into()),
            "pad" => Binding::Pad(name.into()),
            "padaxis" => Binding::PadAxis(name.into()),
            "padchord" => {
                let (hold, button) = name.split_once('+').unwrap_or((name, ""));
                Binding::PadChord {
                    hold: hold.into(),
                    button: button.into(),
                }
            }
            "stick" => Binding::Stick(name.into()),
            "wheel" => Binding::Wheel(name.into()),
            "chord" => {
                let mut parts: Vec<&str> = name.split('+').collect();
                let key = parts.pop().unwrap_or_default();
                Binding::Chord {
                    mods: parts.into_iter().map(String::from).collect(),
                    key: key.into(),
                }
            }
            "keyaxis" => {
                let p: Vec<&str> = name.split('/').collect();
                if p.len() != 2 {
                    return Err(format!("`keyaxis:neg/pos` has two lists, not `{spec}`"));
                }
                Binding::KeyAxis {
                    neg: list(p[0]),
                    pos: list(p[1]),
                }
            }
            "keys" => {
                let p: Vec<&str> = name.split('/').collect();
                if p.len() != 4 {
                    return Err(format!(
                        "`keys:up/down/left/right` has four lists, not `{spec}`"
                    ));
                }
                Binding::Keys {
                    up: list(p[0]),
                    down: list(p[1]),
                    left: list(p[2]),
                    right: list(p[3]),
                }
            }
            _ => return Err(format!("unknown binding kind `{kind}` in `{spec}`")),
        };
        b.check()?;
        Ok(b)
    }

    pub fn spec(&self) -> String {
        match self {
            Binding::Key(n) => format!("key:{n}"),
            Binding::Mouse(n) => format!("mouse:{n}"),
            Binding::Pad(n) => format!("pad:{n}"),
            Binding::PadAxis(n) => format!("padaxis:{n}"),
            Binding::PadChord { hold, button } => format!("padchord:{hold}+{button}"),
            Binding::Stick(n) => format!("stick:{n}"),
            Binding::Wheel(n) => format!("wheel:{n}"),
            Binding::KeyAxis { neg, pos } => {
                format!("keyaxis:{}/{}", neg.join(","), pos.join(","))
            }
            Binding::Keys {
                up,
                down,
                left,
                right,
            } => format!(
                "keys:{}/{}/{}/{}",
                up.join(","),
                down.join(","),
                left.join(","),
                right.join(",")
            ),
            Binding::Chord { mods, key } => format!("chord:{}+{key}", mods.join("+")),
        }
    }

    /// The keys of one direction of a composite (`up`, `down`, `left`, `right` of [`Binding::Keys`];
    /// `neg`, `pos` of [`Binding::KeyAxis`]).
    fn slot_mut(&mut self, slot: &str) -> Option<&mut Vec<String>> {
        match (self, slot) {
            (Binding::Keys { up, .. }, "up") => Some(up),
            (Binding::Keys { down, .. }, "down") => Some(down),
            (Binding::Keys { left, .. }, "left") => Some(left),
            (Binding::Keys { right, .. }, "right") => Some(right),
            (Binding::KeyAxis { neg, .. }, "neg") => Some(neg),
            (Binding::KeyAxis { pos, .. }, "pos") => Some(pos),
            _ => None,
        }
    }
}

// ---- the resource ----------------------------------------------------------------------------

/// What one action says this frame.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ActionState {
    pub value: Vec2,
    pub pressed: bool,
    pub just_pressed: bool,
    pub just_released: bool,
}

struct Action {
    def: ActionDef,
    /// The bindings of the file, for `reset`.
    original: Vec<Binding>,
    state: ActionState,
    injected: Option<Vec2>,
}

/// The action map and the state of every action, and where the mouse is.
#[derive(Resource)]
pub struct GoboInput {
    actions: Vec<Action>,
    pub mouse_position: Vec2,
    pub mouse_delta: Vec2,
    pub gamepad_connected: bool,
    /// What was pressed this frame, in the spelling `rebind` takes (`key:KeyF`, `mouse:Left`, `pad:South`),
    /// or empty: the key to capture in a controls screen.
    pub last_pressed: String,
    /// Sticks and axes under this are zero.
    pub deadzone: f32,
    /// Bumped by every rebind and reset: the `save` module persists the bindings when it changes.
    version: u64,
    /// The contexts that are switched off (see [`ActionDef::context`]).
    off: std::collections::BTreeSet<String>,
}

impl GoboInput {
    /// Read an action map (RON text, see the module docs).
    pub fn from_ron(text: &str) -> Result<GoboInput, String> {
        let f: MapFile = ron::from_str(text).map_err(|e| format!("the action map: {e}"))?;
        let mut seen = std::collections::HashSet::new();
        for a in &f.actions {
            if !seen.insert(variant_name(&a.name)) {
                return Err(format!(
                    "the action map: two actions are called `{}`",
                    variant_name(&a.name)
                ));
            }
            for b in &a.bindings {
                b.check().map_err(|e| format!("action `{}`: {e}", a.name))?;
            }
        }
        Ok(GoboInput {
            actions: f
                .actions
                .into_iter()
                .map(|def| Action {
                    original: def.bindings.clone(),
                    def,
                    state: ActionState::default(),
                    injected: None,
                })
                .collect(),
            mouse_position: Vec2::ZERO,
            mouse_delta: Vec2::ZERO,
            gamepad_connected: false,
            last_pressed: String::new(),
            deadzone: 0.15,
            version: 0,
            off: Default::default(),
        })
    }

    /// The contexts the action map names, in order of first appearance.
    pub fn contexts(&self) -> Vec<String> {
        let mut v: Vec<String> = Vec::new();
        for a in &self.actions {
            if !a.def.context.is_empty() && !v.contains(&a.def.context) {
                v.push(a.def.context.clone());
            }
        }
        v
    }

    /// Switch a context on or off (its actions read as released while it is off); false when the
    /// map has no such context.
    pub fn set_context(&mut self, name: &str, on: bool) -> bool {
        if !self.contexts().iter().any(|c| c == name) {
            return false;
        }
        if on {
            self.off.remove(name);
        } else {
            self.off.insert(name.to_string());
        }
        true
    }

    /// Is the context on (a name the map does not know is on).
    pub fn context_enabled(&self, name: &str) -> bool {
        !self.off.contains(name)
    }

    /// Take a changed action map into a running game (hot reload): the bindings, kind, dead zone
    /// and invert of the actions that were there are replaced (an action the player rebound keeps
    /// its binding, and a held or injected action stays so). The actions of a game are numbered
    /// and named in the interface its scripts compiled against, so a map that adds, removes or
    /// renames an action is **not** taken: the answer is an error that says to restart.
    pub fn reload(&mut self, text: &str) -> Result<usize, String> {
        let new = GoboInput::from_ron(text)?;
        let same = new.actions.len() == self.actions.len()
            && new
                .actions
                .iter()
                .zip(&self.actions)
                .all(|(a, b)| a.def.name == b.def.name);
        if !same {
            return Err("the actions were added, removed or renamed: restart the game to apply (the scripts compile against the action names)".into());
        }
        let mut changed = 0;
        for (cur, new) in self.actions.iter_mut().zip(new.actions) {
            let rebound = cur.def.bindings != cur.original;
            let bindings = if rebound {
                cur.def.bindings.clone()
            } else {
                new.def.bindings.clone()
            };
            let def = ActionDef {
                bindings,
                ..new.def.clone()
            };
            if def.kind != cur.def.kind
                || def.bindings != cur.def.bindings
                || def.deadzone != cur.def.deadzone
                || def.invert != cur.def.invert
                || new.original != cur.original
            {
                changed += 1;
            }
            cur.def = def;
            cur.original = new.original;
        }
        Ok(changed)
    }

    /// The `.goboi` text scripts compile against: the `Action` enum.
    pub fn goboi(&self) -> String {
        let mut s = String::from("@module(\"input\") enum Action {\n");
        for a in &self.actions {
            s.push_str(&format!("    {},\n", variant_name(&a.def.name)));
        }
        s.push_str("}\n");
        s
    }

    /// The number of an action by its name in the file (`fire_missile`) or its variant
    /// (`FireMissile`).
    pub fn index(&self, action: &str) -> Option<usize> {
        let v = variant_name(action);
        self.actions
            .iter()
            .position(|a| a.def.name == action || variant_name(&a.def.name) == v)
    }

    pub fn state(&self, action: &str) -> Option<ActionState> {
        self.index(action).map(|i| self.actions[i].state)
    }

    /// Drive an action from Rust (a test, an autoplay) instead of a device, from the next
    /// evaluation on, until [`GoboInput::release`]. A button is pressed above 0.5.
    pub fn inject(&mut self, action: &str, value: Vec2) -> bool {
        let Some(i) = self.index(action) else {
            return false;
        };
        self.actions[i].injected = Some(value);
        true
    }

    /// Give an injected action back to the devices.
    pub fn release(&mut self, action: &str) {
        if let Some(i) = self.index(action) {
            self.actions[i].injected = None;
        }
    }

    /// Give every injected action back to the devices.
    pub fn release_all(&mut self) {
        for a in &mut self.actions {
            a.injected = None;
        }
    }

    /// Replace the bindings of an action by one (`key:KeyF`). Persisting it is up to the game.
    ///
    /// `up=key:KeyI` (a slot, then a key) rebinds one direction of the first composite binding of
    /// the action instead (`up`, `down`, `left`, `right` of a `Keys`; `neg`, `pos` of a `KeyAxis`)
    /// and leaves the rest as it was: a controls screen rebinds WASD one key at a time.
    pub fn rebind(&mut self, action: &str, spec: &str) -> Result<(), String> {
        if let Some((slot, key)) = spec.split_once('=') {
            return self.rebind_slot(action, slot, key);
        }
        let b = Binding::parse(spec)?;
        let i = self
            .index(action)
            .ok_or_else(|| format!("no action `{action}`"))?;
        self.actions[i].def.bindings = vec![b];
        self.version += 1;
        Ok(())
    }

    /// Replace every binding of an action by these, in one go (`["key:KeyF", "pad:West"]`): a controls screen with
    /// a column for the keyboard and one for the gamepad changes one without losing the other. Counts as a change
    /// (the `save` module persists it). Nothing changes when a binding does not parse or the list is empty.
    pub fn set_bindings(&mut self, action: &str, specs: &[String]) -> Result<(), String> {
        if specs.is_empty() {
            return Err("an action needs at least one binding".into());
        }
        let bs = specs
            .iter()
            .map(|s| Binding::parse(s))
            .collect::<Result<Vec<_>, _>>()?;
        let i = self
            .index(action)
            .ok_or_else(|| format!("no action `{action}`"))?;
        self.actions[i].def.bindings = bs;
        self.version += 1;
        Ok(())
    }

    /// The bindings the action map's file gave an action (what `reset` goes back to), in the spelling `rebind` takes.
    pub fn default_bindings(&self, action: &str) -> Vec<String> {
        self.index(action)
            .map(|i| self.actions[i].original.iter().map(Binding::spec).collect())
            .unwrap_or_default()
    }

    fn rebind_slot(&mut self, action: &str, slot: &str, spec: &str) -> Result<(), String> {
        let name = match Binding::parse(spec)? {
            Binding::Key(n) => n,
            _ => {
                return Err(format!(
                    "a direction takes a key (`key:KeyI`), not `{spec}`"
                ));
            }
        };
        let i = self
            .index(action)
            .ok_or_else(|| format!("no action `{action}`"))?;
        let list = self.actions[i]
            .def
            .bindings
            .iter_mut()
            .find_map(|b| b.slot_mut(slot))
            .ok_or_else(|| format!("action `{action}` has no composite binding with a `{slot}`"))?;
        *list = vec![name];
        self.version += 1;
        Ok(())
    }

    /// The keys of one direction of the first composite binding of an action that has it
    /// (`up` .. `right`, `neg`, `pos`), by name (`["KeyW", "ArrowUp"]`).
    pub fn slot(&self, action: &str, slot: &str) -> Option<Vec<String>> {
        let i = self.index(action)?;
        self.actions[i].def.bindings.iter().find_map(|b| {
            let mut b = b.clone();
            b.slot_mut(slot).map(|l| l.clone())
        })
    }

    /// How many times a binding was changed (a rebind or a reset).
    pub fn version(&self) -> u64 {
        self.version
    }

    /// The actions whose bindings are not the file's, with their bindings in the spelling
    /// `rebind` takes: what a game saves to keep a player's rebinding.
    pub fn rebound(&self) -> Vec<(String, Vec<String>)> {
        self.actions
            .iter()
            .filter(|a| a.def.bindings != a.original)
            .filter_map(|a| {
                let specs: Vec<String> = a.def.bindings.iter().map(Binding::spec).collect();
                specs
                    .iter()
                    .all(|s| Binding::parse(s).is_ok())
                    .then(|| (a.def.name.clone(), specs))
            })
            .collect()
    }

    /// Replace the bindings of an action by these (`key:KeyF`, ..) without counting it as a
    /// change: what loading a saved rebinding does.
    pub fn restore(&mut self, action: &str, specs: &[String]) -> Result<(), String> {
        let bs = specs
            .iter()
            .map(|s| Binding::parse(s))
            .collect::<Result<Vec<_>, _>>()?;
        if bs.is_empty() {
            return Err("no bindings".into());
        }
        let i = self
            .index(action)
            .ok_or_else(|| format!("no action `{action}`"))?;
        self.actions[i].def.bindings = bs;
        Ok(())
    }

    /// Put the bindings of an action back as the file had them.
    pub fn reset(&mut self, action: &str) {
        if let Some(i) = self.index(action) {
            self.actions[i].def.bindings = self.actions[i].original.clone();
            self.version += 1;
        }
    }

    pub fn bindings(&self, action: &str) -> Vec<String> {
        self.index(action)
            .map(|i| {
                self.actions[i]
                    .def
                    .bindings
                    .iter()
                    .map(Binding::spec)
                    .collect()
            })
            .unwrap_or_default()
    }

    /// The bindings of every action, as `(action, binding)` text: what a game saves to keep a
    /// player's rebinding (`save` is G2's).
    pub fn all_bindings(&self) -> Vec<(String, Vec<String>)> {
        self.actions
            .iter()
            .map(|a| {
                (
                    a.def.name.clone(),
                    a.def.bindings.iter().map(Binding::spec).collect(),
                )
            })
            .collect()
    }
}

/// The devices, as far as there are any (a headless app has none of them).
struct Devices<'a> {
    keys: Option<&'a ButtonInput<KeyCode>>,
    mouse: Option<&'a ButtonInput<MouseButton>>,
    pads: Vec<&'a Gamepad>,
    /// How far the wheel turned this frame, in notches.
    wheel: Vec2,
    deadzone: f32,
    /// Keys a chord is using right now: a plain binding of them does not fire.
    taken: Vec<KeyCode>,
    /// Gamepad buttons a pad chord is using right now: a plain `Pad` binding of them does not fire.
    taken_pad: Vec<GamepadButton>,
}

impl Devices<'_> {
    fn key(&self, n: &str) -> bool {
        parse_key(n).is_some_and(|k| !self.taken.contains(&k) && self.raw(k))
    }
    fn raw(&self, k: KeyCode) -> bool {
        self.keys.is_some_and(|b| b.pressed(k))
    }
    fn modifier(&self, id: usize) -> bool {
        modifier_keys(id).iter().any(|&k| self.raw(k))
    }
    /// Is the chord down: its key, and exactly its modifiers.
    fn chord(&self, mods: &[String], key: &str) -> bool {
        let want: Vec<usize> = mods.iter().filter_map(|m| modifier_id(m)).collect();
        parse_key(key).is_some_and(|k| self.raw(k))
            && (0..4).all(|i| self.modifier(i) == want.contains(&i))
    }
    /// Is the pad chord down: both of its buttons, on one pad.
    fn pad_chord(&self, hold: &str, button: &str) -> bool {
        match (parse_pad(hold), parse_pad(button)) {
            (Some(h), Some(b)) => self.pads.iter().any(|p| p.pressed(h) && p.pressed(b)),
            _ => false,
        }
    }
    fn any_key(&self, ns: &[String]) -> bool {
        ns.iter().any(|n| self.key(n))
    }
    fn dead(&self, v: f32) -> f32 {
        if v.abs() < self.deadzone { 0.0 } else { v }
    }
    fn stick(&self, name: &str) -> Vec2 {
        let (x, y) = if name == "Left" {
            (GamepadAxis::LeftStickX, GamepadAxis::LeftStickY)
        } else {
            (GamepadAxis::RightStickX, GamepadAxis::RightStickY)
        };
        let mut best = Vec2::ZERO;
        for p in &self.pads {
            let v = Vec2::new(p.get(x).unwrap_or(0.0), p.get(y).unwrap_or(0.0));
            if v.length() > self.deadzone && v.length() > best.length() {
                best = v;
            }
        }
        best
    }
    fn axis_of(&self, b: &Binding) -> f32 {
        match b {
            Binding::Key(n) => f32::from(self.key(n)),
            Binding::Mouse(n) => {
                f32::from(parse_mouse(n).is_some_and(|m| self.mouse.is_some_and(|b| b.pressed(m))))
            }
            Binding::Pad(n) => f32::from(
                parse_pad(n)
                    .is_some_and(|g| !self.taken_pad.contains(&g) && self.pads.iter().any(|p| p.pressed(g))),
            ),
            Binding::PadChord { hold, button } => f32::from(self.pad_chord(hold, button)),
            Binding::PadAxis(n) => parse_pad_axis(n).map_or(0.0, |a| {
                self.pads
                    .iter()
                    .map(|p| self.dead(p.get(a).unwrap_or(0.0)))
                    .fold(0.0, |m: f32, v| if v.abs() > m.abs() { v } else { m })
            }),
            Binding::KeyAxis { neg, pos } => {
                f32::from(self.any_key(pos)) - f32::from(self.any_key(neg))
            }
            Binding::Stick(n) => self.stick(n).x,
            Binding::Wheel(n) => {
                if n == "X" {
                    self.wheel.x
                } else {
                    self.wheel.y
                }
            }
            Binding::Chord { mods, key } => f32::from(self.chord(mods, key)),
            Binding::Keys { left, right, .. } => {
                f32::from(self.any_key(right)) - f32::from(self.any_key(left))
            }
        }
    }
    fn vec2_of(&self, b: &Binding) -> Vec2 {
        match b {
            Binding::Keys {
                up,
                down,
                left,
                right,
            } => {
                let v = Vec2::new(
                    f32::from(self.any_key(right)) - f32::from(self.any_key(left)),
                    f32::from(self.any_key(up)) - f32::from(self.any_key(down)),
                );
                v.clamp_length_max(1.0)
            }
            Binding::Stick(n) => self.stick(n),
            other => Vec2::new(self.axis_of(other), 0.0),
        }
    }
}

fn evaluate(def: &ActionDef, dev: &Devices) -> Vec2 {
    let v = evaluate_raw(def, dev);
    if !def.invert {
        return v;
    }
    match def.kind {
        ActionKind::Button => v,
        ActionKind::Axis => Vec2::new(-v.x, v.y),
        ActionKind::Vec2 => Vec2::new(v.x, -v.y),
    }
}

fn evaluate_raw(def: &ActionDef, dev: &Devices) -> Vec2 {
    let mut best = Vec2::ZERO;
    for b in &def.bindings {
        let v = match def.kind {
            ActionKind::Vec2 => dev.vec2_of(b),
            ActionKind::Axis => Vec2::new(dev.axis_of(b), 0.0),
            ActionKind::Button => Vec2::new(dev.axis_of(b).abs().min(1.0), 0.0),
        };
        if v.length() > best.length() {
            best = v;
        }
    }
    best
}

/// The set the evaluation runs in (`PreUpdate`, after Bevy's input systems): a Rust system that
/// calls [`GoboInput::inject`] orders itself `.before(InputActionSet)`.
#[derive(SystemSet, Clone, Debug, Hash, PartialEq, Eq)]
pub struct InputActionSet;

/// Pixels of a trackpad that count as one notch of a wheel.
const WHEEL_PIXELS: f32 = 40.0;

#[allow(clippy::too_many_arguments)]
fn update_actions(
    mut input: ResMut<GoboInput>,
    keys: Option<Res<ButtonInput<KeyCode>>>,
    mouse: Option<Res<ButtonInput<MouseButton>>>,
    pads: Query<&Gamepad>,
    window: Query<&Window, With<PrimaryWindow>>,
    motion: Option<Res<AccumulatedMouseMotion>>,
    scroll: Option<Res<AccumulatedMouseScroll>>,
    live: Option<ResMut<InputLive>>,
    mut chord_used: Local<bool>,
    mut held_before: Local<Vec<KeyCode>>,
) {
    let global = input.deadzone;
    let mut dev = Devices {
        keys: keys.as_deref(),
        mouse: mouse.as_deref(),
        pads: pads.iter().collect(),
        wheel: scroll.map_or(Vec2::ZERO, |s| match s.unit {
            MouseScrollUnit::Line => s.delta,
            MouseScrollUnit::Pixel => s.delta / WHEEL_PIXELS,
        }),
        deadzone: global,
        taken: Vec::new(),
        taken_pad: Vec::new(),
    };
    // the keys a chord holds this frame: plain bindings of them stay quiet
    let taken: Vec<KeyCode> = input
        .actions
        .iter()
        .flat_map(|a| &a.def.bindings)
        .filter_map(|b| match b {
            Binding::Chord { mods, key } if dev.chord(mods, key) => parse_key(key),
            _ => None,
        })
        .collect();
    dev.taken = taken;
    dev.taken_pad = input
        .actions
        .iter()
        .flat_map(|a| &a.def.bindings)
        .filter_map(|b| match b {
            Binding::PadChord { hold, button } if dev.pad_chord(hold, button) => parse_pad(button),
            _ => None,
        })
        .collect();
    let connected = !dev.pads.is_empty();
    let next: Vec<Vec2> = input
        .actions
        .iter()
        .map(|a| {
            dev.deadzone = a.def.deadzone.unwrap_or(global);
            if !a.def.context.is_empty() && input.off.contains(&a.def.context) {
                return Vec2::ZERO;
            }
            a.injected.unwrap_or_else(|| evaluate(&a.def, &dev))
        })
        .collect();
    input.gamepad_connected = connected;
    input.last_pressed = just_pressed_spec(
        keys.as_deref(),
        mouse.as_deref(),
        &dev.pads,
        &mut chord_used,
        &held_before,
    );
    *held_before = keys.as_deref().map_or_else(Vec::new, |k| k.get_pressed().copied().collect());
    if let Some(p) = window.iter().next().and_then(|w| w.cursor_position()) {
        input.mouse_position = p;
    }
    input.mouse_delta = motion.map_or(Vec2::ZERO, |m| m.delta);
    for (a, v) in input.actions.iter_mut().zip(next) {
        let pressed = match a.def.kind {
            ActionKind::Button => v.x > 0.5,
            _ => v.length() > 0.5,
        };
        a.state = ActionState {
            value: v,
            pressed,
            just_pressed: pressed && !a.state.pressed,
            just_released: !pressed && a.state.pressed,
        };
    }
    // what a Studio over the link reads (a reflected copy of the numbers)
    if let Some(mut live) = live {
        live.actions.clear();
        for a in &input.actions {
            live.actions.push(LiveAction {
                name: a.def.name.clone(),
                kind: format!("{:?}", a.def.kind),
                x: a.state.value.x,
                y: a.state.value.y,
                pressed: a.state.pressed,
            });
        }
        live.version = input.version;
    }
}

/// The first thing pressed this frame as a binding spec: a key, a chord (`chord:Shift+KeyW`: a
/// key pressed while modifiers are held), a mouse button or a gamepad button (empty when nothing
/// was). A modifier alone is a key when it is let go without anything pressed in between
/// (`chord_used` remembers that something was).
fn just_pressed_spec(
    keys: Option<&ButtonInput<KeyCode>>,
    mouse: Option<&ButtonInput<MouseButton>>,
    pads: &[&Gamepad],
    chord_used: &mut bool,
    held_before: &[KeyCode],
) -> String {
    if let Some(k) = keys {
        let held: Vec<&str> = (0..4)
            .filter(|&i| modifier_keys(i).iter().any(|&m| k.pressed(m)))
            .map(|i| MODIFIER_NAMES[i])
            .collect();
        // a key that is down now and was not last frame also counts: a key that a script presses between two polls
        // (a hands-free test) is down for a frame without ever being `just_pressed` when this system runs
        let fresh = k.get_pressed().filter(|key| !held_before.contains(key));
        for key in k.get_just_pressed().chain(fresh) {
            if modifier_of_key(*key).is_some() {
                continue;
            }
            let spec = if held.is_empty() {
                format!("key:{key:?}")
            } else {
                *chord_used = true;
                format!("chord:{}+{key:?}", held.join("+"))
            };
            if Binding::parse(&spec).is_ok() {
                return spec;
            }
        }
        for key in k.get_just_released() {
            if modifier_of_key(*key).is_some() && !*chord_used {
                *chord_used = false;
                return format!("key:{key:?}");
            }
        }
        if held.is_empty() {
            *chord_used = false;
        }
    }
    let specs = mouse
        .into_iter()
        .flat_map(|m| m.get_just_pressed().map(|b| format!("mouse:{b:?}")))
        .chain(
            pads.iter()
                .flat_map(|p| p.get_just_pressed().map(|b| format!("pad:{b:?}"))),
        );
    // a button the spelling has no name for (`Other(3)`) is skipped
    for spec in specs {
        if Binding::parse(&spec).is_ok() {
            return spec;
        }
    }
    String::new()
}

/// What each action says now, as a reflected resource: the Studio's input editor reads it over the
/// link (`world.get_resources`, `bevy_gobo::input::InputLive`) to show live values in Play.
#[derive(Resource, Reflect, Default, Clone, Debug)]
#[reflect(Resource, Default)]
pub struct InputLive {
    pub actions: Vec<LiveAction>,
    /// [`GoboInput::version`]: how many rebinds there were.
    pub version: u64,
    /// How many times the map was hot-reloaded (changes counted).
    pub reloads: u64,
}

/// One action of [`InputLive`].
#[derive(Reflect, Default, Clone, Debug)]
pub struct LiveAction {
    pub name: String,
    pub kind: String,
    pub x: f32,
    pub y: f32,
    pub pressed: bool,
}

/// The file an action map was read from, and when: a change of it is hot-reloaded.
#[derive(Resource)]
struct InputFile {
    path: PathBuf,
    stamp: Option<std::time::SystemTime>,
    checked: bevy::platform::time::Instant,
}

fn stamp_of(p: &std::path::Path) -> Option<std::time::SystemTime> {
    std::fs::metadata(p).and_then(|m| m.modified()).ok()
}

/// Looks at the map file four times a second; when it changed, takes it into the game
/// ([`GoboInput::reload`]). A map that does not read is logged and the game keeps its own.
fn reload_map(
    mut file: ResMut<InputFile>,
    mut input: ResMut<GoboInput>,
    live: Option<ResMut<InputLive>>,
) {
    if file.checked.elapsed() < std::time::Duration::from_millis(250) {
        return;
    }
    file.checked = bevy::platform::time::Instant::now();
    let now = stamp_of(&file.path);
    if now == file.stamp {
        return;
    }
    file.stamp = now;
    let text = match gobo_core::vfs::read_to_string(&file.path) {
        Ok(t) => t,
        Err(e) => {
            warn!("cannot read the action map {}: {e}", file.path.display());
            return;
        }
    };
    match input.reload(&text) {
        Ok(n) => {
            info!(
                "the action map {} was reloaded ({n} changed)",
                file.path.display()
            );
            if let Some(mut l) = live {
                l.reloads += 1;
            }
        }
        Err(e) => error!("{}: {e}", file.path.display()),
    }
}

/// Adds the action map: `GoboInputPlugin::new("assets/input/game.input.ron")` after
/// [`crate::GoboPlugin`] and before the scripts load.
pub struct GoboInputPlugin {
    path: PathBuf,
}

impl GoboInputPlugin {
    pub fn new(path: impl Into<PathBuf>) -> GoboInputPlugin {
        GoboInputPlugin { path: path.into() }
    }
    /// A plugin over map text instead of a file (tests).
    pub fn from_text(text: &str) -> InputFromText {
        InputFromText(text.to_string())
    }
}

/// [`GoboInputPlugin::from_text`].
pub struct InputFromText(String);

fn install(app: &mut App, text: &str, from: &str, file: Option<&std::path::Path>) {
    let input = match GoboInput::from_ron(text) {
        Ok(i) => i,
        Err(e) => {
            error!("{from}: {e}");
            return;
        }
    };
    let Some(mut rt) = app.world_mut().get_resource_mut::<crate::GoboRuntime>() else {
        error!("{from}: add `GoboPlugin` before the input map");
        return;
    };
    rt.add_interface(&input.goboi());
    rt.add_module(InputApi::module());
    app.insert_resource(input);
    app.init_resource::<InputLive>()
        .register_type::<InputLive>()
        .register_type::<LiveAction>();
    app.configure_sets(PreUpdate, InputActionSet.after(bevy::input::InputSystems));
    app.add_systems(PreUpdate, update_actions.in_set(InputActionSet));
    if let Some(path) = file {
        app.insert_resource(InputFile {
            path: path.to_path_buf(),
            stamp: stamp_of(path),
            checked: bevy::platform::time::Instant::now(),
        });
        app.add_systems(PreUpdate, reload_map.before(InputActionSet));
    }
}

impl Plugin for GoboInputPlugin {
    fn build(&self, app: &mut App) {
        crate::mount_embedded_pack();
        match gobo_core::vfs::read_to_string(&self.path) {
            Ok(t) => install(app, &t, &self.path.display().to_string(), Some(&self.path)),
            Err(e) => error!("cannot read the action map {}: {e}", self.path.display()),
        }
    }
}

impl Plugin for InputFromText {
    fn build(&self, app: &mut App) {
        install(app, &self.0, "the action map", None);
    }
}

// ---- the host module --------------------------------------------------------------------------

fn input(ctx: &HostCtx) -> &GoboInput {
    ctx.world().resource::<GoboInput>()
}

fn state(ctx: &HostCtx, a: i64) -> ActionState {
    input(ctx)
        .actions
        .get(a as usize)
        .map(|x| x.state)
        .unwrap_or_default()
}

fn name_of(ctx: &HostCtx, a: i64) -> Option<String> {
    input(ctx)
        .actions
        .get(a as usize)
        .map(|x| x.def.name.clone())
}

pub struct InputApi;
#[gobo::module(name = "input", ctx = HostCtx)]
impl InputApi {
    /// Is the action held (a button down, an axis or vec2 pushed past half way)?
    #[gobo(sig = "(action: Action) -> bool")]
    pub fn pressed(ctx: &mut HostCtx, a: i64) -> bool {
        state(ctx, a).pressed
    }
    /// Did it start this frame?
    #[gobo(sig = "(action: Action) -> bool")]
    pub fn just_pressed(ctx: &mut HostCtx, a: i64) -> bool {
        state(ctx, a).just_pressed
    }
    /// Did it end this frame?
    #[gobo(sig = "(action: Action) -> bool")]
    pub fn just_released(ctx: &mut HostCtx, a: i64) -> bool {
        state(ctx, a).just_released
    }
    /// The value of an axis action, -1 to 1 (a button is 0 or 1; a vec2's x).
    #[gobo(sig = "(action: Action) -> float")]
    pub fn axis(ctx: &mut HostCtx, a: i64) -> f64 {
        f64::from(state(ctx, a).value.x)
    }
    /// The value of a vec2 action, at most length 1 (an axis is `(x, 0)`).
    #[gobo(values, sig = "(action: Action) -> Vec2")]
    pub fn vec2(ctx: &mut HostCtx, a: Value) -> Value {
        let v = action_ix(ctx, &a).map_or(Vec2::ZERO, |i| state(ctx, i as i64).value);
        Value::Vec(vec![f64::from(v.x), f64::from(v.y)])
    }
    /// The cursor in window pixels (origin top left); where it was last seen when it left.
    #[gobo(values, sig = "() -> Vec2")]
    pub fn mouse_position(ctx: &mut HostCtx) -> Value {
        let v = input(ctx).mouse_position;
        Value::Vec(vec![f64::from(v.x), f64::from(v.y)])
    }
    /// How far the mouse moved this frame, in pixels.
    #[gobo(values, sig = "() -> Vec2")]
    pub fn mouse_delta(ctx: &mut HostCtx) -> Value {
        let v = input(ctx).mouse_delta;
        Value::Vec(vec![f64::from(v.x), f64::from(v.y)])
    }
    /// Switch an input context on (the `context` an action of the map names): its actions read
    /// again. Every context starts on.
    pub fn enable_context(ctx: &mut HostCtx, name: String) -> Result<(), String> {
        Self::context(ctx, &name, true)
    }
    /// Switch an input context off: its actions read as released until it is enabled again. The
    /// usual pairing is a state hook: `@on(enter(GameState::Menu)) fn f() { input::disable_context("game"); input::enable_context("menu") }`.
    pub fn disable_context(ctx: &mut HostCtx, name: String) -> Result<(), String> {
        Self::context(ctx, &name, false)
    }
    /// Is the input context on?
    pub fn context_enabled(ctx: &mut HostCtx, name: String) -> bool {
        input(ctx).context_enabled(&name)
    }
    /// Is a gamepad connected?
    pub fn gamepad_connected(ctx: &mut HostCtx) -> bool {
        input(ctx).gamepad_connected
    }
    /// What was pressed this frame (the first key, mouse button or gamepad button), as the text `rebind` takes
    /// (`"key:KeyF"`, `"mouse:Left"`, `"pad:South"`); `""` when nothing was. A controls screen waits for it.
    pub fn last_pressed(ctx: &mut HostCtx) -> String {
        input(ctx).last_pressed.clone()
    }
    /// Replace the bindings of an action by one: `"key:KeyF"`, `"mouse:Left"`, `"pad:South"`,
    /// `"padaxis:LeftStickX"`, `"stick:Left"`, `"chord:Shift+KeyW"`. `"up=key:KeyI"` (a direction, then
    /// a key) rebinds one direction of the action's WASD-style binding and keeps the rest (`up`,
    /// `down`, `left`, `right`; `neg`, `pos` of a two-key axis). False (and nothing changes) when the
    /// text is not a binding.
    #[gobo(values, sig = "(action: Action, binding: string) -> bool")]
    pub fn rebind(ctx: &mut HostCtx, a: Value, binding: String) -> bool {
        let Some(name) = action_name(ctx, &a) else {
            return false;
        };
        ctx.world()
            .resource_mut::<GoboInput>()
            .rebind(&name, &binding)
            .is_ok()
    }
    /// Replace every binding of an action by these (`["key:KeyF", "pad:West"]`), and keep the change like a `rebind`.
    /// A controls screen reads `bindings`, swaps the keyboard's or the gamepad's and sets the whole list, so the
    /// other device keeps its buttons. False (and nothing changes) when a text is not a binding or the list is empty.
    #[gobo(values, sig = "(action: Action, bindings: [string]) -> bool")]
    pub fn set_bindings(ctx: &mut HostCtx, a: Value, bindings: Vec<String>) -> bool {
        let Some(name) = action_name(ctx, &a) else {
            return false;
        };
        ctx.world()
            .resource_mut::<GoboInput>()
            .set_bindings(&name, &bindings)
            .is_ok()
    }
    /// The bindings the action map gave an action, in the spelling `bindings` uses: to tell what a player changed.
    #[gobo(values, sig = "(action: Action) -> [string]")]
    pub fn default_bindings(ctx: &mut HostCtx, a: Value) -> Vec<String> {
        action_name(ctx, &a)
            .map(|n| input(ctx).default_bindings(&n))
            .unwrap_or_default()
    }
    /// Put an action's bindings back as the action map has them.
    #[gobo(values, sig = "(action: Action)")]
    pub fn reset_bindings(ctx: &mut HostCtx, a: Value) {
        if let Some(name) = action_name(ctx, &a) {
            ctx.world().resource_mut::<GoboInput>().reset(&name);
        }
    }
    /// The keys of one direction of an action's WASD-style binding, as text (`"KeyW,ArrowUp"`;
    /// `""` when the action has no such direction): `input::slot(Action::Move, "up")`.
    #[gobo(values, sig = "(action: Action, slot: string) -> string")]
    pub fn slot(ctx: &mut HostCtx, a: Value, slot: String) -> String {
        action_name(ctx, &a)
            .and_then(|n| input(ctx).slot(&n, &slot))
            .map(|v| v.join(","))
            .unwrap_or_default()
    }
    /// The bindings of an action, in the spelling `rebind` takes (for a controls screen).
    #[gobo(values, sig = "(action: Action) -> [string]")]
    pub fn bindings(ctx: &mut HostCtx, a: Value) -> Vec<String> {
        action_name(ctx, &a)
            .map(|n| input(ctx).bindings(&n))
            .unwrap_or_default()
    }
}

/// The number of the action an `Action` value names (the value trampolines get an enum as
/// `Value::Enum`).
impl InputApi {
    fn context(ctx: &mut HostCtx, name: &str, on: bool) -> Result<(), String> {
        let world = ctx.world();
        let mut inp = world.resource_mut::<GoboInput>();
        if inp.set_context(name, on) {
            return Ok(());
        }
        let known = inp.contexts();
        Err(if known.is_empty() {
            format!("no input context `{name}`: the action map's actions name no `context`")
        } else {
            format!(
                "no input context `{name}`: the action map has {}",
                known.join(", ")
            )
        })
    }
}

fn action_ix(ctx: &HostCtx, a: &Value) -> Option<usize> {
    match a {
        Value::Enum { variant, .. } => input(ctx).index(variant),
        Value::Int(i) => Some(*i as usize),
        _ => None,
    }
}

fn action_name(ctx: &HostCtx, a: &Value) -> Option<String> {
    action_ix(ctx, a).and_then(|i| name_of(ctx, i as i64))
}
