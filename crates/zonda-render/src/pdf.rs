use std::fmt::Write as _;

use zonda_doc::MAX_STATIC_PAGES;

use crate::error::RenderError;
use crate::image_io::{DEFAULT_JPG_QUALITY, RgbaImageBuffer, encode_jpg_bytes};

const MAX_INSPECT_PDF_BYTES: usize = 256 * 1024 * 1024;

/// Structural metadata extracted for a single page inside a PDF document.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PdfPageInfo {
    pub width_pt: u32,
    pub height_pt: u32,
    pub image_width: u32,
    pub image_height: u32,
}

/// Structural inspection summary of a PDF document produced by [`inspect_pdf_bytes`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PdfInspection {
    pub version: String,
    pub page_count: usize,
    pub pages: Vec<PdfPageInfo>,
}

/// Encodes one or more rendered RGBA8 pages into a deterministic, standards-compliant PDF 1.4
/// document matching exact page count, order, and pixel dimensions (1 px = 1 pt at 72 DPI).
pub fn encode_pdf_bytes(pages: &[RgbaImageBuffer]) -> Result<Vec<u8>, RenderError> {
    if pages.is_empty() {
        return Err(RenderError::ImageEncode {
            message: "cannot encode a PDF with 0 pages".to_string(),
        });
    }
    if pages.len() > MAX_STATIC_PAGES {
        return Err(RenderError::ImageEncode {
            message: format!(
                "PDF page count {} exceeds maximum supported limit {}",
                pages.len(),
                MAX_STATIC_PAGES
            ),
        });
    }

    // Pre-encode every page's image stream so any invalid buffer fails cleanly up front.
    let mut encoded_pages: Vec<(u32, u32, Vec<u8>)> = Vec::with_capacity(pages.len());
    for page in pages {
        let jpeg_bytes = encode_jpg_bytes(page, DEFAULT_JPG_QUALITY)?;
        encoded_pages.push((page.width, page.height, jpeg_bytes));
    }

    let page_count = encoded_pages.len();
    let total_objs = 2usize
        .checked_add(page_count.saturating_mul(3))
        .ok_or_else(|| RenderError::ImageEncode {
            message: "PDF object count overflow".to_string(),
        })?;

    // Index 0 is unused; index `id` stores exact byte offset of object `id`.
    let mut offsets: Vec<usize> = vec![0; total_objs.saturating_add(1)];
    let mut out: Vec<u8> = Vec::new();

    // PDF 1.4 header + binary marker comment (ISO 32000-1 §7.5.2).
    out.extend_from_slice(b"%PDF-1.4\n%\xE2\xE3\xCF\xD3\n");

    // Object 1: Document Catalog.
    if let Some(slot) = offsets.get_mut(1) {
        *slot = out.len();
    }
    out.extend_from_slice(b"1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n");

    // Object 2: Pages tree node listing every page object in exact order.
    if let Some(slot) = offsets.get_mut(2) {
        *slot = out.len();
    }
    let mut kids_list = String::new();
    for idx in 0..page_count {
        let page_obj_id = 3usize.saturating_add(idx.saturating_mul(3));
        if idx > 0 {
            kids_list.push(' ');
        }
        let _ = write!(&mut kids_list, "{page_obj_id} 0 R");
    }
    let pages_obj = format!(
        "2 0 obj\n<< /Type /Pages /Count {page_count} /Kids [ {kids_list} ] >>\nendobj\n"
    );
    out.extend_from_slice(pages_obj.as_bytes());

    // Per-page objects: Page dict (`3+3i`), Content stream (`4+3i`), Image XObject (`5+3i`).
    for (idx, (width, height, jpeg_bytes)) in encoded_pages.iter().enumerate() {
        let page_obj_id = 3usize.saturating_add(idx.saturating_mul(3));
        let content_obj_id = page_obj_id.saturating_add(1);
        let image_obj_id = page_obj_id.saturating_add(2);

        if let Some(slot) = offsets.get_mut(page_obj_id) {
            *slot = out.len();
        }
        let page_dict = format!(
            "{page_obj_id} 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {width} {height}] /Resources << /XObject << /Im0 {image_obj_id} 0 R >> >> /Contents {content_obj_id} 0 R >>\nendobj\n"
        );
        out.extend_from_slice(page_dict.as_bytes());

        if let Some(slot) = offsets.get_mut(content_obj_id) {
            *slot = out.len();
        }
        let content_stream = format!("q\n{width} 0 0 {height} 0 0 cm\n/Im0 Do\nQ");
        let content_obj = format!(
            "{content_obj_id} 0 obj\n<< /Length {} >>\nstream\n{content_stream}\nendstream\nendobj\n",
            content_stream.len()
        );
        out.extend_from_slice(content_obj.as_bytes());

        if let Some(slot) = offsets.get_mut(image_obj_id) {
            *slot = out.len();
        }
        let image_header = format!(
            "{image_obj_id} 0 obj\n<< /Type /XObject /Subtype /Image /Width {width} /Height {height} /ColorSpace /DeviceRGB /BitsPerComponent 8 /Filter /DCTDecode /Length {} >>\nstream\n",
            jpeg_bytes.len()
        );
        out.extend_from_slice(image_header.as_bytes());
        out.extend_from_slice(jpeg_bytes);
        out.extend_from_slice(b"\nendstream\nendobj\n");
    }

    // Cross-reference table with exact 20-byte entries (ISO 32000-1 §7.5.4).
    let xref_offset = out.len();
    let xref_count = total_objs.saturating_add(1);
    let xref_header = format!("xref\n0 {xref_count}\n0000000000 65535 f \n");
    out.extend_from_slice(xref_header.as_bytes());
    for obj_id in 1..=total_objs {
        let offset = offsets.get(obj_id).copied().unwrap_or(0);
        if offset > 9_999_999_999 {
            return Err(RenderError::ImageEncode {
                message: "PDF byte offset exceeds 10-digit xref limit".to_string(),
            });
        }
        let entry = format!("{offset:010} 00000 n \n");
        out.extend_from_slice(entry.as_bytes());
    }

    let trailer = format!(
        "trailer\n<< /Size {xref_count} /Root 1 0 R >>\nstartxref\n{xref_offset}\n%%EOF\n"
    );
    out.extend_from_slice(trailer.as_bytes());

    Ok(out)
}

