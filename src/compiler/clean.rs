//! The cleaning step, kept deliberately small so it cannot corrupt syntax.
//!
//! It removes a leading byte-order mark, turns CRLF and lone CR into LF, and drops NUL and the other C0 control
//! characters except tab and newline. It does not strip trailing whitespace, collapse blank lines, re-wrap, or
//! normalise Unicode: each of those changes the meaning of some language (Markdown hard breaks, multi-line string
//! literals, patches, Makefile recipes, NFC-sensitive identifiers). The golden-record audit pins this behaviour.

/// Tool name and version recorded in `transformation_history`.
pub const TOOL: &str = "corpusforge-clean";
pub const VERSION: &str = "1";

#[must_use]
pub fn clean_text(text: &str) -> String {
    let t = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut out = String::with_capacity(t.len());
    let mut it = t.chars().peekable();
    while let Some(c) = it.next() {
        match c {
            '\r' => {
                if it.peek() == Some(&'\n') {
                    it.next();
                }
                out.push('\n');
            }
            '\t' | '\n' => out.push(c),
            c if (c as u32) < 0x20 || c == '\u{7f}' => {}
            c => out.push(c),
        }
    }
    out
}

/// Clean a record's content and record the step (a no-op change still records the step, with equal hashes).
pub fn clean_record(a: &mut super::record::Artifact) {
    a.transform(TOOL, VERSION, clean_text);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cleans_line_endings_bom_and_controls_only() {
        assert_eq!(
            clean_text("\u{feff}a\r\nb\rc\0d\u{7}e\tf  \n"),
            "a\nb\ncde\tf  \n"
        );
        assert_eq!(clean_text("héllo 😀 ß\n"), "héllo 😀 ß\n");
        let once = clean_text("x\r\ny");
        assert_eq!(clean_text(&once), once, "idempotent");
    }

    #[test]
    fn record_step_chains() {
        let mut a = super::super::record::Artifact::new("document", "a\r\nb");
        clean_record(&mut a);
        assert_eq!(a.content, "a\nb");
        assert_eq!(a.transformation_history[0].tool, TOOL);
        assert_eq!(a.transformation_history[0].before, a.raw_content_hash);
    }
}
