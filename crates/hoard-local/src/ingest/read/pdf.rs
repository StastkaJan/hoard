//! PDF text layer, page by page. No OCR: scanned pages extract as empty.

pub(super) fn text(bytes: &[u8]) -> Result<String, &'static str> {
    // shortcut: deeply nested PDF objects can overflow the stack and abort the process (not a catchable panic); extract in a subprocess if hostile PDFs show up.
    let doc = lopdf::Document::load_mem(bytes).map_err(|_| "unreadable")?;
    let pages: Vec<String> = doc
        .get_pages()
        .keys()
        .map(|&n| {
            // A fragment in an undecodable font is dropped; the rest of the page stays.
            let page: String = doc
                .extract_text_chunks(&[n])
                .into_iter()
                .flatten()
                .collect();
            page.trim_end().to_string()
        })
        .collect();
    Ok(pages.join("\n\x0c\n"))
}