/// Validates and inspects the structure of a PDF document (header, `xref` byte offsets,
/// `/Catalog`, `/Pages`, ordered `/Page` `/MediaBox` dimensions, and embedded image XObjects).
pub fn inspect_pdf_bytes(bytes: &[u8]) -> Result<PdfInspection, RenderError> {
    if bytes.is_empty() || bytes.len() > MAX_INSPECT_PDF_BYTES {
        return Err(RenderError::ImageDecode {
            message: "PDF buffer is empty or exceeds inspection size limit".to_string(),
        });
    }
    if !bytes.starts_with(b"%PDF-") {
        return Err(RenderError::ImageDecode {
            message: "missing %PDF- header".to_string(),
        });
    }
    let header_end = bytes
        .iter()
        .position(|&b| b == b'\n' || b == b'\r')
        .unwrap_or(bytes.len().min(16));
    let header_bytes = bytes.get(5..header_end).ok_or_else(|| RenderError::ImageDecode {
        message: "malformed PDF header line".to_string(),
    })?;
    let version = std::str::from_utf8(header_bytes)
        .map_err(|err| RenderError::ImageDecode {
            message: format!("invalid UTF-8 in PDF version: {err}"),
        })?
        .trim()
        .to_string();
    if version.is_empty() {
        return Err(RenderError::ImageDecode {
            message: "empty PDF version string".to_string(),
        });
    }

    // Locate `startxref` and `%%EOF` in the trailing window.
    let tail_start = bytes.len().saturating_sub(256);
    let tail_bytes = bytes.get(tail_start..).ok_or_else(|| RenderError::ImageDecode {
        message: "PDF buffer truncated".to_string(),
    })?;
    let tail_text = String::from_utf8_lossy(tail_bytes);
    if !tail_text.contains("%%EOF") {
        return Err(RenderError::ImageDecode {
            message: "missing %%EOF trailer marker".to_string(),
        });
    }
    let startxref_pos = tail_text
        .rfind("startxref")
        .ok_or_else(|| RenderError::ImageDecode {
            message: "missing startxref marker".to_string(),
        })?;
    let after_startxref = tail_text
        .get(startxref_pos.saturating_add("startxref".len())..)
        .ok_or_else(|| RenderError::ImageDecode {
            message: "truncated startxref section".to_string(),
        })?;
    let xref_offset_str = after_startxref
        .split_whitespace()
        .next()
        .ok_or_else(|| RenderError::ImageDecode {
            message: "missing xref byte offset after startxref".to_string(),
        })?;
    let xref_offset: usize = xref_offset_str.parse().map_err(|_| RenderError::ImageDecode {
        message: format!("invalid startxref offset `{xref_offset_str}`"),
    })?;

    let xref_slice = bytes.get(xref_offset..).ok_or_else(|| RenderError::ImageDecode {
        message: "startxref offset points past end of PDF".to_string(),
    })?;
    if !xref_slice.starts_with(b"xref") {
        return Err(RenderError::ImageDecode {
            message: "startxref offset does not point to xref table".to_string(),
        });
    }

    let xref_text = std::str::from_utf8(xref_slice).map_err(|err| RenderError::ImageDecode {
        message: format!("invalid UTF-8 in xref/trailer: {err}"),
    })?;
    let mut lines = xref_text.lines();
    let _ = lines.next(); // "xref"
    let range_line = lines.next().ok_or_else(|| RenderError::ImageDecode {
        message: "missing xref subsection header".to_string(),
    })?;
    let mut range_parts = range_line.split_whitespace();
    let first_obj: usize = range_parts
        .next()
        .and_then(|s| s.parse().ok())
        .ok_or_else(|| RenderError::ImageDecode {
            message: "invalid xref first object number".to_string(),
        })?;
    let obj_count: usize = range_parts
        .next()
        .and_then(|s| s.parse().ok())
        .ok_or_else(|| RenderError::ImageDecode {
            message: "invalid xref object count".to_string(),
        })?;
    if first_obj != 0 || obj_count < 2 || obj_count > MAX_STATIC_PAGES.saturating_mul(3).saturating_add(4) {
        return Err(RenderError::ImageDecode {
            message: "unexpected xref object range".to_string(),
        });
    }

    let mut obj_offsets: Vec<Option<usize>> = Vec::with_capacity(obj_count);
    for idx in 0..obj_count {
        let entry = lines.next().ok_or_else(|| RenderError::ImageDecode {
            message: "truncated xref entry list".to_string(),
        })?;
        let mut parts = entry.split_whitespace();
        let off: usize = parts
            .next()
            .and_then(|s| s.parse().ok())
            .ok_or_else(|| RenderError::ImageDecode {
                message: "invalid xref entry offset".to_string(),
            })?;
        let _gen = parts.next().ok_or_else(|| RenderError::ImageDecode {
            message: "missing xref entry generation".to_string(),
        })?;
        let state = parts.next().ok_or_else(|| RenderError::ImageDecode {
            message: "missing xref entry flag".to_string(),
        })?;
        match state {
            "f" => obj_offsets.push(None),
            "n" => {
                if off >= xref_offset {
                    return Err(RenderError::ImageDecode {
                        message: format!("xref offset {off} for object {idx} out of bounds"),
                    });
                }
                obj_offsets.push(Some(off));
            }
            _ => {
                return Err(RenderError::ImageDecode {
                    message: format!("invalid xref entry flag `{state}`"),
                });
            }
        }
    }

    let trailer_pos = xref_text
        .find("trailer")
        .ok_or_else(|| RenderError::ImageDecode {
            message: "missing trailer dictionary".to_string(),
        })?;
    let trailer_section = xref_text
        .get(trailer_pos..)
        .ok_or_else(|| RenderError::ImageDecode {
            message: "truncated trailer dictionary".to_string(),
        })?;
    let root_id = parse_ref_after_key(trailer_section, "/Root")?;

    let catalog_header = read_object_header_text(bytes, &obj_offsets, root_id)?;
    if !catalog_header.contains("/Type /Catalog") {
        return Err(RenderError::ImageDecode {
            message: "PDF root object is not /Type /Catalog".to_string(),
        });
    }
    let pages_id = parse_ref_after_key(&catalog_header, "/Pages")?;
    let pages_header = read_object_header_text(bytes, &obj_offsets, pages_id)?;
    if !pages_header.contains("/Type /Pages") {
        return Err(RenderError::ImageDecode {
            message: "PDF pages root is not /Type /Pages".to_string(),
        });
    }

    let declared_count = parse_u32_after_key(&pages_header, "/Count")? as usize;
    let kids = parse_kids_refs(&pages_header)?;
    if declared_count != kids.len() || declared_count == 0 {
        return Err(RenderError::ImageDecode {
            message: format!(
                "PDF /Pages /Count ({declared_count}) does not match /Kids count ({})",
                kids.len()
            ),
        });
    }

    let mut inspected_pages = Vec::with_capacity(kids.len());
    for page_obj_id in kids {
        let page_text = read_object_header_text(bytes, &obj_offsets, page_obj_id)?;
        if !page_text.contains("/Type /Page") {
            return Err(RenderError::ImageDecode {
                message: format!("kid object {page_obj_id} is not /Type /Page"),
            });
        }
        let (width_pt, height_pt) = parse_media_box(&page_text)?;
        let img_obj_id = parse_ref_after_key(&page_text, "/Im0")?;
        let img_header = read_object_header_text(bytes, &obj_offsets, img_obj_id)?;
        if !img_header.contains("/Type /XObject") || !img_header.contains("/Subtype /Image") {
            return Err(RenderError::ImageDecode {
                message: format!("object {img_obj_id} is not an Image XObject"),
            });
        }
        let image_width = parse_u32_after_key(&img_header, "/Width")?;
        let image_height = parse_u32_after_key(&img_header, "/Height")?;
        let stream_len = parse_u32_after_key(&img_header, "/Length")? as usize;
        if stream_len == 0 {
            return Err(RenderError::ImageDecode {
                message: format!("image XObject {img_obj_id} has zero-length stream"),
            });
        }
        verify_image_stream_bounds(bytes, &obj_offsets, img_obj_id, stream_len, img_header.contains("/DCTDecode"))?;

        inspected_pages.push(PdfPageInfo {
            width_pt,
            height_pt,
            image_width,
            image_height,
        });
    }

    Ok(PdfInspection {
        version,
        page_count: inspected_pages.len(),
        pages: inspected_pages,
    })
}

