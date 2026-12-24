use nero_core::{intern_lower, sym, NeroError, Result, Sym};
use nero_dom::{Document, NodeFlags, NodeId, NodeKind};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default)]
pub struct Specificity {
    pub ids: u16,
    pub classes: u16,
    pub tags: u16,
}

impl Specificity {
    pub fn add(&mut self, other: Specificity) {
        self.ids = self.ids.saturating_add(other.ids);
        self.classes = self.classes.saturating_add(other.classes);
        self.tags = self.tags.saturating_add(other.tags);
    }
}

#[derive(Debug, Clone)]
pub struct SelectorList {
    pub selectors: Vec<ComplexSelector>,
}

#[derive(Debug, Clone)]
pub struct ComplexSelector {
    /// Stored right-to-left for fast matching: `(compound, combinator_to_next_left)`
    /// e.g. `div > p.lead` -> `[(p.lead, Some(Child)), (div, None)]`
    pub parts: Vec<(CompoundSelector, Option<Combinator>)>,
    pub specificity: Specificity,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Combinator {
    Descendant,
    Child,
    AdjacentSibling,
    GeneralSibling,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PseudoElement {
    Before,
    After,
}

#[derive(Debug, Clone, Default)]
pub struct CompoundSelector {
    pub tag: Option<Sym>,
    pub universal: bool,
    pub simple: Vec<SimpleSelector>,
    pub pseudo_element: Option<PseudoElement>,
}

#[derive(Debug, Clone)]
pub enum SimpleSelector {
    Id(String),
    Class(String),
    Attr {
        name: Sym,
        op: AttrOp,
        value: String,
        case_insensitive: bool,
    },
    Pseudo(PseudoClass),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AttrOp {
    Exists,
    Equals,
    Includes,    // ~=
    DashMatch,   // |=
    Prefix,      // ^=
    Suffix,      // $=
    Substring,   // *=
}

#[derive(Debug, Clone)]
pub enum PseudoClass {
    FirstChild,
    LastChild,
    OnlyChild,
    FirstOfType,
    LastOfType,
    OnlyOfType,
    NthChild(i32, i32),     // An + B
    NthLastChild(i32, i32), // An + B
    NthOfType(i32, i32),
    NthLastOfType(i32, i32),
    Empty,
    Root,
    Checked,
    Disabled,
    Enabled,
    Focus,
    Required,
    Optional,
    ReadOnly,
    ReadWrite,
    PlaceholderShown,
    Link,
    Visited,
    Hover,
    Active,
    Not(SelectorList),
    Is(SelectorList),
    Where(SelectorList),
    Has(SelectorList),
}

pub fn parse_selector_list(input: &str) -> Result<SelectorList> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return Err(NeroError::InvalidSelector("empty selector".into()));
    }
    let parts = split_top_level(trimmed, ',');
    let mut selectors = Vec::with_capacity(parts.len());
    for part in parts {
        let p = part.trim();
        if p.is_empty() {
            continue;
        }
        selectors.push(parse_complex(p)?);
    }
    if selectors.is_empty() {
        return Err(NeroError::InvalidSelector(input.into()));
    }
    Ok(SelectorList { selectors })
}

fn parse_complex(input: &str) -> Result<ComplexSelector> {
    let bytes = input.as_bytes();
    let len = bytes.len();
    let mut i = 0usize;

    let mut compounds: Vec<CompoundSelector> = Vec::new();
    let mut combinators: Vec<Combinator> = Vec::new();

    skip_ws(bytes, &mut i);
    while i < len {
        let (comp, next_i) = parse_compound(input, i)?;
        compounds.push(comp);
        i = next_i;

        let before_ws = i;
        skip_ws(bytes, &mut i);
        if i >= len {
            break;
        }

        let comb = match bytes[i] {
            b'>' => {
                i += 1;
                skip_ws(bytes, &mut i);
                Combinator::Child
            }
            b'+' => {
                i += 1;
                skip_ws(bytes, &mut i);
                Combinator::AdjacentSibling
            }
            b'~' => {
                i += 1;
                skip_ws(bytes, &mut i);
                Combinator::GeneralSibling
            }
            _ => {
                if i == before_ws {
                    return Err(NeroError::InvalidSelector(format!(
                        "unexpected token at `{}` in `{input}`",
                        &input[i..]
                    )));
                }
                Combinator::Descendant
            }
        };
        combinators.push(comb);
    }

    if compounds.is_empty() {
        return Err(NeroError::InvalidSelector(input.into()));
    }

    let mut spec = Specificity::default();
    for c in &compounds {
        spec.add(compound_specificity(c));
    }

    // Reverse into right-to-left order
    let mut parts = Vec::with_capacity(compounds.len());
    for idx in (0..compounds.len()).rev() {
        let comb = if idx > 0 {
            Some(combinators[idx - 1])
        } else {
            None
        };
        parts.push((compounds[idx].clone(), comb));
    }

    Ok(ComplexSelector {
        parts,
        specificity: spec,
    })
}

fn parse_compound(input: &str, start: usize) -> Result<(CompoundSelector, usize)> {
    let bytes = input.as_bytes();
    let len = bytes.len();
    let mut i = start;
    let mut comp = CompoundSelector::default();

    if i < len && bytes[i] == b'*' {
        comp.universal = true;
        i += 1;
    } else if i < len && is_ident_start(bytes[i]) {
        let s = i;
        while i < len && is_ident_char(bytes[i]) {
            i += 1;
        }
        comp.tag = Some(intern_lower(&input[s..i]));
    }

    while i < len {
        match bytes[i] {
            b'#' => {
                i += 1;
                let (ident, next_i) = parse_css_ident(input, i);
                if ident.is_empty() {
                    return Err(NeroError::InvalidSelector(input.into()));
                }
                i = next_i;
                comp.simple.push(SimpleSelector::Id(ident));
            }
            b'.' => {
                i += 1;
                let (ident, next_i) = parse_css_ident(input, i);
                if ident.is_empty() {
                    return Err(NeroError::InvalidSelector(input.into()));
                }
                i = next_i;
                comp.simple.push(SimpleSelector::Class(ident));
            }
            b'[' => {
                let (attr_sel, next_i) = parse_attr_selector(input, i)?;
                comp.simple.push(attr_sel);
                i = next_i;
            }
            b':' => {
                i += 1;
                let is_pseudo_elem = if i < len && bytes[i] == b':' {
                    i += 1;
                    true
                } else {
                    false
                };
                let s = i;
                while i < len && is_ident_char(bytes[i]) {
                    i += 1;
                }
                let name = input[s..i].to_ascii_lowercase();
                let arg = if i < len && bytes[i] == b'(' {
                    let (inner, after) = extract_balanced_parens(input, i)?;
                    i = after;
                    Some(inner)
                } else {
                    None
                };

                if is_pseudo_elem || matches!(name.as_str(), "before" | "after" | "placeholder") {
                    if name == "before" {
                        comp.pseudo_element = Some(PseudoElement::Before);
                    } else if name == "after" {
                        comp.pseudo_element = Some(PseudoElement::After);
                    }
                    continue;
                }

                if let Some(pc) = parse_pseudo_class(&name, arg)? {
                    comp.simple.push(SimpleSelector::Pseudo(pc));
                }
            }
            _ => break,
        }
    }

    if i == start {
        return Err(NeroError::InvalidSelector(format!(
            "cannot parse selector at `{}`",
            &input[start..]
        )));
    }

    Ok((comp, i))
}

fn parse_attr_selector(input: &str, start: usize) -> Result<(SimpleSelector, usize)> {
    let bytes = input.as_bytes();
    let len = bytes.len();
    let mut i = start + 1;
    skip_ws(bytes, &mut i);
    let ns = i;
    while i < len
        && !bytes[i].is_ascii_whitespace()
        && !matches!(bytes[i], b'=' | b'~' | b'|' | b'^' | b'$' | b'*' | b']')
    {
        i += 1;
    }
    let name = intern_lower(&input[ns..i]);
    skip_ws(bytes, &mut i);

    if i < len && bytes[i] == b']' {
        return Ok((
            SimpleSelector::Attr {
                name,
                op: AttrOp::Exists,
                value: String::new(),
                case_insensitive: false,
            },
            i + 1,
        ));
    }

    let op = if i + 1 < len && bytes[i + 1] == b'=' {
        let o = match bytes[i] {
            b'~' => AttrOp::Includes,
            b'|' => AttrOp::DashMatch,
            b'^' => AttrOp::Prefix,
            b'$' => AttrOp::Suffix,
            b'*' => AttrOp::Substring,
            _ => return Err(NeroError::InvalidSelector(input.into())),
        };
        i += 2;
        o
    } else if i < len && bytes[i] == b'=' {
        i += 1;
        AttrOp::Equals
    } else {
        return Err(NeroError::InvalidSelector(input.into()));
    };

    skip_ws(bytes, &mut i);
    let value = if i < len && (bytes[i] == b'"' || bytes[i] == b'\'') {
        let q = bytes[i];
        i += 1;
        let vs = i;
        while i < len && bytes[i] != q {
            i += 1;
        }
        let v = input[vs..i].to_string();
        if i < len {
            i += 1;
        }
        v
    } else {
        let vs = i;
        while i < len && !bytes[i].is_ascii_whitespace() && bytes[i] != b']' {
            i += 1;
        }
        input[vs..i].to_string()
    };

    skip_ws(bytes, &mut i);
    let mut case_insensitive = false;
    if i < len && (bytes[i] == b'i' || bytes[i] == b'I') {
        case_insensitive = true;
        i += 1;
        skip_ws(bytes, &mut i);
    } else if i < len && (bytes[i] == b's' || bytes[i] == b'S') {
        i += 1;
        skip_ws(bytes, &mut i);
    }

    if i >= len || bytes[i] != b']' {
        return Err(NeroError::InvalidSelector(input.into()));
    }

    Ok((
        SimpleSelector::Attr {
            name,
            op,
            value,
            case_insensitive,
        },
        i + 1,
    ))
}

fn parse_pseudo_class(name: &str, arg: Option<&str>) -> Result<Option<PseudoClass>> {
    Ok(match name {
        "first-child" => Some(PseudoClass::FirstChild),
        "last-child" => Some(PseudoClass::LastChild),
        "only-child" => Some(PseudoClass::OnlyChild),
        "first-of-type" => Some(PseudoClass::FirstOfType),
        "last-of-type" => Some(PseudoClass::LastOfType),
        "only-of-type" => Some(PseudoClass::OnlyOfType),
        "nth-child" => {
            let (a, b) = parse_an_plus_b(arg.unwrap_or("1"));
            Some(PseudoClass::NthChild(a, b))
        }
        "nth-last-child" => {
            let (a, b) = parse_an_plus_b(arg.unwrap_or("1"));
            Some(PseudoClass::NthLastChild(a, b))
        }
        "nth-of-type" => {
            let (a, b) = parse_an_plus_b(arg.unwrap_or("1"));
            Some(PseudoClass::NthOfType(a, b))
        }
        "nth-last-of-type" => {
            let (a, b) = parse_an_plus_b(arg.unwrap_or("1"));
            Some(PseudoClass::NthLastOfType(a, b))
        }
        "empty" => Some(PseudoClass::Empty),
        "root" => Some(PseudoClass::Root),
        "checked" => Some(PseudoClass::Checked),
        "disabled" => Some(PseudoClass::Disabled),
        "enabled" => Some(PseudoClass::Enabled),
        "focus" | "focus-visible" | "focus-within" => Some(PseudoClass::Focus),
        "required" => Some(PseudoClass::Required),
        "optional" => Some(PseudoClass::Optional),
        "read-only" => Some(PseudoClass::ReadOnly),
        "read-write" => Some(PseudoClass::ReadWrite),
        "placeholder-shown" => Some(PseudoClass::PlaceholderShown),
        "link" | "any-link" => Some(PseudoClass::Link),
        "visited" => Some(PseudoClass::Visited),
        "hover" => Some(PseudoClass::Hover),
        "active" => Some(PseudoClass::Active),
        "not" => Some(PseudoClass::Not(parse_selector_list(arg.unwrap_or(""))?)),
        "is" | "matches" => Some(PseudoClass::Is(parse_selector_list(arg.unwrap_or(""))?)),
        "where" => Some(PseudoClass::Where(parse_selector_list(arg.unwrap_or(""))?)),
        "has" => Some(PseudoClass::Has(parse_selector_list(arg.unwrap_or(""))?)),
        _ => None,
    })
}

fn parse_an_plus_b(s: &str) -> (i32, i32) {
    let clean: String = s.chars().filter(|c| !c.is_whitespace()).collect();
    let lower = clean.to_ascii_lowercase();
    if lower == "odd" {
        return (2, 1);
    }
    if lower == "even" {
        return (2, 0);
    }
    if let Some(n_pos) = lower.find('n') {
        let a_str = &lower[..n_pos];
        let a = match a_str {
            "" | "+" => 1,
            "-" => -1,
            other => other.parse().unwrap_or(1),
        };
        let b_str = &lower[n_pos + 1..];
        let b = if b_str.is_empty() {
            0
        } else {
            b_str.parse().unwrap_or(0)
        };
        (a, b)
    } else {
        (0, lower.parse().unwrap_or(1))
    }
}

fn compound_specificity(c: &CompoundSelector) -> Specificity {
    let mut s = Specificity::default();
    if c.tag.is_some() {
        s.tags += 1;
    }
    for simp in &c.simple {
        match simp {
            SimpleSelector::Id(_) => s.ids += 1,
            SimpleSelector::Class(_) | SimpleSelector::Attr { .. } => s.classes += 1,
            SimpleSelector::Pseudo(PseudoClass::Where(_)) => {}
            SimpleSelector::Pseudo(PseudoClass::Not(list) | PseudoClass::Is(list) | PseudoClass::Has(list)) => {
                if let Some(max) = list.selectors.iter().map(|x| x.specificity).max() {
                    s.add(max);
                }
            }
            SimpleSelector::Pseudo(_) => s.classes += 1,
        }
    }
    s
}

pub fn query_selector(doc: &Document, root: NodeId, selector: &str) -> Result<Option<NodeId>> {
    let list = parse_selector_list(selector)?;
    for id in doc.descendants(root) {
        if doc.node(id).kind == NodeKind::Element && matches_list(doc, id, &list) {
            return Ok(Some(id));
        }
    }
    Ok(None)
}

pub fn query_selector_all(doc: &Document, root: NodeId, selector: &str) -> Result<Vec<NodeId>> {
    let list = parse_selector_list(selector)?;
    let mut out = Vec::new();
    for id in doc.descendants(root) {
        if doc.node(id).kind == NodeKind::Element && matches_list(doc, id, &list) {
            out.push(id);
        }
    }
    Ok(out)
}

pub fn matches_selector(doc: &Document, node: NodeId, selector: &str) -> Result<bool> {
    let list = parse_selector_list(selector)?;
    Ok(matches_list(doc, node, &list))
}

pub fn matches_list(doc: &Document, node: NodeId, list: &SelectorList) -> bool {
    list.selectors.iter().any(|s| matches_complex(doc, node, s))
}

pub fn matches_complex(doc: &Document, node: NodeId, sel: &ComplexSelector) -> bool {
    matches_complex_from(doc, node, &sel.parts, 0)
}

fn matches_complex_from(
    doc: &Document,
    node: NodeId,
    parts: &[(CompoundSelector, Option<Combinator>)],
    idx: usize,
) -> bool {
    let (comp, comb) = &parts[idx];
    if !matches_compound(doc, node, comp) {
        return false;
    }
    let Some(combinator) = comb else {
        return true;
    };
    let next_idx = idx + 1;

    match combinator {
        Combinator::Child => {
            if let Some(p) = doc.node(node).parent {
                if doc.node(p).kind == NodeKind::Element {
                    return matches_complex_from(doc, p, parts, next_idx);
                }
            }
            false
        }
        Combinator::Descendant => {
            for anc in doc.ancestors(node) {
                if doc.node(anc).kind == NodeKind::Element
                    && matches_complex_from(doc, anc, parts, next_idx)
                {
                    return true;
                }
            }
            false
        }
        Combinator::AdjacentSibling => {
            let mut prev = doc.node(node).prev_sibling;
            while let Some(p) = prev {
                if doc.node(p).kind == NodeKind::Element {
                    return matches_complex_from(doc, p, parts, next_idx);
                }
                prev = doc.node(p).prev_sibling;
            }
            false
        }
        Combinator::GeneralSibling => {
            let mut prev = doc.node(node).prev_sibling;
            while let Some(p) = prev {
                if doc.node(p).kind == NodeKind::Element
                    && matches_complex_from(doc, p, parts, next_idx)
                {
                    return true;
                }
                prev = doc.node(p).prev_sibling;
            }
            false
        }
    }
}

fn matches_compound(doc: &Document, node: NodeId, comp: &CompoundSelector) -> bool {
    let n = doc.node(node);
    if n.kind != NodeKind::Element {
        return false;
    }
    if let Some(tag) = comp.tag {
        if n.tag != tag {
            return false;
        }
    }
    for simp in &comp.simple {
        if !matches_simple(doc, node, simp) {
            return false;
        }
    }
    true
}

fn matches_simple(doc: &Document, node: NodeId, simp: &SimpleSelector) -> bool {
    match simp {
        SimpleSelector::Id(id) => doc.id_attr(node) == Some(id.as_str()),
        SimpleSelector::Class(cls) => doc.has_class(node, cls),
        SimpleSelector::Attr {
            name,
            op,
            value,
            case_insensitive,
        } => {
            let Some(actual) = doc.get_attr(node, *name) else {
                return false;
            };
            if *op == AttrOp::Exists {
                return true;
            }
            let (a, b): (std::borrow::Cow<'_, str>, std::borrow::Cow<'_, str>) =
                if *case_insensitive {
                    (
                        std::borrow::Cow::Owned(actual.to_ascii_lowercase()),
                        std::borrow::Cow::Owned(value.to_ascii_lowercase()),
                    )
                } else {
                    (
                        std::borrow::Cow::Borrowed(actual),
                        std::borrow::Cow::Borrowed(value.as_str()),
                    )
                };
            match op {
                AttrOp::Exists => true,
                AttrOp::Equals => a == b,
                AttrOp::Includes => !b.is_empty() && a.split_ascii_whitespace().any(|t| t == b.as_ref()),
                AttrOp::DashMatch => a == b || a.starts_with(&format!("{b}-")),
                AttrOp::Prefix => !b.is_empty() && a.starts_with(b.as_ref()),
                AttrOp::Suffix => !b.is_empty() && a.ends_with(b.as_ref()),
                AttrOp::Substring => !b.is_empty() && a.contains(b.as_ref()),
            }
        }
        SimpleSelector::Pseudo(pc) => matches_pseudo(doc, node, pc),
    }
}

fn matches_pseudo(doc: &Document, node: NodeId, pc: &PseudoClass) -> bool {
    let n = doc.node(node);
    match pc {
        PseudoClass::Root => n.parent == Some(NodeId::DOCUMENT),
        PseudoClass::Empty => doc.children(node).next().is_none(),
        PseudoClass::Checked => n.flags.contains(NodeFlags::CHECKED) || n.flags.contains(NodeFlags::SELECTED),
        PseudoClass::Disabled => doc.is_disabled(node),
        PseudoClass::Enabled => !doc.is_disabled(node),
        PseudoClass::Focus => n.flags.contains(NodeFlags::FOCUSED),
        PseudoClass::Required => doc.has_attr(node, sym::REQUIRED),
        PseudoClass::Optional => !doc.has_attr(node, sym::REQUIRED),
        PseudoClass::ReadOnly => doc.has_attr(node, sym::READONLY),
        PseudoClass::ReadWrite => {
            matches!(n.tag, sym::INPUT | sym::TEXTAREA)
                && !doc.has_attr(node, sym::READONLY)
                && !doc.is_disabled(node)
        }
        PseudoClass::PlaceholderShown => {
            matches!(n.tag, sym::INPUT | sym::TEXTAREA)
                && doc.has_attr(node, sym::PLACEHOLDER)
                && doc.form_value(node).is_empty()
        }
        PseudoClass::Link => matches!(n.tag, sym::A | sym::AREA) && doc.has_attr(node, sym::HREF),
        PseudoClass::Visited | PseudoClass::Hover | PseudoClass::Active => false,
        PseudoClass::FirstChild => elem_sibling_index(doc, node).0 == 1,
        PseudoClass::LastChild => {
            let (idx, total) = elem_sibling_index(doc, node);
            idx == total && total > 0
        }
        PseudoClass::OnlyChild => elem_sibling_index(doc, node).1 == 1,
        PseudoClass::FirstOfType => elem_type_index(doc, node).0 == 1,
        PseudoClass::LastOfType => {
            let (idx, total) = elem_type_index(doc, node);
            idx == total && total > 0
        }
        PseudoClass::OnlyOfType => elem_type_index(doc, node).1 == 1,
        PseudoClass::NthChild(a, b) => {
            let (idx, _) = elem_sibling_index(doc, node);
            matches_an_plus_b(idx as i32, *a, *b)
        }
        PseudoClass::NthLastChild(a, b) => {
            let (idx, total) = elem_sibling_index(doc, node);
            let from_end = (total - idx + 1) as i32;
            matches_an_plus_b(from_end, *a, *b)
        }
        PseudoClass::NthOfType(a, b) => {
            let (idx, _) = elem_type_index(doc, node);
            matches_an_plus_b(idx as i32, *a, *b)
        }
        PseudoClass::NthLastOfType(a, b) => {
            let (idx, total) = elem_type_index(doc, node);
            let from_end = (total - idx + 1) as i32;
            matches_an_plus_b(from_end, *a, *b)
        }
        PseudoClass::Not(list) => !matches_list(doc, node, list),
        PseudoClass::Is(list) | PseudoClass::Where(list) => matches_list(doc, node, list),
        PseudoClass::Has(list) => doc
            .descendants(node)
            .any(|d| doc.node(d).kind == NodeKind::Element && matches_list(doc, d, list)),
    }
}

fn elem_sibling_index(doc: &Document, node: NodeId) -> (usize, usize) {
    let Some(parent) = doc.node(node).parent else {
        return (1, 1);
    };
    let mut idx = 0;
    let mut total = 0;
    for child in doc.element_children(parent) {
        total += 1;
        if child == node {
            idx = total;
        }
    }
    (idx, total)
}

fn elem_type_index(doc: &Document, node: NodeId) -> (usize, usize) {
    let tag = doc.node(node).tag;
    let Some(parent) = doc.node(node).parent else {
        return (1, 1);
    };
    let mut idx = 0;
    let mut total = 0;
    for child in doc.element_children(parent) {
        if doc.node(child).tag == tag {
            total += 1;
            if child == node {
                idx = total;
            }
        }
    }
    (idx, total)
}

fn matches_an_plus_b(idx: i32, a: i32, b: i32) -> bool {
    if a == 0 {
        return idx == b;
    }
    let diff = idx - b;
    if diff % a != 0 {
        return false;
    }
    diff / a >= 0
}

fn split_top_level(s: &str, sep: char) -> Vec<&str> {
    let mut out = Vec::new();
    let mut depth_paren = 0i32;
    let mut depth_brack = 0i32;
    let mut quote: Option<char> = None;
    let mut start = 0usize;

    for (i, ch) in s.char_indices() {
        if let Some(q) = quote {
            if ch == q {
                quote = None;
            }
            continue;
        }
        match ch {
            '"' | '\'' => quote = Some(ch),
            '(' => depth_paren += 1,
            ')' => depth_paren = (depth_paren - 1).max(0),
            '[' => depth_brack += 1,
            ']' => depth_brack = (depth_brack - 1).max(0),
            c if c == sep && depth_paren == 0 && depth_brack == 0 => {
                out.push(&s[start..i]);
                start = i + ch.len_utf8();
            }
            _ => {}
        }
    }
    out.push(&s[start..]);
    out
}

fn extract_balanced_parens(s: &str, open_idx: usize) -> Result<(&str, usize)> {
    let mut depth = 0i32;
    for (rel, ch) in s[open_idx..].char_indices() {
        match ch {
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth == 0 {
                    return Ok((&s[open_idx + 1..open_idx + rel], open_idx + rel + 1));
                }
            }
            _ => {}
        }
    }
    Err(NeroError::InvalidSelector(s.into()))
}

