//! `ui::glide` (not `tween`: the language already has `tween` and `animate` for the variables of coroutines, and a call named like one of them reads as a wait): a widget's position, size or colour moving from one value to another over a time, in steps (`steps: 3` is three
//! frames of a pixel game, not a smooth slide). A tween on a property that is already moving replaces it. With `ui::set_calm(true)`
//! (the "Calm menus" setting) every tween jumps to its end at once.
use super::*;

/// What a tween moves.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Prop {
    Left,
    Top,
    Width,
    Height,
    /// The alpha of the widget's own background (0 to 1).
    Opacity,
    Background,
    TextColor,
    BorderColor,
}

impl Prop {
    pub fn parse(name: &str) -> Option<Prop> {
        Some(match name {
            "left" => Prop::Left,
            "top" => Prop::Top,
            "width" => Prop::Width,
            "height" => Prop::Height,
            "opacity" => Prop::Opacity,
            "background" => Prop::Background,
            "color" => Prop::TextColor,
            "border_color" => Prop::BorderColor,
            _ => return None,
        })
    }
    fn is_colour(self) -> bool {
        matches!(self, Prop::Background | Prop::TextColor | Prop::BorderColor)
    }
}

#[derive(Clone, Copy, Debug)]
enum Span {
    Number(f32, f32),
    Colour(Srgba, Srgba),
}

#[derive(Clone, Copy, Debug)]
struct Item {
    prop: Prop,
    span: Span,
    time: f32,
    seconds: f32,
    steps: u32,
}

/// The tweens a widget is running.
#[derive(Component, Default, Debug)]
pub struct UiTween {
    items: Vec<Item>,
}

impl UiTween {
    /// Is this property moving?
    pub fn moving(&self, prop: Prop) -> bool {
        self.items.iter().any(|i| i.prop == prop)
    }
    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }
}

/// "Calm menus": every tween is instant.
#[derive(Resource, Default, Debug)]
pub struct UiCalm(pub bool);

/// Adds a tween of a number (pixels, or 0 to 1 for the opacity).
pub fn start_number(
    world: &mut World,
    node: Entity,
    prop: Prop,
    from: f32,
    to: f32,
    seconds: f32,
    steps: u32,
) {
    add(
        world,
        node,
        Item {
            prop,
            span: Span::Number(from, to),
            time: 0.0,
            seconds,
            steps,
        },
    );
}

/// Adds a tween of a colour (`#rrggbb` or `#rrggbbaa`).
pub fn start_colour(
    world: &mut World,
    node: Entity,
    prop: Prop,
    from: &str,
    to: &str,
    seconds: f32,
    steps: u32,
) -> Result<(), String> {
    if !prop.is_colour() {
        return Err("that property is not a colour".into());
    }
    let parse = |t: &str| {
        Srgba::hex(t.trim_start_matches('#')).map_err(|e| format!("`{t}` is not a colour: {e}"))
    };
    add(
        world,
        node,
        Item {
            prop,
            span: Span::Colour(parse(from)?, parse(to)?),
            time: 0.0,
            seconds,
            steps,
        },
    );
    Ok(())
}

fn add(world: &mut World, node: Entity, item: Item) {
    let calm = world.get_resource::<UiCalm>().is_some_and(|c| c.0);
    let Ok(mut em) = world.get_entity_mut(node) else {
        return;
    };
    if em.get::<UiTween>().is_none() {
        em.insert(UiTween::default());
    }
    let mut t = em.get_mut::<UiTween>().expect("just inserted");
    t.items.retain(|i| i.prop != item.prop);
    t.items.push(Item {
        seconds: if calm { 0.0 } else { item.seconds },
        ..item
    });
}

/// The share of the way a tween has made after `time` of `seconds`, in `steps` steps.
pub fn stepped(time: f32, seconds: f32, steps: u32) -> f32 {
    if seconds <= 0.0 || time >= seconds {
        return 1.0;
    }
    let t = (time / seconds).clamp(0.0, 1.0);
    if steps == 0 {
        return t;
    }
    // the first step happens at once, the last one a step before the end
    (((t * steps as f32).floor() + 1.0) / steps as f32).min(1.0)
}

