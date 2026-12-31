// Modified by the MyXterm project; see MYXTERM_PATCH.md.
// Support for in-place editing
//
// SPDX-License-Identifier: MIT
// Copyright (c) 2025 Diomidis Spinellis
//
// This file is part of the uutils sed package.
// It is licensed under the MIT License.
// For the full copyright and license information, please view the LICENSE
// file that was distributed with this source code.

use std::fs;
use std::io::{ErrorKind, stdout};
use std::path::{Component, Path, PathBuf};
use std::sync::OnceLock;

#[cfg(unix)]
use std::os::unix::fs::MetadataExt;
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;

use tempfile::NamedTempFile;
use uucore::display::Quotable;
use uucore::error::{FromIo, UResult, USimpleError};

use crate::sed::command::ProcessingContext;
use crate::sed::fast_io::OutputBuffer;

/// Puts the second file in the place of the first in one step. With a third name, the first file gets that name.
pub type ReplaceFile = fn(&Path, &Path, Option<&Path>) -> std::io::Result<()>;

/// Set by a program that can do more than rename, such as keep the access rights on Windows.
pub static REPLACE_FILE: OnceLock<ReplaceFile> = OnceLock::new();

/// Puts `new` in the place of `original`. Whatever fails, no text is lost: each is in one of the three names.
fn replace(original: &Path, new: &Path, backup: Option<&Path>) -> std::io::Result<()> {
    // A symbolic link itself is replaced, which only a rename does.
    if let Some(replace) = REPLACE_FILE.get()
        && !original.is_symlink()
        && replace(original, new, backup).is_ok()
    {
        return Ok(());
    }
    if let Some(backup) = backup
        && fs::symlink_metadata(original).is_ok()
    {
        fs::rename(original, backup)?;
    }
    fs::rename(new, original)
}

/// Where the texts of `original` are after a failed [`replace`].
fn what_is_left(original: &Path, new: &Path, backup: Option<&Path>) -> String {
    let is_there = |path: &Path| fs::symlink_metadata(path).is_ok();
    let new = new.quote();
    match backup {
        Some(old) if !is_there(original) && is_there(old) => {
            format!("the old text is in {}, the new text in {new}", old.quote())
        }
        _ => format!("the new text is in {new}"),
    }
}

