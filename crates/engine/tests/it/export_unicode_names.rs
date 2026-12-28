//! Texture sets named in any alphabet export files of their own

use serde_json::json;
use texturecraft_engine::geom::primitives;
use texturecraft_engine::{Session, execute};

#[test]
fn texture_sets_with_non_latin_names_of_one_length_each_export_their_files() {
    let mut session = Session::new_project("t", primitives::material_ball().unwrap(), "builtin:material_ball", None, 128).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let names = ["身体", "头发"];
    for (index, name) in names.iter().enumerate() {
        execute(&mut session, "textureSet.rename", &json!({"ts": index, "name": name})).unwrap();
    }
    let result = execute(&mut session, "file.exportTextures", &json!({"dir": dir.path()})).unwrap();

    let written: Vec<String> = std::fs::read_dir(dir.path()).unwrap().map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned()).collect();
    let file_count = |name: &str| written.iter().filter(|file| file.contains(name)).count();
    assert!(file_count(names[0]) > 0, "{written:?} {result}");
    assert_eq!(file_count(names[0]), file_count(names[1]), "{written:?} {result}");
}
