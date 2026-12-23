//! "Save to Desktop" under a document's bubble: the copy of a downloaded file
//! into the Desktop folder, and what the window remembers about each message.
//!
//! What is saved is remembered for as long as the app runs only. A copy on the
//! Desktop belongs to the person, who may rename, move or delete it, so a
//! record kept across restarts would need an archive migration and could still
//! be wrong. After a restart the button offers to save again, which never
//! overwrites what is already there.

use std::collections::HashMap;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

use crate::model::{ChatId, Content};

/// The longest name written, in bytes: room for a " (12)" suffix and for a
/// deep, redirected Desktop, within what every file system takes.
const NAME_LIMIT: usize = 180;

/// Why a copy could not be saved. The window says it in its own language.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SaveError {
    /// There is no Desktop folder to save into.
    NoDesktop,
    /// The downloaded file is gone from this computer.
    SourceMissing,
    /// The Desktop does not let us write there.
    Denied,
    /// No room left on the disk.
    Full,
    /// Anything else, in the system's words.
    Other(String),
}

impl SaveError {
    fn from_io(error: &io::Error) -> Self {
        match error.kind() {
            io::ErrorKind::PermissionDenied | io::ErrorKind::ReadOnlyFilesystem => Self::Denied,
            io::ErrorKind::StorageFull | io::ErrorKind::QuotaExceeded => Self::Full,
            _ => Self::Other(error.to_string()),
        }
    }

    /// The message shown to the person.
    pub fn message(&self, locale: crate::i18n::Locale) -> String {
        use crate::i18n::gettext;
        match self {
            Self::NoDesktop => gettext(
                locale,
                "Couldn't find your Desktop folder. Use \"Save as…\" from the message menu instead.",
            )
            .into_owned(),
            Self::SourceMissing => gettext(
                locale,
                "This file is no longer on this computer. Download it again.",
            )
            .into_owned(),
            Self::Denied => gettext(
                locale,
                "Couldn't save to the Desktop: there is no permission to write there.",
            )
            .into_owned(),
            Self::Full => gettext(
                locale,
                "Couldn't save to the Desktop: there is not enough free space.",
            )
            .into_owned(),
            Self::Other(error) => gettext(locale, "Couldn't save to the Desktop: {error}")
                .replace("{error}", error),
        }
    }
}

/// The person's Desktop, where the system says it is: a folder redirected to
/// OneDrive on Windows and the XDG user directory on Linux included.
pub fn desktop_folder() -> Option<PathBuf> {
    directories::UserDirs::new().and_then(|dirs| dirs.desktop_dir().map(Path::to_path_buf))
}

/// The name a copy of an attachment takes on the Desktop. It starts from the
/// name "Save as…" would suggest and drops what a Desktop file may not have:
/// characters Windows and OneDrive refuse, dots that would hide the file or
/// vanish from it, reserved device names, and anything past `NAME_LIMIT`.
pub fn desktop_name(suggested: &str) -> String {
    let name: String = crate::safety::plain_file_name(suggested)
        .chars()
        .map(|c| match c {
            '/' | '\\' | '<' | '>' | ':' | '"' | '|' | '?' | '*' => '_',
            _ => c,
        })
        .collect();
    let name = name
        .trim_start_matches(|c: char| c == '.' || c.is_whitespace())
        .trim_end_matches(|c: char| c == '.' || c.is_whitespace());
    if name.is_empty() {
        return "attachment".to_owned();
    }
    let (stem, extension) = split_name(name);
    let device = stem.split('.').next().unwrap_or(stem).trim_end();
    let reserved = ["CON", "PRN", "AUX", "NUL"]
        .iter()
        .any(|word| device.eq_ignore_ascii_case(word))
        || (device.len() == 4
            && device.get(..3).is_some_and(|start| {
                start.eq_ignore_ascii_case("COM") || start.eq_ignore_ascii_case("LPT")
            })
            && device.ends_with(|c: char| c.is_ascii_digit()));
    let prefix = if reserved { "_" } else { "" };
    // An absurdly long extension is part of the name, not a type.
    let (stem, extension) = if extension.len() > 24 {
        (name, "")
    } else {
        (stem, extension)
    };
    let mut end = stem
        .len()
        .min(NAME_LIMIT.saturating_sub(prefix.len() + extension.len()));
    while !stem.is_char_boundary(end) {
        end -= 1;
    }
    format!("{prefix}{}{extension}", stem[..end].trim_end())
}

/// A name's stem and its extension with the dot, which is empty for a name
/// without one.
fn split_name(name: &str) -> (&str, &str) {
    match name.rfind('.') {
        Some(dot) if dot > 0 => name.split_at(dot),
        _ => (name, ""),
    }
}

