//! PDF files for tests, deleted when they are dropped.

use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};

use readit_core::test_pdf::pdf;

pub struct TestFile(PathBuf);

impl TestFile {
    pub fn new(bytes: &[u8]) -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let number = NEXT.fetch_add(1, Ordering::Relaxed);
        let name = format!("readit-app-{}-{number}.pdf", std::process::id());
        let path = std::env::temp_dir().join(name);
        std::fs::write(&path, bytes).expect("temp file should be writable");
        Self(path)
    }

    /// Pages of 100 × 200 points, each one wider than the one before, with a
    /// black square and some text.
    pub fn with_pages(count: usize) -> Self {
        let content = "10 10 50 50 re f BT (a) Tj ET";
        let length = content.len();
        let kids: String = (0..count).map(|i| format!("{} 0 R ", i + 4)).collect();
        let mut objects = vec![
            "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
            format!("<< /Type /Pages /Kids [{kids}] /Count {count} >>"),
            format!("<< /Length {length} >>\nstream\n{content}\nendstream"),
        ];
        objects.extend((0..count).map(|i| {
            let width = 100 + i;
            format!("<< /Type /Page /MediaBox [0 0 {width} 200] /Contents 3 0 R >>")
        }));
        let objects: Vec<&str> = objects.iter().map(String::as_str).collect();
        Self::new(&pdf(&objects))
    }

    pub fn path(&self) -> PathBuf {
        self.0.clone()
    }
}

impl Drop for TestFile {
    fn drop(&mut self) {
        // Leaving a file in the temp folder is not worth a failure.
        let _ = std::fs::remove_file(&self.0);
    }
}