fn read_object_header_text(
    bytes: &[u8],
    offsets: &[Option<usize>],
    obj_id: usize,
) -> Result<String, RenderError> {
    let offset = offsets
        .get(obj_id)
        .and_then(|o| *o)
        .ok_or_else(|| RenderError::ImageDecode {
            message: format!("PDF object {obj_id} missing from xref"),
        })?;
    let expected_prefix = format!("{obj_id} 0 obj");
    let slice = bytes.get(offset..).ok_or_else(|| RenderError::ImageDecode {
        message: format!("PDF object {obj_id} offset out of bounds"),
    })?;
    if !slice.starts_with(expected_prefix.as_bytes()) {
        return Err(RenderError::ImageDecode {
            message: format!("xref offset for object {obj_id} does not match `{expected_prefix}`"),
        });
    }
    let window_len = slice.len().min(64 * 1024);
    let window = slice.get(..window_len).ok_or_else(|| RenderError::ImageDecode {
        message: "PDF object header truncated".to_string(),
    })?;
    let end = find_subslice(window, b"stream\n")
        .or_else(|| find_subslice(window, b"endobj"))
        .unwrap_or(window.len());
    let header_slice = window.get(..end).ok_or_else(|| RenderError::ImageDecode {
        message: "PDF object header slice error".to_string(),
    })?;
    Ok(String::from_utf8_lossy(header_slice).into_owned())
}