/// Copies `source` into `folder` (the Desktop) under `name`, or "name (2)"
/// and so on when that is taken: nothing already there is ever replaced. The
/// bytes go to a temporary file first, so a failure leaves nothing behind. The
/// copy is never opened.
pub fn save(source: &Path, name: &str, folder: Option<&Path>) -> Result<PathBuf, SaveError> {
    let folder = folder
        .filter(|folder| folder.is_dir())
        .ok_or(SaveError::NoDesktop)?;
    let mut input = std::fs::File::open(source).map_err(|error| match error.kind() {
        io::ErrorKind::NotFound => SaveError::SourceMissing,
        _ => SaveError::from_io(&error),
    })?;
    write_new(folder, &desktop_name(name), &mut input)
}

/// Writes all of `input` to a file in `folder` that did not exist before.
fn write_new(folder: &Path, name: &str, input: &mut dyn Read) -> Result<PathBuf, SaveError> {
    let mut builder = tempfile::Builder::new();
    builder.prefix(".zapfast-").suffix(".part");
    // The permissions of any new file of the person's, not the private ones
    // of a temporary file.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        builder.permissions(std::fs::Permissions::from_mode(0o666));
    }
    let mut part = builder
        .tempfile_in(folder)
        .map_err(|error| SaveError::from_io(&error))?;
    io::copy(input, part.as_file_mut())
        .and_then(|_| part.as_file_mut().flush())
        .and_then(|()| part.as_file().sync_all())
        .map_err(|error| SaveError::from_io(&error))?;
    // Closed, so that Windows lets it be renamed. Dropped on any failure from
    // here on, which removes it.
    let mut part = part.into_temp_path();
    let (stem, extension) = split_name(name);
    let mut number = 1usize;
    loop {
        let target = if number == 1 {
            folder.join(name)
        } else {
            folder.join(format!("{stem} ({number}){extension}"))
        };
        match part.persist_noclobber(&target) {
            Ok(()) => return Ok(target),
            Err(failed) if failed.error.kind() == io::ErrorKind::AlreadyExists => {
                part = failed.path;
                number += 1;
            }
            Err(failed) => return Err(SaveError::from_io(&failed.error)),
        }
    }
}

/// Where a message's copy stands.
#[derive(Clone, Debug)]
pub enum State {
    /// The person asked for a copy of a file still being downloaded; it is
    /// saved when it arrives.
    Waiting(Box<Content>),
    /// The copy is being written.
    Saving,
    /// Saved to this path.
    Saved(PathBuf),
}

/// What one account remembers about its messages' Desktop copies.
#[derive(Debug, Default)]
pub struct Saves {
    by_message: HashMap<(ChatId, String), State>,
}

impl Saves {
    pub fn get(&self, chat: &str, message: &str) -> Option<&State> {
        self.by_message.get(&(chat.to_owned(), message.to_owned()))
    }

    pub fn set(&mut self, chat: &str, message: &str, state: State) {
        self.by_message
            .insert((chat.to_owned(), message.to_owned()), state);
    }

    pub fn forget(&mut self, chat: &str, message: &str) {
        self.by_message
            .remove(&(chat.to_owned(), message.to_owned()));
    }

    /// The saved copy of a message, while it is still where it was put.
    pub fn saved(&self, chat: &str, message: &str) -> Option<&Path> {
        match self.get(chat, message) {
            Some(State::Saved(path)) if path.is_file() => Some(path),
            _ => None,
        }
    }

