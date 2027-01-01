//! The readable font: a standard of the UI layer, so that any screen has it for free.
//!
//! **The rule.** Hold Shift (or the key of the action `readable` of the game's input map) over some UI text and it shows in a clear font (the `readable_font` of the
//! plugin) instead of the game's own; let go and it goes back. The player can also ask for it always
//! (`Readable::always`, `ui::set_readable_always`). What is swapped is the text under the pointer and the
//! rest of its *group*: the nearest panel (a node with a background) above it, or else its parent, so a
//! card reads in one face. Keyboard focus (a text input) counts as hover.
//!
//! **Opting out.** Writing that belongs to the world (a book, a note, a seal, calligraphy) is *diegetic*:
//! its legibility is the writer's and the item's quality, so the swap never touches it.
//! - in a document or a style class: `"UiWidget": ( kind: Text, diegetic: true )`, or `diegetic: true` in a class;
//! - in a props string: `ui::text(line, "diegetic: true")`;
//! - from Rust: the [`Diegetic`] marker on the text or any node above it.
//!
//! `readable_on_shift: false` (widget or class) keeps one widget in the game's font; both flags hold for
//! the widgets below it as well. Every other UI text has the swap on by default.
//!
//! **Text that is not a `Text` node** (a paper label drawn into the low-resolution world, a sheet painted
//! by code) cannot change its font in place. For those, [`Readable::card`] draws a [`CardSpec`] as a
//! real UI card at full resolution, and [`Readable::reading_over`] tells a painter when to switch.
use bevy::prelude::*;
use bevy::text::{FontSize, FontSmoothing, FontSource};
use bevy::ui::{ComputedNode, ComputedUiRenderTargetInfo, UiGlobalTransform};
use bevy::window::PrimaryWindow;
use prism_scene::ui_components::{UiRoot, UiWidget};
use std::collections::HashMap;

use crate::widgets::UiFocus;

/// The systems that read Shift and the pointer, then swap the fonts: order yours `.before` it to fix the pointer, `.after` it to read `Readable`.
#[derive(SystemSet, Clone, Debug, PartialEq, Eq, Hash)]
pub struct ReadableSet;

/// The world's own writing: the swap never touches a text with this on it or on a node above it.
#[derive(Component, Default, Clone, Copy, Debug)]
pub struct Diegetic;

/// What a swapped text was before.
#[derive(Component, Clone)]
struct Swapped {
    font: FontSource,
    size: FontSize,
    smoothing: FontSmoothing,
}

/// A backing plate put behind readable text that stands on the bare world: what the node was before.
#[derive(Component, Clone)]
struct Plate {
    padding: UiRect,
    radius: BorderRadius,
    background: Option<BackgroundColor>,
}

/// One row of a [`CardSpec`].
#[derive(Clone, Debug, PartialEq)]
pub struct CardLine {
    pub text: String,
    pub colour: Color,
    /// The row under the pointer or the cursor: drawn on a dark band.
    pub hot: bool,
    /// A thin rule under it.
    pub rule: bool,
}

impl CardLine {
    pub fn new(text: impl Into<String>, colour: Color) -> CardLine {
        CardLine {
            text: text.into(),
            colour,
            hot: false,
            rule: false,
        }
    }
}

/// A paper card drawn as UI at full resolution: where its top left corner would be (logical pixels, y down),
/// and its rows.
#[derive(Clone, Debug, PartialEq)]
pub struct CardSpec {
    /// The point of the card that sits at `at`: (0, 0) its top left corner, (0, 1) its bottom left.
    pub pivot: Vec2,
    pub at: Vec2,
    pub lines: Vec<CardLine>,
    pub size: f32,
    pub paper: Color,
    pub edge: Color,
    pub hot_paper: Color,
    pub min_width: f32,
}

impl CardSpec {
    pub fn new(at: Vec2, lines: Vec<CardLine>) -> CardSpec {
        CardSpec {
            pivot: Vec2::ZERO,
            at,
            lines,
            size: 25.0,
            paper: Color::srgb_u8(0xe8, 0xd8, 0xb8),
            edge: Color::srgb_u8(0x97, 0x83, 0x62),
            hot_paper: Color::srgb_u8(0x2a, 0x26, 0x22),
            min_width: 0.0,
        }
    }
}