#[inline]
fn skip_ws(bytes: &[u8], i: &mut usize) {
    while *i < bytes.len() && bytes[*i].is_ascii_whitespace() {
        *i += 1;
    }
}

#[inline]
fn is_ident_start(b: u8) -> bool {
    b.is_ascii_alphabetic() || b == b'_' || b == b'-' || b >= 128
}

/// Parses a CSS identifier supporting backslash escapes (e.g., Tailwind `.w-1\/2`, `.md\:flex`).
fn parse_css_ident(input: &str, start: usize) -> (String, usize) {
    let bytes = input.as_bytes();
    let len = bytes.len();
    let mut i = start;
    let mut out = String::new();
    while i < len {
        if bytes[i] == b'\\' && i + 1 < len {
            i += 1;
            let ch = input[i..].chars().next().unwrap();
            out.push(ch);
            i += ch.len_utf8();
        } else if is_ident_char(bytes[i]) {
            let ch = input[i..].chars().next().unwrap();
            out.push(ch);
            i += ch.len_utf8();
        } else {
            break;
        }
    }
    (out, i)
}

#[inline]
fn is_ident_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b'-' || b >= 128
}

#[cfg(test)]
mod tests {
    use super::*;
    use nero_dom::parse_html;

    #[test]
    fn supports_complex_css4_selectors() {
        let doc = parse_html(
            r#"<html><body>
              <ul id="nav" class="menu primary">
                <li data-role="home"><a href="/">Home</a></li>
                <li data-role="pricing" class="active"><a href="/pricing">Pricing</a></li>
                <li data-role="login"><button disabled>Sign In</button></li>
              </ul>
            </body></html>"#,
        );
        let a = query_selector(&doc, doc.root(), "ul#nav.menu > li.active a[href^='/pri']").unwrap();
        assert!(a.is_some());
        let has_btn = query_selector(&doc, doc.root(), "li:has(button:disabled)").unwrap();
        assert!(has_btn.is_some());
        let nth = query_selector_all(&doc, doc.root(), "li:nth-child(odd)").unwrap();
        assert_eq!(nth.len(), 2);
    }
}
