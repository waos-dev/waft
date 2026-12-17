//! Encoding and decoding of Android SAF [`Bookmark`] payloads.
//!
//! Pure byte codec so it compiles and tests on every host.

use waft_embedder::{Bookmark, FileDialogError};

const FILE_PREFIX: &[u8] = b"waft-android-file:v1\0";
const TREE_PREFIX: &[u8] = b"waft-android-tree:v1\0";

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum AndroidBookmark {
    File(String),
    Tree(String),
}

pub(crate) fn encode_file(uri: &str) -> Bookmark {
    let mut bytes = Vec::with_capacity(FILE_PREFIX.len() + uri.len());
    bytes.extend_from_slice(FILE_PREFIX);
    bytes.extend_from_slice(uri.as_bytes());
    Bookmark::from_bytes(bytes)
}

pub(crate) fn encode_tree(tree_uri: &str) -> Bookmark {
    let mut bytes = Vec::with_capacity(TREE_PREFIX.len() + tree_uri.len());
    bytes.extend_from_slice(TREE_PREFIX);
    bytes.extend_from_slice(tree_uri.as_bytes());
    Bookmark::from_bytes(bytes)
}

pub(crate) fn decode(bookmark: &Bookmark) -> Result<AndroidBookmark, FileDialogError> {
    let bytes = bookmark.as_bytes();
    if let Some(rest) = bytes.strip_prefix(FILE_PREFIX) {
        let uri = std::str::from_utf8(rest)
            .ok()
            .filter(|uri| !uri.is_empty())
            .ok_or_else(|| FileDialogError::Failed("invalid Android file bookmark".to_owned()))?;
        return Ok(AndroidBookmark::File(uri.to_owned()));
    }
    if let Some(rest) = bytes.strip_prefix(TREE_PREFIX) {
        let uri = std::str::from_utf8(rest)
            .ok()
            .filter(|uri| !uri.is_empty())
            .ok_or_else(|| FileDialogError::Failed("invalid Android folder bookmark".to_owned()))?;
        return Ok(AndroidBookmark::Tree(uri.to_owned()));
    }
    Err(FileDialogError::Failed(
        "unrecognized Android bookmark".to_owned(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_bookmark_roundtrips() {
        let uri = "content://com.android.externalstorage.documents/document/primary%3Anotes.md";
        let encoded = encode_file(uri);
        assert_eq!(
            decode(&encoded).unwrap(),
            AndroidBookmark::File(uri.to_owned())
        );
    }

    #[test]
    fn tree_bookmark_roundtrips() {
        let uri = "content://com.android.externalstorage.documents/tree/primary%3AProjects";
        let encoded = encode_tree(uri);
        assert_eq!(
            decode(&encoded).unwrap(),
            AndroidBookmark::Tree(uri.to_owned())
        );
    }

    #[test]
    fn rejects_empty_and_unknown_bookmarks() {
        assert!(decode(&Bookmark::from_bytes(Vec::new())).is_err());
        assert!(decode(&Bookmark::from_bytes(FILE_PREFIX.to_vec())).is_err());
        assert!(decode(&Bookmark::from_bytes(b"other:v1\0abc".to_vec())).is_err());
    }
}