/// Whether Windows takes `path` for another file: it drops a dot or a space at the end of a name.
pub(crate) fn is_another_file(path: &Path) -> bool {
    cfg!(windows)
        && !path.as_os_str().as_encoded_bytes().starts_with(br"\\?\")
        && path.components().any(|part| match part {
            Component::Normal(name) => {
                let name = name.as_encoded_bytes();
                name.ends_with(b".") || name.ends_with(b" ")
            }
            _ => false,
        })
}

/// Context for in-place editing
pub struct InPlace {
    pub output: OutputBuffer,
    pub in_place: bool,
    pub in_place_suffix: Option<String>,
    pub follow_symlinks: bool,
    pub temp_file: Option<NamedTempFile>,
    pub original_path: Option<PathBuf>,
}

impl InPlace {
    /// Create an in-place editing engine based on ProcessingContext.
    /// Depending on its settings it may or may not perform in-place
    /// editing, backup the original file, or follow symlinks.
    pub fn new(context: ProcessingContext) -> Self {
        Self {
            output: OutputBuffer::new(Box::new(stdout())),
            in_place: context.in_place,
            in_place_suffix: context.in_place_suffix,
            follow_symlinks: context.follow_symlinks,
            temp_file: None,
            original_path: None,
        }
    }

    /// Return an OutputBuffer for outputting the edits to the specified file.
    /// The file may be a symbolic link, which will be processed according
    /// to the context specification.
    pub fn begin(&mut self, file_name: &Path) -> UResult<&mut OutputBuffer> {
        let resolved = if self.follow_symlinks {
            fs::canonicalize(file_name)
                .map_err_context(|| format!("resolving symlink {}", file_name.quote()))?
        } else {
            file_name.to_path_buf()
        };
        self.begin_resolved(&resolved)
    }

    /// Return an OutputBuffer for outputting the edits to the specified file.
    /// The passed file name should have resolved symbolic links according
    /// to the context settings.
    fn begin_resolved(&mut self, file_name: &Path) -> UResult<&mut OutputBuffer> {
        if !self.in_place {
            self.output = OutputBuffer::new(Box::new(stdout()));
            return Ok(&mut self.output);
        }

        if is_another_file(file_name) {
            return Err(USimpleError::new(
                4,
                format!(
                    "refusing {}: Windows drops a dot or a space at the end of a name, so this would be another file",
                    file_name.quote()
                ),
            ));
        }

        let metadata = fs::metadata(file_name).map_err_context(|| {
            format!(
                "error Reading metadata of {} for in-place edit",
                file_name.quote()
            )
        })?;

        if !metadata.is_file() {
            return Err(USimpleError::new(
                2,
                format!(
                    "cannot in-place edit non-regular file {}",
                    file_name.quote()
                ),
            ));
        }

        let dir = file_name.parent().unwrap_or_else(|| Path::new("."));
        let temp_file = NamedTempFile::new_in(dir)
            .map_err_context(|| format!("error creating temporary file in {}", dir.quote()))?;

        // TODO: On Unix use fchown(metadata.{uid,dig}) and fchmod(mode)
        // on let fd = temp_file.as_file().as_raw_fd() when uucore::libc
        // support them.
        #[cfg(unix)]
        {
            let mode = metadata.mode() & 0o7777;
            let perms = fs::Permissions::from_mode(mode);
            fs::set_permissions(temp_file.path(), perms)?;
        }

        let output = OutputBuffer::new(Box::new(
            temp_file.reopen().expect("reopening NamedTempFile"),
        ));
        self.output = output;
        self.temp_file = Some(temp_file);
        self.original_path = Some(file_name.to_path_buf());

        Ok(&mut self.output)
    }

    /// Finish (potentially in-place) editing.
    pub fn end(&mut self) -> UResult<()> {
        self.output.flush()?;

        if !self.in_place {
            return Ok(());
        }

        let orig = self.original_path.take().expect("original_path unset");
        let temp = self.temp_file.take().expect("temp_file unset");

        let backup = self.in_place_suffix.as_ref().map(|suffix| {
            let mut name = orig
                .file_name()
                .expect("Missing file name for backup")
                .to_os_string();
            name.push(suffix);
            orig.with_file_name(name)
        });

        // On the disk before the original goes, or a power cut could leave neither. Some network drives can't do it.
        match temp.as_file().sync_all() {
            Err(e) if !matches!(e.kind(), ErrorKind::Unsupported | ErrorKind::InvalidInput) => {
                return Err(e)
                    .map_err_context(|| format!("error writing the new text of {}", orig.quote()));
            }
            _ => {}
        }

        // Closed before it moves. From here on the new text stays, whatever happens.
        self.output = OutputBuffer::new(Box::new(stdout()));
        let (file, new) = temp
            .keep()
            .map_err(|e| e.error)
            .map_err_context(|| format!("error keeping the new text of {}", orig.quote()))?;
        drop(file);
        replace(&orig, &new, backup.as_deref()).map_err_context(|| {
            format!(
                "error replacing {}; {}",
                orig.quote(),
                what_is_left(&orig, &new, backup.as_deref())
            )
        })?;

        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use assert_fs::TempDir;
    use assert_fs::fixture::PathChild;
    use std::fs;
    use std::io::{Read, Write};
    use std::path::Path;

    fn minimal_context() -> ProcessingContext {
        ProcessingContext {
            in_place: false,
            in_place_suffix: None,
            follow_symlinks: false,
            // fill in default values for the rest as needed
            ..Default::default()
        }
    }

    fn write_original(file: &Path, content: &str) {
        fs::write(file, content).unwrap();
    }

    fn read_file(file: &Path) -> String {
        let mut contents = String::new();
        fs::File::open(file)
            .unwrap()
            .read_to_string(&mut contents)
            .unwrap();
        contents
    }

    #[test]
    fn test_in_place_editing() {
        let temp = TempDir::new().unwrap();
        let file = temp.child("file.txt");
        write_original(file.path(), "original\n");

        let mut ctx = minimal_context();
        ctx.in_place = true;

        let mut inplace = InPlace::new(ctx);
        let buf = inplace.begin(file.path()).unwrap();
        writeln!(buf, "updated").unwrap();
        inplace.end().unwrap();

        assert_eq!(read_file(file.path()), "updated\n");
    }

    #[test]
    fn test_in_place_backup() {
        let temp = TempDir::new().unwrap();
        let file = temp.child("file.txt");
        let backup = temp.child("file.txt.bak");
        write_original(file.path(), "original\n");

        let mut ctx = minimal_context();
        ctx.in_place = true;
        ctx.in_place_suffix = Some(".bak".to_string());

        let mut inplace = InPlace::new(ctx);
        let buf = inplace.begin(file.path()).unwrap();
        writeln!(buf, "new content").unwrap();
        inplace.end().unwrap();

        assert_eq!(read_file(file.path()), "new content\n");
        assert_eq!(read_file(backup.path()), "original\n");
    }

    /// The original has its backup name already, and the new text can't follow.
    #[test]
    fn test_half_replaced_names_both_texts() {
        let temp = TempDir::new().unwrap();
        let (file, new, backup) = (temp.child("f"), temp.child("gone"), temp.child("f.bak"));
        write_original(file.path(), "original\n");

        replace(file.path(), new.path(), Some(backup.path())).unwrap_err();
        let left = what_is_left(file.path(), new.path(), Some(backup.path()));

        assert!(left.starts_with("the old text is in "), "{left}");
        assert!(left.contains("f.bak"), "{left}");
        assert_eq!(read_file(backup.path()), "original\n");
        // Nothing has moved: only the new text is somewhere else.
        fs::rename(backup.path(), file.path()).unwrap();
        let left = what_is_left(file.path(), new.path(), Some(backup.path()));
        assert!(left.starts_with("the new text is in "), "{left}");
    }

    #[cfg(unix)]
    #[test]
    fn test_symlink_follow_true() {
        let temp = TempDir::new().unwrap();
        let real = temp.child("target.txt");
        let link = temp.child("link.txt");

        write_original(real.path(), "real\n");
        std::os::unix::fs::symlink(real.path(), link.path()).unwrap();

        let mut ctx = minimal_context();
        ctx.in_place = true;
        ctx.follow_symlinks = true;

        let mut inplace = InPlace::new(ctx);
        let buf = inplace.begin(link.path()).unwrap();
        writeln!(buf, "changed").unwrap();
        inplace.end().unwrap();

        assert_eq!(read_file(real.path()), "changed\n");
        assert!(link.path().exists()); // Symlink still exists
    }

    #[cfg(unix)]
    #[test]
    fn test_symlink_follow_false() {
        let temp = TempDir::new().unwrap();
        let real = temp.child("target.txt");
        let link = temp.child("link.txt");

        write_original(real.path(), "real\n");
        std::os::unix::fs::symlink(real.path(), link.path()).unwrap();

        let mut ctx = minimal_context();
        ctx.in_place = true;
        ctx.follow_symlinks = false;

        let mut inplace = InPlace::new(ctx);
        let buf = inplace.begin(link.path()).unwrap();
        writeln!(buf, "linked").unwrap();
        inplace.end().unwrap();

        // real file should remain untouched
        assert_eq!(read_file(real.path()), "real\n");

        // link (symlink path) now contains the new content
        let contents = read_file(link.path());
        assert_eq!(contents, "linked\n");
    }

    #[test]
    fn test_no_in_place_outputs_to_stdout() {
        let mut ctx = minimal_context();
        ctx.in_place = false;

        let mut inplace = InPlace::new(ctx);
        let _buf = inplace.begin(Path::new("fake.txt")).unwrap();
        assert!(inplace.end().is_ok());
    }
}
