use parking_lot::RwLock;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::OnceLock;

/// Compact 4-byte globally interned symbol shared across ALL open tabs.
///
/// Instead of allocating thousands of duplicate `String`s for tag names (`div`, `span`, `a`),
/// attribute names (`class`, `href`, `id`), ARIA roles, and CSS properties across thousands of
/// tabs, every tab stores a 4-byte `Sym` referencing a single global arena.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Default, Serialize, Deserialize)]
#[repr(transparent)]
pub struct Sym(pub u32);

impl Sym {
    #[inline]
    pub const fn as_u32(self) -> u32 {
        self.0
    }

    #[inline]
    pub fn as_str(self) -> &'static str {
        resolve(self)
    }

    #[inline]
    pub fn is_empty(self) -> bool {
        self.0 == 0
    }
}

impl std::fmt::Display for Sym {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InternerStats {
    pub unique_strings: usize,
    pub total_intern_calls: u64,
    pub arena_bytes: usize,
    pub estimated_bytes_saved: u64,
}

struct GlobalInterner {
    map: RwLock<HashMap<&'static str, Sym>>,
    vec: RwLock<Vec<&'static str>>,
    total_calls: AtomicU64,
    bytes_saved: AtomicU64,
    arena_bytes: AtomicU64,
}

impl GlobalInterner {
    fn new() -> Self {
        let mut map = HashMap::with_capacity(512);
        let mut vec = Vec::with_capacity(512);
        let mut bytes = 0u64;

        for (i, &s) in PREINTERNED.iter().enumerate() {
            let sym = Sym(i as u32);
            map.insert(s, sym);
            vec.push(s);
            bytes += s.len() as u64;
        }

        Self {
            map: RwLock::new(map),
            vec: RwLock::new(vec),
            total_calls: AtomicU64::new(0),
            bytes_saved: AtomicU64::new(0),
            arena_bytes: AtomicU64::new(bytes),
        }
    }

    fn intern(&self, s: &str) -> Sym {
        self.total_calls.fetch_add(1, Ordering::Relaxed);
        {
            let map = self.map.read();
            if let Some(&sym) = map.get(s) {
                // Saved a heap String allocation (~24 bytes header + string bytes + allocator overhead)
                self.bytes_saved
                    .fetch_add(24 + s.len() as u64, Ordering::Relaxed);
                return sym;
            }
        }

        let mut map = self.map.write();
        if let Some(&sym) = map.get(s) {
            self.bytes_saved
                .fetch_add(24 + s.len() as u64, Ordering::Relaxed);
            return sym;
        }

        let mut vec = self.vec.write();
        let leaked: &'static str = Box::leak(s.to_owned().into_boxed_str());
        let id = vec.len() as u32;
        let sym = Sym(id);
        vec.push(leaked);
        map.insert(leaked, sym);
        self.arena_bytes
            .fetch_add(leaked.len() as u64 + 16, Ordering::Relaxed);
        sym
    }

    fn resolve(&self, sym: Sym) -> &'static str {
        let vec = self.vec.read();
        vec.get(sym.0 as usize).copied().unwrap_or("")
    }

    fn stats(&self) -> InternerStats {
        let unique = self.vec.read().len();
        InternerStats {
            unique_strings: unique,
            total_intern_calls: self.total_calls.load(Ordering::Relaxed),
            arena_bytes: self.arena_bytes.load(Ordering::Relaxed) as usize,
            estimated_bytes_saved: self.bytes_saved.load(Ordering::Relaxed),
        }
    }
}

static INTERNER: OnceLock<GlobalInterner> = OnceLock::new();

#[inline]
fn global() -> &'static GlobalInterner {
    INTERNER.get_or_init(GlobalInterner::new)
}

#[inline]
pub fn intern(s: &str) -> Sym {
    global().intern(s)
}

#[inline]
pub fn intern_lower(s: &str) -> Sym {
    if s.bytes().all(|b| !b.is_ascii_uppercase()) {
        return global().intern(s);
    }
    let lowered = s.to_ascii_lowercase();
    global().intern(&lowered)
}

#[inline]
pub fn resolve(sym: Sym) -> &'static str {
    global().resolve(sym)
}

pub fn interner_stats() -> InternerStats {
    global().stats()
}

macro_rules! define_preinterned {
    ($($ident:ident => $lit:literal),* $(,)?) => {
        const PREINTERNED: &[&str] = &[$($lit),*];

        #[allow(non_camel_case_types, dead_code, clippy::upper_case_acronyms)]
        #[repr(u32)]
        enum PreIdx {
            $($ident,)*
        }

        #[allow(dead_code)]
        pub mod sym {
            use super::{PreIdx, Sym};
            $(pub const $ident: Sym = Sym(PreIdx::$ident as u32);)*
        }
    };
}

