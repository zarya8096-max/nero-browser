use std::borrow::Cow;

/// Decodes HTML5 named (140+ common spec entities + legacy un-semicoloned core entities),
/// decimal (`&#123;`), and hexadecimal (`&#x1F680;`) character references safely on UTF-8.
pub fn decode_entities(input: &str) -> Cow<'_, str> {
    if !input.contains('&') {
        return Cow::Borrowed(input);
    }

    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut i = 0;

    while i < bytes.len() {
        if bytes[i] == b'&' {
            if let Some((decoded, consumed)) = parse_entity(&input[i..]) {
                out.push_str(&decoded);
                i += consumed;
                continue;
            }
        }
        let ch = input[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }

    Cow::Owned(out)
}

fn parse_entity(slice: &str) -> Option<(Cow<'static, str>, usize)> {
    let rest = &slice[1..];
    let bytes = rest.as_bytes();
    let semi_limit = bytes.len().min(32);

    if let Some(semi) = memchr::memchr(b';', &bytes[..semi_limit]) {
        let body = &rest[..semi];
        let consumed = 1 + semi + 1;

        if !body.is_empty() {
            if let Some(num) = body.strip_prefix('#') {
                let code = if let Some(hex) = num.strip_prefix('x').or_else(|| num.strip_prefix('X')) {
                    u32::from_str_radix(hex, 16).ok()?
                } else {
                    num.parse::<u32>().ok()?
                };
                let ch = decode_codepoint(code);
                return Some((Cow::Owned(ch.to_string()), consumed));
            }

            if let Some(named) = lookup_named_entity(body) {
                return Some((Cow::Borrowed(named), consumed));
            }
        }
    }

    // WHATWG legacy un-semicoloned core entities (only when not followed by alphanumeric/`=`)
    for (pat, val) in [
        ("nbsp", "\u{00A0}"),
        ("quot", "\""),
        ("copy", "\u{00A9}"),
        ("amp", "&"),
        ("reg", "\u{00AE}"),
        ("lt", "<"),
        ("gt", ">"),
    ] {
        if rest.len() >= pat.len() && rest.as_bytes()[..pat.len()].eq_ignore_ascii_case(pat.as_bytes()) {
            let next = rest.as_bytes().get(pat.len()).copied();
            if !next.map(|b| b.is_ascii_alphanumeric() || b == b'=').unwrap_or(false) {
                return Some((Cow::Borrowed(val), 1 + pat.len()));
            }
        }
    }

    None
}