/// A line of text drawn as UI at a place on the screen: what a painter that draws text into a sheet shows instead
/// while the readable font is on (the sheet leaves that text out).
#[derive(Clone, Debug, PartialEq)]
pub struct TextRun {
    pub text: String,
    /// Its top left corner (logical pixels, y down).
    pub at: Vec2,
    /// The size the text had in the sheet, in logical pixels: it is drawn at the readable size for it.
    pub size: f32,
    pub colour: Color,
    /// The width it wraps at (0: one line).
    pub wrap: f32,
    /// A plate behind it, so that it reads on whatever the sheet shows there.
    pub plate: Option<Color>,
}

#[derive(Component)]
struct RunsNode {
    key: &'static str,
    shown: Vec<TextRun>,
}

/// Where a card and its rows ended up (logical pixels, y down), measured after layout.
#[derive(Clone, Debug, Default)]
pub struct CardRects {
    pub card: Rect,
    pub rows: Vec<Rect>,
}

#[derive(Component)]
struct CardNode {
    key: &'static str,
    shown: Option<CardSpec>,
}

#[derive(Component)]
struct CardRow(usize);

/// The readable font: its settings, and what the UI knows of the pointer.
#[derive(Resource)]
pub struct Readable {
    /// The clear font (loaded by the plugin from `readable_font`).
    pub font: Option<Handle<Font>>,
    /// The player's choice to have it everywhere ("Readable font always").
    pub always: bool,
    /// How much bigger the clear font is drawn than the text it replaces.
    pub scale: f32,
    /// A pixel font is crisp only at multiples of its grid: the size it is drawn at is rounded to this many
    /// logical pixels (VT323: 25, one screen pixel for each of its pixels), never less than one step.
    pub grid: f32,
    /// Shift is held.
    pub shift: bool,
    /// A pointer fixed by a test or a script: logical pixels from the middle of the screen, y up.
    pub pointer_override: Option<Vec2>,
    pointer: Option<Vec2>,
    screen: Vec2,
    factor: f32,
    group: Option<Entity>,
    cards: HashMap<&'static str, CardSpec>,
    rects: HashMap<&'static str, CardRects>,
    runs: HashMap<&'static str, (i32, Vec<TextRun>)>,
}

impl Default for Readable {
    fn default() -> Self {
        Readable {
            font: None,
            always: false,
            scale: 1.0,
            grid: 25.0,
            shift: false,
            pointer_override: None,
            pointer: None,
            screen: Vec2::new(1280.0, 720.0),
            factor: 1.0,
            group: None,
            cards: HashMap::new(),
            rects: HashMap::new(),
            runs: HashMap::new(),
        }
    }
}

impl Readable {
    /// The size the clear font is drawn at for a text of `px`.
    pub fn size_for(&self, px: f32) -> f32 {
        if self.grid <= 0.0 {
            return px * self.scale;
        }
        ((px * self.scale / self.grid).round().max(1.0)) * self.grid
    }

    /// Is the readable font loaded (a game may draw a card in it whether or not the player asked for it)?
    pub fn has_font(&self) -> bool {
        self.font.is_some()
    }

    /// Is the readable font asked for at all right now (always, or Shift held)?
    pub fn wants(&self) -> bool {
        self.font.is_some() && (self.always || self.shift)
    }

    /// Is some UI text showing in it now?
    pub fn showing(&self) -> bool {
        self.font.is_some() && (self.always || self.group.is_some())
    }

    /// Where the pointer is: logical pixels from the top left, y down.
    pub fn pointer(&self) -> Option<Vec2> {
        self.pointer
    }

    /// The size of the screen the UI is drawn on, in logical pixels.
    pub fn screen(&self) -> Vec2 {
        self.screen
    }

    /// Is the pointer over this rectangle (logical pixels, y down)?
    pub fn over(&self, rect: Rect) -> bool {
        self.pointer.is_some_and(|p| rect.contains(p))
    }

    /// Should something painted in this rectangle (a sheet of text) use the clear font now: it is
    /// always asked for, or Shift is held with the pointer over it.
    pub fn reading_over(&self, rect: Rect) -> bool {
        self.font.is_some() && (self.always || (self.shift && self.over(rect)))
    }

    /// Asks for a card to be drawn this frame (and every frame it should stay). It shows only when this is called.
    pub fn card(&mut self, key: &'static str, spec: CardSpec) {
        self.cards.insert(key, spec);
    }