fn verify_image_stream_bounds(
    bytes: &[u8],
    offsets: &[Option<usize>],
    obj_id: usize,
    stream_len: usize,
    expect_jpeg: bool,
) -> Result<(), RenderError> {
    let offset = offsets
        .get(obj_id)
        .and_then(|o| *o)
        .ok_or_else(|| RenderError::ImageDecode {
            message: format!("PDF image object {obj_id} missing from xref"),
        })?;
    let slice = bytes.get(offset..).ok_or_else(|| RenderError::ImageDecode {
        message: "PDF image object out of bounds".to_string(),
    })?;
    let search_cap = slice.len().min(1024);
    let marker_pos = find_subslice(
        slice.get(..search_cap).unwrap_or(slice),
        b"stream\n",
    )
    .ok_or_else(|| RenderError::ImageDecode {
        message: format!("PDF image object {obj_id} missing stream marker"),
    })?;
    let data_start = marker_pos.saturating_add("stream\n".len());
    let data_end = data_start
        .checked_add(stream_len)
        .ok_or_else(|| RenderError::ImageDecode {
            message: "PDF image stream length overflow".to_string(),
        })?;
    let stream_data = slice
        .get(data_start..data_end)
        .ok_or_else(|| RenderError::ImageDecode {
            message: format!("PDF image object {obj_id} stream truncated"),
        })?;
    if expect_jpeg && !stream_data.starts_with(&[0xFF, 0xD8]) {
        return Err(RenderError::ImageDecode {
            message: format!("PDF image object {obj_id} /DCTDecode stream missing JPEG SOI"),
        });
    }
    let after = slice.get(data_end..).ok_or_else(|| RenderError::ImageDecode {
        message: "PDF image object missing endstream".to_string(),
    })?;
    let after_trimmed = after.strip_prefix(b"\n").unwrap_or(after);
    if !after_trimmed.starts_with(b"endstream") {
        return Err(RenderError::ImageDecode {
            message: format!("PDF image object {obj_id} stream length mismatch before endstream"),
        });
    }
    Ok(())
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || needle.len() > haystack.len() {
        return None;
    }
    haystack.windows(needle.len()).position(|w| w == needle)
}