fn lookup_named_entity(body: &str) -> Option<&'static str> {
    Some(match body {
        // Core syntax & punctuation
        "amp" | "AMP" => "&",
        "lt" | "LT" => "<",
        "gt" | "GT" => ">",
        "quot" | "QUOT" => "\"",
        "apos" => "'",
        "nbsp" | "NonBreakingSpace" => "\u{00A0}",
        "sol" => "/",
        "bsol" => "\\",
        "colon" => ":",
        "semi" => ";",
        "equals" => "=",
        "plus" => "+",
        "minus" => "\u{2212}",
        "ast" | "midast" => "*",
        "num" => "#",
        "percnt" => "%",
        "commat" => "@",
        "lpar" => "(",
        "rpar" => ")",
        "lsqb" | "lbrack" => "[",
        "rsqb" | "rbrack" => "]",
        "lcub" | "lbrace" => "{",
        "rcub" | "rbrace" => "}",
        "vert" | "verbar" => "|",
        "tilde" => "\u{02DC}",
        "grave" => "`",
        "circ" => "\u{02C6}",
        "lowbar" => "_",
        "excl" => "!",
        "quest" => "?",
        "dollar" => "$",
        "comma" => ",",
        "period" => ".",
        // Typography & quotes
        "ndash" => "\u{2013}",
        "mdash" => "\u{2014}",
        "horbar" => "\u{2015}",
        "lsquo" => "\u{2018}",
        "rsquo" => "\u{2019}",
        "sbquo" => "\u{201A}",
        "ldquo" => "\u{201C}",
        "rdquo" => "\u{201D}",
        "bdquo" => "\u{201E}",
        "laquo" => "\u{00AB}",
        "raquo" => "\u{00BB}",
        "lsaquo" => "\u{2039}",
        "rsaquo" => "\u{203A}",
        "hellip" | "mldr" => "\u{2026}",
        "bull" | "bullet" => "\u{2022}",
        "middot" | "centerdot" => "\u{00B7}",
        "dagger" => "\u{2020}",
        "Dagger" => "\u{2021}",
        "permil" => "\u{2030}",
        "prime" => "\u{2032}",
        "Prime" => "\u{2033}",
        "oline" => "\u{203E}",
        "frasl" => "\u{2044}",
        "iexcl" => "\u{00A1}",
        "iquest" => "\u{00BF}",
        // Legal, currency & symbols
        "copy" | "COPY" => "\u{00A9}",
        "reg" | "REG" => "\u{00AE}",
        "trade" | "TRADE" => "\u{2122}",
        "euro" => "\u{20AC}",
        "pound" => "\u{00A3}",
        "yen" => "\u{00A5}",
        "cent" => "\u{00A2}",
        "curren" => "\u{00A4}",
        "sect" => "\u{00A7}",
        "para" => "\u{00B6}",
        "deg" => "\u{00B0}",
        "micro" => "\u{00B5}",
        "ordf" => "\u{00AA}",
        "ordm" => "\u{00BA}",
        "not" => "\u{00AC}",
        "macr" => "\u{00AF}",
        "acute" => "\u{00B4}",
        "cedil" => "\u{00B8}",
        "uml" => "\u{00A8}",
        // Arrows & UI icons
        "larr" => "\u{2190}",
        "uarr" => "\u{2191}",
        "rarr" => "\u{2192}",
        "darr" => "\u{2193}",
        "harr" => "\u{2194}",
        "lArr" => "\u{21D0}",
        "uArr" => "\u{21D1}",
        "rArr" => "\u{21D2}",
        "dArr" => "\u{21D3}",
        "hArr" => "\u{21D4}",
        "crarr" => "\u{21B5}",
        "check" | "checkmark" => "\u{2713}",
        "cross" => "\u{2717}",
        "starf" => "\u{2605}",
        "star" => "\u{2606}",
        "hearts" => "\u{2665}",
        "spades" => "\u{2660}",
        "clubs" => "\u{2663}",
        "diams" => "\u{2666}",
        "loz" => "\u{25CA}",
        // Bidi, RTL & whitespace (essential for Persian/Arabic)
        "zwnj" => "\u{200C}",
        "zwj" => "\u{200D}",
        "lrm" => "\u{200E}",
        "rlm" => "\u{200F}",
        "shy" => "\u{00AD}",
        "ensp" => "\u{2002}",
        "emsp" => "\u{2003}",
        "thinsp" => "\u{2009}",
        "hairsp" => "\u{200A}",
        // Math & fractions
        "times" => "\u{00D7}",
        "divide" => "\u{00F7}",
        "plusmn" | "pm" => "\u{00B1}",
        "frac12" => "\u{00BD}",
        "frac14" => "\u{00BC}",
        "frac34" => "\u{00BE}",
        "sup1" => "\u{00B9}",
        "sup2" => "\u{00B2}",
        "sup3" => "\u{00B3}",
        "ne" => "\u{2260}",
        "le" => "\u{2264}",
        "ge" => "\u{2265}",
        "equiv" => "\u{2261}",
        "asymp" | "approx" => "\u{2248}",
        "sim" => "\u{223C}",
        "cong" => "\u{2245}",
        "infin" => "\u{221E}",
        "forall" => "\u{2200}",
        "part" => "\u{2202}",
        "exist" => "\u{2203}",
        "empty" => "\u{2205}",
        "nabla" => "\u{2207}",
        "isin" => "\u{2208}",
        "notin" => "\u{2209}",
        "prod" => "\u{220F}",
        "sum" => "\u{2211}",
        "radic" => "\u{221A}",
        "prop" => "\u{221D}",
        "and" => "\u{2227}",
        "or" => "\u{2228}",
        "cap" => "\u{2229}",
        "cup" => "\u{222A}",
        "int" => "\u{222B}",
        "there4" => "\u{2234}",
        "sub" => "\u{2282}",
        "sup" => "\u{2283}",
        "sube" => "\u{2286}",
        "supe" => "\u{2287}",
        "oplus" => "\u{2295}",
        "otimes" => "\u{2297}",
        "perp" => "\u{22A5}",
        "sdot" => "\u{22C5}",
        "lang" => "\u{27E8}",
        "rang" => "\u{27E9}",
        // Greek letters
        "Alpha" => "\u{0391}",
        "Beta" => "\u{0392}",
        "Gamma" => "\u{0393}",
        "Delta" => "\u{0394}",
        "Theta" => "\u{0398}",
        "Lambda" => "\u{039B}",
        "Pi" => "\u{03A0}",
        "Sigma" => "\u{03A3}",
        "Phi" => "\u{03A6}",
        "Omega" => "\u{03A9}",
        "alpha" => "\u{03B1}",
        "beta" => "\u{03B2}",
        "gamma" => "\u{03B3}",
        "delta" => "\u{03B4}",
        "epsilon" => "\u{03B5}",
        "theta" => "\u{03B8}",
        "lambda" => "\u{03BB}",
        "mu" => "\u{03BC}",
        "pi" => "\u{03C0}",
        "rho" => "\u{03C1}",
        "sigma" => "\u{03C3}",
        "tau" => "\u{03C4}",
        "phi" => "\u{03C6}",
        "omega" => "\u{03C9}",
        _ => return None,
    })
}

