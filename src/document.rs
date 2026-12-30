//! Opening files, folders and ZIP/CBZ archives as page sequences.

use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};

use crate::core::{ext_of, is_archive_name, is_image_name, natural_cmp};

pub const MAX_PAGE_BYTES: u64 = 256 * 1024 * 1024;

#[derive(Clone, Debug)]
pub enum PageRef {
    File(PathBuf),
    ZipEntry { index: usize, name: String },
}

impl PageRef {
    pub fn name(&self) -> String {
        match self {
            PageRef::File(p) => p
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default(),
            PageRef::ZipEntry { name, .. } => name.clone(),
        }
    }
    pub fn ext(&self) -> String {
        ext_of(&self.name())
    }
}

#[derive(Clone)]
pub struct Document {
    /// Path the user opened (file, folder or archive).
    pub opened_path: PathBuf,
    pub title: String,
    pub pages: Vec<PageRef>,
    /// Archive file to read entries from, when pages are zip entries.
    pub archive_path: Option<PathBuf>,
}

impl Document {
    pub fn page_bytes(&self, index: usize) -> Result<Vec<u8>, String> {
        match self.pages.get(index).ok_or("page out of range")? {
            PageRef::File(path) => read_capped(path),
            PageRef::ZipEntry { index: entry, .. } => {
                let archive = self.archive_path.as_ref().ok_or("missing archive")?;
                let file = File::open(archive).map_err(|e| e.to_string())?;
                let mut zip = zip::ZipArchive::new(file).map_err(|e| e.to_string())?;
                let mut entry_file = zip.by_index(*entry).map_err(|e| e.to_string())?;
                if entry_file.size() > MAX_PAGE_BYTES {
                    return Err("archive entry too large".into());
                }
                let mut buf = Vec::with_capacity(entry_file.size() as usize);
                entry_file
                    .by_ref()
                    .take(MAX_PAGE_BYTES + 1)
                    .read_to_end(&mut buf)
                    .map_err(|e| e.to_string())?;
                if buf.len() as u64 > MAX_PAGE_BYTES {
                    return Err("archive entry too large".into());
                }
                Ok(buf)
            }
        }
    }

    /// Identity for remembering the last-read page.
    pub fn identity_key(&self) -> String {
        let canon =
            std::fs::canonicalize(&self.opened_path).unwrap_or_else(|_| self.opened_path.clone());
        let (size, mtime) = std::fs::metadata(&self.opened_path)
            .map(|m| {
                let mtime = m
                    .modified()
                    .ok()
                    .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                    .map_or(0, |d| d.as_secs());
                (m.len(), mtime)
            })
            .unwrap_or((0, 0));
        format!("{}|{size}|{mtime}", canon.display())
    }
}

fn read_capped(path: &Path) -> Result<Vec<u8>, String> {
    let meta = std::fs::metadata(path).map_err(|e| e.to_string())?;
    if meta.len() > MAX_PAGE_BYTES {
        return Err("file too large".into());
    }
    std::fs::read(path).map_err(|e| e.to_string())
}

fn title_of(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string())
}

fn folder_pages(dir: &Path) -> Result<Vec<PageRef>, String> {
    let mut names: Vec<(String, PathBuf)> = Vec::new();
    for entry in std::fs::read_dir(dir).map_err(|e| e.to_string())? {
        let entry = entry.map_err(|e| e.to_string())?;
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') || !is_image_name(&name) {
            continue;
        }
        names.push((name, path));
    }
    names.sort_by(|a, b| natural_cmp(&a.0, &b.0));
    Ok(names.into_iter().map(|(_, p)| PageRef::File(p)).collect())
}

/// Decode a raw zip entry name: UTF-8 when valid, otherwise try the
/// legacy encodings common in comic archives.
pub fn decode_entry_name(raw: &[u8]) -> String {
    if let Ok(s) = std::str::from_utf8(raw) {
        return s.to_string();
    }
    for enc in [
        encoding_rs::GBK,
        encoding_rs::SHIFT_JIS,
        encoding_rs::WINDOWS_1252,
    ] {
        let (text, _, had_errors) = enc.decode(raw);
        if !had_errors {
            return text.into_owned();
        }
    }
    String::from_utf8_lossy(raw).into_owned()
}

fn is_page_entry(name: &str) -> bool {
    if name.ends_with('/') {
        return false;
    }
    let mut segments = name.split('/');
    if segments.any(|s| s == "__MACOSX" || s.starts_with('.')) {
        return false;
    }
    is_image_name(name)
}

/// List image pages of a zip archive in natural order.
pub fn archive_pages(path: &Path) -> Result<Vec<PageRef>, String> {
    let file = File::open(path).map_err(|e| e.to_string())?;
    let mut zip = zip::ZipArchive::new(file).map_err(|e| e.to_string())?;
    let mut pages: Vec<(String, usize)> = Vec::new();
    for i in 0..zip.len() {
        let entry = zip.by_index_raw(i).map_err(|e| e.to_string())?;
        if entry.is_dir() {
            continue;
        }
        let name = decode_entry_name(entry.name_raw());
        if is_page_entry(&name) {
            pages.push((name, i));
        }
    }
    pages.sort_by(|a, b| natural_cmp(&a.0, &b.0));
    Ok(pages
        .into_iter()
        .map(|(name, index)| PageRef::ZipEntry { index, name })
        .collect())
}

/// Open a path: image file (pages = folder siblings), folder, or zip/cbz.
/// Returns the document and the starting page index.
pub fn open_path(path: &Path) -> Result<(Document, usize), String> {
    if path.is_dir() {
        let pages = folder_pages(path)?;
        if pages.is_empty() {
            return Err("no images in folder".into());
        }
        return Ok((
            Document {
                opened_path: path.to_path_buf(),
                title: title_of(path),
                pages,
                archive_path: None,
            },
            0,
        ));
    }
    let name = title_of(path);
    if is_archive_name(&name) {
        let pages = archive_pages(path)?;
        if pages.is_empty() {
            return Err("no images in archive".into());
        }
        return Ok((
            Document {
                opened_path: path.to_path_buf(),
                title: name,
                pages,
                archive_path: Some(path.to_path_buf()),
            },
            0,
        ));
    }
    if is_image_name(&name) {
        let dir = path.parent().unwrap_or_else(|| Path::new("."));
        let pages = folder_pages(dir)?;
        let canon = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        let start = pages
            .iter()
            .position(|p| match p {
                PageRef::File(f) => std::fs::canonicalize(f).unwrap_or_else(|_| f.clone()) == canon,
                _ => false,
            })
            .unwrap_or(0);
        let pages = if pages.is_empty() {
            vec![PageRef::File(path.to_path_buf())]
        } else {
            pages
        };
        return Ok((
            Document {
                opened_path: path.to_path_buf(),
                title: title_of(dir),
                pages,
                archive_path: None,
            },
            start,
        ));
    }
    Err(format!("unsupported file: {name}"))
}