fn parse_ref_after_key(text: &str, key: &str) -> Result<usize, RenderError> {
    let pos = text.find(key).ok_or_else(|| RenderError::ImageDecode {
        message: format!("missing PDF key `{key}`"),
    })?;
    let rest = text
        .get(pos.saturating_add(key.len())..)
        .ok_or_else(|| RenderError::ImageDecode {
            message: format!("truncated PDF value for `{key}`"),
        })?;
    let mut tokens = rest.split_whitespace();
    let obj_id: usize = tokens
        .next()
        .and_then(|s| s.parse().ok())
        .ok_or_else(|| RenderError::ImageDecode {
            message: format!("invalid object reference after `{key}`"),
        })?;
    let gen_num = tokens.next();
    let r_marker = tokens.next();
    if gen_num != Some("0") || r_marker != Some("R") {
        return Err(RenderError::ImageDecode {
            message: format!("malformed indirect reference after `{key}`"),
        });
    }
    Ok(obj_id)
}

fn parse_u32_after_key(text: &str, key: &str) -> Result<u32, RenderError> {
    let pos = text.find(key).ok_or_else(|| RenderError::ImageDecode {
        message: format!("missing PDF key `{key}`"),
    })?;
    let rest = text
        .get(pos.saturating_add(key.len())..)
        .ok_or_else(|| RenderError::ImageDecode {
            message: format!("truncated PDF integer after `{key}`"),
        })?;
    let raw = rest
        .split_whitespace()
        .next()
        .ok_or_else(|| RenderError::ImageDecode {
            message: format!("missing PDF integer after `{key}`"),
        })?;
    raw.parse().map_err(|_| RenderError::ImageDecode {
        message: format!("invalid PDF integer `{raw}` after `{key}`"),
    })
}

fn parse_kids_refs(text: &str) -> Result<Vec<usize>, RenderError> {
    let kids_pos = text.find("/Kids").ok_or_else(|| RenderError::ImageDecode {
        message: "missing /Kids array in /Pages".to_string(),
    })?;
    let rest = text
        .get(kids_pos..)
        .ok_or_else(|| RenderError::ImageDecode {
            message: "truncated /Kids array".to_string(),
        })?;
    let open = rest.find('[').ok_or_else(|| RenderError::ImageDecode {
        message: "missing '[' in /Kids array".to_string(),
    })?;
    let after_open = rest
        .get(open.saturating_add(1)..)
        .ok_or_else(|| RenderError::ImageDecode {
            message: "truncated /Kids array".to_string(),
        })?;
    let close = after_open.find(']').ok_or_else(|| RenderError::ImageDecode {
        message: "missing ']' in /Kids array".to_string(),
    })?;
    let inner = after_open
        .get(..close)
        .ok_or_else(|| RenderError::ImageDecode {
            message: "truncated /Kids content".to_string(),
        })?;
    let tokens: Vec<&str> = inner.split_whitespace().collect();
    if tokens.is_empty() || !tokens.len().is_multiple_of(3) {
        return Err(RenderError::ImageDecode {
            message: "malformed /Kids indirect reference list".to_string(),
        });
    }
    let mut out = Vec::with_capacity(tokens.len() / 3);
    for &[id_tok, gen_tok, r_tok] in tokens.as_chunks::<3>().0 {
        if gen_tok != "0" || r_tok != "R" {
            return Err(RenderError::ImageDecode {
                message: "malformed indirect reference in /Kids".to_string(),
            });
        }
        let id: usize = id_tok.parse().map_err(|_| RenderError::ImageDecode {
            message: format!("invalid /Kids object id `{id_tok}`"),
        })?;
        out.push(id);
    }
    Ok(out)
}

