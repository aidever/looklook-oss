use base64::{Engine as _, engine::general_purpose::STANDARD};
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Duration;

#[derive(Default)]
pub struct Sink(Option<Writing>);

struct Writing {
    id: String,
    expected: u64,
    written: u64,
    file: File,
    path: PathBuf,
    complete: bool,
}
impl Drop for Writing {
    fn drop(&mut self) {
        if !self.complete {
            let _ = fs::remove_file(&self.path);
            if let Some(parent) = self.path.parent() {
                let _ = fs::remove_dir(parent);
            }
        }
    }
}

fn safe_id(id: &str) -> bool {
    id.len() == 32 && id.bytes().all(|c| c.is_ascii_hexdigit())
}

// Android can report that a recipient was selected before it reads the bytes.
// Clean only the private directories this module created, on a later export.
fn sweep(root: &Path) {
    let Ok(list) = fs::read_dir(root) else { return };
    for entry in list.flatten() {
        if !safe_id(&entry.file_name().to_string_lossy())
            || !entry.file_type().is_ok_and(|t| t.is_dir())
        {
            continue;
        }
        let Ok(when) = entry.metadata().and_then(|m| m.modified()) else {
            continue;
        };
        if when
            .elapsed()
            .is_ok_and(|age| age > Duration::from_secs(86400))
        {
            let _ = fs::remove_dir_all(entry.path());
        }
    }
}

impl Sink {
    pub fn begin(
        &mut self,
        root: &Path,
        id: String,
        name: String,
        size: f64,
    ) -> Result<(), String> {
        if self.0.is_some() {
            return Err("busy".into());
        }
        if !safe_id(&id)
            || name.trim().is_empty()
            || name.starts_with('.')
            || name.len() > 240
            || name.contains(['/', '\\', ':'])
            || name.chars().any(char::is_control)
            || !size.is_finite()
            || size.fract() != 0.0
            || !(0.0..=9007199254740991.0).contains(&size)
        {
            return Err("invalid request".into());
        }
        fs::create_dir_all(root).map_err(|_| "storage")?;
        sweep(root);
        let folder = root.join(&id);
        fs::create_dir(&folder).map_err(|_| "storage")?;
        let path = folder.join(name);
        let file = File::create_new(&path).map_err(|_| "storage")?;
        self.0 = Some(Writing {
            id,
            expected: size as u64,
            written: 0,
            file,
            path,
            complete: false,
        });
        Ok(())
    }
    pub fn append(&mut self, id: &str, offset: f64, chunk: &str) -> Result<(), String> {
        let item = self.0.as_mut().filter(|x| x.id == id).ok_or("expired")?;
        if offset != item.written as f64 || chunk.is_empty() || chunk.len() > 131072 {
            return Err("offset".into());
        }
        let bytes = STANDARD.decode(chunk).map_err(|_| "invalid chunk")?;
        let next = item.written + bytes.len() as u64;
        if next > item.expected {
            return Err("size".into());
        }
        if item.file.write_all(&bytes).is_err() {
            self.0 = None;
            return Err("storage".into());
        }
        item.written = next;
        Ok(())
    }
    pub fn finish(&mut self, id: &str) -> Result<String, String> {
        if self.0.as_ref().is_none_or(|x| x.id != id) {
            return Err("expired".into());
        }
        let mut item = self.0.take().unwrap();
        if item.written != item.expected
            || item.file.metadata().map_err(|_| "storage")?.len() != item.expected
        {
            return Err("incomplete".into());
        }
        item.file.sync_all().map_err(|_| "storage")?;
        let path = item.path.to_str().ok_or("path")?.to_owned();
        item.complete = true;
        Ok(path)
    }
    pub fn cancel(&mut self, id: &str) -> Result<(), String> {
        if self.0.as_ref().is_some_and(|x| x.id == id) {
            self.0 = None
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const A: &str = "0123456789abcdef0123456789abcdef";
    const B: &str = "1ffdef0123456789abcdfaaa1155aaaa";
    #[test]
    fn large_file_only_published_after_ordered_complete_chunks() {
        let root = std::env::temp_dir().join(format!("ll-export-{}", std::process::id()));
        fs::create_dir(&root).unwrap();
        let mut out = Sink::default();
        for name in ["../file", "a/b", "..", "/a", "a\\b", "C:outside", "b\n", ""] {
            assert!(out.begin(&root, A.into(), name.into(), 4.).is_err());
        }
        assert!(out.begin(&root, "hi".into(), "x".into(), 4.).is_err());
        let block = vec![87; 65536];
        let encoded = STANDARD.encode(&block);
        let size = block.len() * 136;
        out.begin(&root, A.into(), "资料.pdf".into(), size as f64)
            .unwrap();
        assert!(out.begin(&root, B.into(), "no".into(), 0.).is_err());
        assert!(out.append(B, 0., &encoded).is_err());
        assert!(out.append(A, 1., &encoded).is_err());
        assert!(out.append(A, 0., "@!").is_err());
        for index in 0..136 {
            out.append(A, (index * block.len()) as f64, &encoded)
                .unwrap()
        }
        assert!(out.append(A, size as f64, "YQ==").is_err());
        assert!(out.finish(B).is_err());
        let path = out.finish(A).unwrap();
        assert_eq!(fs::read(path).unwrap(), block.repeat(136));
        out.begin(&root, B.into(), "next".into(), 3.).unwrap();
        assert!(out.finish(B).is_err());
        assert!(!root.join(B).exists());
        out.begin(&root, B.into(), "next".into(), 3.).unwrap();
        out.cancel(B).unwrap();
        assert!(!root.join(B).exists());
        fs::remove_dir_all(root).unwrap();
    }
}