    /// Takes the request waiting for a message's download, if there is one.
    pub fn take_waiting(&mut self, chat: &str, message: &str) -> Option<Content> {
        if !matches!(self.get(chat, message), Some(State::Waiting(_))) {
            return None;
        }
        match self
            .by_message
            .remove(&(chat.to_owned(), message.to_owned()))
        {
            Some(State::Waiting(content)) => Some(*content),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn source(dir: &Path, bytes: &[u8]) -> PathBuf {
        let path = dir.join("cached.bin");
        std::fs::write(&path, bytes).unwrap();
        path
    }

    fn entries(folder: &Path) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(folder)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn a_copy_keeps_its_name_and_never_overwrites() {
        let cache = tempfile::tempdir().unwrap();
        let desktop = tempfile::tempdir().unwrap();
        let from = source(cache.path(), b"new");
        std::fs::write(desktop.path().join("Notes.pdf"), b"old").unwrap();
        let second = save(&from, "Notes.pdf", Some(desktop.path())).unwrap();
        assert_eq!(second, desktop.path().join("Notes (2).pdf"));
        let third = save(&from, "Notes.pdf", Some(desktop.path())).unwrap();
        assert_eq!(third, desktop.path().join("Notes (3).pdf"));
        assert_eq!(
            std::fs::read(desktop.path().join("Notes.pdf")).unwrap(),
            b"old"
        );
        assert_eq!(std::fs::read(&second).unwrap(), b"new");
        // Only the files themselves: no temporary file stays behind.
        assert_eq!(
            entries(desktop.path()),
            ["Notes (2).pdf", "Notes (3).pdf", "Notes.pdf"]
        );
        // The downloaded file stays where it was.
        assert_eq!(std::fs::read(&from).unwrap(), b"new");
    }

    #[test]
    fn a_name_without_an_extension_is_numbered_at_its_end() {
        let cache = tempfile::tempdir().unwrap();
        let desktop = tempfile::tempdir().unwrap();
        let from = source(cache.path(), b"x");
        save(&from, "README", Some(desktop.path())).unwrap();
        let second = save(&from, "README", Some(desktop.path())).unwrap();
        assert_eq!(second, desktop.path().join("README (2)"));
    }

    #[test]
    fn names_are_cleaned_for_a_desktop() {
        assert_eq!(desktop_name("Relatório final.pdf"), "Relatório final.pdf");
        assert_eq!(desktop_name("../../.bashrc"), "_.._.bashrc");
        assert_eq!(desktop_name(".bashrc"), "bashrc");
        assert_eq!(desktop_name("a:b*c?d\"e<f>g|h.txt"), "a_b_c_d_e_f_g_h.txt");
        assert_eq!(desktop_name("invoice\u{202E}fdp.scr"), "invoice_fdp.scr");
        assert_eq!(desktop_name("report.pdf. . "), "report.pdf");
        assert_eq!(desktop_name("CON"), "_CON");
        assert_eq!(desktop_name("nul.tar.gz"), "_nul.tar.gz");
        assert_eq!(desktop_name("com1.txt"), "_com1.txt");
        assert_eq!(desktop_name("common.txt"), "common.txt");
        assert_eq!(desktop_name(" . "), "attachment");
        assert_eq!(desktop_name(""), "attachment");
        let long = desktop_name(&format!("{}.pdf", "ç".repeat(300)));
        assert!(long.len() <= NAME_LIMIT, "{}", long.len());
        assert!(long.ends_with("ç.pdf"));
    }

    /// A reader that gives some bytes and then fails, as a disk that fills up
    /// halfway would.
    struct Failing(usize, io::ErrorKind);

    impl Read for Failing {
        fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
            if self.0 == 0 {
                return Err(io::Error::from(self.1));
            }
            self.0 -= 1;
            buffer[0] = b'a';
            Ok(1)
        }
    }

    #[test]
    fn a_failed_copy_leaves_nothing_on_the_desktop() {
        let desktop = tempfile::tempdir().unwrap();
        for (kind, expected) in [
            (io::ErrorKind::StorageFull, SaveError::Full),
            (io::ErrorKind::PermissionDenied, SaveError::Denied),
        ] {
            let result = write_new(desktop.path(), "Notes.pdf", &mut Failing(3, kind));
            assert_eq!(result, Err(expected));
            assert!(entries(desktop.path()).is_empty());
        }
    }

    #[test]
    fn a_missing_desktop_or_file_is_said() {
        let cache = tempfile::tempdir().unwrap();
        let desktop = tempfile::tempdir().unwrap();
        let from = source(cache.path(), b"x");
        assert_eq!(save(&from, "a.pdf", None), Err(SaveError::NoDesktop));
        let gone = desktop.path().join("no-desktop");
        assert_eq!(save(&from, "a.pdf", Some(&gone)), Err(SaveError::NoDesktop));
        assert!(!gone.exists(), "the Desktop is never created");
        assert_eq!(
            save(&cache.path().join("gone"), "a.pdf", Some(desktop.path())),
            Err(SaveError::SourceMissing)
        );
        assert!(entries(desktop.path()).is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn a_read_only_desktop_is_a_permission_error() {
        use std::os::unix::fs::PermissionsExt;
        let cache = tempfile::tempdir().unwrap();
        let desktop = tempfile::tempdir().unwrap();
        let from = source(cache.path(), b"x");
        std::fs::set_permissions(desktop.path(), std::fs::Permissions::from_mode(0o500)).unwrap();
        let result = save(&from, "a.pdf", Some(desktop.path()));
        std::fs::set_permissions(desktop.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        // Root writes anywhere; CI and people run as themselves.
        if result.is_ok() {
            return;
        }
        assert_eq!(result, Err(SaveError::Denied));
        assert!(entries(desktop.path()).is_empty());
    }

    #[test]
    fn a_copy_that_is_gone_is_no_longer_saved() {
        let desktop = tempfile::tempdir().unwrap();
        let path = source(desktop.path(), b"x");
        let mut saves = Saves::default();
        saves.set("chat", "m1", State::Saved(path.clone()));
        assert_eq!(saves.saved("chat", "m1"), Some(path.as_path()));
        assert_eq!(saves.saved("chat", "m2"), None);
        assert_eq!(saves.saved("other", "m1"), None);
        std::fs::remove_file(&path).unwrap();
        assert_eq!(saves.saved("chat", "m1"), None);
    }
}
