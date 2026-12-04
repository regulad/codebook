use std::path::Path;
use std::sync::Arc;

use codebook::errors::DictModificationError;
use codebook::{Codebook, queries::LanguageType};
use codebook_config::{
    CodebookConfigFile, CodebookConfigMemory, ConfigSettings, CustomDictionariesEntry,
};

use super::utils::{example_file_path, make_codebook};

const CUSTOM_WORD: &str = "mycustomcorrectword";

/// A codebook whose config defines `my_dict` from the example word list and
/// uses the given dictionaries. The definition comes from no file, so its
/// relative path resolves against the cwd (the crate directory).
fn get_processor(dictionaries: &[&str]) -> Codebook {
    let settings = ConfigSettings {
        dictionaries: dictionaries.iter().map(|d| d.to_string()).collect(),
        custom_dictionaries_definitions: vec![CustomDictionariesEntry {
            name: "my_dict".to_owned(),
            path: example_file_path("custom_dict.txt"),
            ..Default::default()
        }],
        ..Default::default()
    };
    make_codebook(Arc::new(CodebookConfigMemory::new(settings)))
}

/// Load the project config in `dir`, kept apart from the user's own global
/// config.
fn load_project(dir: &Path, config: &str) -> Codebook {
    std::fs::write(dir.join("codebook.toml"), config).unwrap();
    let config = CodebookConfigFile::load_with_overrides(
        Some(dir),
        Some(dir.join("no-global-config.toml")),
        None,
    )
    .unwrap();
    make_codebook(Arc::new(config))
}

/// Load the project in `project_dir`, which has no config of its own, with
/// `config` as the global config, written to `global_dir`.
fn load_with_global(project_dir: &Path, global_dir: &Path, config: &str) -> Codebook {
    let global_config_path = global_dir.join("codebook.toml");
    std::fs::write(&global_config_path, config).unwrap();
    let config =
        CodebookConfigFile::load_with_overrides(Some(project_dir), Some(global_config_path), None)
            .unwrap();
    make_codebook(Arc::new(config))
}

/// A global definition of the LTeX+ word list every project keeps.
const GLOBAL_PROJECT_WORDS: &str = r#"
dictionaries = ["en_us", "project-words"]

[[custom_dictionaries_definitions]]
name = "project-words"
path = ".vscode/ltex.dictionary.en-US.txt"
relative_to = "project"
allow_add_words = true
"#;

fn flagged(processor: &Codebook, text: &str, path: &str) -> Vec<String> {
    let mut words: Vec<String> = processor
        .spell_check(text, Some(LanguageType::Text), Some(path))
        .into_iter()
        .map(|r| r.word)
        .collect();
    words.sort();
    words
}

#[test]
fn test_custom_dict_unused_if_not_added_to_dicts() {
    let processor = get_processor(&["en_us"]);
    let misspelled = processor.spell_check(CUSTOM_WORD, Some(LanguageType::Text), None);

    assert_eq!(misspelled[0].word, CUSTOM_WORD);
}

#[test]
fn test_custom_dict_used_if_added_to_dicts() {
    let processor = get_processor(&["en_us", "my_dict"]);
    let misspelled = processor.spell_check(CUSTOM_WORD, Some(LanguageType::Text), None);

    // active custom dict
    assert!(misspelled.is_empty());
}

#[test]
fn test_custom_dict_alone_enables_checking() {
    // A word list is never a primary dictionary, but a config naming no
    // primary one is taken at face value: the list alone is enough to check.
    let processor = get_processor(&["my_dict"]);
    let text = format!("{CUSTOM_WORD} wrold");

    assert!(processor.primary_dictionary_available());
    assert_eq!(flagged(&processor, &text, "notes.txt"), ["wrold"]);
}

#[test]
fn test_custom_dict_through_overrides() {
    let temp_dir = tempfile::TempDir::new().unwrap();
    std::fs::create_dir(temp_dir.path().join(".vscode")).unwrap();
    // LTeX+'s format: one word per line, no comments
    std::fs::write(
        temp_dir.path().join(".vscode/ltex.dictionary.en-US.txt"),
        "Zorbix\nqwizzle\n",
    )
    .unwrap();
    let processor = load_project(
        temp_dir.path(),
        r#"
        [[custom_dictionaries_definitions]]
        name = "LTeX"
        path = ".vscode/ltex.dictionary.en-US.txt"

        [[overrides]]
        paths = ["docs/**"]
        extra_dictionaries = ["ltex"]

        [[overrides]]
        paths = ["notes/**"]
        dictionaries = ["en_us", "LTeX"]
        "#,
    );

    // Lookups ignore case, as for every word list
    let text = "zorbix ZORBIX Qwizzle wrold";
    assert_eq!(
        flagged(&processor, text, "src/main.txt"),
        ["Qwizzle", "ZORBIX", "wrold", "zorbix"]
    );
    assert_eq!(flagged(&processor, text, "docs/guide.txt"), ["wrold"]);
    assert_eq!(flagged(&processor, text, "notes/todo.txt"), ["wrold"]);
}

