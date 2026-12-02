//! Accept a shell argument remainder without splitting quotes or escaped spaces.
pub fn next_word_len(prefix: &str, suffix: &str) -> usize {
    let mut quote = None;
    let mut escape = false;
    for c in prefix.chars() {
        advance(c, &mut quote, &mut escape);
    }
    let mut started = quote.is_some();
    for (index, c) in suffix.char_indices() {
        if quote.is_none() && !escape && c.is_whitespace() {
            if started {
                return index;
            }
        } else {
            started = true;
        }
        advance(c, &mut quote, &mut escape);
    }
    suffix.len()
}
fn advance(c: char, quote: &mut Option<char>, escape: &mut bool) {
    if *escape {
        *escape = false;
        return;
    }
    if *quote == Some('\'') {
        if c == '\'' {
            *quote = None;
        }
        return;
    }
    if c == '\\' {
        *escape = true;
        return;
    }
    if let Some(q) = *quote {
        if c == q {
            *quote = None;
        }
    } else if matches!(c, '\'' | '"') {
        *quote = Some(c);
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn word_acceptance_preserves_arguments_and_utf8() {
        for (prefix, suffix, accepted) in [
            ("git st", "atus --short", "atus"),
            ("git", " status --short", " status"),
            ("cat '", "中文 文档.md' next", "中文 文档.md'"),
            ("cat ./文", "档\\ 名.md other", "档\\ 名.md"),
            ("echo \"a", " b\" end", " b\""),
            ("git log", " --oneline", " --oneline"),
        ] {
            assert_eq!(&suffix[..next_word_len(prefix, suffix)], accepted);
        }
    }
}