fn decode_codepoint(code: u32) -> char {
    match code {
        0x00 => '\u{FFFD}',
        0x80 => '\u{20AC}',
        0x82 => '\u{201A}',
        0x83 => '\u{0192}',
        0x84 => '\u{201E}',
        0x85 => '\u{2026}',
        0x86 => '\u{2020}',
        0x87 => '\u{2021}',
        0x88 => '\u{02C6}',
        0x89 => '\u{2030}',
        0x8A => '\u{0160}',
        0x8B => '\u{2039}',
        0x8C => '\u{0152}',
        0x8E => '\u{017D}',
        0x91 => '\u{2018}',
        0x92 => '\u{2019}',
        0x93 => '\u{201C}',
        0x94 => '\u{201D}',
        0x95 => '\u{2022}',
        0x96 => '\u{2013}',
        0x97 => '\u{2014}',
        0x98 => '\u{02DC}',
        0x99 => '\u{2122}',
        0x9A => '\u{0161}',
        0x9B => '\u{203A}',
        0x9C => '\u{0153}',
        0x9E => '\u{017E}',
        0x9F => '\u{0178}',
        c => char::from_u32(c).unwrap_or('\u{FFFD}'),
    }
}

pub fn escape_html_text(s: &str) -> Cow<'_, str> {
    if !s.bytes().any(|b| matches!(b, b'&' | b'<' | b'>')) {
        return Cow::Borrowed(s);
    }
    let mut out = String::with_capacity(s.len() + 8);
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            _ => out.push(ch),
        }
    }
    Cow::Owned(out)
}

pub fn escape_html_attr(s: &str) -> Cow<'_, str> {
    if !s.bytes().any(|b| matches!(b, b'&' | b'"' | b'<' | b'>')) {
        return Cow::Borrowed(s);
    }
    let mut out = String::with_capacity(s.len() + 8);
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '"' => out.push_str("&quot;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            _ => out.push(ch),
        }
    }
    Cow::Owned(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_named_numeric_and_legacy_entities() {
        assert_eq!(decode_entities("a &amp; b &lt;c&gt;"), "a & b <c>");
        assert_eq!(decode_entities("&#x1F680; &mdash; &copy;"), "\u{1F680} \u{2014} \u{00A9}");
        assert_eq!(decode_entities("می&zwnj;شود"), "می\u{200C}شود");
        assert_eq!(decode_entities("A &amp B &copy 2026 &rArr; &sum;"), "A & B \u{00A9} 2026 \u{21D2} \u{2211}");
    }
}