#[test]
fn test_missing_custom_dict_is_skipped() {
    let temp_dir = tempfile::TempDir::new().unwrap();
    let processor = load_project(
        temp_dir.path(),
        r#"
        dictionaries = ["en_us", "missing"]

        [[custom_dictionaries_definitions]]
        name = "missing"
        path = "missing.txt"
        "#,
    );

    assert_eq!(flagged(&processor, "hello wrold", "notes.txt"), ["wrold"]);

    // It's picked up once it appears
    std::fs::write(temp_dir.path().join("missing.txt"), "wrold\n").unwrap();
    assert!(processor.reload_custom_dictionaries());
    assert!(flagged(&processor, "hello wrold", "notes.txt").is_empty());
}

#[test]
fn test_add_word_to_custom_dict() {
    let temp_dir = tempfile::TempDir::new().unwrap();
    let words_path = temp_dir.path().join("words.txt");
    // No line ending after the last word
    std::fs::write(&words_path, "zorbix").unwrap();
    let processor = load_project(
        temp_dir.path(),
        r#"
        dictionaries = ["en_us", "project", "readonly"]

        [[custom_dictionaries_definitions]]
        name = "project"
        path = "words.txt"
        allow_add_words = true

        [[custom_dictionaries_definitions]]
        name = "readonly"
        path = "words.txt"
        "#,
    );
    assert_eq!(
        flagged(&processor, "zorbix qwizzle", "notes.txt"),
        ["qwizzle"]
    );

    processor
        .add_word_to_custom_dictionary("qwizzle", "project")
        .unwrap();
    assert_eq!(
        std::fs::read_to_string(&words_path).unwrap(),
        "zorbix\nqwizzle\n"
    );
    assert!(flagged(&processor, "zorbix qwizzle", "notes.txt").is_empty());

    assert!(matches!(
        processor.add_word_to_custom_dictionary("Qwizzle", "project"),
        Err(DictModificationError::WordAlreadyExists(_))
    ));
    assert!(matches!(
        processor.add_word_to_custom_dictionary("blorp", "readonly"),
        Err(DictModificationError::AddingWordsNotAllowed(_))
    ));
    assert!(matches!(
        processor.add_word_to_custom_dictionary("blorp", "undefined"),
        Err(DictModificationError::UnknownDictID(_))
    ));
}

#[test]
fn test_global_project_relative_dict_reads_and_adds_to_project_file() {
    let global_dir = tempfile::TempDir::new().unwrap();
    let project_dir = tempfile::TempDir::new().unwrap();
    std::fs::create_dir(project_dir.path().join(".vscode")).unwrap();
    let words_path = project_dir.path().join(".vscode/ltex.dictionary.en-US.txt");
    std::fs::write(&words_path, "Zorbix\n").unwrap();
    let processor = load_with_global(project_dir.path(), global_dir.path(), GLOBAL_PROJECT_WORDS);

    assert_eq!(
        flagged(&processor, "zorbix qwizzle", "notes.txt"),
        ["qwizzle"]
    );

    // Added words go to the project's file, not beside the global config
    processor
        .add_word_to_custom_dictionary("qwizzle", "project-words")
        .unwrap();
    assert_eq!(
        std::fs::read_to_string(&words_path).unwrap(),
        "Zorbix\nqwizzle\n"
    );
    assert!(flagged(&processor, "zorbix qwizzle", "notes.txt").is_empty());
    assert!(!global_dir.path().join(".vscode").exists());
}

#[test]
fn test_global_project_relative_dict_missing_in_project_is_skipped() {
    let global_dir = tempfile::TempDir::new().unwrap();
    let project_dir = tempfile::TempDir::new().unwrap();
    let processor = load_with_global(project_dir.path(), global_dir.path(), GLOBAL_PROJECT_WORDS);

    // Checking goes on with the other dictionaries
    assert!(processor.primary_dictionary_available());
    assert_eq!(flagged(&processor, "hello zorbix", "notes.txt"), ["zorbix"]);

    // Adding a word fails without creating the file
    assert!(matches!(
        processor.add_word_to_custom_dictionary("zorbix", "project-words"),
        Err(DictModificationError::WriteFailed(_))
    ));
    assert!(!project_dir.path().join(".vscode").exists());
}
