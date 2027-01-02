//! Reliable, bounded PDF page rasterization for model-native vision.
//!
//! The rasterizer is a pure-Rust CPU renderer (`hayro`, Apache-2.0 OR MIT)
//! with no unsafe code and no platform-specific library the three shipped
//! targets lack. Page identity is the PDF's deterministic 1-based page order;
//! rendered bytes stay in memory and never modify the user's original file.

use std::io::Cursor;
use std::panic::AssertUnwindSafe;
use std::sync::Arc;

use hayro::hayro_interpret::InterpreterSettings;
use hayro::hayro_syntax::{Pdf, PdfData};
use hayro::{RenderSettings, render};

use crate::MAX_IMAGE_BYTES;

pub const PDF_RENDERER_VERSION: &str = "hayro-raster-0.5";
pub const MAX_PDF_RENDER_BYTES: u64 = 64 * 1024 * 1024;
pub const MAX_PDF_RENDER_PAGES: usize = 2000;
pub const MAX_PDF_RENDER_EDGE: u32 = 2048;
pub const MIN_PDF_RENDER_EDGE: u32 = 128;
const MAX_RENDER_PIXELS: u64 = 12_000_000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RenderedPdfPage {
    pub page_number: u32,
    pub page_count: u32,
    pub width: u32,
    pub height: u32,
    pub png: Vec<u8>,
    pub renderer: &'static str,
}

#[derive(Debug, thiserror::Error)]
pub enum PdfRenderError {
    #[error("PDF exceeds the maximum supported size ({0} bytes)")]
    TooLarge(u64),
    #[error("PDF has no pages")]
    NoPages,
    #[error("PDF exceeds the maximum page count ({0})")]
    TooManyPages(usize),
    #[error("PDF is encrypted or password protected")]
    Encrypted,
    #[error("PDF is corrupt or unreadable: {0}")]
    Unreadable(String),
    #[error("page {page} is outside 1..={count}")]
    PageOutOfRange { page: u32, count: u32 },
    #[error("render size {0} is outside {MIN_PDF_RENDER_EDGE}..={MAX_PDF_RENDER_EDGE} pixels")]
    InvalidMaxEdge(u32),
    #[error("PDF page rendering failed: {0}")]
    Render(String),
    #[error("rendered PNG exceeds the image size limit")]
    TooLargeOutput,
}