    /// Asks for these lines of text to be drawn as UI this frame (and every frame they should stay), over a sheet
    /// whose own text was left out; `z` is their global z index (above the sheet's).
    pub fn runs(&mut self, key: &'static str, z: i32, runs: Vec<TextRun>) {
        self.runs.insert(key, (z, runs));
    }

    /// Where the card of `key` was drawn last frame, if it was.
    pub fn card_rects(&self, key: &'static str) -> Option<&CardRects> {
        self.rects.get(key)
    }
}

fn read_input(
    keys: Option<Res<ButtonInput<KeyCode>>>,
    actions: Option<Res<bevy_gobo::GoboInput>>,
    windows: Query<&Window, With<PrimaryWindow>>,
    targets: Query<&ComputedUiRenderTargetInfo>,
    mut r: ResMut<Readable>,
) {
    // the game's action map may name the key (an action called `readable`, outside any context); without it, Shift
    r.shift = match actions.as_deref().and_then(|a| a.state("readable")) {
        Some(state) => state.pressed,
        None => {
            keys.is_some_and(|k| k.pressed(KeyCode::ShiftLeft) || k.pressed(KeyCode::ShiftRight))
        }
    };
    let window = windows.single().ok();
    let (factor, screen) = match targets.iter().find(|t| t.physical_size().x > 0) {
        Some(t) => (t.scale_factor(), t.logical_size()),
        None => match window {
            Some(w) => (w.scale_factor(), Vec2::new(w.width(), w.height())),
            None => (1.0, r.screen),
        },
    };
    r.factor = factor;
    r.screen = screen;
    r.pointer = match r.pointer_override {
        Some(o) => Some(Vec2::new(o.x + screen.x / 2.0, screen.y / 2.0 - o.y)),
        None => window.and_then(|w| w.cursor_position()),
    };
}

/// The panel a text belongs to: the nearest node above it with a background, or else its parent.
fn group_of(
    e: Entity,
    parents: &Query<&ChildOf>,
    backgrounds: &Query<&BackgroundColor>,
    roots: &Query<(), With<UiRoot>>,
) -> Entity {
    let Ok(first) = parents.get(e).map(|p| p.parent()) else {
        return e;
    };
    let mut cur = first;
    loop {
        if backgrounds.get(cur).is_ok_and(|b| b.0.alpha() > 0.05) {
            return cur;
        }
        if roots.contains(cur) {
            return first;
        }
        match parents.get(cur) {
            Ok(p) => cur = p.parent(),
            Err(_) => return first,
        }
    }
}

fn is_under(e: Entity, group: Entity, parents: &Query<&ChildOf>) -> bool {
    let mut cur = e;
    loop {
        if cur == group {
            return true;
        }
        match parents.get(cur) {
            Ok(p) => cur = p.parent(),
            Err(_) => return false,
        }
    }
}

