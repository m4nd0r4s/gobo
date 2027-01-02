//! An exported game embeds its files as a pack in memory (the web, Android). Its save does not go there: it would be
//! gone with the app. (A test binary of its own: the pack is one for the whole process.)
use bevy::prelude::*;
use bevy_gobo::{GoboPlugin, GoboSave, GoboSavePlugin, SaveValue};

fn game(path: &std::path::Path) -> App {
    let mut app = App::new();
    app.add_plugins((
        MinimalPlugins,
        GoboPlugin,
        GoboSavePlugin::new("t").at(path),
    ));
    app
}

#[test]
fn the_save_of_a_game_with_a_pack_is_on_the_disk() {
    let dir = std::env::temp_dir().join(format!("gobo-save-pack-{}", std::process::id()));
    let path = dir.join("save.ron");
    let pack = gobo_core::vfs::encode_pack([("scripts/game.gobo", b"".as_slice())]);
    assert_eq!(gobo_core::vfs::mount_pack(&pack), Ok(1));
    let mut first = game(&path);
    let mut save = first.world_mut().resource_mut::<GoboSave>();
    save.set("best", SaveValue::Int(7));
    save.flush();
    assert!(path.is_file());
    let second = game(&path);
    assert_eq!(second.world().resource::<GoboSave>().get_int("best", 0), 7);
    let _ = std::fs::remove_dir_all(dir);
}
