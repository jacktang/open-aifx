//! Text from configuration files may come from a stranger.

/// Replaces terminal escapes and direction overrides that could disguise the text.
pub fn printable(text: &str) -> String {
    text.chars()
        .map(|c| match c {
            '\n' | '\t' => c,
            '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' => '\u{fffd}',
            c if c.is_control() => '\u{fffd}',
            c => c,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    #[test]
    fn keeps_layout_and_removes_escapes() {
        assert_eq!(
            super::printable("a\n\tb\u{1b}[2J\r\u{202e}"),
            "a\n\tb\u{fffd}[2J\u{fffd}\u{fffd}"
        );
    }
}
