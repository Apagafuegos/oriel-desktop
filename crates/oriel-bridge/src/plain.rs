/// Letters that show nothing but change what is around them, such as the direction of the text. With
/// them, a name could look like another one.
const fn is_invisible(it: char) -> bool {
    matches!(
        it,
        '\u{ad}'
            | '\u{34f}'
            | '\u{61c}'
            | '\u{115f}'
            | '\u{1160}'
            | '\u{17b4}'
            | '\u{17b5}'
            | '\u{180b}'..='\u{180f}'
            | '\u{200b}'..='\u{200f}'
            | '\u{2028}'..='\u{202e}'
            | '\u{2060}'..='\u{206f}'
            | '\u{3164}'
            | '\u{feff}'
            | '\u{ffa0}'
            | '\u{fff0}'..='\u{fffb}'
            | '\u{e0000}'..='\u{e0fff}'
    )
}

/// What somebody else has written, as one line that is safe to show: without control characters and
/// without letters that nobody can see. At most `most` letters.
#[must_use]
pub fn plain(text: &str, most: usize) -> String {
    let mut line = String::new();
    let mut count = 0;
    let shown = text.chars().filter(|it| !is_invisible(*it));
    for it in shown {
        let it = if it.is_control() { ' ' } else { it };
        if it.is_whitespace() && (line.is_empty() || line.ends_with(' ')) {
            continue;
        }
        if count == most {
            break;
        }
        line.push(if it.is_whitespace() { ' ' } else { it });
        count += 1;
    }
    line.truncate(line.trim_end().len());
    line
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_what_people_can_see_is_left() {
        assert_eq!(plain("  build\tserver \r\n", 40), "build server");
        assert_eq!(plain("a\u{1b}[2J\u{0}b", 40), "a [2J b");
        assert_eq!(
            plain("evil\u{202e}gnp.exe\u{200b}\u{feff}", 40),
            "evilgnp.exe"
        );
        assert_eq!(plain("\u{200b}\n\u{2028}", 40), "");
        assert_eq!(plain("Jörg’s 日本 box", 40), "Jörg’s 日本 box");
        assert_eq!(plain("abcdef", 3), "abc");
    }
}
