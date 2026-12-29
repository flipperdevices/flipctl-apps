//! Text a page wrote, in what the panel's fonts can draw.
//!
//! The fonts are printable ASCII. `font::ascii` spells the letters out and makes
//! anything else `?`, which is right for a letter it does not know but not for the
//! punctuation a page title is full of, an en dash between its parts drawn as `?`.
//! So the punctuation is put in ASCII first.

use flipctl_app::font;

/// Punctuation and spaces, and what each one is written as.
const PUNCTUATION: &[(char, &str)] = &[
    // Hyphens and dashes, and the minus sign.
    ('\u{2010}', "-"),
    ('\u{2011}', "-"),
    ('\u{2012}', "-"),
    ('\u{2013}', "-"),
    ('\u{2014}', "-"),
    ('\u{2015}', "-"),
    ('\u{2212}', "-"),
    // The marks a title puts between its parts.
    ('\u{2022}', "-"),
    ('\u{00b7}', "-"),
    ('\u{2027}', "-"),
    ('\u{2043}', "-"),
    ('\u{2044}', "/"),
    // Quotes and primes.
    ('\u{2018}', "'"),
    ('\u{2019}', "'"),
    ('\u{201a}', "'"),
    ('\u{201b}', "'"),
    ('\u{2032}', "'"),
    ('\u{201c}', "\""),
    ('\u{201d}', "\""),
    ('\u{201e}', "\""),
    ('\u{201f}', "\""),
    ('\u{2033}', "\""),
    ('\u{00ab}', "\""),
    ('\u{00bb}', "\""),
    ('\u{2039}', "<"),
    ('\u{203a}', ">"),
    ('\u{2026}', ".."),
    ('\u{00d7}', "x"),
    ('\u{00a9}', "(c)"),
    ('\u{00ae}', "(R)"),
    ('\u{2122}', "TM"),
    // Spaces of every width.
    ('\u{00a0}', " "),
    ('\u{2002}', " "),
    ('\u{2003}', " "),
    ('\u{2004}', " "),
    ('\u{2005}', " "),
    ('\u{2006}', " "),
    ('\u{2007}', " "),
    ('\u{2008}', " "),
    ('\u{2009}', " "),
    ('\u{200a}', " "),
    ('\u{202f}', " "),
    ('\u{205f}', " "),
    ('\u{3000}', " "),
    // Marks that take no room: a soft hyphen, the zero-width joiners and the byte
    // order mark.
    ('\u{00ad}', ""),
    ('\u{200b}', ""),
    ('\u{200c}', ""),
    ('\u{200d}', ""),
    ('\u{2060}', ""),
    ('\u{feff}', ""),
];

/// `text` as the panel can draw it.
pub fn drawable(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match PUNCTUATION.iter().find(|(p, _)| *p == c) {
            Some((_, ascii)) => out.push_str(ascii),
            None => out.push(c),
        }
    }
    font::ascii(&out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn punctuation_reads_as_ascii() {
        assert_eq!(drawable("Flipper One \u{2013} Open\u{2026}"), "Flipper One - Open..");
        assert_eq!(drawable("\u{201c}It\u{2019}s\u{201d}\u{00a0}ok"), "\"It's\" ok");
        assert_eq!(drawable("soft\u{00ad}ware\u{200b}"), "software");
    }

    #[test]
    fn letters_are_still_spelled_out_and_the_rest_is_unknown() {
        assert_eq!(drawable("Caf\u{00e9} \u{2603}"), "Cafe ?");
    }
}