/// Moves every tween on, writes what it gives, and drops the ones that arrived.
#[allow(clippy::type_complexity)]
#[allow(clippy::too_many_arguments)]
pub fn run(
    time: Res<Time<Real>>,
    mut tweens: Query<(Entity, &mut UiTween)>,
    mut nodes: Query<&mut Node>,
    mut backgrounds: Query<&mut BackgroundColor>,
    mut texts: Query<&mut TextColor>,
    mut borders: Query<&mut BorderColor>,
    mut bases: Query<&mut crate::widgets::UiBase>,
    mut commands: Commands,
) {
    let dt = time.delta_secs();
    for (e, mut tw) in &mut tweens {
        for it in &mut tw.items {
            it.time += dt;
            let k = stepped(it.time, it.seconds, it.steps);
            match it.span {
                Span::Number(a, b) => {
                    let v = a + (b - a) * k;
                    match it.prop {
                        Prop::Left | Prop::Top | Prop::Width | Prop::Height => {
                            if let Ok(mut n) = nodes.get_mut(e) {
                                let px = Val::Px(v);
                                let field = match it.prop {
                                    Prop::Left => &mut n.left,
                                    Prop::Top => &mut n.top,
                                    Prop::Width => &mut n.width,
                                    _ => &mut n.height,
                                };
                                if *field != px {
                                    *field = px;
                                }
                            }
                        }
                        Prop::Opacity => {
                            if let Ok(mut bg) = backgrounds.get_mut(e) {
                                let want = bg.0.with_alpha(v.clamp(0.0, 1.0));
                                if bg.0 != want {
                                    bg.0 = want;
                                }
                                if let Ok(mut base) = bases.get_mut(e) {
                                    base.0 = base.0.with_alpha(v.clamp(0.0, 1.0));
                                }
                            }
                        }
                        _ => {}
                    }
                }
                Span::Colour(a, b) => {
                    let mix = |x: f32, y: f32| x + (y - x) * k;
                    let c: Color = Srgba::new(
                        mix(a.red, b.red),
                        mix(a.green, b.green),
                        mix(a.blue, b.blue),
                        mix(a.alpha, b.alpha),
                    )
                    .into();
                    match it.prop {
                        Prop::Background => {
                            if let Ok(mut bg) = backgrounds.get_mut(e)
                                && bg.0 != c
                            {
                                bg.0 = c;
                            }
                            if let Ok(mut base) = bases.get_mut(e) {
                                base.0 = c;
                            }
                        }
                        Prop::TextColor => {
                            if let Ok(mut t) = texts.get_mut(e)
                                && t.0 != c
                            {
                                t.0 = c;
                            }
                        }
                        Prop::BorderColor => {
                            if let Ok(mut b) = borders.get_mut(e) {
                                let want = BorderColor::all(c);
                                if *b != want {
                                    *b = want;
                                }
                            }
                        }
                        _ => {}
                    }
                }
            }
        }
        tw.items.retain(|i| i.time < i.seconds);
        if tw.items.is_empty() {
            commands.entity(e).remove::<UiTween>();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::stepped;

    #[test]
    fn a_tween_moves_in_whole_steps_and_ends_exactly() {
        // three steps over 0.3 s: a third at once, two thirds at 0.1 s, the end at 0.2 s on
        assert!((stepped(0.0, 0.3, 3) - 1.0 / 3.0).abs() < 1e-6);
        assert!((stepped(0.05, 0.3, 3) - 1.0 / 3.0).abs() < 1e-6);
        assert!((stepped(0.12, 0.3, 3) - 2.0 / 3.0).abs() < 1e-6);
        assert!((stepped(0.25, 0.3, 3) - 1.0).abs() < 1e-6);
        assert_eq!(stepped(0.3, 0.3, 3), 1.0);
        assert_eq!(stepped(5.0, 0.3, 3), 1.0);
    }

    #[test]
    fn a_tween_of_no_time_arrives_at_once_and_zero_steps_is_smooth() {
        assert_eq!(stepped(0.0, 0.0, 4), 1.0);
        assert!((stepped(0.15, 0.3, 0) - 0.5).abs() < 1e-6);
    }
}