define_preinterned! {
    EMPTY => "",
    // Core HTML structure tags
    HTML => "html",
    HEAD => "head",
    BODY => "body",
    TITLE => "title",
    BASE => "base",
    LINK => "link",
    META => "meta",
    STYLE => "style",
    SCRIPT => "script",
    NOSCRIPT => "noscript",
    TEMPLATE => "template",
    // Sectioning & layout tags
    DIV => "div",
    SPAN => "span",
    P => "p",
    A => "a",
    HEADER => "header",
    FOOTER => "footer",
    MAIN => "main",
    NAV => "nav",
    SECTION => "section",
    ARTICLE => "article",
    ASIDE => "aside",
    H1 => "h1",
    H2 => "h2",
    H3 => "h3",
    H4 => "h4",
    H5 => "h5",
    H6 => "h6",
    // Lists & text
    UL => "ul",
    OL => "ol",
    LI => "li",
    DL => "dl",
    DT => "dt",
    DD => "dd",
    BR => "br",
    HR => "hr",
    PRE => "pre",
    CODE => "code",
    BLOCKQUOTE => "blockquote",
    STRONG => "strong",
    B => "b",
    EM => "em",
    I => "i",
    SMALL => "small",
    SUB => "sub",
    SUP => "sup",
    MARK => "mark",
    TIME => "time",
    FIGURE => "figure",
    FIGCAPTION => "figcaption",
    DETAILS => "details",
    SUMMARY => "summary",
    DIALOG => "dialog",
    // Media & embedded
    IMG => "img",
    PICTURE => "picture",
    SOURCE => "source",
    VIDEO => "video",
    AUDIO => "audio",
    CANVAS => "canvas",
    SVG => "svg",
    PATH => "path",
    IFRAME => "iframe",
    EMBED => "embed",
    OBJECT => "object",
    PARAM => "param",
    TRACK => "track",
    AREA => "area",
    MAP => "map",
    WBR => "wbr",
    // Tables
    TABLE => "table",
    CAPTION => "caption",
    THEAD => "thead",
    TBODY => "tbody",
    TFOOT => "tfoot",
    TR => "tr",
    TH => "th",
    TD => "td",
    COL => "col",
    COLGROUP => "colgroup",
    // Forms & interactive
    FORM => "form",
    INPUT => "input",
    BUTTON => "button",
    SELECT => "select",
    OPTION => "option",
    OPTGROUP => "optgroup",
    TEXTAREA => "textarea",
    LABEL => "label",
    FIELDSET => "fieldset",
    LEGEND => "legend",
    DATALIST => "datalist",
    OUTPUT => "output",
    PROGRESS => "progress",
    METER => "meter",
    // Common attributes
    ID => "id",
    CLASS => "class",
    HREF => "href",
    SRC => "src",
    ALT => "alt",
    NAME => "name",
    VALUE => "value",
    TYPE => "type",
    ROLE => "role",
    REL => "rel",
    TARGET => "target",
    ACTION => "action",
    METHOD => "method",
    PLACEHOLDER => "placeholder",
    CONTENT => "content",
    PROPERTY => "property",
    CHARSET => "charset",
    LANG => "lang",
    DIR => "dir",
    HIDDEN => "hidden",
    DISABLED => "disabled",
    CHECKED => "checked",
    SELECTED => "selected",
    READONLY => "readonly",
    REQUIRED => "required",
    TABINDEX => "tabindex",
    FOR => "for",
    WIDTH => "width",
    HEIGHT => "height",
    OPEN => "open",
    // ARIA attributes
    ARIA_LABEL => "aria-label",
    ARIA_LABELLEDBY => "aria-labelledby",
    ARIA_DESCRIBEDBY => "aria-describedby",
    ARIA_HIDDEN => "aria-hidden",
    ARIA_EXPANDED => "aria-expanded",
    ARIA_CHECKED => "aria-checked",
    ARIA_SELECTED => "aria-selected",
    ARIA_DISABLED => "aria-disabled",
    ARIA_REQUIRED => "aria-required",
    ARIA_CURRENT => "aria-current",
    ARIA_MODAL => "aria-modal",
    ARIA_PRESSED => "aria-pressed",
    ARIA_VALUENOW => "aria-valuenow",
    ARIA_HASPOPUP => "aria-haspopup",
    ARIA_LIVE => "aria-live",
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preinterned_symbols_match() {
        assert_eq!(sym::DIV.as_str(), "div");
        assert_eq!(intern("div"), sym::DIV);
        assert_eq!(intern_lower("DIV"), sym::DIV);
        assert_eq!(sym::ARIA_LABEL.as_str(), "aria-label");
    }

    #[test]
    fn dynamic_interning_deduplicates() {
        let a = intern("custom-agent-tag-xyz");
        let b = intern("custom-agent-tag-xyz");
        assert_eq!(a, b);
        assert_eq!(a.as_str(), "custom-agent-tag-xyz");
        assert!(interner_stats().estimated_bytes_saved > 0);
    }
}