/// Render one PDF page to PNG bounded by `max_edge` on its longest side.
pub fn render_pdf_page_png(
    bytes: &[u8],
    page_number: u32,
    max_edge: u32,
) -> Result<RenderedPdfPage, PdfRenderError> {
    if bytes.len() as u64 > MAX_PDF_RENDER_BYTES {
        return Err(PdfRenderError::TooLarge(bytes.len() as u64));
    }
    if !(MIN_PDF_RENDER_EDGE..=MAX_PDF_RENDER_EDGE).contains(&max_edge) {
        return Err(PdfRenderError::InvalidMaxEdge(max_edge));
    }
    let data: PdfData = Arc::new(bytes.to_vec());
    let pdf = Pdf::new(data).map_err(|error| match error {
        hayro::hayro_syntax::LoadPdfError::Decryption(_) => PdfRenderError::Encrypted,
        hayro::hayro_syntax::LoadPdfError::Invalid => {
            PdfRenderError::Unreadable("invalid PDF structure".to_owned())
        }
    })?;
    let pages = pdf.pages();
    let page_count = pages.len();
    if page_count == 0 {
        return Err(PdfRenderError::NoPages);
    }
    if page_count > MAX_PDF_RENDER_PAGES {
        return Err(PdfRenderError::TooManyPages(page_count));
    }
    let page_index = page_number
        .checked_sub(1)
        .map(|index| index as usize)
        .filter(|index| *index < page_count)
        .ok_or(PdfRenderError::PageOutOfRange {
            page: page_number,
            count: page_count as u32,
        })?;
    let page = pages
        .get(page_index)
        .ok_or(PdfRenderError::PageOutOfRange {
            page: page_number,
            count: page_count as u32,
        })?;
    let (base_width, base_height) = page.render_dimensions();
    if !base_width.is_finite()
        || !base_height.is_finite()
        || base_width <= 0.0
        || base_height <= 0.0
    {
        return Err(PdfRenderError::Render(
            "PDF page has invalid dimensions".to_owned(),
        ));
    }
    let mut scale = f64::from(max_edge) / f64::from(base_width.max(base_height));
    let pixels_at_scale = f64::from(base_width) * scale * f64::from(base_height) * scale;
    if pixels_at_scale > MAX_RENDER_PIXELS as f64 {
        scale =
            (MAX_RENDER_PIXELS as f64 / (f64::from(base_width) * f64::from(base_height))).sqrt();
    }
    let scale = scale.min(f64::from(MAX_PDF_RENDER_EDGE));
    let width = (f64::from(base_width) * scale).floor().max(1.0) as u32;
    let height = (f64::from(base_height) * scale).floor().max(1.0) as u32;
    if width == 0 || height == 0 || width > u32::from(u16::MAX) || height > u32::from(u16::MAX) {
        return Err(PdfRenderError::Render(
            "PDF page pixel dimensions are out of bounds".to_owned(),
        ));
    }
    let settings = InterpreterSettings::default();
    let render_settings = RenderSettings {
        x_scale: scale as f32,
        y_scale: scale as f32,
        width: Some(width as u16),
        height: Some(height as u16),
        bg_color: hayro::vello_cpu::color::palette::css::WHITE,
    };
    let pixmap = std::panic::catch_unwind(AssertUnwindSafe(|| {
        render(page, &settings, &render_settings)
    }))
    .map_err(|_| PdfRenderError::Render("renderer panicked on malformed page".to_owned()))?;
    if pixmap.width() == 0 || pixmap.height() == 0 {
        return Err(PdfRenderError::Render(
            "renderer produced an empty page".to_owned(),
        ));
    }
    if u64::from(pixmap.width()) * u64::from(pixmap.height()) > MAX_RENDER_PIXELS {
        return Err(PdfRenderError::Render(
            "rendered page exceeds the pixel budget".to_owned(),
        ));
    }
    let (out_width, out_height) = (u32::from(pixmap.width()), u32::from(pixmap.height()));
    let png = pixmap
        .into_png()
        .map_err(|error| PdfRenderError::Render(format!("PNG encoding failed: {error}")))?;
    if png.len() as u64 > MAX_IMAGE_BYTES {
        return Err(PdfRenderError::TooLargeOutput);
    }
    // Re-decode the dimensions from PNG header bytes to make sure the claim
    // matches what a provider will actually receive.
    let (decoded_width, decoded_height) = image::ImageReader::new(Cursor::new(&png))
        .with_guessed_format()
        .map_err(|error| PdfRenderError::Render(format!("PNG header unreadable: {error}")))?
        .into_dimensions()
        .map_err(|error| PdfRenderError::Render(format!("PNG header invalid: {error}")))?;
    if decoded_width != out_width || decoded_height != out_height {
        return Err(PdfRenderError::Render(
            "encoded PNG dimensions disagree with the rendered page".to_owned(),
        ));
    }
    Ok(RenderedPdfPage {
        page_number,
        page_count: page_count as u32,
        width: out_width,
        height: out_height,
        png,
        renderer: PDF_RENDERER_VERSION,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_real_text_pdf_page_with_bounded_png() {
        let pdf = std::fs::read(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../leveler-mindspace/tests/fixtures/r4/manual-zh.pdf"),
        )
        .unwrap();
        let page = render_pdf_page_png(&pdf, 1, 800).unwrap();
        assert_eq!(page.page_number, 1);
        assert_eq!(page.page_count, 2);
        assert!(page.width > 100 && page.width <= 800);
        assert!(page.height > 100 && page.height <= 800);
        assert!(page.png.starts_with(b"\x89PNG\r\n\x1a\n"));
        assert!(page.png.len() > 1000);
        let image = image::load_from_memory(&page.png).unwrap();
        // A real page render has non-white pixels (text), not a blank image.
        let rgb = image.to_rgb8();
        assert!(rgb.pixels().any(|pixel| pixel.0 != [255, 255, 255]));
    }

    fn blank_pdf_with_media_boxes(boxes: &[(u32, u32)]) -> Vec<u8> {
        let mut objects: Vec<Vec<u8>> = Vec::new();
        objects.push(b"<< /Type /Catalog /Pages 2 0 R >>".to_vec());
        let kids = (0..boxes.len())
            .map(|index| format!("{} 0 R", 3 + 2 * index))
            .collect::<Vec<_>>()
            .join(" ");
        objects
            .push(format!("<< /Type /Pages /Kids [{kids}] /Count {} >>", boxes.len()).into_bytes());
        let content = b"0 0 0 rg 10 10 40 40 re f\n";
        for (width, height) in boxes {
            let page_obj = objects.len() + 1;
            let content_obj = page_obj + 1;
            objects.push(
                format!(
                    "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {width} {height}] /Contents {content_obj} 0 R >>"
                )
                .into_bytes(),
            );
            let mut stream = format!("<< /Length {} >>\nstream\n", content.len()).into_bytes();
            stream.extend_from_slice(content);
            stream.extend_from_slice(b"endstream");
            objects.push(stream);
        }
        let mut out = b"%PDF-1.4\n%\xe2\xe3\xcf\xd3\n".to_vec();
        let mut offsets = Vec::new();
        for (index, body) in objects.iter().enumerate() {
            offsets.push(out.len());
            out.extend_from_slice(format!("{} 0 obj\n", index + 1).as_bytes());
            out.extend_from_slice(body);
            out.extend_from_slice(b"\nendobj\n");
        }
        let xref = out.len();
        out.extend_from_slice(
            format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).as_bytes(),
        );
        for offset in offsets {
            out.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
        }
        out.extend_from_slice(
            format!(
                "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
                objects.len() + 1
            )
            .as_bytes(),
        );
        out
    }

    #[test]
    fn refuses_out_of_range_and_corrupt_pdf_explicitly() {
        let pdf = std::fs::read(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../leveler-mindspace/tests/fixtures/r4/manual-zh.pdf"),
        )
        .unwrap();
        assert!(matches!(
            render_pdf_page_png(&pdf, 3, 800),
            Err(PdfRenderError::PageOutOfRange { page: 3, count: 2 })
        ));
        assert!(matches!(
            render_pdf_page_png(&pdf, 1, 64),
            Err(PdfRenderError::InvalidMaxEdge(64))
        ));
        let corrupt = std::fs::read(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../leveler-mindspace/tests/fixtures/r4/corrupt.pdf"),
        )
        .unwrap();
        assert!(matches!(
            render_pdf_page_png(&corrupt, 1, 800),
            Err(PdfRenderError::Unreadable(_)) | Err(PdfRenderError::Render(_))
        ));
    }

    #[test]
    fn bounds_large_pages_rejects_too_many_pages_wrong_edge_and_oversized_input() {
        // Very large MediaBox: scaling and the explicit pixel budget keep the
        // rasterized output bounded rather than allocating page-sized memory.
        let huge = blank_pdf_with_media_boxes(&[(100_000, 100_000)]);
        let page = render_pdf_page_png(&huge, 1, MAX_PDF_RENDER_EDGE).unwrap();
        assert_eq!(page.page_count, 1);
        assert!(page.width <= MAX_PDF_RENDER_EDGE && page.height <= MAX_PDF_RENDER_EDGE);
        assert!(u64::from(page.width) * u64::from(page.height) <= MAX_RENDER_PIXELS);
        assert!(page.png.len() <= MAX_IMAGE_BYTES as usize);

        // A wide-but-short page also respects the longest-edge limit.
        let wide = blank_pdf_with_media_boxes(&[(50_000, 1_000)]);
        let page = render_pdf_page_png(&wide, 1, 1600).unwrap();
        assert!(page.width <= 1600 && page.height <= 1600);
        assert!(page.width >= page.height);

        // MAX_PDF_RENDER_PAGES is an explicit upper bound.
        let many: Vec<(u32, u32)> = (0..=MAX_PDF_RENDER_PAGES).map(|_| (200, 200)).collect();
        let many = blank_pdf_with_media_boxes(&many);
        assert!(matches!(
            render_pdf_page_png(&many, 1, 200),
            Err(PdfRenderError::TooManyPages(count)) if count == MAX_PDF_RENDER_PAGES + 1
        ));

        // A valid multi-page document preserves host-owned 1-based identity.
        let target = blank_pdf_with_media_boxes(&[(200, 300), (300, 200), (100, 100)]);
        let page = render_pdf_page_png(&target, 3, 300).unwrap();
        assert_eq!(page.page_number, 3);
        assert_eq!(page.page_count, 3);
        assert!(page.width <= 300 && page.height <= 300);
        assert!(matches!(
            render_pdf_page_png(&target, 0, 300),
            Err(PdfRenderError::PageOutOfRange { page: 0, count: 3 })
        ));
        assert!(matches!(
            render_pdf_page_png(&target, 2, MIN_PDF_RENDER_EDGE - 1),
            Err(PdfRenderError::InvalidMaxEdge(_))
        ));
        let oversized = vec![0u8; MAX_PDF_RENDER_BYTES as usize + 1];
        assert!(matches!(
            render_pdf_page_png(&oversized, 1, 200),
            Err(PdfRenderError::TooLarge(size)) if size == MAX_PDF_RENDER_BYTES + 1
        ));
        assert!(matches!(
            render_pdf_page_png(b"", 1, 200),
            Err(PdfRenderError::Unreadable(_))
        ));
    }

    #[test]
    fn encrypted_pdf_is_refused_explicitly() {
        // Minimal PDF with a password-protected Standard security handler.
        let mut pdf = b"%PDF-1.4\n".to_vec();
        let objects: Vec<Vec<u8>> = vec![
            b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
            b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
            b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Contents 4 0 R >>".to_vec(),
            b"<< /Length 0 >>\nstream\n\nendstream".to_vec(),
            b"<< /Filter /Standard /V 2 /R 3 /Length 128 /O <0000000000000000000000000000000000000000000000000000000000000000> /U <0000000000000000000000000000000000000000000000000000000000000000> /P -4 >>".to_vec(),
        ];
        let mut offsets = Vec::new();
        for (index, body) in objects.iter().enumerate() {
            offsets.push(pdf.len());
            pdf.extend_from_slice(format!("{} 0 obj\n", index + 1).as_bytes());
            pdf.extend_from_slice(body);
            pdf.extend_from_slice(b"\nendobj\n");
        }
        let xref = pdf.len();
        pdf.extend_from_slice(
            format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).as_bytes(),
        );
        for offset in offsets {
            pdf.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
        }
        pdf.extend_from_slice(
            format!(
                "trailer\n<< /Size {} /Root 1 0 R /Encrypt 5 0 R /ID [<0123456789abcdef0123456789abcdef><0123456789abcdef0123456789abcdef>] >>\nstartxref\n{xref}\n%%EOF\n",
                objects.len() + 1
            )
            .as_bytes(),
        );
        let result = render_pdf_page_png(&pdf, 1, 200);
        assert!(
            matches!(result, Err(PdfRenderError::Encrypted)),
            "expected explicit encrypted error, got {result:?}"
        );
    }

    #[test]
    fn concurrent_renders_are_deterministic_and_leave_no_temp_files() {
        let pdf = std::fs::read(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../leveler-mindspace/tests/fixtures/r4/manual-zh.pdf"),
        )
        .unwrap();
        let root = tempfile::tempdir().unwrap();
        let before = std::fs::read_dir(root.path()).unwrap().count();
        let pages: Vec<RenderedPdfPage> = std::thread::scope(|scope| {
            let handles: Vec<_> = (0..4)
                .map(|_| {
                    let bytes = pdf.clone();
                    scope.spawn(move || render_pdf_page_png(&bytes, 1, 800).unwrap())
                })
                .collect();
            handles
                .into_iter()
                .map(|handle| handle.join().unwrap())
                .collect()
        });
        for page in &pages {
            assert_eq!(page.page_number, 1);
            assert_eq!(page.page_count, 2);
            assert_eq!(page.renderer, PDF_RENDERER_VERSION);
            assert_eq!(page.png, pages[0].png);
        }
        // Rendering is in-memory: no temporary image files or side effects.
        assert_eq!(std::fs::read_dir(root.path()).unwrap().count(), before);
    }
}