fn parse_media_box(text: &str) -> Result<(u32, u32), RenderError> {
    let mb_pos = text.find("/MediaBox").ok_or_else(|| RenderError::ImageDecode {
        message: "missing /MediaBox in /Page".to_string(),
    })?;
    let rest = text
        .get(mb_pos..)
        .ok_or_else(|| RenderError::ImageDecode {
            message: "truncated /MediaBox".to_string(),
        })?;
    let open = rest.find('[').ok_or_else(|| RenderError::ImageDecode {
        message: "missing '[' in /MediaBox".to_string(),
    })?;
    let after_open = rest
        .get(open.saturating_add(1)..)
        .ok_or_else(|| RenderError::ImageDecode {
            message: "truncated /MediaBox".to_string(),
        })?;
    let close = after_open.find(']').ok_or_else(|| RenderError::ImageDecode {
        message: "missing ']' in /MediaBox".to_string(),
    })?;
    let inner = after_open
        .get(..close)
        .ok_or_else(|| RenderError::ImageDecode {
            message: "truncated /MediaBox content".to_string(),
        })?;
    let nums: Vec<u32> = inner
        .split_whitespace()
        .map(|s| {
            s.parse::<u32>().map_err(|_| RenderError::ImageDecode {
                message: format!("invalid /MediaBox coordinate `{s}`"),
            })
        })
        .collect::<Result<Vec<_>, _>>()?;
    let [x0, y0, x1, y1] = nums.as_slice() else {
        return Err(RenderError::ImageDecode {
            message: "expected 4 coordinates in /MediaBox".to_string(),
        });
    };
    let width = x1.saturating_sub(*x0);
    let height = y1.saturating_sub(*y0);
    if width == 0 || height == 0 {
        return Err(RenderError::ImageDecode {
            message: "zero-area /MediaBox in PDF".to_string(),
        });
    }
    Ok((width, height))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn solid_page(w: u32, h: u32, rgba: [u8; 4]) -> RgbaImageBuffer {
        let mut pixels = Vec::with_capacity((w * h * 4) as usize);
        for _ in 0..(w * h) {
            pixels.extend_from_slice(&rgba);
        }
        RgbaImageBuffer::new(w, h, pixels).expect("valid buffer")
    }

    #[test]
    fn encode_and_inspect_multipage_pdf_preserves_order_and_dimensions() {
        let pages = vec![
            solid_page(64, 48, [220, 40, 40, 255]),
            solid_page(80, 60, [40, 200, 60, 255]),
            solid_page(48, 96, [40, 60, 220, 255]),
        ];
        let pdf = encode_pdf_bytes(&pages).expect("encode pdf");
        let info = inspect_pdf_bytes(&pdf).expect("inspect pdf");
        assert_eq!(info.version, "1.4");
        assert_eq!(info.page_count, 3);
        assert_eq!(
            info.pages,
            vec![
                PdfPageInfo {
                    width_pt: 64,
                    height_pt: 48,
                    image_width: 64,
                    image_height: 48,
                },
                PdfPageInfo {
                    width_pt: 80,
                    height_pt: 60,
                    image_width: 80,
                    image_height: 60,
                },
                PdfPageInfo {
                    width_pt: 48,
                    height_pt: 96,
                    image_width: 48,
                    image_height: 96,
                },
            ]
        );
    }

    #[test]
    fn encode_pdf_rejects_empty_pages_and_inspect_rejects_garbage() {
        assert!(encode_pdf_bytes(&[]).is_err());
        assert!(inspect_pdf_bytes(b"not a pdf").is_err());
        assert!(inspect_pdf_bytes(b"%PDF-1.4\ntruncated").is_err());
    }
}
