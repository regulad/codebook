use thiserror::Error;

/// Failure to add a word to a custom dictionary.
#[derive(Error, Debug)]
pub enum DictModificationError {
    #[error("failed to write to the dictionary file: {0}")]
    WriteFailed(#[from] std::io::Error),

    #[error("the word '{0}' is already in the dictionary")]
    WordAlreadyExists(String),

    #[error("no custom dictionary named '{0}' is defined")]
    UnknownDictID(String),

    #[error("custom dictionary '{0}' doesn't allow adding words (allow_add_words = false)")]
    AddingWordsNotAllowed(String),
}
