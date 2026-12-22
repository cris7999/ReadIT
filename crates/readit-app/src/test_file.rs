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

    /// Six pages of 100 × 200 points that say `uno` to `seis` at the bottom.
    /// The third one says `Canción` too. The outline leads to the pages 2 and
    /// 4, the latter inside the former, and the whole first page is a link to
    /// the middle of the fifth.
    pub fn with_guide() -> Self {
        let words = ["uno", "dos", "tres Canci\\363n", "cuatro", "cinco", "seis"];
        let page = |i: usize| {
            let link =
                "/Annots [<< /Subtype /Link /Rect [0 0 100 200] /Dest [8 0 R /XYZ 0 100 0] >>]";
            let link = if i == 0 { link } else { "" };
            let content = i + 10;
            format!(
                "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 100 200] /Contents {content} 0 R \
                 /Resources << /Font << /F 3 0 R >> >> {link} >>"
            )
        };
        let content = |word: &&str| {
            let content = format!("BT /F 9 Tf 5 5 Td ({word}) Tj ET");
            let length = content.len();
            format!("<< /Length {length} >>\nstream\n{content}\nendstream")
        };
        let mut objects = vec![
            "<< /Type /Catalog /Pages 2 0 R /Outlines 16 0 R >>".to_string(),
            "<< /Type /Pages /Count 6 /Kids [4 0 R 5 0 R 6 0 R 7 0 R 8 0 R 9 0 R] >>".to_string(),
            "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>"
                .to_string(),
        ];
        objects.extend((0..6).map(page));
        objects.extend(words.iter().map(content));
        objects.push("<< /First 17 0 R >>".to_string());
        objects.push("<< /Title (Parte) /Dest [5 0 R /Fit] /First 18 0 R /Count 1 >>".to_string());
        objects.push("<< /Title (Cap\\355tulo) /Dest [7 0 R /Fit] >>".to_string());
        let objects: Vec<&str> = objects.iter().map(String::as_str).collect();
        Self::new(&pdf(&objects))
    }

    /// A page of 100 × 200 points that opens with `abrir` or with `dueño`.
    pub fn with_password() -> Self {
        Self::new(include_bytes!("../../readit-core/assets/test/aes_256.pdf"))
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