fn diegetic_or_opted_out(
    e: Entity,
    parents: &Query<&ChildOf>,
    widgets: &Query<&UiWidget>,
    diegetic: &Query<(), With<Diegetic>>,
) -> bool {
    let mut cur = e;
    loop {
        if diegetic.contains(cur) {
            return true;
        }
        if let Ok(w) = widgets.get(cur)
            && (w.diegetic || !w.readable_on_shift)
        {
            return true;
        }
        match parents.get(cur) {
            Ok(p) => cur = p.parent(),
            Err(_) => return false,
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn swap_text(
    mut r: ResMut<Readable>,
    focus: Option<Res<UiFocus>>,
    mut texts: Query<(Entity, &mut TextFont, Option<&Swapped>), With<Text>>,
    nodes: Query<(&ComputedNode, &UiGlobalTransform, &InheritedVisibility)>,
    parents: Query<&ChildOf>,
    widgets: Query<&UiWidget>,
    diegetic: Query<(), With<Diegetic>>,
    backgrounds: Query<&BackgroundColor>,
    roots: Query<(), With<UiRoot>>,
    mut boxes: Query<&mut Node>,
    plates: Query<(Entity, &Plate)>,
    mut commands: Commands,
) {
    let Some(font) = r.font.clone() else { return };
    // the group the pointer (or the keyboard focus) is on, while Shift is held
    let mut group = None;
    if r.shift {
        let point = r.pointer.map(|p| p * r.factor);
        let hit = |e: Entity| {
            point.is_some_and(|p| {
                nodes
                    .get(e)
                    .is_ok_and(|(n, t, v)| v.get() && n.contains_point(*t, p))
            })
        };
        // the group it was on stays while the pointer is still in it, so a wider text does not drop it
        if let Some(g) = r.group
            && hit(g)
        {
            group = Some(g);
        } else if point.is_some() {
            let best = texts
                .iter()
                .filter(|(e, _, _)| hit(*e))
                .min_by(|a, b| {
                    let area = |e: Entity| {
                        nodes
                            .get(e)
                            .map_or(f32::MAX, |(n, _, _)| n.size().element_product())
                    };
                    area(a.0).total_cmp(&area(b.0))
                })
                .map(|(e, _, _)| e);
            group = best.map(|e| group_of(e, &parents, &backgrounds, &roots));
        }
        if group.is_none()
            && let Some(f) = focus.as_ref().and_then(|f| f.focused)
        {
            group = Some(f);
        }
    }
    r.group = group;
    let active = r.always || group.is_some();
    let mut plated: Vec<Entity> = Vec::new();
    if active {
        let always = r.always;
        for (e, mut tf, swapped) in &mut texts {
            let want = !diegetic_or_opted_out(e, &parents, &widgets, &diegetic)
                && (always || group.is_some_and(|g| is_under(e, g, &parents)));
            if want {
                let mut root = group_of(e, &parents, &backgrounds, &roots);
                let is_bare = |n: Entity| {
                    plates.contains(n) || !backgrounds.get(n).is_ok_and(|b| b.0.alpha() > 0.05)
                };
                // a text on the bare world gets a plate behind it, so it reads on any ground
                let mut bare = is_bare(root);
                // a container as big as the screen is no plate: the text itself gets it
                let screen = r.screen() * r.factor;
                if bare
                    && nodes.get(root).is_ok_and(|(n, _, _)| {
                        n.size().x > screen.x * 0.5 || n.size().y > screen.y * 0.5
                    })
                {
                    root = e;
                    bare = is_bare(root);
                }
                if bare && !plated.contains(&root) {
                    plated.push(root);
                }
            }
            match (want, swapped) {
                (true, None) => {
                    commands.entity(e).try_insert(Swapped {
                        font: tf.font.clone(),
                        size: tf.font_size,
                        smoothing: tf.font_smoothing,
                    });
                    tf.font = FontSource::Handle(font.clone());
                    tf.font_smoothing = FontSmoothing::None;
                    if let FontSize::Px(px) = tf.font_size {
                        tf.font_size = FontSize::Px(r.size_for(px));
                    }
                }
                (false, Some(s)) => {
                    tf.font = s.font.clone();
                    tf.font_size = s.size;
                    tf.font_smoothing = s.smoothing;
                    commands.entity(e).try_remove::<Swapped>();
                }
                _ => {}
            }
        }
    } else {
        for (e, mut tf, swapped) in &mut texts {
            if let Some(s) = swapped {
                tf.font = s.font.clone();
                tf.font_size = s.size;
                tf.font_smoothing = s.smoothing;
                commands.entity(e).try_remove::<Swapped>();
            }
        }
    }
    // plates: put behind the groups that need one, taken away from the ones that do not
    for (e, plate) in &plates {
        if plated.contains(&e) {
            continue;
        }
        if let Ok(mut node) = boxes.get_mut(e) {
            node.padding = plate.padding;
            node.border_radius = plate.radius;
        }
        match plate.background {
            Some(b) => commands.entity(e).try_insert(b),
            None => commands.entity(e).try_remove::<BackgroundColor>(),
        };
        commands.entity(e).try_remove::<Plate>();
    }
    for e in plated {
        if plates.contains(e) {
            continue;
        }
        let Ok(mut node) = boxes.get_mut(e) else {
            continue;
        };
        commands.entity(e).try_insert(Plate {
            padding: node.padding,
            radius: node.border_radius,
            background: backgrounds.get(e).ok().cloned(),
        });
        node.padding = UiRect::axes(Val::Px(10.0), Val::Px(5.0));
        node.border_radius = BorderRadius::all(Val::Px(4.0));
        commands
            .entity(e)
            .try_insert(BackgroundColor(Color::srgba_u8(0x0b, 0x1a, 0x1e, 0xe0)));
    }
}

// ---- cards: paper drawn as UI, for what cannot change its font in place

fn sync_cards(
    mut commands: Commands,
    mut r: ResMut<Readable>,
    mut cards: Query<(
        Entity,
        &mut CardNode,
        &mut Node,
        &mut Visibility,
        &ComputedNode,
    )>,
) {
    let requested = std::mem::take(&mut r.cards);
    let font = r.font.clone();
    let screen = r.screen;
    // the ones that are not asked for now hide
    for (_, c, _, mut vis, _) in &mut cards {
        if !requested.contains_key(c.key) && *vis != Visibility::Hidden {
            *vis = Visibility::Hidden;
        }
    }
    let Some(font) = font else { return };
    for (key, spec) in requested {
        let found = cards.iter_mut().find(|(_, c, _, _, _)| c.key == key);
        let entity = match found {
            Some((e, mut c, mut node, mut vis, computed)) => {
                // kept whole on the screen, by the size it had last frame (hidden until it has one)
                let size = computed.size() * computed.inverse_scale_factor();
                *vis = if size.x > 1.0 {
                    Visibility::Inherited
                } else {
                    Visibility::Hidden
                };
                let corner = spec.at - size * spec.pivot;
                let left = corner.x.min(screen.x - size.x - 6.0).max(6.0);
                let top = corner.y.min(screen.y - size.y - 6.0).max(6.0);
                node.left = Val::Px(left);
                node.top = Val::Px(top);
                node.min_width = Val::Px(spec.min_width);
                if c.shown
                    .as_ref()
                    .is_some_and(|s| s.lines == spec.lines && s.size == spec.size)
                {
                    continue;
                }
                c.shown = Some(spec.clone());
                e
            }
            None => commands
                .spawn((
                    Name::new(format!("readable card {key}")),
                    CardNode {
                        key,
                        shown: Some(spec.clone()),
                    },
                    Node {
                        position_type: PositionType::Absolute,
                        left: Val::Px(spec.at.x.max(6.0)),
                        top: Val::Px(spec.at.y.max(6.0)),
                        min_width: Val::Px(spec.min_width),
                        flex_direction: FlexDirection::Column,
                        padding: UiRect::all(Val::Px(3.0)),
                        border: UiRect::all(Val::Px(2.0)),
                        ..default()
                    },
                    BackgroundColor(spec.paper),
                    BorderColor::all(spec.edge),
                    GlobalZIndex(500),
                    Visibility::Hidden,
                ))
                .id(),
        };
        // rebuild the rows
        commands.entity(entity).despawn_related::<Children>();
        commands
            .entity(entity)
            .insert((BackgroundColor(spec.paper), BorderColor::all(spec.edge)));
        commands.entity(entity).with_children(|p| {
            for (i, l) in spec.lines.iter().enumerate() {
                p.spawn((
                    CardRow(i),
                    Node {
                        padding: UiRect::axes(Val::Px(7.0), Val::Px(2.0)),
                        border: UiRect::bottom(Val::Px(if l.rule { 1.0 } else { 0.0 })),
                        ..default()
                    },
                    BackgroundColor(if l.hot { spec.hot_paper } else { Color::NONE }),
                    BorderColor::all(spec.edge),
                ))
                .with_children(|row| {
                    row.spawn((
                        Text::new(l.text.clone()),
                        TextFont {
                            font: FontSource::Handle(font.clone()),
                            font_size: FontSize::Px(spec.size),
                            font_smoothing: FontSmoothing::None,
                            ..default()
                        },
                        TextColor(l.colour),
                        Diegetic,
                    ));
                });
            }
        });
    }
}

fn sync_runs(
    mut commands: Commands,
    mut r: ResMut<Readable>,
    mut nodes: Query<(Entity, &mut RunsNode, &mut Visibility)>,
) {
    let requested = std::mem::take(&mut r.runs);
    let Some(font) = r.font.clone() else { return };
    for (_, n, mut vis) in &mut nodes {
        if !requested.contains_key(n.key) && *vis != Visibility::Hidden {
            *vis = Visibility::Hidden;
        }
    }
    for (key, (z, runs)) in requested {
        let found = nodes.iter_mut().find(|(_, n, _)| n.key == key);
        let entity = match found {
            Some((e, mut n, mut vis)) => {
                *vis = Visibility::Inherited;
                if n.shown == runs {
                    continue;
                }
                n.shown = runs.clone();
                e
            }
            None => commands
                .spawn((
                    Name::new(format!("readable text {key}")),
                    RunsNode {
                        key,
                        shown: runs.clone(),
                    },
                    Node {
                        position_type: PositionType::Absolute,
                        left: Val::Px(0.0),
                        top: Val::Px(0.0),
                        width: Val::Percent(100.0),
                        height: Val::Percent(100.0),
                        ..default()
                    },
                    GlobalZIndex(z),
                    Visibility::Inherited,
                ))
                .id(),
        };
        commands.entity(entity).despawn_related::<Children>();
        let size_for = |px: f32| r.size_for(px);
        commands.entity(entity).with_children(|p| {
            for run in &runs {
                let mut node = Node {
                    position_type: PositionType::Absolute,
                    left: Val::Px(run.at.x),
                    top: Val::Px(run.at.y),
                    ..default()
                };
                if run.wrap > 0.0 {
                    node.max_width = Val::Px(run.wrap);
                } else {
                    node.padding = UiRect::ZERO;
                }
                if run.plate.is_some() {
                    node.padding = UiRect::axes(Val::Px(4.0), Val::Px(1.0));
                    node.left = Val::Px(run.at.x - 4.0);
                }
                let mut layout = TextLayout::default();
                if run.wrap <= 0.0 {
                    layout.linebreak = bevy::text::LineBreak::NoWrap;
                }
                let mut e = p.spawn((
                    Text::new(run.text.clone()),
                    TextFont {
                        font: FontSource::Handle(font.clone()),
                        font_size: FontSize::Px(size_for(run.size)),
                        font_smoothing: FontSmoothing::None,
                        ..default()
                    },
                    TextColor(run.colour),
                    layout,
                    node,
                    Diegetic,
                ));
                if let Some(c) = run.plate {
                    e.insert(BackgroundColor(c));
                }
            }
        });
    }
}

fn measure_cards(
    mut r: ResMut<Readable>,
    cards: Query<(
        &CardNode,
        &ComputedNode,
        &UiGlobalTransform,
        &Visibility,
        &Children,
    )>,
    rows: Query<(&CardRow, &ComputedNode, &UiGlobalTransform)>,
) {
    let mut out = HashMap::new();
    for (c, node, t, vis, kids) in &cards {
        if *vis == Visibility::Hidden {
            continue;
        }
        let rect = |n: &ComputedNode, t: &UiGlobalTransform| {
            let k = n.inverse_scale_factor();
            let centre = t.translation * k;
            Rect::from_center_size(centre, n.size() * k)
        };
        let mut row_rects: Vec<(usize, Rect)> = kids
            .iter()
            .filter_map(|k| rows.get(k).ok())
            .map(|(i, n, t)| (i.0, rect(n, t)))
            .collect();
        row_rects.sort_by_key(|(i, _)| *i);
        out.insert(
            c.key,
            CardRects {
                card: rect(node, t),
                rows: row_rects.into_iter().map(|(_, r)| r).collect(),
            },
        );
    }
    r.rects = out;
}

/// The font file the plugin loads at start.
#[derive(Resource)]
pub(crate) struct ReadableFontFile(pub std::path::PathBuf);

fn load_font(
    file: Option<Res<ReadableFontFile>>,
    fonts: Option<ResMut<Assets<Font>>>,
    mut r: ResMut<Readable>,
) {
    let (Some(file), Some(mut fonts)) = (file, fonts) else {
        return;
    };
    match gobo_core::vfs::read(&file.0) {
        Ok(bytes) => r.font = Some(fonts.add(Font::from_bytes(bytes))),
        Err(e) => warn!("ui: the readable font {}: {e}", file.0.display()),
    }
}

pub(crate) fn plugin(app: &mut App) {
    app.init_resource::<Readable>()
        .add_systems(Startup, load_font)
        .add_systems(Update, (read_input, swap_text).chain().in_set(ReadableSet))
        .add_systems(
            PostUpdate,
            (sync_cards, sync_runs).before(bevy::ui::UiSystems::Prepare),
        )
        .add_systems(PostUpdate, measure_cards.after(bevy::ui::UiSystems::Layout));
}
