//! The font of text that names none. Bevy's own has the letters of English and no other (`ç`, `ã` and `é` are boxes), and text
//! that is in no document (a package's message, a label made in Rust) has no class to name a better one.
//!
//! A token called `font` in a style sheet of the game is that font: `tokens: { "font": "fonts/FiraSans-Regular.ttf" }`. Classes
//! may name it too (`font: "$font"`). Of a fallback chain it is the last, the one that is there for the letters the others lack.
use bevy::asset::AssetId;
use bevy::prelude::*;
use prism_scene::value::Value;

use crate::GoboUi;

fn path_in(v: &Value) -> Option<&str> {
    match v {
        Value::Str(s) => Some(s),
        Value::List(l) => l.iter().rev().find_map(path_in),
        _ => None,
    }
}

/// Puts the game's font in the place of Bevy's.
pub(crate) fn of_the_game(ui: Option<ResMut<GoboUi>>, fonts: Option<ResMut<Assets<Font>>>) {
    let (Some(mut ui), Some(mut fonts)) = (ui, fonts) else {
        return;
    };
    // (a sheet that cannot be read is told about when a document uses it)
    let path = ui.sheets.clone().iter().rev().find_map(|s| {
        let sheet = ui.sheet(s).ok()?;
        path_in(sheet.token("font")?).map(str::to_string)
    });
    let Some(path) = path else { return };
    match gobo_core::vfs::read(&ui.root.join(&path)) {
        Ok(bytes) => {
            let _ = fonts.insert(AssetId::default(), Font::from_bytes(bytes));
        }
        Err(e) => warn!("ui: the font {path} of the style sheet: {e}"),
    }
}
