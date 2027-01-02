use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::Arc;

#[derive(Clone, Debug)]
struct Token<'a> {
    text: &'a str,
    start: usize,
}

fn quoted_end(bytes: &[u8], start: usize, quote: u8) -> Option<usize> {
    let mut cursor = start + 1;
    while cursor < bytes.len() {
        if bytes[cursor] == b'\\' {
            cursor = (cursor + 2).min(bytes.len());
        } else if bytes[cursor] == quote {
            return Some(cursor + 1);
        } else {
            cursor += 1;
        }
    }
    None
}

fn raw_string_end(bytes: &[u8], start: usize, prefix_len: usize) -> Option<usize> {
    let mut quote = start + prefix_len;
    while quote < bytes.len() && bytes[quote] == b'#' {
        quote += 1;
    }
    if bytes.get(quote) != Some(&b'"') {
        return None;
    }
    let hashes = quote - start - prefix_len;
    let mut cursor = quote + 1;
    while cursor < bytes.len() {
        if bytes[cursor] == b'"'
            && bytes
                .get(cursor + 1..cursor + 1 + hashes)
                .is_some_and(|closing| closing.iter().all(|byte| *byte == b'#'))
        {
            return Some(cursor + 1 + hashes);
        }
        cursor += 1;
    }
    None
}

fn lex(source: &str) -> Result<Vec<Token<'_>>, usize> {
    let mut tokens = Vec::new();
    visit_tokens(source, |token| tokens.push(token))?;
    Ok(tokens)
}

fn visit_tokens<'a>(source: &'a str, mut emit: impl FnMut(Token<'a>)) -> Result<(), usize> {
    let bytes = source.as_bytes();
    let mut cursor = 0;
    while cursor < bytes.len() {
        if bytes[cursor].is_ascii_whitespace() {
            cursor += 1;
            continue;
        }
        if bytes[cursor..].starts_with(b"//") {
            cursor = bytes[cursor..]
                .iter()
                .position(|byte| *byte == b'\n')
                .map_or(bytes.len(), |offset| cursor + offset + 1);
            continue;
        }
        if bytes[cursor..].starts_with(b"/*") {
            let start = cursor;
            let mut depth = 1usize;
            cursor += 2;
            while cursor < bytes.len() && depth > 0 {
                if bytes[cursor..].starts_with(b"/*") {
                    depth += 1;
                    cursor += 2;
                } else if bytes[cursor..].starts_with(b"*/") {
                    depth -= 1;
                    cursor += 2;
                } else {
                    cursor += 1;
                }
            }
            if depth != 0 {
                return Err(start);
            }
            continue;
        }

        let start = cursor;
        let raw_prefix = if bytes[cursor..].starts_with(b"br") || bytes[cursor..].starts_with(b"cr")
        {
            Some(2)
        } else if bytes[cursor..].starts_with(b"r") {
            Some(1)
        } else {
            None
        };
        if let Some(prefix_len) = raw_prefix {
            if let Some(end) = raw_string_end(bytes, cursor, prefix_len) {
                cursor = end;
                emit(Token {
                    text: &source[start..cursor],
                    start,
                });
                continue;
            }
        }

        let ordinary_string = bytes[cursor] == b'"'
            || ((bytes[cursor] == b'b' || bytes[cursor] == b'c')
                && bytes.get(cursor + 1) == Some(&b'"'));
        if ordinary_string {
            let quote = if bytes[cursor] == b'"' {
                cursor
            } else {
                cursor + 1
            };
            cursor = quoted_end(bytes, quote, b'"').ok_or(start)?;
            emit(Token {
                text: &source[start..cursor],
                start,
            });
            continue;
        }

        let byte_char = bytes[cursor] == b'b' && bytes.get(cursor + 1) == Some(&b'\'');
        if byte_char || bytes[cursor] == b'\'' {
            let quote = if byte_char { cursor + 1 } else { cursor };
            if let Some(end) = char_literal_end(source, quote) {
                cursor = end;
                emit(Token {
                    text: &source[start..cursor],
                    start,
                });
                continue;
            }
        }

        if bytes[cursor].is_ascii_alphanumeric() || bytes[cursor] == b'_' {
            cursor += 1;
            while cursor < bytes.len()
                && (bytes[cursor].is_ascii_alphanumeric() || bytes[cursor] == b'_')
            {
                cursor += 1;
            }
        } else if bytes[cursor].is_ascii() {
            cursor += 1;
        } else {
            let width = source[cursor..]
                .chars()
                .next()
                .expect("cursor is on a character boundary")
                .len_utf8();
            cursor += width;
        }
        emit(Token {
            text: &source[start..cursor],
            start,
        });
    }
    Ok(())
}

fn char_literal_end(source: &str, quote: usize) -> Option<usize> {
    let bytes = source.as_bytes();
    let mut cursor = quote + 1;
    if bytes.get(cursor) == Some(&b'\\') {
        cursor += 1;
        match bytes.get(cursor)? {
            b'x' => cursor += 3,
            b'u' => {
                cursor += 1;
                if bytes.get(cursor) != Some(&b'{') {
                    return None;
                }
                cursor += 1;
                while cursor < bytes.len() && bytes[cursor] != b'}' {
                    cursor += 1;
                }
                cursor += 1;
            }
            _ => cursor += 1,
        }
    } else {
        let ch = source.get(cursor..)?.chars().next()?;
        cursor += ch.len_utf8();
    }
    (bytes.get(cursor) == Some(&b'\'')).then_some(cursor + 1)
}

fn delimiter_pairs(tokens: &[Token]) -> Result<Vec<Option<usize>>, usize> {
    let mut pairs = vec![None; tokens.len()];
    let mut stack: Vec<(usize, &str)> = Vec::new();
    for (index, token) in tokens.iter().enumerate() {
        match token.text {
            "{" | "(" | "[" => stack.push((index, token.text)),
            "}" | ")" | "]" => {
                let Some((opening, kind)) = stack.pop() else {
                    return Err(token.start);
                };
                let expected = match kind {
                    "{" => "}",
                    "(" => ")",
                    "[" => "]",
                    _ => unreachable!(),
                };
                if token.text != expected {
                    return Err(token.start);
                }
                pairs[opening] = Some(index);
            }
            _ => {}
        }
    }
    stack
        .last()
        .map_or(Ok(pairs), |(index, _)| Err(tokens[*index].start))
}

fn compact(tokens: &[Token], range: std::ops::Range<usize>) -> String {
    tokens[range].iter().map(|token| token.text).collect()
}

fn normalized_token_stream(tokens: &[Token], range: std::ops::Range<usize>) -> String {
    tokens[range]
        .iter()
        .map(|token| token.text)
        .collect::<Vec<_>>()
        .join(" ")
}

fn is_default_path(value: &str) -> bool {
    value == "Default::default()" || value == "std::default::Default::default()"
}

fn is_empty_allowlisted_field(name: &str, value: &str) -> bool {
    if is_default_path(value) {
        return true;
    }
    match name {
        "child_spawns" => matches!(
            value,
            "Vec::new()"
                | "std::vec::Vec::new()"
                | "Vec::default()"
                | "std::vec::Vec::default()"
                | "vec![]"
        ),
        "child_claim_allowance" | "spawn_record" => matches!(
            value,
            "None"
                | "Option::None"
                | "std::option::Option::None"
                | "Option::default()"
                | "std::option::Option::default()"
        ),
        "child_inputs" | "child_outputs" => matches!(
            value,
            "BTreeMap::new()"
                | "std::collections::BTreeMap::new()"
                | "BTreeMap::default()"
                | "std::collections::BTreeMap::default()"
        ),
        _ => false,
    }
}

fn is_struct_literal(tokens: &[Token], opening: usize) -> bool {
    opening > 0
        && (tokens[opening - 1].text == ">"
            || tokens[opening - 1]
                .text
                .chars()
                .next()
                .is_some_and(|character| character == '_' || character.is_alphabetic()))
}

fn field_edits_to_ignore(tokens: &[Token], pairs: &[Option<usize>]) -> Vec<bool> {
    let mut ignored = vec![false; tokens.len()];
    for (opening, token) in tokens.iter().enumerate() {
        if token.text != "{" || !is_struct_literal(tokens, opening) {
            continue;
        }
        let Some(closing) = pairs[opening] else {
            continue;
        };
        let mut start = opening + 1;
        while start < closing {
            let mut end = start;
            while end < closing {
                if let Some(nested_end) = pairs[end] {
                    end = nested_end + 1;
                } else if tokens[end].text == "," {
                    break;
                } else {
                    end += 1;
                }
            }
            if start + 1 < end && tokens[start + 1].text == ":" {
                let name = tokens[start].text;
                let allowed = matches!(
                    name,
                    "child_spawns"
                        | "child_claim_allowance"
                        | "child_inputs"
                        | "child_outputs"
                        | "spawn_record"
                );
                if allowed && is_empty_allowlisted_field(name, &compact(tokens, start + 2..end)) {
                    ignored[start..end].fill(true);
                    if end < closing && end + 1 < closing {
                        ignored[end] = true;
                    }
                }
            }
            if end == closing {
                break;
            }
            start = end + 1;
        }
    }
    ignored
}

fn significant_tokens<'a>(
    source_tokens: &[Token<'a>],
    pairs: &[Option<usize>],
    ignored: &[bool],
) -> Vec<(&'a str, usize)> {
    let mut significant = Vec::new();
    for (index, token) in source_tokens.iter().enumerate() {
        if ignored[index] {
            continue;
        }
        if token.text == "," {
            let nearest_group = pairs
                .iter()
                .enumerate()
                .filter_map(|(opening, closing)| {
                    closing
                        .filter(|closing| opening < index && index < *closing)
                        .map(|closing| (opening, closing))
                })
                .max_by_key(|(opening, _)| *opening);
            if let Some((_, closing)) = nearest_group.filter(|(opening, _)| {
                source_tokens[*opening].text == "{" && is_struct_literal(source_tokens, *opening)
            }) {
                let next = (index + 1..source_tokens.len()).find(|next| !ignored[*next]);
                if let Some(next) = next {
                    if source_tokens[next].text == "}" && next == closing {
                        continue;
                    }
                    if source_tokens[next].text == ","
                        && (index + 1..next).any(|skipped| ignored[skipped])
                    {
                        continue;
                    }
                }
            }
        }
        significant.push((token.text, token.start));
    }
    significant
}

fn additive_field_violations(old: &str, new: &str) -> Vec<usize> {
    let old_tokens = match lex(old) {
        Ok(tokens) => tokens,
        Err(position) => return vec![position],
    };
    let new_tokens = match lex(new) {
        Ok(tokens) => tokens,
        Err(position) => return vec![position],
    };
    let old_pairs = match delimiter_pairs(&old_tokens) {
        Ok(pairs) => pairs,
        Err(position) => return vec![position],
    };
    let new_pairs = match delimiter_pairs(&new_tokens) {
        Ok(pairs) => pairs,
        Err(position) => return vec![position],
    };
    let old_ignored = vec![false; old_tokens.len()];
    let new_ignored = field_edits_to_ignore(&new_tokens, &new_pairs);
    let before = significant_tokens(&old_tokens, &old_pairs, &old_ignored);
    let after = significant_tokens(&new_tokens, &new_pairs, &new_ignored);
    let mismatch = before
        .iter()
        .zip(&after)
        .position(|(left, right)| left.0 != right.0)
        .or_else(|| (before.len() != after.len()).then_some(before.len().min(after.len())));
    mismatch.map_or_else(Vec::new, |index| {
        vec![after
            .get(index)
            .map_or(new.len(), |(_, position)| *position)]
    })
}

#[derive(Clone, Debug)]
struct DeclaredField {
    public: bool,
    ty: String,
    line: usize,
}

#[derive(Clone, Debug)]
struct StructDeclaration {
    path: String,
    name: String,
    fields: BTreeMap<String, DeclaredField>,
    has_default: bool,
}

#[derive(Clone, Debug)]
struct LiteralField {
    name: String,
}

#[derive(Clone, Debug)]
struct StructLiteral {
    name: String,
    fields: Vec<LiteralField>,
}

fn split_field_ranges(
    tokens: &[Token],
    pairs: &[Option<usize>],
    start: usize,
    end: usize,
) -> Vec<std::ops::Range<usize>> {
    let mut ranges = Vec::new();
    let mut part = start;
    let mut angle_depth = 0usize;
    let mut cursor = start;
    while cursor < end {
        if let Some(close) = pairs[cursor] {
            cursor = close + 1;
            continue;
        }
        match tokens[cursor].text {
            "<" => angle_depth += 1,
            ">" => angle_depth = angle_depth.saturating_sub(1),
            "," if angle_depth == 0 => {
                if part < cursor {
                    ranges.push(part..cursor);
                }
                part = cursor + 1;
            }
            _ => {}
        }
        cursor += 1;
    }
    if part < end {
        ranges.push(part..end);
    }
    ranges
}

fn struct_declarations(source: &str, path: &str) -> Vec<StructDeclaration> {
    let Ok(file) = ParsedFile::parse(path, source) else {
        return Vec::new();
    };
    let tokens = &file.tokens;
    let pairs = &file.pairs;
    let explicit_defaults: BTreeSet<&str> = tokens
        .windows(4)
        .filter(|window| {
            window[0].text == "impl" && window[1].text == "Default" && window[2].text == "for"
        })
        .map(|window| window[3].text)
        .collect();
    let mut declarations = Vec::new();
    for index in 0..tokens.len().saturating_sub(2) {
        if tokens[index].text != "struct" || !is_ident(tokens[index + 1].text) {
            continue;
        }
        let name = tokens[index + 1].text.to_owned();
        let Some(open) = (index + 2..tokens.len())
            .find(|cursor| tokens[*cursor].text == "{" || tokens[*cursor].text == ";")
        else {
            continue;
        };
        if tokens[open].text != "{" {
            continue;
        }
        let Some(close) = pairs[open] else { continue };
        let fields = split_field_ranges(tokens, pairs, open + 1, close)
            .into_iter()
            .filter_map(|range| {
                let colon = range.clone().find(|at| tokens[*at].text == ":")?;
                let mut field_start = range.start;
                while tokens
                    .get(field_start)
                    .is_some_and(|token| token.text == "#")
                    && tokens
                        .get(field_start + 1)
                        .is_some_and(|token| token.text == "[")
                {
                    field_start = pairs[field_start + 1]? + 1;
                }
                let name_index = if tokens[field_start].text == "pub" {
                    if tokens
                        .get(field_start + 1)
                        .is_some_and(|token| token.text == "(")
                    {
                        return None;
                    }
                    field_start + 1
                } else {
                    field_start
                };
                if name_index + 1 != colon {
                    return None;
                }
                let field_name = tokens[name_index].text.to_owned();
                let ty = compact(tokens, colon + 1..range.end);
                let line = file.token_line(name_index);
                Some((
                    field_name,
                    DeclaredField {
                        public: name_index != field_start,
                        ty,
                        line,
                    },
                ))
            })
            .collect();
        let preceding_item_tokens = tokens[..index]
            .iter()
            .rev()
            .take_while(|token| token.text != "}" && token.text != ";")
            .count();
        let prior_boundary = index.saturating_sub(preceding_item_tokens);
        let prefix = compact(tokens, prior_boundary..index);
        let has_default = prefix.contains("derive(") && prefix.contains("Default")
            || explicit_defaults.contains(name.as_str());
        declarations.push(StructDeclaration {
            path: path.to_owned(),
            name,
            fields,
            has_default,
        });
    }
    declarations
}

fn type_has_default(
    ty: &str,
    all_declarations: &[StructDeclaration],
    default_types: &BTreeSet<String>,
) -> bool {
    let normalized = ty.replace("std::", "").replace("alloc::", "");
    let type_head = normalized
        .split('<')
        .next()
        .unwrap_or(&normalized)
        .rsplit("::")
        .next()
        .unwrap_or(&normalized);
    all_declarations
        .iter()
        .any(|item| type_head == item.name && item.has_default)
        || default_types.contains(type_head)
}

fn value_is_default_for(
    value: &str,
    ty: &str,
    all_declarations: &[StructDeclaration],
    default_types: &BTreeSet<String>,
) -> bool {
    let normalized = ty.replace("std::", "").replace("alloc::", "");
    let type_head = normalized
        .split('<')
        .next()
        .unwrap_or(&normalized)
        .rsplit("::")
        .next()
        .unwrap_or(&normalized);
    match type_head {
        "bool" => value == "false",
        "u8" | "u16" | "u32" | "u64" | "u128" | "usize" | "i8" | "i16" | "i32" | "i64" | "i128"
        | "isize" => matches!(
            value,
            "0" | "0u8"
                | "0u16"
                | "0u32"
                | "0u64"
                | "0usize"
                | "0i8"
                | "0i16"
                | "0i32"
                | "0i64"
                | "0isize"
        ),
        "f32" | "f64" => matches!(value, "0.0" | "0.0f32" | "0.0f64"),
        "char" => matches!(value, "'\\0'" | "'\\u{0}'"),
        "Option" => matches!(
            value,
            "None"
                | "Option::None"
                | "std::option::Option::None"
                | "Option::default()"
                | "Default::default()"
                | "std::default::Default::default()"
        ),
        "Vec" => matches!(
            value,
            "Vec::new()"
                | "std::vec::Vec::new()"
                | "Vec::default()"
                | "std::vec::Vec::default()"
                | "vec![]"
                | "Default::default()"
                | "std::default::Default::default()"
        ),
        "BTreeMap" => matches!(
            value,
            "BTreeMap::new()"
                | "std::collections::BTreeMap::new()"
                | "BTreeMap::default()"
                | "std::collections::BTreeMap::default()"
                | "Default::default()"
                | "std::default::Default::default()"
        ),
        "BTreeSet" => matches!(
            value,
            "BTreeSet::new()"
                | "std::collections::BTreeSet::new()"
                | "BTreeSet::default()"
                | "std::collections::BTreeSet::default()"
                | "Default::default()"
                | "std::default::Default::default()"
        ),
        "String" => matches!(
            value,
            "String::new()"
                | "std::string::String::new()"
                | "String::default()"
                | "Default::default()"
                | "std::default::Default::default()"
        ),
        _ => is_default_path(value) && type_has_default(ty, all_declarations, default_types),
    }
}

fn struct_literals(source: &str) -> Vec<StructLiteral> {
    let Ok(tokens) = lex(source) else {
        return Vec::new();
    };
    let Ok(pairs) = delimiter_pairs(&tokens) else {
        return Vec::new();
    };
    let mut literals = Vec::new();
    for (open, token) in tokens.iter().enumerate() {
        if token.text != "{" || !is_struct_literal(&tokens, open) {
            continue;
        }
        let close = match pairs[open] {
            Some(close) => close,
            None => continue,
        };
        let name = tokens[open - 1].text.to_owned();
        let fields = split_field_ranges(&tokens, &pairs, open + 1, close)
            .into_iter()
            .filter_map(|range| {
                let colon = range.clone().find(|at| tokens[*at].text == ":")?;
                if colon != range.start + 1 || !is_ident(tokens[range.start].text) {
                    return None;
                }
                Some(LiteralField {
                    name: tokens[range.start].text.to_owned(),
                })
            })
            .collect();
        literals.push(StructLiteral { name, fields });
    }
    literals
}

fn default_types(source: &str, declarations: &[StructDeclaration]) -> BTreeSet<String> {
    let mut defaults: BTreeSet<String> = declarations
        .iter()
        .filter(|declaration| declaration.has_default)
        .map(|declaration| declaration.name.clone())
        .collect();
    // 只需四個相鄰 token。整份輸入必須解析成功，才採用找到的 Default。
    let mut previous = ["", "", ""];
    let mut found = BTreeSet::new();
    let result = visit_tokens(source, |token| {
        if previous == ["impl", "Default", "for"] {
            found.insert(token.text.to_owned());
        }
        previous = [previous[1], previous[2], token.text];
    });
    if result.is_ok() {
        defaults.extend(found);
    }
    defaults
}

fn significant_tokens_linear<'a>(tokens: &[Token<'a>], ignored: &[bool]) -> Vec<(&'a str, usize)> {
    tokens
        .iter()
        .enumerate()
        .filter(|(index, _)| !ignored[*index])
        .map(|(_, token)| (token.text, token.start))
        .collect()
}

fn verified_additive_field_violations_with_declarations(
    baseline_structs: &[StructDeclaration],
    candidate_structs: &[StructDeclaration],
    defaults: &BTreeSet<String>,
    old: &str,
    new: &str,
    proofs: &mut BTreeSet<String>,
) -> Vec<usize> {
    let old_tokens = match lex(old) {
        Ok(tokens) => tokens,
        Err(position) => return vec![position],
    };
    let new_tokens = match lex(new) {
        Ok(tokens) => tokens,
        Err(position) => return vec![position],
    };
    let new_pairs = match delimiter_pairs(&new_tokens) {
        Ok(pairs) => pairs,
        Err(position) => return vec![position],
    };
    let old_literals = struct_literals(old);
    let mut mask = vec![false; new_tokens.len()];
    let mut ordinals: HashMap<String, usize> = HashMap::new();
    for (opening, token) in new_tokens.iter().enumerate() {
        if token.text != "{" || !is_struct_literal(&new_tokens, opening) {
            continue;
        }
        let close = match new_pairs[opening] {
            Some(close) => close,
            None => continue,
        };
        let name = new_tokens[opening - 1].text.to_owned();
        let ordinal = ordinals.entry(name.clone()).or_default();
        let old_literal = old_literals
            .iter()
            .filter(|literal| literal.name == name)
            .nth(*ordinal)
            .cloned();
        let old_field_names: BTreeSet<String> = old_literal.map_or_else(BTreeSet::new, |literal| {
            literal.fields.into_iter().map(|field| field.name).collect()
        });
        let candidate_declarations_named: Vec<&StructDeclaration> = candidate_structs
            .iter()
            .filter(|declaration| declaration.name == name)
            .collect();
        let baseline_declarations_named: Vec<&StructDeclaration> = baseline_structs
            .iter()
            .filter(|declaration| declaration.name == name)
            .collect();
        let declaration =
            (candidate_declarations_named.len() == 1).then(|| candidate_declarations_named[0]);
        for range in split_field_ranges(&new_tokens, &new_pairs, opening + 1, close) {
            let Some(colon) = range.clone().find(|at| new_tokens[*at].text == ":") else {
                continue;
            };
            if colon != range.start + 1 {
                continue;
            }
            let field = new_tokens[range.start].text;
            if old_field_names.contains(field) {
                continue;
            }
            let Some(declaration) = declaration else {
                continue;
            };
            let Some(field_decl) = declaration.fields.get(field) else {
                continue;
            };
            if !field_decl.public {
                continue;
            }
            let was_declared = baseline_declarations_named
                .iter()
                .any(|old_decl| old_decl.fields.contains_key(field));
            if was_declared {
                continue;
            }
            let expression = compact(&new_tokens, colon + 1..range.end);
            if !value_is_default_for(&expression, &field_decl.ty, candidate_structs, defaults) {
                continue;
            }
            let head = field_decl
                .ty
                .split('<')
                .next()
                .unwrap_or(&field_decl.ty)
                .rsplit("::")
                .next()
                .unwrap_or(&field_decl.ty);
            let evidence = if expression == "Default::default()"
                || expression == "std::default::Default::default()"
            {
                if matches!(
                    head,
                    "Option"
                        | "Vec"
                        | "String"
                        | "BTreeMap"
                        | "BTreeSet"
                        | "bool"
                        | "u8"
                        | "u16"
                        | "u32"
                        | "u64"
                        | "u128"
                        | "usize"
                        | "i8"
                        | "i16"
                        | "i32"
                        | "i64"
                        | "i128"
                        | "isize"
                        | "f32"
                        | "f64"
                        | "char"
                ) {
                    format!("Rust Default for {head}")
                } else {
                    format!("Default impl/derive for {head}")
                }
            } else {
                format!("Rust {head} default expression {expression}")
            };
            proofs.insert(format!(
                "{}:{} {}.{}: {} = {}; proof={evidence}",
                declaration.path,
                field_decl.line,
                declaration.name,
                field,
                field_decl.ty,
                expression
            ));
            mask[range.clone()].fill(true);
            if range.end < close && range.end + 1 < close {
                mask[range.end] = true;
            } else if range.start > opening + 1 && new_tokens[range.start - 1].text == "," {
                mask[range.start - 1] = true;
            }
        }
        *ordinal += 1;
    }
    let before = significant_tokens_linear(&old_tokens, &vec![false; old_tokens.len()]);
    let after = significant_tokens_linear(&new_tokens, &mask);
    before
        .iter()
        .zip(&after)
        .position(|(left, right)| left.0 != right.0)
        .or_else(|| (before.len() != after.len()).then_some(before.len().min(after.len())))
        .map_or_else(Vec::new, |index| {
            vec![after
                .get(index)
                .map_or(new.len(), |(_, position)| *position)]
        })
}

fn verified_additive_field_violations(
    baseline_declarations: &str,
    candidate_declarations: &str,
    _expected_type: &str,
    old: &str,
    new: &str,
) -> Vec<usize> {
    let baseline_structs = struct_declarations(baseline_declarations, "baseline.rs");
    let candidate_structs = struct_declarations(candidate_declarations, "candidate.rs");
    let defaults = default_types(candidate_declarations, &candidate_structs);
    verified_additive_field_violations_with_declarations(
        &baseline_structs,
        &candidate_structs,
        &defaults,
        old,
        new,
        &mut BTreeSet::new(),
    )
}

#[test]
fn m5_chd12_guard_accepts_only_empty_additive_fields() {
    let old = "fn legacy() {\n    let facts = ClaimFacts {\n        claim: Claim { nested: Some(1) },\n        children: vec![Child { name: \"x\" }],\n    };\n    let text = r##\"ClaimFacts { child_spawns: vec![fake] }\"##;\n    // child_inputs: BTreeMap::from([(\"fake\", 1)]),\n    let authorization = Authorization { git: allowed(), };\n    let input = InputManifest { seed: seeds(), };\n    assert_eq!(facts.claim.nested, Some(1));\n    assert_eq!(text, text);\n}\n";
    let old = old.replace('\n', "\r\n");
    let new = old
        .replace(
            "        children: vec![Child { name: \"x\" }],\r\n",
            "        children: vec![Child { name: \"x\" }],\r\n        child_spawns: std::vec::Vec::new(),\r\n        spawn_record: Default::default(),\r\n        child_outputs: BTreeMap::default(),\r\n",
        )
        .replace(
            "Authorization { git: allowed(), }",
            "Authorization { git: allowed(), child_claim_allowance: std::option::Option::None, }",
        )
        .replace(
            "InputManifest { seed: seeds(), }",
            "InputManifest { seed: seeds(), child_inputs: std::collections::BTreeMap::new(), }",
        );

    let violations = additive_field_violations(&old, &new);
    assert!(
        violations.is_empty(),
        "mechanical empty fields, nested delimiters, CRLF, and lookalike text must pass: {:?}; context={:?}",
        violations,
        violations.first().map(|position| {
            let start = position.saturating_sub(12);
            &new[start..new.len().min(position + 20)]
        })
    );

    let old = "fn same_line() { let facts = Facts { value: 1 }; assert_eq!(facts.value, 1); }";
    let new = "fn same_line() { let facts = Facts { value: 1, child_spawns: Vec::new() }; assert_eq!(facts.value, 1); }";
    assert!(additive_field_violations(old, new).is_empty());
}

#[test]
fn m5_chd12_guard_rejects_changed_expectation_and_removed_assertion() {
    let old = "#[test]\nfn legacy() { assert_eq!(answer(), 42); assert!(ready); }";
    let changed = "#[test]\nfn legacy() { let facts = Facts { child_spawns: Vec::new() }; assert_eq!(answer(), 43); assert!(ready); }";
    let removed = "#[test]\nfn legacy() { let facts = Facts { child_spawns: Vec::new() }; assert_eq!(answer(), 42); }";

    assert!(
        !additive_field_violations(old, changed).is_empty(),
        "changed expected value was not reported"
    );
    assert!(
        !additive_field_violations(old, removed).is_empty(),
        "removed assertion was not reported"
    );

    let old = "fn legacy() { let facts = Facts { value: 1, preserved: true }; assert!(facts.value == 1); }";
    let removed_field = "fn legacy() { let facts = Facts { value: 1, child_spawns: Vec::new() }; assert!(facts.value == 1); }";
    assert!(
        !additive_field_violations(old, removed_field).is_empty(),
        "removed pre-existing field was not reported"
    );
}

#[test]
fn m5_chd12_guard_rejects_nonempty_or_disguised_field_edit() {
    let old = "fn legacy() { let facts = Facts { value: 1 }; assert_eq!(facts.value, 1); }";
    let invalid = [
        "fn legacy() { let facts = Facts { value: 1, child_spawns: vec![spawn()] }; assert_eq!(facts.value, 1); }",
        "fn legacy() { let facts = Facts { value: 1, child_inputs: BTreeMap::from([(name, candidate)]) }; assert_eq!(facts.value, 1); }",
        "fn legacy() { let facts = Facts { value: 1, child_outputs: BTreeMap::from([(claim, candidate)]) }; assert_eq!(facts.value, 1); }",
        "fn legacy() { let facts = Facts { value: 1, child_claim_allowance: Some(allowance()) }; assert_eq!(facts.value, 1); }",
        "fn legacy() { let facts = Facts { value: 1, spawn_record: Some(spawn()) }; assert_eq!(facts.value, 1); }",
        "fn legacy() { let facts = Facts { value: 1, child_spawns: { assert_eq!(1, 1); Vec::new() } }; assert_eq!(facts.value, 1); }",
        "fn legacy() { let facts = Facts { value: 1, child_spawns: Vec::new() }; assert_eq!(facts.value, 2); }",
    ];

    for new in invalid {
        assert!(
            !additive_field_violations(old, new).is_empty(),
            "unapproved edit was not reported: {new}"
        );
    }
}

#[test]
fn m5_chd12_guard_requires_new_public_field_default_proof() {
    let baseline = "pub struct Facts { value: u32 }\n";
    let candidate = "pub struct Facts { value: u32, pub extra: Option<u32> }\n";
    let old = "fn old() { let facts = Facts { value: 1 }; assert_eq!(facts.value, 1); }";
    let valid =
        "fn old() { let facts = Facts { value: 1, extra: None }; assert_eq!(facts.value, 1); }";
    assert!(
        verified_additive_field_violations(baseline, candidate, "Facts", old, valid).is_empty()
    );

    for (candidate_decl, expression, label) in [
        (
            "pub struct Facts { value: u32 }",
            "extra: None",
            "missing declaration",
        ),
        (
            "pub struct Facts { value: u32, extra: Option<u32> }",
            "extra: None",
            "not public",
        ),
        (
            "pub struct Facts { value: u32, pub extra: Option<u32> }",
            "extra: Some(2)",
            "non-default value",
        ),
        (
            "pub struct Facts { value: u32, pub extra: Custom }",
            "extra: Default::default()",
            "unproven Default",
        ),
    ] {
        let candidate_source = candidate_decl.to_owned();
        let new = format!("fn old() {{ let facts = Facts {{ value: 1, {expression} }}; assert_eq!(facts.value, 1); }}");
        assert!(
            !verified_additive_field_violations(baseline, &candidate_source, "Facts", old, &new)
                .is_empty(),
            "{label} must be rejected"
        );
    }

    let unrelated = "pub struct Other { value: u32, pub extra: Option<u32> }";
    let new =
        "fn old() { let facts = Facts { value: 1, extra: None }; assert_eq!(facts.value, 1); }";
    assert!(
        !verified_additive_field_violations(baseline, unrelated, "Facts", old, new).is_empty(),
        "same-named field on another struct must be rejected"
    );

    let custom_default = "pub struct Custom; impl Default for Custom { fn default() -> Self { Custom } } pub struct Facts { value: u32, pub extra: Custom }";
    let custom_value = "fn old() { let facts = Facts { value: 1, extra: Default::default() }; assert_eq!(facts.value, 1); }";
    assert!(
        verified_additive_field_violations(
            "pub struct Facts { value: u32 }",
            custom_default,
            "Facts",
            old,
            custom_value
        )
        .is_empty(),
        "explicit Default impl proves the custom value"
    );
    let enclosing_default_without_field_default =
        "#[derive(Default)] pub struct Facts { value: u32, pub extra: Custom }";
    let unproven_custom_value = "fn old() { let facts = Facts { value: 1, extra: Default::default() }; assert_eq!(facts.value, 1); }";
    assert!(
        !verified_additive_field_violations(
            "pub struct Facts { value: u32 }",
            enclosing_default_without_field_default,
            "Facts",
            old,
            unproven_custom_value,
        )
        .is_empty(),
        "Default on the enclosing struct cannot prove Default for a custom field type"
    );

    let existing_baseline =
        "#[derive(Default)] pub struct Facts { value: u32, pub extra: Option<u32> }";
    let existing_candidate = existing_baseline;
    let existing_old = "fn old() { let facts = Facts { value: 1, ..Default::default() }; assert_eq!(facts.value, 1); }";
    let existing_explicit = "fn old() { let facts = Facts { value: 1, extra: None, ..Default::default() }; assert_eq!(facts.value, 1); }";
    assert!(
        !verified_additive_field_violations(
            existing_baseline,
            existing_candidate,
            "Facts",
            existing_old,
            existing_explicit
        )
        .is_empty(),
        "field already present in baseline declaration must not be ignored"
    );

    let unrelated =
        "pub struct Facts { value: u32, pub extra: Option<u32> } pub struct Other { value: u32 }";
    let unrelated_candidate = "pub struct Facts { value: u32, pub extra: Option<u32>, pub added: Option<u32> } pub struct Other { value: u32 }";
    let unrelated_old = "fn old() { let value = Other { value: 1 }; assert_eq!(value.value, 1); }";
    let unrelated_new =
        "fn old() { let value = Other { value: 1, added: None }; assert_eq!(value.value, 1); }";
    assert!(
        !verified_additive_field_violations(
            unrelated,
            unrelated_candidate,
            "Other",
            unrelated_old,
            unrelated_new
        )
        .is_empty(),
        "same-named field added to Facts cannot justify ignoring Other::added"
    );
}

#[test]
fn m5_chd12_guard_preserves_existing_fields_assertions_and_collection_attributes() {
    let baseline = "pub struct Facts { value: u32, pub extra: Option<u32> }";
    let candidate =
        "pub struct Facts { value: u32, pub extra: Option<u32>, pub added: Option<u32> }";
    let old = "#[test] fn legacy() { let facts = Facts { value: 1, extra: None }; assert_eq!(facts.value, 1); }";
    let good = "#[test] fn legacy() { let facts = Facts { value: 1, extra: None, added: None }; assert_eq!(facts.value, 1); }";
    assert!(verified_additive_field_violations(baseline, candidate, "Facts", old, good).is_empty());
    let bad = [
        (
            "let facts = Facts { value: 1, extra: Some(2), added: None };",
            "existing field changed",
        ),
        (
            "let facts = Facts { value: 1, added: None };",
            "existing field removed",
        ),
        (
            "let facts = Facts { value: 1, extra: None, added: None };",
            "assertion removed",
        ),
        (
            "let facts = Facts { value: 1, extra: None, added: None }; assert_eq!(facts.value, 2);",
            "expectation changed",
        ),
        (
            "let facts = Facts { value: 1, extra: None, added: None }; assert_eq!(facts.value, 1);",
            "unit renamed",
        ),
    ];
    for (body, label) in bad {
        let name = if label == "unit renamed" {
            "other"
        } else {
            "legacy"
        };
        let new = format!("#[test] fn {name}() {{ {body} }}");
        assert!(
            !verified_additive_field_violations(baseline, candidate, "Facts", old, &new).is_empty(),
            "{label} must be reported"
        );
    }

    let plain = "#[test] fn legacy() {}";
    for (changed, label) in [
        ("#[test] #[ignore] fn legacy() {}", "ignore added"),
        ("#[cfg(unix)] #[test] fn legacy() {}", "outer cfg narrowed"),
    ] {
        assert!(
            !verified_additive_field_violations("", "", "Facts", plain, changed).is_empty(),
            "{label} must be reported"
        );
    }

    let old_units = inventory_files(&[(
        "crates/demo/tests/legacy.rs",
        "#[test]\nfn legacy() { assert_eq!(1, 1); }\n",
    )])
    .expect("legacy unit");
    let renamed_units = inventory_files(&[(
        "crates/demo/tests/legacy.rs",
        "#[test]\nfn renamed() { assert_eq!(1, 1); }\n",
    )])
    .expect("renamed unit");
    let normalized = lex(&old_units[0].normalized_tokens).expect("normalized token stream");
    assert!(normalized
        .windows(2)
        .any(|pair| pair[0].text == "fn" && pair[1].text == "legacy"));
    let unit_diff = diff_inventories(&old_units, &renamed_units);
    assert_eq!(unit_diff.missing.len(), 1);
    assert_eq!(
        unit_diff.missing[0].physical_path,
        "crates/demo/tests/legacy.rs"
    );
    assert_eq!(unit_diff.missing[0].name, "legacy");
    assert_eq!(unit_diff.missing[0].line, 2);
    assert_eq!(unit_diff.rename_candidates.len(), 1);
    assert_eq!(unit_diff.rename_candidates[0].name, "renamed");
    assert_eq!(unit_diff.rename_candidates[0].line, 2);

    for (field, ty, value) in [
        ("child_spawns", "Vec<u32>", "Vec::new()"),
        ("child_claim_allowance", "Option<u32>", "None"),
        ("child_inputs", "BTreeMap<u32, u32>", "BTreeMap::new()"),
        ("spawn_record", "Option<u32>", "None"),
        ("child_outputs", "BTreeMap<u32, u32>", "BTreeMap::new()"),
    ] {
        let baseline_decl = format!("pub struct Facts {{ pub {field}: {ty} }}");
        let candidate_decl =
            format!("pub struct Facts {{ pub {field}: {ty}, pub added: Option<u32> }}");
        let old = format!("fn old() {{ let facts = Facts {{ {field}: {value} }}; assert_eq!(facts.{field}, {value}); }}");
        let removed = format!("fn old() {{ let facts = Facts {{ added: None }}; assert_eq!(facts.{field}, {value}); }}");
        assert!(
            !verified_additive_field_violations(
                &baseline_decl,
                &candidate_decl,
                "Facts",
                &old,
                &removed
            )
            .is_empty(),
            "existing allowlisted {field} must not be deletable"
        );
    }
}

#[test]
fn m5_chd12_allowance_rejects_unlisted_removed_and_stale_entries() {
    let baseline_units =
        allowance_fixture_units("#[test]\nfn legacy_case() { assert_eq!(1, 1); }\n");
    let baseline_line = baseline_units[0].line;
    let delta = allowance_delta(
        "crates/demo/tests/sample.rs",
        "",
        "legacy_case",
        "crates/demo/tests/sample.rs",
        "legacy_case",
        &["expectation"],
        "#[test] fn legacy_case() { assert_eq!(1, 1); }",
        "#[test] fn legacy_case() { assert_eq!(1, 2); }",
        baseline_line,
        19,
    );

    let empty = r#"{"baseline":"e5a90d9","entries":[]}"#;
    let error = compare_allowance_json(
        "e5a90d9",
        std::slice::from_ref(&delta),
        &baseline_units,
        empty,
    )
    .expect_err("an unlisted expectation change must fail");
    assert!(error.contains("unlisted"), "{error}");
    assert!(error.contains("crates/demo/tests/sample.rs"), "{error}");
    assert!(error.contains("legacy_case"), "{error}");
    assert!(
        error.contains(&format!("baseline line {baseline_line}")),
        "{error}"
    );
    assert!(error.contains("candidate line 19"), "{error}");

    let listed = allowance_json(
        "crates/demo/tests/sample.rs",
        "legacy_case",
        "crates/demo/tests/sample.rs",
        "legacy_case",
        &["expectation"],
        "#[test] fn legacy_case() { assert_eq!(1, 1); }",
        "#[test] fn legacy_case() { assert_eq!(1, 2); }",
    );
    let removed = compare_allowance_json(
        "e5a90d9",
        std::slice::from_ref(&delta),
        &baseline_units,
        empty,
    )
    .expect_err("removing the allowance for a still-present deviation must fail");
    assert!(removed.contains("unlisted"), "{removed}");
    assert!(removed.contains("legacy_case"), "{removed}");

    let stale = compare_allowance_json("e5a90d9", &[], &baseline_units, &listed)
        .expect_err("an allowance whose candidate returned to baseline must be stale");
    assert!(stale.contains("stale"), "{stale}");
    assert!(stale.contains("legacy_case"), "{stale}");
    assert!(
        stale.contains(&format!("baseline line {baseline_line}")),
        "{stale}"
    );

    let missing_unit = allowance_json(
        "crates/demo/tests/sample.rs",
        "missing_case",
        "crates/demo/tests/sample.rs",
        "missing_case",
        &["expectation"],
        "#[test] fn missing_case() { assert_eq!(1, 1); }",
        "#[test] fn missing_case() { assert_eq!(1, 2); }",
    );
    assert!(
        compare_allowance_json("e5a90d9", &[], &baseline_units, &missing_unit)
            .expect_err("a list entry for a missing baseline unit must fail")
            .contains("baseline unit does not exist")
    );

    let mut wrong_baseline_tokens: serde_json::Value =
        serde_json::from_str(&listed).expect("valid allowance fixture");
    wrong_baseline_tokens["entries"][0]["before_tokens"] =
        serde_json::Value::String("fn legacy_case () { assert_eq ! ( 99 , 99 ) ; }".to_owned());
    assert!(compare_allowance_json(
        "e5a90d9",
        &[],
        &baseline_units,
        &wrong_baseline_tokens.to_string()
    )
    .expect_err("the allowance cannot replace actual baseline tokens")
    .contains("baseline tokens do not match"));
}

#[test]
fn m5_chd12_allowance_binds_exact_delta_and_explicit_rename() {
    let before = "#[test] fn old_case() { assert_eq!(api::old_call(), 1); }";
    let after = "#[test] fn new_case() { assert_eq!(api::new_call(), 1); }";
    let baseline_units = allowance_fixture_units(before);
    let baseline_line = baseline_units[0].line;
    let allowed = allowance_json(
        "crates/demo/tests/sample.rs",
        "old_case",
        "crates/demo/tests/sample.rs",
        "new_case",
        &["rename", "call_interface"],
        before,
        after,
    );
    let accepted = allowance_delta(
        "crates/demo/tests/sample.rs",
        "",
        "old_case",
        "crates/demo/tests/sample.rs",
        "new_case",
        &["rename", "call_interface"],
        before,
        after,
        baseline_line,
        37,
    );
    assert!(compare_allowance_json(
        "e5a90d9",
        std::slice::from_ref(&accepted),
        &baseline_units,
        &allowed,
    )
    .is_ok());

    let extra_expectation = allowance_delta(
        "crates/demo/tests/sample.rs",
        "",
        "old_case",
        "crates/demo/tests/sample.rs",
        "new_case",
        &["rename", "call_interface", "expectation"],
        before,
        "#[test] fn new_case() { assert_eq!(api::new_call(), 2); }",
        baseline_line,
        37,
    );
    assert!(
        compare_allowance_json("e5a90d9", &[extra_expectation], &baseline_units, &allowed)
            .expect_err("an unrelated changed expectation must remain unapproved")
            .contains("does not exactly match")
    );

    let temp = tempfile::tempdir().expect("temporary directory");
    let list_path = temp.path().join("m5_chd12_allowed.json");
    std::fs::write(&list_path, &allowed).expect("write temporary allowlist");
    let loaded = read_allowance_json(&list_path).expect("read temporary allowlist");
    assert_eq!(loaded, allowed);
    assert!(compare_allowance_json(
        "e5a90d9",
        std::slice::from_ref(&accepted),
        &baseline_units,
        &loaded,
    )
    .is_ok());

    let malformed = [
        r#"{"baseline":"e5a90d9","entries":[{"path":"x.rs"}]}"#,
        r#"{"baseline":"e5a90d9","entries":[],"extra":true}"#,
        r#"{"baseline":"e5a90d9","entries":[{"path":"x.rs","unit":"x","candidate_path":"x.rs","candidate_unit":"x","kinds":["wildcard"],"authorization":{"source":"ruling","locator":"WP16"},"before_tokens":"before","after_tokens":"after"}]}"#,
        r#"{"baseline":"other","entries":[]}"#,
    ];
    for document in malformed {
        assert!(
            compare_allowance_json("e5a90d9", &[], &baseline_units, document).is_err(),
            "{document}"
        );
    }
    let duplicate = allowance_json(
        "crates/demo/tests/sample.rs",
        "old_case",
        "crates/demo/tests/sample.rs",
        "new_case",
        &["rename", "call_interface"],
        before,
        after,
    );
    let mut duplicate_value: serde_json::Value =
        serde_json::from_str(&duplicate).expect("valid duplicate fixture source");
    let duplicate_entry = duplicate_value["entries"][0].clone();
    duplicate_value["entries"]
        .as_array_mut()
        .expect("entries array")
        .push(duplicate_entry);
    let duplicate_entry = duplicate_value.to_string();
    assert!(compare_allowance_json(
        "e5a90d9",
        std::slice::from_ref(&accepted),
        &baseline_units,
        &duplicate_entry
    )
    .expect_err("duplicate entries must fail")
    .contains("duplicate"));

    let mut unknown_field: serde_json::Value =
        serde_json::from_str(&allowed).expect("valid allowance fixture");
    unknown_field["entries"][0]["unexpected"] = serde_json::Value::Bool(true);
    assert!(compare_allowance_json(
        "e5a90d9",
        std::slice::from_ref(&accepted),
        &baseline_units,
        &unknown_field.to_string()
    )
    .expect_err("unknown entry fields must fail")
    .contains("unknown field"));

    let mut invalid_path: serde_json::Value =
        serde_json::from_str(&allowed).expect("valid allowance fixture");
    invalid_path["entries"][0]["path"] = serde_json::Value::String("../sample.rs".to_owned());
    assert!(compare_allowance_json(
        "e5a90d9",
        std::slice::from_ref(&accepted),
        &baseline_units,
        &invalid_path.to_string()
    )
    .expect_err("unsafe paths must fail")
    .contains("valid crates Rust path"));
}

#[derive(Clone, Debug)]
struct AllowanceDelta {
    path: String,
    module_path: String,
    unit: String,
    candidate_path: String,
    candidate_unit: String,
    kinds: BTreeSet<String>,
    before_tokens: String,
    after_tokens: String,
    baseline_line: usize,
    candidate_line: usize,
}

fn compare_allowance_json(
    baseline: &str,
    observed: &[AllowanceDelta],
    baseline_units: &[TestUnit],
    document: &str,
) -> Result<(), String> {
    if baseline != F_CHD12_BASELINE_REVISION {
        return Err(format!(
            "F-CHD12 baseline must be {F_CHD12_BASELINE_REVISION}, got {baseline:?}"
        ));
    }
    let value: serde_json::Value = serde_json::from_str(document)
        .map_err(|error| format!("invalid allowance JSON: {error}"))?;
    // 2026-11-06 owner ruling: category (c) remains explicitly pending,
    // with the same exact entry schema and matching rules as approved entries.
    let mut document_fields = vec!["baseline", "entries"];
    if value.get("pending_owner_review").is_some() {
        document_fields.push("pending_owner_review");
    }
    let document_object = exact_object(&value, &document_fields, "document")?;
    let document_baseline = string_field(document_object, "baseline", "document")?;
    if document_baseline != baseline {
        return Err(format!(
            "allowance baseline {document_baseline:?} does not match actual baseline {baseline:?}"
        ));
    }
    let entries_value = document_object
        .get("entries")
        .and_then(serde_json::Value::as_array)
        .ok_or_else(|| "allowance document field entries must be an array".to_owned())?;
    let mut entries_value = entries_value.clone();
    if let Some(pending) = document_object.get("pending_owner_review") {
        let pending = pending
            .as_array()
            .ok_or_else(|| "pending_owner_review must be an array".to_owned())?;
        for entry in pending {
            let locator = entry
                .pointer("/authorization/locator")
                .and_then(serde_json::Value::as_str)
                .ok_or_else(|| "pending entry must have an authorization locator".to_owned())?;
            if !locator.contains("pending owner review") || !locator.contains("2026-11-06") {
                return Err("pending entry must identify the 2026-11-06 ruling and remain pending owner review".to_owned());
            }
        }
        entries_value.extend_from_slice(pending);
    }
    let mut entries = Vec::with_capacity(entries_value.len());
    let mut baseline_ids = BTreeSet::new();
    let mut candidate_ids = BTreeSet::new();
    for (index, value) in entries_value.iter().enumerate() {
        let context = format!("entries[{index}]");
        let object = exact_object(
            value,
            &[
                "path",
                "unit",
                "candidate_path",
                "candidate_unit",
                "kinds",
                "authorization",
                "before_tokens",
                "after_tokens",
            ],
            &context,
        )?;
        let path = string_field(object, "path", &context)?.to_owned();
        let unit = string_field(object, "unit", &context)?.to_owned();
        let candidate_path = string_field(object, "candidate_path", &context)?.to_owned();
        let candidate_unit = string_field(object, "candidate_unit", &context)?.to_owned();
        let before_tokens = string_field(object, "before_tokens", &context)?.to_owned();
        let after_tokens = string_field(object, "after_tokens", &context)?.to_owned();
        for (field, value) in [("path", &path), ("candidate_path", &candidate_path)] {
            if !is_safe_relative_path(value)
                || !value.starts_with("crates/")
                || !value.ends_with(".rs")
            {
                return Err(format!(
                    "{context}.{field} is not a valid crates Rust path: {value:?}"
                ));
            }
        }
        for (field, value) in [("unit", &unit), ("candidate_unit", &candidate_unit)] {
            if value.trim().is_empty()
                || value.starts_with(':')
                || value.ends_with(':')
                || value.contains(":::")
                || value.chars().any(char::is_whitespace)
            {
                return Err(format!(
                    "{context}.{field} is not a complete unit identity: {value:?}"
                ));
            }
        }
        if before_tokens.is_empty() || after_tokens.is_empty() {
            return Err(format!(
                "{context} before_tokens and after_tokens must be complete nonempty units"
            ));
        }
        let kinds_value = object
            .get("kinds")
            .and_then(serde_json::Value::as_array)
            .ok_or_else(|| format!("{context}.kinds must be an array"))?;
        let mut kinds = BTreeSet::new();
        for kind in kinds_value {
            let kind = kind
                .as_str()
                .ok_or_else(|| format!("{context}.kinds entries must be strings"))?;
            if !matches!(kind, "rename" | "expectation" | "call_interface") {
                return Err(format!("{context} has unknown allowance kind {kind:?}"));
            }
            if !kinds.insert(kind.to_owned()) {
                return Err(format!("{context} has duplicate allowance kind {kind:?}"));
            }
        }
        if kinds.is_empty() {
            return Err(format!("{context}.kinds must not be empty"));
        }
        let authorization = object
            .get("authorization")
            .ok_or_else(|| format!("{context}.authorization is required"))?;
        let authorization_context = format!("{context}.authorization");
        let authorization = exact_object(
            authorization,
            &["source", "locator"],
            &authorization_context,
        )?;
        let source = string_field(authorization, "source", &authorization_context)?;
        let locator = string_field(authorization, "locator", &authorization_context)?;
        let locator_is_concrete = match source {
            "spec" => locator.contains("§13.5"),
            "spec_gap" => locator.contains("spec-gap") || locator.contains("spec_gaps"),
            "ruling" => {
                locator.contains("m5-owner-")
                    || locator.contains("WP16-")
                    || (locator.chars().any(|character| character.is_ascii_digit())
                        && locator.contains('-'))
            }
            _ => false,
        };
        if !locator_is_concrete {
            return Err(format!(
                "{authorization_context} must identify a concrete §13.5 row, spec-gap decision, or ruling number/date"
            ));
        }
        if !baseline_ids.insert((path.clone(), unit.clone())) {
            return Err(format!(
                "duplicate allowance baseline identity {path} [{unit}]"
            ));
        }
        if !candidate_ids.insert((candidate_path.clone(), candidate_unit.clone())) {
            return Err(format!(
                "duplicate allowance candidate identity {candidate_path} [{candidate_unit}]"
            ));
        }
        let baseline_unit = baseline_units.iter().find(|baseline_unit| {
            baseline_unit.physical_path == path
                && qualified_unit(&baseline_unit.module_path, &baseline_unit.name) == unit
        });
        let Some(baseline_unit) = baseline_unit else {
            return Err(format!("baseline unit does not exist: {path} [{unit}]"));
        };
        if complete_unit_tokens(baseline_unit) != before_tokens {
            return Err(format!(
                "baseline tokens do not match {} [{}] line {}",
                path, unit, baseline_unit.line
            ));
        }
        entries.push(AllowanceEntry {
            path,
            unit,
            baseline_line: baseline_unit.line,
            candidate_path,
            candidate_unit,
            kinds,
            before_tokens,
            after_tokens,
        });
    }

    let mut used = BTreeSet::new();
    let mut observed_ids = BTreeSet::new();
    for delta in observed {
        let baseline_unit = qualified_unit(&delta.module_path, &delta.unit);
        let diagnostic = format!(
            "{} [{}] {}: baseline line {}, candidate {} [{}] {}: candidate line {}",
            delta.path,
            delta.module_path,
            delta.unit,
            delta.baseline_line,
            delta.candidate_path,
            delta.module_path,
            delta.candidate_unit,
            delta.candidate_line
        );
        if !observed_ids.insert((delta.path.clone(), baseline_unit.clone())) {
            return Err(format!("duplicate observed deviation at {diagnostic}"));
        }
        let actual_baseline = baseline_units.iter().find(|unit| {
            unit.physical_path == delta.path
                && qualified_unit(&unit.module_path, &unit.name) == baseline_unit
        });
        let Some(actual_baseline) = actual_baseline else {
            return Err(format!("baseline unit missing at {diagnostic}"));
        };
        if actual_baseline.line != delta.baseline_line
            || complete_unit_tokens(actual_baseline) != delta.before_tokens
        {
            return Err(format!(
                "baseline tokens or line do not match at {diagnostic}"
            ));
        }
        let Some((index, entry)) = entries
            .iter()
            .enumerate()
            .find(|(_, entry)| entry.path == delta.path && entry.unit == baseline_unit)
        else {
            return Err(format!("unlisted deviation at {diagnostic}"));
        };
        let candidate_unit = qualified_unit(&delta.module_path, &delta.candidate_unit);
        if entry.candidate_path != delta.candidate_path
            || entry.candidate_unit != candidate_unit
            || entry.kinds != delta.kinds
            || entry.before_tokens != delta.before_tokens
            || entry.after_tokens != delta.after_tokens
        {
            return Err(format!(
                "allowance does not exactly match deviation at {diagnostic}"
            ));
        }
        if !used.insert(index) {
            return Err(format!("duplicate allowance match at {diagnostic}"));
        }
    }
    for (index, entry) in entries.iter().enumerate() {
        if !used.contains(&index) {
            return Err(format!(
                "stale allowance for {} [{}] baseline line {} -> {} [{}]",
                entry.path,
                entry.unit,
                entry.baseline_line,
                entry.candidate_path,
                entry.candidate_unit
            ));
        }
    }
    Ok(())
}

struct AllowanceEntry {
    path: String,
    unit: String,
    baseline_line: usize,
    candidate_path: String,
    candidate_unit: String,
    kinds: BTreeSet<String>,
    before_tokens: String,
    after_tokens: String,
}

fn exact_object<'a>(
    value: &'a serde_json::Value,
    expected: &[&str],
    context: &str,
) -> Result<&'a serde_json::Map<String, serde_json::Value>, String> {
    let object = value
        .as_object()
        .ok_or_else(|| format!("{context} must be a JSON object"))?;
    for key in object.keys() {
        if !expected.contains(&key.as_str()) {
            return Err(format!("{context} has unknown field {key:?}"));
        }
    }
    for key in expected {
        if !object.contains_key(*key) {
            return Err(format!("{context} is missing required field {key:?}"));
        }
    }
    Ok(object)
}

fn string_field<'a>(
    object: &'a serde_json::Map<String, serde_json::Value>,
    field: &str,
    context: &str,
) -> Result<&'a str, String> {
    object
        .get(field)
        .and_then(serde_json::Value::as_str)
        .filter(|value| !value.trim().is_empty())
        .ok_or_else(|| format!("{context}.{field} must be a nonempty string"))
}

fn qualified_unit(module_path: &str, unit: &str) -> String {
    if module_path.is_empty() {
        unit.to_owned()
    } else {
        format!("{module_path}::{unit}")
    }
}

fn canonical_unit_tokens(source: &str) -> String {
    let tokens = lex(source).expect("allowance fixture token source must lex");
    normalized_token_stream(&tokens, 0..tokens.len())
}

fn complete_unit_tokens(unit: &TestUnit) -> String {
    canonical_unit_tokens(&format!(
        "{} {}",
        unit.attributes.join(" "),
        unit.normalized_tokens
    ))
}

fn allowance_fixture_units(source: &str) -> Vec<TestUnit> {
    inventory_files(&[("crates/demo/tests/sample.rs", source)])
        .expect("valid baseline allowance fixture")
}

fn read_allowance_json(path: &Path) -> Result<String, String> {
    std::fs::read_to_string(path).map_err(|error| format!("{}: {error}", path.display()))
}

fn allowance_json(
    path: &str,
    unit: &str,
    candidate_path: &str,
    candidate_unit: &str,
    kinds: &[&str],
    before_tokens: &str,
    after_tokens: &str,
) -> String {
    let kinds = kinds
        .iter()
        .map(|kind| serde_json::Value::String((*kind).to_owned()))
        .collect::<Vec<_>>();
    serde_json::json!({
        "baseline": "e5a90d9",
        "entries": [{
            "path": path,
            "unit": unit,
            "candidate_path": candidate_path,
            "candidate_unit": candidate_unit,
            "kinds": kinds,
            "authorization": { "source": "spec", "locator": "§13.5 test fixture" },
            "before_tokens": canonical_unit_tokens(before_tokens),
            "after_tokens": canonical_unit_tokens(after_tokens)
        }]
    })
    .to_string()
}

#[allow(clippy::too_many_arguments)]
fn allowance_delta(
    path: &str,
    module_path: &str,
    unit: &str,
    candidate_path: &str,
    candidate_unit: &str,
    kinds: &[&str],
    before_tokens: &str,
    after_tokens: &str,
    baseline_line: usize,
    candidate_line: usize,
) -> AllowanceDelta {
    AllowanceDelta {
        path: path.to_owned(),
        module_path: module_path.to_owned(),
        unit: unit.to_owned(),
        candidate_path: candidate_path.to_owned(),
        candidate_unit: candidate_unit.to_owned(),
        kinds: kinds.iter().map(|kind| (*kind).to_owned()).collect(),
        before_tokens: canonical_unit_tokens(before_tokens),
        after_tokens: canonical_unit_tokens(after_tokens),
        baseline_line,
        candidate_line,
    }
}

/// Fixed F-CHD12 baseline. Absence fails; callers do not substitute `HEAD`.
const F_CHD12_BASELINE_REVISION: &str = "e5a90d9";

const LEGACY_PATH: &str = "crates/demo/src/legacy.rs";
const GONE_PATH: &str = "crates/demo/src/gone.rs";
const LEGACY_BASELINE: &str = "fn legacy() {\n    assert_eq!(answer(), 42);\n}\n";
const LEGACY_HEAD: &str = "fn legacy() {\n    let facts = Facts { child_spawns: Vec::new() };\n    assert_eq!(answer(), 42);\n}\n";
const LEGACY_STAGED: &str = "fn legacy() {\n    let facts = Facts { child_spawns: Vec::new() };\n    assert_eq!(answer(), 43);\n}\n";
const LEGACY_DISK: &str = "fn legacy() {\n    let facts = Facts { child_spawns: Vec::new() };\n    assert_eq!(answer(), 44);\n}\n";
const GONE_BASELINE: &str = "fn gone() {\n    assert!(ready);\n}\n";

/// Original Rust text for one `crates/**/*.rs` path, ready for a later `mod` / `include` parse.
#[derive(Clone, Debug, PartialEq, Eq)]
struct CrateSource {
    relative_path: String,
    baseline_text: String,
    candidate: CandidateSource,
}

/// On-disk candidate. `Missing` is a deleted path, not an empty file.
#[derive(Clone, Debug, PartialEq, Eq)]
enum CandidateSource {
    Text(String),
    Missing,
}

#[derive(Debug)]
enum SourceLoadError {
    MissingBaseline { revision: String, detail: String },
    EmptySourceSet { revision: String, detail: String },
    Read { path: String, detail: String },
    Worktree { detail: String },
}

impl std::fmt::Display for SourceLoadError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::MissingBaseline { revision, detail } => {
                write!(formatter, "missing baseline {revision}: {detail}")
            }
            Self::EmptySourceSet { revision, detail } => {
                write!(
                    formatter,
                    "empty source set for baseline {revision}: {detail}"
                )
            }
            Self::Read { path, detail } => {
                write!(formatter, "source read failed for {path}: {detail}")
            }
            Self::Worktree { detail } => write!(formatter, "worktree check failed: {detail}"),
        }
    }
}

impl std::error::Error for SourceLoadError {}

// job 的物件目錄會讓暫存 repo 讀到外部的基準 commit，或把測試物件寫到 job 目錄。
fn git_command(root: &Path) -> Command {
    let mut command = Command::new("git");
    command
        .arg("--no-pager")
        .arg("-C")
        .arg(root)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", root.join("fixture-gitconfig-unused"))
        .env_remove("GIT_OBJECT_DIRECTORY")
        .env_remove("GIT_ALTERNATE_OBJECT_DIRECTORIES");
    command
}

fn git_output(root: &Path, args: &[&str]) -> Result<Output, SourceLoadError> {
    git_command(root)
        .args(args)
        .output()
        .map_err(|err| SourceLoadError::Worktree {
            detail: format!("failed to spawn git {}: {err}", args.join(" ")),
        })
}

fn decode_utf8(bytes: Vec<u8>, label: &str) -> Result<String, String> {
    String::from_utf8(bytes)
        .map_err(|err| format!("{label} is not utf-8: {err}; bytes: {:?}", err.as_bytes()))
}

fn git_failure(command: &str, status: Option<i32>, stderr: &str) -> String {
    format!("git {command} exited {status:?}; stderr: {stderr}")
}

fn canonicalize_path(path: &Path) -> Result<PathBuf, SourceLoadError> {
    path.canonicalize()
        .map_err(|err| SourceLoadError::Worktree {
            detail: format!("failed to canonicalize path: {err}"),
        })
}

fn confirm_worktree(root: &Path) -> Result<(), SourceLoadError> {
    let inside = git_output(root, &["rev-parse", "--is-inside-work-tree"])?;
    let inside_stderr =
        match decode_utf8(inside.stderr, "git rev-parse --is-inside-work-tree stderr") {
            Ok(text) => text,
            Err(detail) => return Err(SourceLoadError::Worktree { detail }),
        };
    if !inside.status.success() {
        return Err(SourceLoadError::Worktree {
            detail: git_failure(
                "rev-parse --is-inside-work-tree",
                inside.status.code(),
                &inside_stderr,
            ),
        });
    }
    let inside_stdout = decode_utf8(inside.stdout, "git rev-parse --is-inside-work-tree stdout")
        .map_err(|detail| SourceLoadError::Worktree { detail })?;
    if inside_stdout.trim() != "true" {
        return Err(SourceLoadError::Worktree {
            detail: format!(
                "git rev-parse --is-inside-work-tree returned {inside_stdout:?}; stderr: {inside_stderr}"
            ),
        });
    }

    let top = git_output(root, &["rev-parse", "--show-toplevel"])?;
    let top_stderr = match decode_utf8(top.stderr, "git rev-parse --show-toplevel stderr") {
        Ok(text) => text,
        Err(detail) => return Err(SourceLoadError::Worktree { detail }),
    };
    if !top.status.success() {
        return Err(SourceLoadError::Worktree {
            detail: git_failure("rev-parse --show-toplevel", top.status.code(), &top_stderr),
        });
    }
    let top_stdout = decode_utf8(top.stdout, "git rev-parse --show-toplevel stdout")
        .map_err(|detail| SourceLoadError::Worktree { detail })?;
    if top_stdout.trim().is_empty() {
        return Err(SourceLoadError::Worktree {
            detail: format!(
                "git rev-parse --show-toplevel returned an empty path; stderr: {top_stderr}"
            ),
        });
    }
    let root_canon = canonicalize_path(root)?;
    let top_canon = canonicalize_path(Path::new(top_stdout.trim()))?;
    if root_canon != top_canon {
        return Err(SourceLoadError::Worktree {
            detail: "path is not the git worktree root".to_owned(),
        });
    }
    Ok(())
}

fn repository_root() -> Result<PathBuf, SourceLoadError> {
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let Some(root) = manifest_dir
        .parent()
        .and_then(Path::parent)
        .map(Path::to_path_buf)
    else {
        return Err(SourceLoadError::Worktree {
            detail: "CARGO_MANIFEST_DIR does not have two parents".to_owned(),
        });
    };
    confirm_worktree(&root)?;
    let manifest_canon = canonicalize_path(&manifest_dir)?;
    let root_canon = canonicalize_path(&root)?;
    if manifest_canon.parent().and_then(Path::parent) != Some(root_canon.as_path()) {
        return Err(SourceLoadError::Worktree {
            detail: "crate manifest is not two levels under the git worktree".to_owned(),
        });
    }
    if !manifest_dir.join("Cargo.toml").is_file() {
        return Err(SourceLoadError::Worktree {
            detail: "git worktree does not contain the crate manifest".to_owned(),
        });
    }
    Ok(root)
}

fn ensure_baseline_exists(root: &Path, baseline: &str) -> Result<(), SourceLoadError> {
    let spec = format!("{baseline}^{{commit}}");
    let command = format!("rev-parse --verify {spec}");
    let output = git_output(root, &["rev-parse", "--verify", spec.as_str()])?;
    let stderr = match decode_utf8(output.stderr, "git rev-parse --verify stderr") {
        Ok(text) => text,
        Err(detail) => {
            return Err(SourceLoadError::MissingBaseline {
                revision: baseline.to_owned(),
                detail,
            });
        }
    };
    if !output.status.success() {
        return Err(SourceLoadError::MissingBaseline {
            revision: baseline.to_owned(),
            detail: git_failure(&command, output.status.code(), &stderr),
        });
    }
    let stdout = decode_utf8(output.stdout, "git rev-parse --verify stdout").map_err(|detail| {
        SourceLoadError::MissingBaseline {
            revision: baseline.to_owned(),
            detail,
        }
    })?;
    if stdout.trim().is_empty() {
        return Err(SourceLoadError::MissingBaseline {
            revision: baseline.to_owned(),
            detail: format!("{command} returned an empty revision; stderr: {stderr}"),
        });
    }
    Ok(())
}

fn is_safe_relative_path(path: &str) -> bool {
    !path.is_empty()
        && !path.starts_with('/')
        && !path.contains('\\')
        && path
            .split('/')
            .all(|part| !part.is_empty() && part != "." && part != "..")
}

fn rust_blob_path(record: &[u8]) -> Result<Option<String>, SourceLoadError> {
    let Some(tab) = record.iter().position(|byte| *byte == b'\t') else {
        return Err(SourceLoadError::Read {
            path: "crates".to_owned(),
            detail: format!("git ls-tree record has no path separator: {record:?}"),
        });
    };
    let header = decode_utf8(record[..tab].to_vec(), "git ls-tree header").map_err(|detail| {
        SourceLoadError::Read {
            path: "crates".to_owned(),
            detail,
        }
    })?;
    let path = decode_utf8(record[tab + 1..].to_vec(), "git ls-tree path").map_err(|detail| {
        SourceLoadError::Read {
            path: "crates".to_owned(),
            detail,
        }
    })?;
    if !is_safe_relative_path(&path) {
        return Err(SourceLoadError::Read {
            path,
            detail: "git ls-tree path is not a safe relative path".to_owned(),
        });
    }
    let mut fields = header.split(' ');
    let kind = fields.nth(1).unwrap_or_default();
    if kind == "blob" && path.starts_with("crates/") && path.ends_with(".rs") {
        Ok(Some(path))
    } else {
        Ok(None)
    }
}

fn parse_ls_tree_z(bytes: &[u8]) -> Result<Vec<String>, SourceLoadError> {
    let mut paths = Vec::new();
    for record in bytes.split(|byte| *byte == 0) {
        if record.is_empty() {
            continue;
        }
        if let Some(path) = rust_blob_path(record)? {
            paths.push(path);
        }
    }
    Ok(paths)
}

fn list_baseline_rust(root: &Path, baseline: &str) -> Result<Vec<String>, SourceLoadError> {
    let command = format!("ls-tree -r -z {baseline} -- crates");
    let output = git_output(root, &["ls-tree", "-r", "-z", baseline, "--", "crates"])?;
    let stderr = match decode_utf8(output.stderr, "git ls-tree stderr") {
        Ok(text) => text,
        Err(detail) => {
            return Err(SourceLoadError::Read {
                path: "crates".to_owned(),
                detail,
            });
        }
    };
    if !output.status.success() {
        return Err(SourceLoadError::Read {
            path: "crates".to_owned(),
            detail: git_failure(&command, output.status.code(), &stderr),
        });
    }
    let paths = parse_ls_tree_z(&output.stdout)?;
    if paths.is_empty() {
        let detail = if stderr.trim().is_empty() {
            "git ls-tree returned an empty Rust source set under crates".to_owned()
        } else {
            format!("git ls-tree returned an empty Rust source set under crates; stderr: {stderr}")
        };
        return Err(SourceLoadError::EmptySourceSet {
            revision: baseline.to_owned(),
            detail,
        });
    }
    Ok(paths)
}

fn baseline_file_text(
    root: &Path,
    baseline: &str,
    relative_path: &str,
) -> Result<String, SourceLoadError> {
    let spec = format!("{baseline}:{relative_path}");
    let command = format!("show {spec}");
    let output = git_output(root, &["show", spec.as_str()])?;
    let stderr = match decode_utf8(output.stderr, "git show stderr") {
        Ok(text) => text,
        Err(detail) => {
            return Err(SourceLoadError::Read {
                path: relative_path.to_owned(),
                detail,
            });
        }
    };
    if !output.status.success() {
        return Err(SourceLoadError::Read {
            path: relative_path.to_owned(),
            detail: git_failure(&command, output.status.code(), &stderr),
        });
    }
    decode_utf8(output.stdout, "baseline blob").map_err(|detail| SourceLoadError::Read {
        path: relative_path.to_owned(),
        detail,
    })
}

fn candidate_source(root: &Path, relative_path: &str) -> Result<CandidateSource, SourceLoadError> {
    match std::fs::read(root.join(relative_path)) {
        Ok(bytes) => decode_utf8(bytes, "candidate")
            .map(CandidateSource::Text)
            .map_err(|detail| SourceLoadError::Read {
                path: relative_path.to_owned(),
                detail,
            }),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(CandidateSource::Missing),
        Err(err) => Err(SourceLoadError::Read {
            path: relative_path.to_owned(),
            detail: format!("candidate read failed: {err}"),
        }),
    }
}

fn load_crate_sources(root: &Path, baseline: &str) -> Result<Vec<CrateSource>, SourceLoadError> {
    confirm_worktree(root)?;
    ensure_baseline_exists(root, baseline)?;
    let paths = list_baseline_rust(root, baseline)?;
    let mut sources = Vec::with_capacity(paths.len());
    for relative_path in paths {
        let baseline_text = baseline_file_text(root, baseline, &relative_path)?;
        let candidate = candidate_source(root, &relative_path)?;
        sources.push(CrateSource {
            relative_path,
            baseline_text,
            candidate,
        });
    }
    Ok(sources)
}

fn load_f_chd12_sources() -> Result<Vec<CrateSource>, SourceLoadError> {
    let root = repository_root()?;
    load_crate_sources(&root, F_CHD12_BASELINE_REVISION)
}

fn run_fixture_git(root: &Path, args: &[&str]) -> Output {
    let output = git_command(root)
        .arg("-c")
        .arg("user.name=Fchd12 Fixture")
        .arg("-c")
        .arg("user.email=fchd12@example.com")
        .arg("-c")
        .arg("commit.gpgsign=false")
        .arg("-c")
        .arg("core.autocrlf=false")
        .args(args)
        .env("GIT_AUTHOR_NAME", "Fchd12 Fixture")
        .env("GIT_AUTHOR_EMAIL", "fchd12@example.com")
        .env("GIT_COMMITTER_NAME", "Fchd12 Fixture")
        .env("GIT_COMMITTER_EMAIL", "fchd12@example.com")
        .output()
        .unwrap_or_else(|err| panic!("failed to spawn git {args:?}: {err}"));
    assert!(
        output.status.success(),
        "git {args:?} exited {:?}\nstderr:\n{}",
        output.status.code(),
        String::from_utf8_lossy(&output.stderr)
    );
    output
}

fn run_readonly_git(root: &Path, args: &[&str]) -> Output {
    let output = git_command(root)
        .args(args)
        .output()
        .unwrap_or_else(|err| panic!("failed to spawn git {args:?}: {err}"));
    assert!(
        output.status.success(),
        "git {args:?} exited {:?}\nstderr:\n{}",
        output.status.code(),
        String::from_utf8_lossy(&output.stderr)
    );
    output
}

fn git_stdout(output: Output) -> String {
    String::from_utf8(output.stdout).expect("git stdout is utf-8")
}

fn init_fixture_repo(root: &Path) {
    run_fixture_git(root, &["init", "-b", "main"]);
}

fn write_fixture_file(root: &Path, relative: &str, text: &str) {
    let path = root.join(relative);
    let parent = path.parent().expect("fixture path has a parent");
    std::fs::create_dir_all(parent).expect("create fixture directory");
    std::fs::write(path, text).expect("write fixture file");
}

fn commit_all(root: &Path, message: &str) {
    run_fixture_git(root, &["add", "-A"]);
    run_fixture_git(root, &["commit", "-m", message]);
}

fn head_sha(root: &Path) -> String {
    git_stdout(run_fixture_git(root, &["rev-parse", "HEAD"]))
        .trim()
        .to_owned()
}

fn source_named<'a>(sources: &'a [CrateSource], path: &str) -> &'a CrateSource {
    sources
        .iter()
        .find(|source| source.relative_path == path)
        .unwrap_or_else(|| panic!("missing source {path}"))
}

fn manifest_repository_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("crate lives two levels under the repository root")
        .to_path_buf()
}

fn assert_missing_baseline_fails() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    init_fixture_repo(root);
    write_fixture_file(root, LEGACY_PATH, LEGACY_BASELINE);
    commit_all(root, "baseline");

    let direct = git_command(root)
        .args(["rev-parse", "--verify", "e5a90d9^{commit}"])
        .output()
        .expect("spawn git");
    assert!(!direct.status.success(), "fixture must not contain e5a90d9");
    let stderr = String::from_utf8(direct.stderr).expect("git stderr is utf-8");
    assert!(
        !stderr.trim().is_empty(),
        "git stderr was empty: {stderr:?}"
    );

    let err = load_crate_sources(root, F_CHD12_BASELINE_REVISION)
        .expect_err("missing baseline must fail");
    match err {
        SourceLoadError::MissingBaseline { revision, detail } => {
            assert_eq!(revision, F_CHD12_BASELINE_REVISION);
            assert!(
                detail.contains(stderr.trim()),
                "stderr swallowed: detail={detail}; stderr={stderr}"
            );
        }
        other => panic!("missing baseline returned {other}"),
    }
}

fn assert_empty_source_set_fails() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    init_fixture_repo(root);
    write_fixture_file(root, "README.md", "no rust\n");
    write_fixture_file(root, "top.rs", "fn top() {}\n");
    write_fixture_file(root, "crates/demo/README.md", "still no rust\n");
    commit_all(root, "no rust sources");
    let revision = head_sha(root);

    let err = load_crate_sources(root, &revision).expect_err("empty source set must fail");
    match err {
        SourceLoadError::EmptySourceSet {
            revision: got,
            detail,
        } => {
            assert_eq!(got, revision);
            assert!(detail.contains("empty"), "{detail}");
        }
        other => panic!("empty source set returned {other}"),
    }

    let empty = tempfile::tempdir().expect("tempdir");
    let empty_root = empty.path();
    init_fixture_repo(empty_root);
    run_fixture_git(empty_root, &["commit", "--allow-empty", "-m", "empty"]);
    let empty_revision = head_sha(empty_root);
    let err = load_crate_sources(empty_root, &empty_revision).expect_err("empty tree must fail");
    let message = err.to_string();
    assert!(
        matches!(err, SourceLoadError::EmptySourceSet { .. }),
        "{message}"
    );
}

fn assert_non_utf8_baseline_fails() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    init_fixture_repo(root);
    let path = root.join("crates/bad/src/lib.rs");
    std::fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
    std::fs::write(&path, [0xFF, 0xFE, b'f', b'n']).expect("write invalid utf-8");
    commit_all(root, "invalid baseline utf-8");
    let revision = head_sha(root);

    let err = load_crate_sources(root, &revision).expect_err("non-utf8 baseline must fail");
    match err {
        SourceLoadError::Read { path, detail } => {
            assert!(path.contains("lib.rs"), "{path}: {detail}");
            assert!(detail.contains("utf-8"), "{detail}");
            assert!(!detail.trim().is_empty());
        }
        other => panic!("non-utf8 baseline returned {other}"),
    }
}

fn assert_non_utf8_candidate_fails() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    init_fixture_repo(root);
    write_fixture_file(root, LEGACY_PATH, LEGACY_BASELINE);
    commit_all(root, "baseline");
    let revision = head_sha(root);
    std::fs::write(root.join(LEGACY_PATH), [0xFF, 0xFE]).expect("overwrite candidate");

    let err = load_crate_sources(root, &revision).expect_err("non-utf8 candidate must fail");
    match err {
        SourceLoadError::Read { path, detail } => {
            assert_eq!(path, LEGACY_PATH);
            assert!(detail.contains("utf-8"), "{detail}");
            assert_ne!(detail, "");
        }
        other => panic!("non-utf8 candidate returned {other}"),
    }
}

fn assert_candidate_directory_fails() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    init_fixture_repo(root);
    write_fixture_file(root, LEGACY_PATH, LEGACY_BASELINE);
    commit_all(root, "baseline");
    let revision = head_sha(root);
    let path = root.join(LEGACY_PATH);
    std::fs::remove_file(&path).expect("remove file");
    std::fs::create_dir(&path).expect("replace file with directory");

    let err = load_crate_sources(root, &revision).expect_err("unreadable candidate must fail");
    match err {
        SourceLoadError::Read { path, detail } => {
            assert_eq!(path, LEGACY_PATH);
            assert!(
                !detail.trim().is_empty(),
                "read error dropped the failure detail"
            );
        }
        other => panic!("directory candidate returned {other}"),
    }
}

fn assert_missing_blob_fails() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    init_fixture_repo(root);
    write_fixture_file(root, LEGACY_PATH, LEGACY_BASELINE);
    commit_all(root, "baseline");
    let revision = head_sha(root);
    let blob = git_stdout(run_fixture_git(
        root,
        &["rev-parse", &format!("HEAD:{LEGACY_PATH}")],
    ));
    let blob = blob.trim();
    assert_eq!(blob.len(), 40, "{blob}");
    let object = root.join(".git/objects").join(&blob[..2]).join(&blob[2..]);
    std::fs::remove_file(object).expect("remove loose blob");

    let spec = format!("{revision}:{LEGACY_PATH}");
    let direct = git_command(root)
        .args(["show", spec.as_str()])
        .output()
        .expect("spawn git");
    assert!(
        !direct.status.success(),
        "deleted blob must not be readable"
    );
    let stderr = String::from_utf8(direct.stderr).expect("git stderr is utf-8");
    assert!(!stderr.trim().is_empty(), "git show stderr was empty");

    let err = load_crate_sources(root, &revision).expect_err("git show failure must fail");
    match err {
        SourceLoadError::Read { detail, .. } => {
            assert!(
                detail.contains(stderr.trim()),
                "stderr swallowed: detail={detail}; stderr={stderr}"
            );
            assert!(
                detail.contains(&format!("{:?}", direct.status.code())),
                "exit status dropped: {detail}"
            );
        }
        other => panic!("git show failure returned {other}"),
    }
}

fn assert_non_repository_fails() {
    let dir = tempfile::tempdir().expect("tempdir");
    let err = load_crate_sources(dir.path(), F_CHD12_BASELINE_REVISION)
        .expect_err("directory that is not a worktree must fail");
    let message = err.to_string();
    assert!(
        matches!(
            err,
            SourceLoadError::Worktree { .. } | SourceLoadError::Read { .. }
        ),
        "{message}"
    );
    assert!(!message.trim().is_empty(), "{message}");
}

fn assert_read_errors_fail() {
    assert_non_utf8_baseline_fails();
    assert_non_utf8_candidate_fails();
    assert_candidate_directory_fails();
    assert_missing_blob_fails();
    assert_non_repository_fails();
    assert_non_utf8_ls_tree_path_fails();
}

#[cfg(unix)]
fn assert_non_utf8_ls_tree_path_fails() {
    use std::os::unix::ffi::OsStringExt;

    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    init_fixture_repo(root);
    let mut bytes = root.join("crates").into_os_string().into_vec();
    bytes.extend_from_slice(b"/\xff.rs");
    let path = PathBuf::from(std::ffi::OsString::from_vec(bytes));
    std::fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
    std::fs::write(&path, b"fn bad_path() {}\n").expect("write");
    commit_all(root, "non utf-8 path");
    let revision = head_sha(root);

    let err = load_crate_sources(root, &revision).expect_err("non-utf8 path must fail");
    let message = err.to_string();
    assert!(message.contains("utf-8"), "{message}");
    assert!(matches!(err, SourceLoadError::Read { .. }), "{message}");
}

#[cfg(not(unix))]
fn assert_non_utf8_ls_tree_path_fails() {}

fn assert_disk_candidate_beats_head_then_restores() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    init_fixture_repo(root);
    write_fixture_file(root, LEGACY_PATH, LEGACY_BASELINE);
    write_fixture_file(root, GONE_PATH, GONE_BASELINE);
    commit_all(root, "baseline");
    let baseline = head_sha(root);

    std::fs::remove_file(root.join(GONE_PATH)).expect("delete baseline file");
    write_fixture_file(root, LEGACY_PATH, LEGACY_HEAD);
    commit_all(root, "mechanical field");
    let head = head_sha(root);
    assert_ne!(baseline, head);

    write_fixture_file(root, LEGACY_PATH, LEGACY_STAGED);
    run_fixture_git(root, &["add", "--", LEGACY_PATH]);
    write_fixture_file(root, LEGACY_PATH, LEGACY_DISK);

    let loaded = load_crate_sources(root, &baseline).expect("load dirty worktree");
    assert_eq!(loaded.len(), 2, "{loaded:?}");
    let legacy = source_named(&loaded, LEGACY_PATH);
    assert_eq!(legacy.baseline_text, LEGACY_BASELINE);
    assert_eq!(
        legacy.candidate,
        CandidateSource::Text(LEGACY_DISK.to_owned())
    );
    assert_ne!(
        legacy.candidate,
        CandidateSource::Text(LEGACY_HEAD.to_owned())
    );
    assert_ne!(
        legacy.candidate,
        CandidateSource::Text(LEGACY_STAGED.to_owned())
    );
    assert_ne!(legacy.candidate, CandidateSource::Text(String::new()));
    let gone = source_named(&loaded, GONE_PATH);
    assert_eq!(gone.baseline_text, GONE_BASELINE);
    assert_eq!(gone.candidate, CandidateSource::Missing);
    assert_ne!(gone.candidate, CandidateSource::Text(String::new()));

    write_fixture_file(root, LEGACY_PATH, LEGACY_HEAD);
    let restored = load_crate_sources(root, &baseline).expect("load restored worktree");
    let legacy = source_named(&restored, LEGACY_PATH);
    assert_eq!(legacy.baseline_text, LEGACY_BASELINE);
    assert_eq!(
        legacy.candidate,
        CandidateSource::Text(LEGACY_HEAD.to_owned())
    );
    assert_ne!(
        legacy.candidate,
        CandidateSource::Text(LEGACY_STAGED.to_owned())
    );
    assert_eq!(
        source_named(&restored, GONE_PATH).candidate,
        CandidateSource::Missing
    );
}

fn assert_formal_worktree_baseline_loads() {
    let root = manifest_repository_root();
    let sources = load_f_chd12_sources().expect("formal baseline e5a90d9 must load");
    assert!(
        !sources.is_empty(),
        "formal scan must not succeed with an empty set"
    );

    let listed = git_stdout(run_readonly_git(
        &root,
        &[
            "ls-tree",
            "-r",
            "-z",
            "--name-only",
            F_CHD12_BASELINE_REVISION,
            "--",
            "crates",
        ],
    ));
    let expected: Vec<&str> = listed
        .split('\0')
        .filter(|path| path.ends_with(".rs"))
        .collect();
    let actual: Vec<&str> = sources
        .iter()
        .map(|source| source.relative_path.as_str())
        .collect();
    assert_eq!(actual, expected);

    let sample_path = "crates/thala-daemon/src/cli.rs";
    let sample = source_named(&sources, sample_path);
    let baseline_blob = git_stdout(run_readonly_git(
        &root,
        &[
            "show",
            &format!("{F_CHD12_BASELINE_REVISION}:{sample_path}"),
        ],
    ));
    let head_blob = git_stdout(run_readonly_git(
        &root,
        &["show", &format!("HEAD:{sample_path}")],
    ));
    assert_eq!(sample.baseline_text, baseline_blob);
    assert_ne!(sample.baseline_text, head_blob);
    let disk = std::fs::read_to_string(root.join(sample_path)).expect("read disk candidate");
    assert_eq!(sample.candidate, CandidateSource::Text(disk));
    assert!(
        lex(&sample.baseline_text).is_ok(),
        "baseline text must stay parseable"
    );
}

#[test]
fn m5_chd12_isolates_job_object_directories() {
    // 只污染子程序，避免改到平行測試。原測試同時檢查缺少基準與刪除本機物件。
    let objects = tempfile::tempdir().unwrap();
    let alternate = git_stdout(run_readonly_git(
        &manifest_repository_root(),
        &[
            "rev-parse",
            "--path-format=absolute",
            "--git-path",
            "objects",
        ],
    ));
    let output = Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "m5_chd12_source_loader_reads_worktree_and_rejects_missing_baseline",
        ])
        .env("GIT_OBJECT_DIRECTORY", objects.path())
        .env("GIT_ALTERNATE_OBJECT_DIRECTORIES", alternate.trim())
        .output()
        .unwrap();
    assert!(
        output.status.success() && String::from_utf8_lossy(&output.stdout).contains("1 passed"),
        "{output:?}"
    );
    assert_eq!(objects.path().read_dir().unwrap().count(), 0);
}

#[test]
fn m5_chd12_source_loader_reads_worktree_and_rejects_missing_baseline() {
    assert_missing_baseline_fails();
    assert_empty_source_set_fails();
    assert_read_errors_fail();
    assert_disk_candidate_beats_head_then_restores();
    assert_formal_worktree_baseline_loads();
}

/// One collected test function. Identity is the physical path, the in-file module path, and the name.
#[derive(Clone, Debug, PartialEq, Eq)]
struct TestUnit {
    physical_path: String,
    module_path: String,
    name: String,
    line: usize,
    tokens: Arc<str>,
    normalized_tokens: Arc<str>,
    attributes: Vec<String>,
    sources: Vec<Vec<ConditionLink>>,
}

/// One import or module step that decides whether a unit is collected.
#[derive(Clone, Debug, PartialEq, Eq)]
struct ConditionLink {
    path: String,
    line: usize,
    kind: &'static str,
    name: String,
    conditions: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct InventoryDiff {
    missing: Vec<TestUnit>,
    rename_candidates: Vec<TestUnit>,
    attribute_changes: Vec<TestUnit>,
    condition_changes: Vec<TestUnit>,
}

#[derive(Debug)]
enum InventoryError {
    Parse {
        path: String,
        line: usize,
        detail: String,
    },
    Empty,
}

impl std::fmt::Display for InventoryError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Parse { path, line, detail } => write!(formatter, "{path}:{line}: {detail}"),
            Self::Empty => write!(formatter, "inventory contains no test units"),
        }
    }
}

impl std::error::Error for InventoryError {}

struct ParsedFile<'a> {
    text: &'a str,
    tokens: Vec<Token<'a>>,
    pairs: Vec<Option<usize>>,
    newlines: Vec<usize>,
}

impl<'a> ParsedFile<'a> {
    fn parse(path: &str, text: &'a str) -> Result<Self, InventoryError> {
        let tokens = lex(text)
            .map_err(|offset| parse_byte(path, text, offset, "lexer rejected the source"))?;
        let pairs = delimiter_pairs(&tokens).map_err(|offset| {
            let token = tokens
                .iter()
                .find(|item| item.start == offset)
                .map(|item| item.text)
                .unwrap_or("?");
            parse_byte(path, text, offset, format!("unmatched delimiter '{token}'"))
        })?;
        Ok(Self {
            text,
            tokens,
            pairs,
            newlines: text.match_indices('\n').map(|(offset, _)| offset).collect(),
        })
    }

    fn token_line(&self, index: usize) -> usize {
        let start = self.tokens[index].start;
        self.newlines.partition_point(|&offset| offset < start) + 1
    }
}

type SourceMap<'a> = BTreeMap<String, &'a str>;

#[derive(Clone, Debug)]
struct ParsedAttr {
    compact: String,
    kind: AttrKind,
    test_marker: bool,
}

#[derive(Clone, Debug)]
enum AttrKind {
    Cfg,
    Path(String),
    Plain,
}

#[derive(Clone)]
struct ScanScope {
    path: String,
    module_path: String,
    file_dir: String,
    mod_dir: String,
    chain: Vec<ConditionLink>,
}

struct Enter {
    path: String,
    module_path: String,
    mod_dir_override: Option<String>,
    chain: Vec<ConditionLink>,
    crate_root: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct CacheKey {
    path: String,
    module_path: String,
    mod_dir: String,
    crate_root: bool,
}

struct Walk<'a, 's> {
    files: &'s SourceMap<'a>,
    units: &'s mut Vec<TestUnit>,
    stack: &'s mut Vec<String>,
    cache: HashMap<CacheKey, (std::ops::Range<usize>, usize)>,
}

enum ItemEnd {
    Body(usize),
    Semi(usize),
}

fn line_number(text: &str, byte: usize) -> usize {
    text[..byte.min(text.len())]
        .bytes()
        .filter(|item| *item == b'\n')
        .count()
        + 1
}

fn parse_byte(path: &str, text: &str, byte: usize, detail: impl Into<String>) -> InventoryError {
    InventoryError::Parse {
        path: path.to_owned(),
        line: line_number(text, byte),
        detail: detail.into(),
    }
}

fn token_at<'a>(file: &'a ParsedFile<'_>, index: usize) -> &'a str {
    token_str(&file.tokens, index)
}

fn parse_at(
    file: &ParsedFile<'_>,
    path: &str,
    index: usize,
    detail: impl Into<String>,
) -> InventoryError {
    let byte = file
        .tokens
        .get(index)
        .map(|token| token.start)
        .unwrap_or(file.text.len());
    parse_byte(path, file.text, byte, detail)
}

fn is_ident(text: &str) -> bool {
    let mut chars = text.chars();
    match chars.next() {
        Some(ch) if ch == '_' || ch.is_ascii_alphabetic() => {}
        _ => return false,
    }
    chars.all(|ch| ch == '_' || ch.is_ascii_alphanumeric())
}

fn unescape_string(body: &str) -> String {
    let mut out = String::new();
    let mut chars = body.chars();
    while let Some(ch) = chars.next() {
        if ch != '\\' {
            out.push(ch);
            continue;
        }
        match chars.next() {
            Some('n') => out.push('\n'),
            Some('r') => out.push('\r'),
            Some('t') => out.push('\t'),
            Some('0') => out.push('\0'),
            Some('\\') => out.push('\\'),
            Some('"') => out.push('"'),
            Some('\'') => out.push('\''),
            Some(other) => {
                out.push('\\');
                out.push(other);
            }
            None => out.push('\\'),
        }
    }
    out
}

fn string_literal(text: &str) -> Option<String> {
    let mut body = text;
    if let Some(rest) = body.strip_prefix('b').or_else(|| body.strip_prefix('c')) {
        if rest.starts_with('r') || rest.starts_with('"') {
            body = rest;
        }
    }
    if let Some(rest) = body.strip_prefix('r') {
        let hashes = rest.bytes().take_while(|byte| *byte == b'#').count();
        let rest = rest[hashes..].strip_prefix('"')?;
        let suffix = "#".repeat(hashes);
        let rest = rest.strip_suffix(&suffix)?.strip_suffix('"')?;
        return Some(rest.to_owned());
    }
    let rest = body.strip_prefix('"')?.strip_suffix('"')?;
    Some(unescape_string(rest))
}

fn parent_dir(path: &str) -> &str {
    path.rfind('/').map(|index| &path[..index]).unwrap_or("")
}

fn file_name(path: &str) -> &str {
    path.rfind('/')
        .map(|index| &path[index + 1..])
        .unwrap_or(path)
}

fn join_path(dir: &str, rel: &str) -> String {
    let mut parts = Vec::new();
    if !dir.is_empty() {
        parts.extend(dir.split('/').filter(|part| !part.is_empty()));
    }
    for part in rel.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            other => parts.push(other),
        }
    }
    parts.join("/")
}

/// Crate roots keep the file's directory. Other `name.rs` files use `name/` as the module directory.
fn module_directory(file: &str, crate_root: bool) -> String {
    let dir = parent_dir(file);
    let name = file_name(file);
    if crate_root || name == "mod.rs" || name == "lib.rs" || name == "main.rs" {
        return dir.to_owned();
    }
    let stem = name.strip_suffix(".rs").unwrap_or(name);
    if dir.is_empty() {
        stem.to_owned()
    } else {
        format!("{dir}/{stem}")
    }
}

fn is_crate_root(path: &str) -> bool {
    let mut parts = path.split('/');
    if parts.next() != Some("crates") || parts.next().is_none() {
        return false;
    }
    let rest: Vec<&str> = parts.collect();
    match rest.as_slice() {
        ["src", "lib.rs"] | ["src", "main.rs"] => true,
        ["src", "bin", file] if file.ends_with(".rs") => true,
        ["tests", file] if file.ends_with(".rs") => true,
        ["tests", _, "main.rs"] => true,
        _ => false,
    }
}

fn extend_module(parent: &str, name: &str) -> String {
    if parent.is_empty() {
        name.to_owned()
    } else {
        format!("{parent}::{name}")
    }
}

fn condition_link(
    path: &str,
    line: usize,
    kind: &'static str,
    name: &str,
    conditions: Vec<String>,
) -> ConditionLink {
    ConditionLink {
        path: path.to_owned(),
        line,
        kind,
        name: name.to_owned(),
        conditions,
    }
}

fn close_of(
    file: &ParsedFile<'_>,
    path: &str,
    open: usize,
    end: usize,
) -> Result<usize, InventoryError> {
    let close = file
        .pairs
        .get(open)
        .and_then(|pair| *pair)
        .ok_or_else(|| parse_at(file, path, open, "unclosed delimiter"))?;
    if close >= end {
        return Err(parse_at(
            file,
            path,
            open,
            "delimiter crosses the item range",
        ));
    }
    Ok(close)
}

fn consume_angles(
    file: &ParsedFile<'_>,
    path: &str,
    mut index: usize,
    end: usize,
) -> Result<usize, InventoryError> {
    let mut depth = 0i32;
    while index < end {
        match token_at(file, index) {
            "(" | "[" | "{" => {
                let close = close_of(file, path, index, end)?;
                index = close + 1;
            }
            "<" => {
                depth += 1;
                index += 1;
            }
            ">" => {
                let prev = if index == 0 {
                    ""
                } else {
                    token_at(file, index - 1)
                };
                if prev == "-" || prev == "=" {
                    index += 1;
                    continue;
                }
                depth -= 1;
                index += 1;
                if depth == 0 {
                    return Ok(index);
                }
                if depth < 0 {
                    return Err(parse_at(file, path, index, "unbalanced generic"));
                }
            }
            _ => index += 1,
        }
    }
    Err(parse_at(file, path, index, "unclosed generic"))
}

fn find_body_or_semi(
    file: &ParsedFile<'_>,
    path: &str,
    mut index: usize,
    end: usize,
) -> Result<ItemEnd, InventoryError> {
    while index < end {
        match token_at(file, index) {
            "<" => index = consume_angles(file, path, index, end)?,
            "(" | "[" => {
                let close = close_of(file, path, index, end)?;
                index = close + 1;
            }
            "{" => return Ok(ItemEnd::Body(index)),
            ";" => return Ok(ItemEnd::Semi(index)),
            _ => index += 1,
        }
    }
    Err(parse_at(file, path, index, "item has no body or semicolon"))
}

fn skip_to_semi(
    file: &ParsedFile<'_>,
    path: &str,
    mut index: usize,
    end: usize,
) -> Result<usize, InventoryError> {
    while index < end {
        match token_at(file, index) {
            ";" => return Ok(index + 1),
            "(" | "[" | "{" => {
                let close = close_of(file, path, index, end)?;
                index = close + 1;
            }
            _ => index += 1,
        }
    }
    Err(parse_at(file, path, index, "item has no semicolon"))
}

fn skip_braced_item(
    file: &ParsedFile<'_>,
    path: &str,
    index: usize,
    end: usize,
) -> Result<usize, InventoryError> {
    match find_body_or_semi(file, path, index, end)? {
        ItemEnd::Semi(semi) => Ok(semi + 1),
        ItemEnd::Body(open) => Ok(close_of(file, path, open, end)? + 1),
    }
}

fn function_fn_index(tokens: &[Token], index: usize, end: usize) -> Option<usize> {
    let mut cursor = index;
    loop {
        if cursor >= end {
            return None;
        }
        match tokens[cursor].text {
            "const" | "async" | "unsafe" => cursor += 1,
            "extern" => {
                cursor += 1;
                if cursor < end && string_literal(tokens[cursor].text).is_some() {
                    cursor += 1;
                }
            }
            "fn" => return Some(cursor),
            _ => return None,
        }
    }
}

fn cfg_attr_assigns_path(tokens: &[Token], start: usize, end: usize) -> bool {
    let mut index = start;
    while index + 1 < end {
        if tokens[index].text == "path" && tokens[index + 1].text == "=" {
            return true;
        }
        index += 1;
    }
    false
}

fn path_attribute_value(tokens: &[Token], start: usize, close: usize) -> Result<String, String> {
    if tokens.get(start).map(|token| token.text) != Some("path")
        || tokens.get(start + 1).map(|token| token.text) != Some("=")
    {
        return Err("unrecognized path attribute".to_owned());
    }
    let Some(value) = tokens
        .get(start + 2)
        .and_then(|token| string_literal(token.text))
    else {
        return Err("path attribute value is not a string literal".to_owned());
    };
    if value.is_empty() || start + 3 != close {
        return Err("unrecognized path attribute".to_owned());
    }
    Ok(value)
}

fn token_str<'a>(tokens: &[Token<'a>], index: usize) -> &'a str {
    tokens.get(index).map(|token| token.text).unwrap_or("")
}

/// The lexer keeps `::` as two `:` tokens.
fn is_colon_colon(tokens: &[Token], index: usize) -> bool {
    token_str(tokens, index) == ":" && token_str(tokens, index + 1) == ":"
}

fn attribute_marks_test(tokens: &[Token], open: usize, close: usize) -> bool {
    let mut index = open + 1;
    let first = token_str(tokens, index);
    if !is_ident(first) || first == "cfg" || first == "cfg_attr" {
        return false;
    }
    let mut last = first;
    index += 1;
    while is_colon_colon(tokens, index)
        && index + 2 < close
        && is_ident(token_str(tokens, index + 2))
    {
        last = token_str(tokens, index + 2);
        index += 3;
    }
    last == "test"
}

fn parse_attr(
    file: &ParsedFile<'_>,
    path: &str,
    index: usize,
    inner: bool,
) -> Result<(usize, ParsedAttr), InventoryError> {
    if token_at(file, index) != "#" {
        return Err(parse_at(file, path, index, "expected an attribute"));
    }
    let mut cursor = index + 1;
    if inner {
        if token_at(file, cursor) != "!" {
            return Err(parse_at(file, path, index, "expected an inner attribute"));
        }
        cursor += 1;
    }
    if token_at(file, cursor) != "[" {
        return Err(parse_at(
            file,
            path,
            index,
            "attribute is not a bracket form",
        ));
    }
    let open = cursor;
    let close = close_of(file, path, open, file.tokens.len())?;
    let end = close + 1;
    let first = token_at(file, open + 1);
    if first == "cfg_attr" && cfg_attr_assigns_path(&file.tokens, open + 1, close) {
        return Err(parse_at(
            file,
            path,
            index,
            "cfg_attr path assignment is not a recognized import form",
        ));
    }
    let kind = if first == "path" {
        let value = path_attribute_value(&file.tokens, open + 1, close)
            .map_err(|detail| parse_at(file, path, index, detail))?;
        AttrKind::Path(value)
    } else if first == "cfg" || first == "cfg_attr" {
        AttrKind::Cfg
    } else {
        AttrKind::Plain
    };
    Ok((
        end,
        ParsedAttr {
            compact: compact(&file.tokens, index..end),
            kind,
            test_marker: attribute_marks_test(&file.tokens, open, close),
        },
    ))
}

fn parse_outer_attrs(
    file: &ParsedFile<'_>,
    path: &str,
    index: &mut usize,
    end: usize,
) -> Result<Vec<ParsedAttr>, InventoryError> {
    let mut attrs = Vec::new();
    while *index < end && token_at(file, *index) == "#" {
        if token_at(file, *index + 1) == "!" {
            return Err(parse_at(
                file,
                path,
                *index,
                "inner attribute is only valid at the start of a module",
            ));
        }
        let (next, attr) = parse_attr(file, path, *index, false)?;
        if next <= *index {
            return Err(parse_at(
                file,
                path,
                *index,
                "attribute parser did not advance",
            ));
        }
        *index = next;
        attrs.push(attr);
    }
    Ok(attrs)
}

fn partition_attrs(attrs: &[ParsedAttr]) -> Result<(Vec<String>, Option<String>, bool), String> {
    let mut conditions = Vec::new();
    let mut path = None;
    let mut test_marker = false;
    for attr in attrs {
        test_marker |= attr.test_marker;
        match &attr.kind {
            AttrKind::Cfg => conditions.push(attr.compact.clone()),
            AttrKind::Path(value) => {
                if path.is_some() {
                    return Err("duplicate path attribute".to_owned());
                }
                path = Some(value.clone());
            }
            AttrKind::Plain => {}
        }
    }
    Ok((conditions, path, test_marker))
}

fn attribute_texts(attrs: &[ParsedAttr]) -> Vec<String> {
    attrs.iter().map(|attr| attr.compact.clone()).collect()
}

fn strip_visibility(
    file: &ParsedFile<'_>,
    path: &str,
    index: usize,
    end: usize,
) -> Result<usize, InventoryError> {
    if token_at(file, index) != "pub" {
        return Ok(index);
    }
    let next = index + 1;
    if next < end && token_at(file, next) == "(" {
        return Ok(close_of(file, path, next, end)? + 1);
    }
    Ok(next)
}

fn read_name(
    file: &ParsedFile<'_>,
    path: &str,
    index: usize,
    end: usize,
) -> Result<(usize, String), InventoryError> {
    if token_at(file, index) == "r"
        && index + 2 < end
        && token_at(file, index + 1) == "#"
        && is_ident(token_at(file, index + 2))
    {
        return Ok((index + 3, token_at(file, index + 2).to_owned()));
    }
    if is_ident(token_at(file, index)) && !token_at(file, index).is_empty() {
        return Ok((index + 1, token_at(file, index).to_owned()));
    }
    Err(parse_at(
        file,
        path,
        index,
        format!("expected an identifier, found '{}'", token_at(file, index)),
    ))
}

fn macro_path(tokens: &[Token], index: usize, end: usize) -> Option<(usize, String)> {
    let mut cursor = index;
    if is_colon_colon(tokens, cursor) {
        cursor += 2;
    }
    if cursor >= end || !is_ident(token_str(tokens, cursor)) {
        return None;
    }
    let mut name = token_str(tokens, cursor).to_owned();
    cursor += 1;
    while is_colon_colon(tokens, cursor)
        && cursor + 2 < end
        && is_ident(token_str(tokens, cursor + 2))
    {
        name.push_str("::");
        name.push_str(token_str(tokens, cursor + 2));
        cursor += 3;
    }
    if cursor < end && token_str(tokens, cursor) == "!" {
        Some((cursor, name))
    } else {
        None
    }
}

enum IncludeArg {
    Relative(String),
    Manifest(String),
}

fn parse_include_arg(file: &ParsedFile<'_>, open: usize, close: usize) -> Option<IncludeArg> {
    let tokens = &file.tokens;
    if close == open + 2 {
        return string_literal(tokens.get(open + 1)?.text).map(IncludeArg::Relative);
    }
    if token_at(file, open + 1) != "concat" || token_at(file, open + 2) != "!" {
        return None;
    }
    let concat_open = open + 3;
    if token_at(file, concat_open) != "(" {
        return None;
    }
    let concat_close = file.pairs.get(concat_open).and_then(|pair| *pair)?;
    if concat_close + 1 != close {
        return None;
    }
    let mut cursor = concat_open + 1;
    if token_at(file, cursor) != "env" || token_at(file, cursor + 1) != "!" {
        return None;
    }
    cursor += 2;
    if token_at(file, cursor) != "(" {
        return None;
    }
    let env_open = cursor;
    let env_close = file.pairs.get(env_open).and_then(|pair| *pair)?;
    if token_at(file, env_open + 1) != "\"CARGO_MANIFEST_DIR\"" || env_close != env_open + 2 {
        return None;
    }
    cursor = env_close + 1;
    if token_at(file, cursor) != "," {
        return None;
    }
    cursor += 1;
    let suffix = string_literal(token_at(file, cursor))?;
    cursor += 1;
    if token_at(file, cursor) == "," {
        cursor += 1;
    }
    if cursor != concat_close {
        return None;
    }
    Some(IncludeArg::Manifest(suffix))
}

fn crate_dir(file: &str) -> Option<String> {
    let mut parts = file.split('/');
    if parts.next() != Some("crates") {
        return None;
    }
    let package = parts.next()?;
    if package.is_empty() {
        None
    } else {
        Some(format!("crates/{package}"))
    }
}

fn resolve_include_path(
    file: &ParsedFile<'_>,
    scope: &ScanScope,
    index: usize,
    open: usize,
    close: usize,
) -> Result<String, InventoryError> {
    let arg = parse_include_arg(file, open, close)
        .ok_or_else(|| parse_at(file, &scope.path, index, "unrecognized include form"))?;
    let resolved = match arg {
        IncludeArg::Relative(path) => join_path(&scope.file_dir, &path),
        IncludeArg::Manifest(suffix) => {
            let dir = crate_dir(&scope.path).ok_or_else(|| {
                parse_at(
                    file,
                    &scope.path,
                    index,
                    "include manifest dir is outside crates",
                )
            })?;
            let relative = suffix.strip_prefix('/').unwrap_or(&suffix);
            join_path(&dir, relative)
        }
    };
    if resolved.is_empty() {
        return Err(parse_at(file, &scope.path, index, "include path is empty"));
    }
    Ok(resolved)
}

fn resolve_implicit_module(
    files: &SourceMap<'_>,
    mod_dir: &str,
    name: &str,
) -> Result<String, String> {
    let direct = join_path(mod_dir, &format!("{name}.rs"));
    let nested = join_path(mod_dir, &format!("{name}/mod.rs"));
    match (files.contains_key(&direct), files.contains_key(&nested)) {
        (true, false) => Ok(direct),
        (false, true) => Ok(nested),
        (true, true) => Err(format!("module {name} matches both {direct} and {nested}")),
        (false, false) => Err(format!("unresolved module {name}: {direct} or {nested}")),
    }
}

fn ensure_no_path(
    file: &ParsedFile<'_>,
    scope: &ScanScope,
    attrs: &[ParsedAttr],
    index: usize,
) -> Result<(), InventoryError> {
    if attrs
        .iter()
        .any(|attr| matches!(attr.kind, AttrKind::Path(_)))
    {
        Err(parse_at(
            file,
            &scope.path,
            index,
            "path attribute is only valid on mod",
        ))
    } else if attrs.iter().any(|attr| attr.test_marker) {
        Err(parse_at(
            file,
            &scope.path,
            index,
            "test attribute is only valid on a function",
        ))
    } else {
        Ok(())
    }
}

fn take_function(
    file: &ParsedFile<'_>,
    scope: &ScanScope,
    units: &mut Vec<TestUnit>,
    attrs: &[ParsedAttr],
    item_start: usize,
    index: usize,
    end: usize,
) -> Result<usize, InventoryError> {
    if attrs
        .iter()
        .any(|attr| matches!(attr.kind, AttrKind::Path(_)))
    {
        return Err(parse_at(
            file,
            &scope.path,
            index,
            "path attribute is only valid on mod",
        ));
    }
    let Some(fn_at) = function_fn_index(&file.tokens, index, end) else {
        return Err(parse_at(file, &scope.path, index, "expected a function"));
    };
    let (mut cursor, name) = read_name(file, &scope.path, fn_at + 1, end)?;
    if token_at(file, cursor) == "<" {
        cursor = consume_angles(file, &scope.path, cursor, end)?;
    }
    if token_at(file, cursor) != "(" {
        return Err(parse_at(
            file,
            &scope.path,
            cursor,
            "function has no parameter list",
        ));
    }
    cursor = close_of(file, &scope.path, cursor, end)? + 1;
    let (body_end, has_body) = match find_body_or_semi(file, &scope.path, cursor, end)? {
        ItemEnd::Semi(semi) => (semi + 1, false),
        ItemEnd::Body(open) => (close_of(file, &scope.path, open, end)? + 1, true),
    };
    let (_conditions, _path, test_marker) =
        partition_attrs(attrs).map_err(|detail| parse_at(file, &scope.path, index, detail))?;
    if test_marker && !has_body {
        return Err(parse_at(
            file,
            &scope.path,
            fn_at,
            "test function has no body",
        ));
    }
    if test_marker {
        units.push(TestUnit {
            physical_path: scope.path.clone(),
            module_path: scope.module_path.clone(),
            name,
            line: file.token_line(fn_at),
            tokens: compact(&file.tokens, item_start..body_end).into(),
            normalized_tokens: normalized_token_stream(&file.tokens, item_start..body_end).into(),
            attributes: attribute_texts(attrs),
            sources: vec![scope.chain.clone()],
        });
    }
    Ok(body_end)
}

impl<'a, 's> Walk<'a, 's> {
    fn walk_file(&mut self, enter: Enter) -> Result<(), InventoryError> {
        if self.stack.iter().any(|item| item == &enter.path) {
            return Err(InventoryError::Parse {
                path: enter.path.clone(),
                line: 1,
                detail: format!("module cycle includes {}", enter.path),
            });
        }
        let Some(&text) = self.files.get(&enter.path) else {
            return Err(InventoryError::Parse {
                path: enter.path.clone(),
                line: 1,
                detail: format!("{} is not in the source set", enter.path),
            });
        };
        let mod_dir = if enter.crate_root {
            parent_dir(&enter.path).to_owned()
        } else if let Some(dir) = enter.mod_dir_override.clone() {
            dir
        } else {
            module_directory(&enter.path, false)
        };
        let key = CacheKey {
            path: enter.path.clone(),
            module_path: enter.module_path.clone(),
            mod_dir: mod_dir.clone(),
            crate_root: enter.crate_root,
        };
        // 走訪期間 units 只會追加。共用原本的範圍，每次引用仍換上該次的條件鏈。
        if let Some((range, prefix_len)) = self.cache.get(&key) {
            for index in range.clone() {
                let mut copy = self.units[index].clone();
                for chain in &mut copy.sources {
                    chain.splice(..*prefix_len, enter.chain.iter().cloned());
                }
                self.units.push(copy);
            }
            return Ok(());
        }
        let file = ParsedFile::parse(&enter.path, text)?;
        let prefix_len = enter.chain.len();
        let mut chain = enter.chain;
        if enter.crate_root {
            chain.push(condition_link(&enter.path, 1, "root", "", Vec::new()));
        }
        let scope = ScanScope {
            path: enter.path.clone(),
            module_path: enter.module_path,
            file_dir: parent_dir(&enter.path).to_owned(),
            mod_dir,
            chain,
        };
        let before = self.units.len();
        self.stack.push(enter.path);
        let scanned = self.scan_module(&file, &scope, 0, file.tokens.len());
        self.stack.pop();
        scanned?;
        for unit in &self.units[before..] {
            if unit.sources.iter().any(|chain| chain.len() < prefix_len) {
                return Err(InventoryError::Parse {
                    path: unit.physical_path.clone(),
                    line: unit.line,
                    detail: "collection chain lost its import prefix".to_owned(),
                });
            }
        }
        self.cache
            .insert(key, (before..self.units.len(), prefix_len));
        Ok(())
    }

    fn scan_module(
        &mut self,
        file: &ParsedFile<'a>,
        scope: &ScanScope,
        start: usize,
        end: usize,
    ) -> Result<(), InventoryError> {
        let mut index = start;
        let mut chain = scope.chain.clone();
        let mut inner_conditions = Vec::new();
        let mut inner_line = 1usize;
        while index < end && token_at(file, index) == "#" && token_at(file, index + 1) == "!" {
            let (next, attr) = parse_attr(file, &scope.path, index, true)?;
            if matches!(attr.kind, AttrKind::Path(_)) {
                return Err(parse_at(
                    file,
                    &scope.path,
                    index,
                    "inner path attribute is not a recognized import form",
                ));
            }
            if matches!(attr.kind, AttrKind::Cfg) {
                inner_line = file.token_line(index);
                inner_conditions.push(attr.compact);
            }
            index = next;
        }
        if !inner_conditions.is_empty() {
            chain.push(condition_link(
                &scope.path,
                inner_line,
                "inner",
                "",
                inner_conditions,
            ));
        }
        let mut local = scope.clone();
        local.chain = chain;
        while index < end {
            if token_at(file, index) == ";" {
                index += 1;
                continue;
            }
            let before = index;
            let attrs = parse_outer_attrs(file, &local.path, &mut index, end)?;
            if index >= end {
                if attrs.is_empty() {
                    break;
                }
                return Err(parse_at(
                    file,
                    &local.path,
                    before,
                    "trailing attribute has no item",
                ));
            }
            if token_at(file, index) == ";" {
                if !attrs.is_empty() {
                    return Err(parse_at(
                        file,
                        &local.path,
                        before,
                        "attribute on an empty statement",
                    ));
                }
                index += 1;
                continue;
            }
            let item_start = index;
            index = strip_visibility(file, &local.path, index, end)?;
            if function_fn_index(&file.tokens, index, end).is_none()
                && token_at(file, index) == "unsafe"
            {
                let next = token_at(file, index + 1);
                if matches!(next, "trait" | "impl" | "extern" | "auto" | "mod") {
                    index += 1;
                }
            }
            if token_at(file, index) == "auto" && token_at(file, index + 1) == "trait" {
                index += 1;
            }
            if index >= end {
                return Err(parse_at(
                    file,
                    &local.path,
                    before,
                    "item ends after its attributes",
                ));
            }
            let next = self.dispatch_item(file, &local, &attrs, item_start, index, end)?;
            if next <= index {
                return Err(parse_at(
                    file,
                    &local.path,
                    index,
                    "item parser did not advance",
                ));
            }
            index = next;
        }
        Ok(())
    }

    fn dispatch_item(
        &mut self,
        file: &ParsedFile<'a>,
        scope: &ScanScope,
        attrs: &[ParsedAttr],
        item_start: usize,
        index: usize,
        end: usize,
    ) -> Result<usize, InventoryError> {
        if function_fn_index(&file.tokens, index, end).is_some() {
            return take_function(file, scope, self.units, attrs, item_start, index, end);
        }
        match token_at(file, index) {
            "use" | "type" | "const" | "static" => {
                ensure_no_path(file, scope, attrs, index)?;
                skip_to_semi(file, &scope.path, index, end)
            }
            "struct" | "enum" | "union" | "trait" | "impl" => {
                ensure_no_path(file, scope, attrs, index)?;
                skip_braced_item(file, &scope.path, index, end)
            }
            "mod" => self.take_module(file, scope, attrs, index, end),
            "extern" => self.take_extern(file, scope, attrs, index, end),
            "macro_rules" => self.take_macro_rules(file, scope, attrs, index, end),
            _ => self.take_macro_or_unknown(file, scope, attrs, index, end),
        }
    }

    fn take_extern(
        &mut self,
        file: &ParsedFile<'a>,
        scope: &ScanScope,
        attrs: &[ParsedAttr],
        mut index: usize,
        end: usize,
    ) -> Result<usize, InventoryError> {
        ensure_no_path(file, scope, attrs, index)?;
        index += 1;
        if string_literal(token_at(file, index)).is_some() {
            index += 1;
        }
        match token_at(file, index) {
            "{" => Ok(close_of(file, &scope.path, index, end)? + 1),
            "crate" => skip_to_semi(file, &scope.path, index, end),
            _ => Err(parse_at(
                file,
                &scope.path,
                index,
                "unrecognized extern item",
            )),
        }
    }

    fn take_macro_rules(
        &mut self,
        file: &ParsedFile<'a>,
        scope: &ScanScope,
        attrs: &[ParsedAttr],
        index: usize,
        end: usize,
    ) -> Result<usize, InventoryError> {
        ensure_no_path(file, scope, attrs, index)?;
        if token_at(file, index + 1) != "!" {
            return Err(parse_at(file, &scope.path, index, "macro_rules has no !"));
        }
        let (after_name, _) = read_name(file, &scope.path, index + 2, end)?;
        if !matches!(token_at(file, after_name), "(" | "[" | "{") {
            return Err(parse_at(
                file,
                &scope.path,
                after_name,
                "macro_rules has no delimiter",
            ));
        }
        Ok(close_of(file, &scope.path, after_name, end)? + 1)
    }

    fn take_macro_or_unknown(
        &mut self,
        file: &ParsedFile<'a>,
        scope: &ScanScope,
        attrs: &[ParsedAttr],
        index: usize,
        end: usize,
    ) -> Result<usize, InventoryError> {
        let Some((bang, name)) = macro_path(&file.tokens, index, end) else {
            return Err(parse_at(
                file,
                &scope.path,
                index,
                format!("unrecognized item '{}'", token_at(file, index)),
            ));
        };
        let open = bang + 1;
        if !matches!(token_at(file, open), "(" | "[" | "{") {
            return Err(parse_at(
                file,
                &scope.path,
                open,
                format!("macro {name} has no delimiter"),
            ));
        }
        ensure_no_path(file, scope, attrs, index)?;
        if name == "include" || name.ends_with("::include") {
            return self.take_include(file, scope, attrs, index, open, end);
        }
        let close = close_of(file, &scope.path, open, end)?;
        if name == "proptest" || name.ends_with("::proptest") {
            if token_at(file, open) != "{" {
                return Err(parse_at(
                    file,
                    &scope.path,
                    open,
                    "proptest macro requires a braced body",
                ));
            }
            let (conditions, _, _) = partition_attrs(attrs)
                .map_err(|detail| parse_at(file, &scope.path, index, detail))?;
            let mut inner = scope.clone();
            if !conditions.is_empty() {
                inner.chain.push(condition_link(
                    &scope.path,
                    file.token_line(index),
                    "inner",
                    "proptest",
                    conditions,
                ));
            }
            let before_units = self.units.len();
            self.scan_module(file, &inner, open + 1, close)?;
            if self.units.len() == before_units {
                return Err(parse_at(
                    file,
                    &scope.path,
                    index,
                    "proptest macro contains no test functions",
                ));
            }
        }
        Ok(close + 1)
    }

    fn take_include(
        &mut self,
        file: &ParsedFile<'a>,
        scope: &ScanScope,
        attrs: &[ParsedAttr],
        index: usize,
        open: usize,
        end: usize,
    ) -> Result<usize, InventoryError> {
        if token_at(file, open) != "(" {
            return Err(parse_at(
                file,
                &scope.path,
                index,
                "unrecognized include form",
            ));
        }
        let close = close_of(file, &scope.path, open, end)?;
        let resolved = resolve_include_path(file, scope, index, open, close)?;
        if !self.files.contains_key(&resolved) {
            return Err(parse_at(
                file,
                &scope.path,
                index,
                format!("include target is not in the source set: {resolved}"),
            ));
        }
        let (conditions, _, _) =
            partition_attrs(attrs).map_err(|detail| parse_at(file, &scope.path, index, detail))?;
        let mut chain = scope.chain.clone();
        chain.push(condition_link(
            &scope.path,
            file.token_line(index),
            "include",
            &resolved,
            conditions,
        ));
        if self.stack.iter().any(|item| item == &resolved) {
            return Err(parse_at(
                file,
                &scope.path,
                index,
                format!("module cycle includes {resolved}"),
            ));
        }
        self.walk_file(Enter {
            path: resolved,
            module_path: String::new(),
            mod_dir_override: Some(scope.mod_dir.clone()),
            chain,
            crate_root: false,
        })?;
        Ok(close + 1)
    }

    fn take_module(
        &mut self,
        file: &ParsedFile<'a>,
        scope: &ScanScope,
        attrs: &[ParsedAttr],
        index: usize,
        end: usize,
    ) -> Result<usize, InventoryError> {
        let (conditions, path_attr, test_marker) =
            partition_attrs(attrs).map_err(|detail| parse_at(file, &scope.path, index, detail))?;
        if test_marker {
            return Err(parse_at(
                file,
                &scope.path,
                index,
                "test attribute is only valid on a function",
            ));
        }
        let mod_line = file.token_line(index);
        let (after_name, name) = read_name(file, &scope.path, index + 1, end)?;
        let mut chain = scope.chain.clone();
        chain.push(condition_link(
            &scope.path,
            mod_line,
            "mod",
            &name,
            conditions,
        ));
        if token_at(file, after_name) == "{" {
            let close = close_of(file, &scope.path, after_name, end)?;
            let mut child = scope.clone();
            child.module_path = extend_module(&scope.module_path, &name);
            child.mod_dir = if let Some(path) = path_attr {
                join_path(&scope.file_dir, &path)
            } else {
                join_path(&scope.mod_dir, &name)
            };
            child.chain = chain;
            self.scan_module(file, &child, after_name + 1, close)?;
            return Ok(close + 1);
        }
        if token_at(file, after_name) != ";" {
            return Err(parse_at(
                file,
                &scope.path,
                after_name,
                "module is neither inline nor a file",
            ));
        }
        if path_attr.as_deref() == Some(".") {
            return Err(parse_at(
                file,
                &scope.path,
                index,
                "'.' path is only valid on an inline module",
            ));
        }
        let resolved = if let Some(path) = path_attr {
            let full = join_path(&scope.file_dir, &path);
            if !self.files.contains_key(&full) {
                return Err(parse_at(
                    file,
                    &scope.path,
                    index,
                    format!("path module {name} is not in the source set: {full}"),
                ));
            }
            full
        } else {
            resolve_implicit_module(self.files, &scope.mod_dir, &name)
                .map_err(|detail| parse_at(file, &scope.path, index, detail))?
        };
        if self.stack.iter().any(|item| item == &resolved) {
            return Err(parse_at(
                file,
                &scope.path,
                index,
                format!("module cycle includes {resolved}"),
            ));
        }
        self.walk_file(Enter {
            path: resolved,
            module_path: String::new(),
            mod_dir_override: None,
            chain,
            crate_root: false,
        })?;
        Ok(after_name + 1)
    }
}

fn merge_units(units: Vec<TestUnit>) -> Vec<TestUnit> {
    let mut merged: BTreeMap<(String, String, String, usize), TestUnit> = BTreeMap::new();
    for unit in units {
        let key = (
            unit.physical_path.clone(),
            unit.module_path.clone(),
            unit.name.clone(),
            unit.line,
        );
        match merged.entry(key) {
            std::collections::btree_map::Entry::Vacant(slot) => {
                slot.insert(unit);
            }
            std::collections::btree_map::Entry::Occupied(mut slot) => {
                slot.get_mut().sources.extend(unit.sources);
            }
        }
    }
    merged.into_values().collect()
}

fn inventory_files(files: &[(&str, &str)]) -> Result<Vec<TestUnit>, InventoryError> {
    if files.is_empty() {
        return Err(InventoryError::Empty);
    }
    let mut sources = SourceMap::new();
    for (path, text) in files {
        // 保留原本依檔案順序回報的第一個錯誤，包含未被任何 module 引用的檔案。
        ParsedFile::parse(path, text)?;
        if sources.insert((*path).to_owned(), *text).is_some() {
            return Err(parse_byte(path, text, 0, "duplicate source path"));
        }
    }
    let roots: Vec<String> = sources
        .keys()
        .filter(|path| is_crate_root(path))
        .cloned()
        .collect();
    let mut units = Vec::new();
    let mut stack = Vec::new();
    {
        let mut walk = Walk {
            files: &sources,
            units: &mut units,
            stack: &mut stack,
            cache: HashMap::new(),
        };
        for root in roots {
            walk.walk_file(Enter {
                path: root,
                module_path: String::new(),
                mod_dir_override: None,
                chain: Vec::new(),
                crate_root: true,
            })?;
        }
    }
    if units.is_empty() {
        return Err(InventoryError::Empty);
    }
    Ok(merge_units(units))
}

fn grouped_units(units: &[TestUnit]) -> BTreeMap<(&str, &str, &str), Vec<&TestUnit>> {
    let mut groups: BTreeMap<(&str, &str, &str), Vec<&TestUnit>> = BTreeMap::new();
    for unit in units {
        groups
            .entry((
                unit.physical_path.as_str(),
                unit.module_path.as_str(),
                unit.name.as_str(),
            ))
            .or_default()
            .push(unit);
    }
    for group in groups.values_mut() {
        group.sort_by(|left, right| {
            left.line
                .cmp(&right.line)
                .then_with(|| left.tokens.cmp(&right.tokens))
        });
    }
    groups
}

type ConditionSignature<'a> = Vec<Vec<(&'a str, &'static str, &'a str, &'a [String])>>;

fn collection_signature<'a>(
    sources: &'a [Vec<ConditionLink>],
    baseline_roots: Option<&BTreeSet<&str>>,
) -> ConditionSignature<'a> {
    sources
        .iter()
        .filter(|chain| {
            baseline_roots.map_or(true, |roots| {
                chain
                    .first()
                    .is_some_and(|root| roots.contains(root.path.as_str()))
            })
        })
        .map(|chain| {
            chain
                .iter()
                .map(|link| {
                    (
                        link.path.as_str(),
                        link.kind,
                        link.name.as_str(),
                        link.conditions.as_slice(),
                    )
                })
                .collect()
        })
        .collect()
}

fn diff_inventories(baseline: &[TestUnit], candidate: &[TestUnit]) -> InventoryDiff {
    let baseline_roots: BTreeSet<&str> = baseline
        .iter()
        .flat_map(|unit| unit.sources.iter())
        .filter_map(|chain| chain.first().map(|link| link.path.as_str()))
        .collect();
    let baseline_groups = grouped_units(baseline);
    let candidate_groups = grouped_units(candidate);
    let mut keys = BTreeSet::new();
    keys.extend(baseline_groups.keys().copied());
    keys.extend(candidate_groups.keys().copied());
    let mut diff = InventoryDiff {
        missing: Vec::new(),
        rename_candidates: Vec::new(),
        attribute_changes: Vec::new(),
        condition_changes: Vec::new(),
    };
    let mut files_with_missing = BTreeSet::new();
    let mut unmatched_candidates = Vec::new();
    for key in keys {
        let left = baseline_groups.get(&key).map(Vec::as_slice).unwrap_or(&[]);
        let right = candidate_groups.get(&key).map(Vec::as_slice).unwrap_or(&[]);
        let paired = left.len().min(right.len());
        for index in 0..paired {
            if left[index].attributes != right[index].attributes {
                diff.attribute_changes.push(right[index].clone());
            }
            if collection_signature(&left[index].sources, None)
                != collection_signature(&right[index].sources, Some(&baseline_roots))
            {
                diff.condition_changes.push(right[index].clone());
            }
        }
        if paired < left.len() {
            files_with_missing.insert(key.0);
            diff.missing
                .extend(left[paired..].iter().map(|unit| (*unit).clone()));
        }
        unmatched_candidates.extend_from_slice(&right[paired..]);
    }
    diff.rename_candidates = unmatched_candidates
        .into_iter()
        .filter(|unit| files_with_missing.contains(unit.physical_path.as_str()))
        .cloned()
        .collect();
    diff
}

fn inventory_baseline_sources(sources: &[CrateSource]) -> Result<Vec<TestUnit>, InventoryError> {
    let files: Vec<(&str, &str)> = sources
        .iter()
        .map(|source| (source.relative_path.as_str(), source.baseline_text.as_str()))
        .collect();
    inventory_files(&files)
}

fn collect_worktree_rust_paths(
    root: &Path,
    dir: &Path,
    out: &mut Vec<String>,
) -> Result<(), InventoryError> {
    let entries = std::fs::read_dir(dir).map_err(|err| InventoryError::Parse {
        path: dir.display().to_string(),
        line: 1,
        detail: format!("failed to read directory: {err}"),
    })?;
    let mut children = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|err| InventoryError::Parse {
            path: dir.display().to_string(),
            line: 1,
            detail: format!("failed to read directory entry: {err}"),
        })?;
        children.push(entry.path());
    }
    children.sort();
    for path in children {
        let metadata = std::fs::symlink_metadata(&path).map_err(|err| InventoryError::Parse {
            path: path.display().to_string(),
            line: 1,
            detail: format!("failed to stat path: {err}"),
        })?;
        if metadata.is_dir() {
            collect_worktree_rust_paths(root, &path, out)?;
        } else if path.extension().and_then(|ext| ext.to_str()) == Some("rs") {
            let relative = path
                .strip_prefix(root)
                .map_err(|err| InventoryError::Parse {
                    path: path.display().to_string(),
                    line: 1,
                    detail: format!("failed to strip root prefix: {err}"),
                })?;
            let normalized = relative
                .components()
                .map(|comp| comp.as_os_str().to_str())
                .collect::<Option<Vec<_>>>()
                .ok_or_else(|| InventoryError::Parse {
                    path: path.display().to_string(),
                    line: 1,
                    detail: "non-utf8 rust path".to_owned(),
                })?
                .join("/");
            out.push(normalized);
        }
    }
    Ok(())
}

fn inventory_candidate_sources(
    root: &Path,
    sources: &[CrateSource],
) -> Result<Vec<TestUnit>, InventoryError> {
    let mut known_paths = BTreeSet::new();
    let mut files = BTreeMap::new();
    for source in sources {
        known_paths.insert(source.relative_path.as_str());
        if let CandidateSource::Text(text) = &source.candidate {
            files.insert(source.relative_path.clone(), Cow::Borrowed(text.as_str()));
        }
    }
    let crates_dir = root.join("crates");
    if crates_dir.is_dir() {
        let mut worktree_paths = Vec::new();
        collect_worktree_rust_paths(root, &crates_dir, &mut worktree_paths)?;
        for relative_path in worktree_paths {
            if known_paths.contains(relative_path.as_str()) {
                continue;
            }
            let bytes =
                std::fs::read(root.join(&relative_path)).map_err(|err| InventoryError::Parse {
                    path: relative_path.clone(),
                    line: 1,
                    detail: format!("failed to read candidate rust file: {err}"),
                })?;
            let text = decode_utf8(bytes, "candidate rust file").map_err(|detail| {
                InventoryError::Parse {
                    path: relative_path.clone(),
                    line: 1,
                    detail,
                }
            })?;
            files.insert(relative_path, Cow::Owned(text));
        }
    }
    let file_refs: Vec<(&str, &str)> = files
        .iter()
        .map(|(path, text)| (path.as_str(), text.as_ref()))
        .collect();
    inventory_files(&file_refs)
}

fn fn_line(source: &str, name: &str) -> usize {
    let needle = format!("fn {name}");
    source
        .lines()
        .position(|line| line.contains(&needle))
        .unwrap_or_else(|| panic!("source has no {needle}"))
        + 1
}

fn unit<'a>(units: &'a [TestUnit], path: &str, module_path: &str, name: &str) -> &'a TestUnit {
    units
        .iter()
        .find(|item| {
            item.physical_path == path && item.module_path == module_path && item.name == name
        })
        .unwrap_or_else(|| {
            panic!(
                "missing unit {path} [{module_path}] {name}; inventory={}",
                units
                    .iter()
                    .map(|item| format!(
                        "{} [{}] {}",
                        item.physical_path, item.module_path, item.name
                    ))
                    .collect::<Vec<_>>()
                    .join(", ")
            )
        })
}

fn flattened_conditions(item: &TestUnit) -> Vec<Vec<String>> {
    item.sources
        .iter()
        .map(|chain| {
            chain
                .iter()
                .flat_map(|link| link.conditions.iter().cloned())
                .collect()
        })
        .collect()
}

fn test_body_tokens(unit: &TestUnit) -> String {
    let Ok(tokens) = lex(&unit.normalized_tokens) else {
        return unit.normalized_tokens.to_string();
    };
    let start = tokens
        .iter()
        .position(|token| token.text == "fn")
        .unwrap_or(0);
    normalized_token_stream(&tokens, start..tokens.len())
}

fn source_line_for_unit_offset(source: &str, unit: &TestUnit, body_offset: usize) -> usize {
    let body = test_body_tokens(unit);
    let Ok(body_tokens) = lex(&body) else {
        return unit.line;
    };
    let target_index = body_tokens
        .iter()
        .position(|token| token.start >= body_offset)
        .unwrap_or(body_tokens.len().saturating_sub(1));
    let Ok(source_tokens) = lex(source) else {
        return unit.line;
    };
    let start = source_tokens
        .windows(2)
        .enumerate()
        .filter(|(_, pair)| pair[0].text == "fn" && pair[1].text == unit.name)
        .find_map(|(start, _)| {
            let candidate = source_tokens.get(start..start + target_index)?;
            candidate
                .iter()
                .map(|token| token.text)
                .eq(body_tokens[..target_index].iter().map(|token| token.text))
                .then_some(start)
        });
    let Some(start) = start else { return unit.line };
    source_tokens
        .get(start + target_index)
        .map_or(unit.line, |token| line_number(source, token.start))
}

fn candidate_text_for(source: &CrateSource) -> Option<&str> {
    match &source.candidate {
        CandidateSource::Text(text) => Some(text),
        CandidateSource::Missing => None,
    }
}

#[test]
fn m5_chd12_inventory_covers_integration_inline_external_and_property_tests() {
    let integration = "#[test]\nfn integration_case() {\n    assert!(ready);\n}\n";
    let library = "\
fn helper() {}\n\
\n\
#[cfg(test)]\n\
mod tests {\n\
    #[test]\n\
    fn inline_case() {\n\
        assert_eq!(1, 1);\n\
    }\n\
\n\
    #[cfg(test)]\n\
    #[path = \"external.rs\"]\n\
    mod external;\n\
\n\
    #[cfg(all(unix, feature = \"test-support\"))]\n\
    include!(\"included.rs\");\n\
\n\
    #[cfg(all(unix, feature = \"test-support\"))]\n\
    include!(concat!(env!(\"CARGO_MANIFEST_DIR\"), \"/tests/common/manifest_included.rs\"));\n\
}\n\
";
    let external = "\
#[test]\n\
fn external_case() {\n\
    assert!(external);\n\
}\n\
\n\
mod nested {\n\
    #[test]\n\
    fn nested_external() {}\n\
}\n\
";
    let included = "#[test]\nfn included_case() {}\n";
    let manifest_included = "#[test]\nfn manifest_included_case() {}\n";
    let property = "\
proptest! {\n\
    #[test]\n\
    fn property_case(value in 0..3u8) {\n\
        prop_assert!(value < 3);\n\
    }\n\
}\n\
\n\
proptest::proptest! {\n\
    #[test]\n\
    fn qualified_property(number in 1u64..4) {\n\
        prop_assert!(number >= 1);\n\
    }\n\
}\n\
";
    let decoy = "#[test]\nfn decoy_case() {}\n";
    let files = [
        ("crates/demo/tests/integration.rs", integration),
        ("crates/demo/src/lib.rs", library),
        ("crates/demo/src/external.rs", external),
        ("crates/demo/src/included.rs", included),
        (
            "crates/demo/tests/common/manifest_included.rs",
            manifest_included,
        ),
        ("crates/demo/tests/property.rs", property),
        ("crates/demo/src/decoy.rs", decoy),
    ];
    let units = inventory_files(&files).expect("synthetic sources inventory");
    assert_eq!(units.len(), 8, "expected 8 units, got {}", units.len());
    assert!(
        units.iter().all(|item| item.name != "decoy_case"),
        "unreferenced file must not become a crate root"
    );

    let integration_unit = unit(
        &units,
        "crates/demo/tests/integration.rs",
        "",
        "integration_case",
    );
    assert_eq!(
        integration_unit.line,
        fn_line(integration, "integration_case")
    );
    assert_eq!(integration_unit.attributes, vec!["#[test]".to_owned()]);
    assert!(integration_unit.tokens.contains("fnintegration_case()"));
    assert!(integration_unit.tokens.contains("assert!(ready)"));
    assert_eq!(integration_unit.sources.len(), 1);

    let inline_unit = unit(&units, "crates/demo/src/lib.rs", "tests", "inline_case");
    assert_eq!(inline_unit.line, fn_line(library, "inline_case"));
    assert_eq!(inline_unit.attributes, vec!["#[test]".to_owned()]);
    assert!(inline_unit.tokens.contains("fninline_case()"));
    let inline_conditions = flattened_conditions(inline_unit);
    assert!(
        inline_conditions
            .iter()
            .any(|conditions| conditions.iter().any(|item| item == "#[cfg(test)]")),
        "{inline_conditions:?}"
    );

    let external_unit = unit(&units, "crates/demo/src/external.rs", "", "external_case");
    assert_eq!(external_unit.line, fn_line(external, "external_case"));
    assert_eq!(
        external_unit.sources.len(),
        1,
        "{:?}",
        external_unit.sources
    );
    assert!(
        external_unit.sources.iter().all(|chain| {
            chain
                .iter()
                .any(|link| link.path == "crates/demo/src/lib.rs")
        }),
        "external unit must keep the importer: {:?}",
        external_unit.sources
    );
    let external_conditions = flattened_conditions(external_unit);
    assert_eq!(
        external_conditions
            .iter()
            .flat_map(|conditions| conditions.iter())
            .filter(|item| item.as_str() == "#[cfg(test)]")
            .count(),
        2,
        "{external_conditions:?}"
    );

    let nested_unit = unit(
        &units,
        "crates/demo/src/external.rs",
        "nested",
        "nested_external",
    );
    assert_eq!(nested_unit.line, fn_line(external, "nested_external"));
    assert_ne!(
        (
            external_unit.module_path.as_str(),
            external_unit.name.as_str()
        ),
        (nested_unit.module_path.as_str(), nested_unit.name.as_str())
    );

    let included_unit = unit(&units, "crates/demo/src/included.rs", "", "included_case");
    assert_eq!(included_unit.line, fn_line(included, "included_case"));
    let included_conditions = flattened_conditions(included_unit);
    assert!(
        included_conditions.iter().any(|conditions| {
            conditions.iter().any(|item| item == "#[cfg(test)]")
                && conditions
                    .iter()
                    .any(|item| item == "#[cfg(all(unix,feature=\"test-support\"))]")
        }),
        "{included_conditions:?}"
    );
    assert!(
        included_unit.sources.iter().any(|chain| {
            chain.iter().any(|link| {
                link.kind == "include"
                    && link.path == "crates/demo/src/lib.rs"
                    && link.name == "crates/demo/src/included.rs"
            })
        }),
        "{:?}",
        included_unit.sources
    );

    let manifest_included_unit = unit(
        &units,
        "crates/demo/tests/common/manifest_included.rs",
        "",
        "manifest_included_case",
    );
    assert_eq!(
        manifest_included_unit.line,
        fn_line(manifest_included, "manifest_included_case")
    );
    assert!(
        manifest_included_unit.sources.iter().any(|chain| {
            chain.iter().any(|link| {
                link.kind == "include"
                    && link.path == "crates/demo/src/lib.rs"
                    && link.name == "crates/demo/tests/common/manifest_included.rs"
            })
        }),
        "{:?}",
        manifest_included_unit.sources
    );

    let property_unit = unit(&units, "crates/demo/tests/property.rs", "", "property_case");
    assert_eq!(property_unit.line, fn_line(property, "property_case"));
    assert_eq!(property_unit.attributes, vec!["#[test]".to_owned()]);
    assert!(property_unit
        .tokens
        .contains("fnproperty_case(valuein0..3u8)"));
    assert!(property_unit.tokens.contains("prop_assert!(value<3)"));

    let qualified_unit = unit(
        &units,
        "crates/demo/tests/property.rs",
        "",
        "qualified_property",
    );
    assert_eq!(qualified_unit.line, fn_line(property, "qualified_property"));
    assert!(qualified_unit
        .tokens
        .contains("fnqualified_property(numberin1u64..4)"));

    let formal = load_f_chd12_sources().expect("formal baseline");
    let formal_units = inventory_baseline_sources(&formal).expect("formal baseline inventory");
    assert!(
        !formal_units.is_empty(),
        "formal inventory must not be empty"
    );
    assert_eq!(formal_units.len(), 2660);
    eprintln!("m5_chd12 formal baseline units: {}", formal_units.len());

    let root = manifest_repository_root();
    let candidate_units =
        inventory_candidate_sources(&root, &formal).expect("formal candidate inventory");
    assert!(
        candidate_units.len() > formal_units.len(),
        "candidate inventory must cover M5 units as well: baseline={} candidate={}",
        formal_units.len(),
        candidate_units.len()
    );
    eprintln!("m5_chd12 formal candidate units: {}", candidate_units.len());
    assert!(
        formal_units.iter().all(|item| item.name
            != "m5_chd12_inventory_covers_integration_inline_external_and_property_tests"),
        "M5 units must not be added to the M1..M4 baseline inventory"
    );
    let formal_diff = diff_inventories(&formal_units, &candidate_units);
    let candidate_declarations = formal
        .iter()
        .filter_map(candidate_text_for)
        .collect::<Vec<_>>()
        .join("\n");
    let mut baseline_structs = Vec::new();
    let mut candidate_structs = Vec::new();
    for source in &formal {
        baseline_structs.extend(struct_declarations(
            &source.baseline_text,
            &source.relative_path,
        ));
        if let Some(candidate) = candidate_text_for(source) {
            candidate_structs.extend(struct_declarations(candidate, &source.relative_path));
        }
    }
    let default_types = default_types(&candidate_declarations, &candidate_structs);
    let mut body_differences = Vec::new();
    let mut field_proofs = BTreeSet::new();
    for baseline_unit in &formal_units {
        let Some(candidate_unit) = candidate_units.iter().find(|item| {
            item.physical_path == baseline_unit.physical_path
                && item.module_path == baseline_unit.module_path
                && item.name == baseline_unit.name
        }) else {
            // Missing and renamed units are already retained in formal_diff and checked below.
            continue;
        };
        let baseline_body = test_body_tokens(baseline_unit);
        let candidate_body = test_body_tokens(candidate_unit);
        let violations = verified_additive_field_violations_with_declarations(
            &baseline_structs,
            &candidate_structs,
            &default_types,
            &baseline_body,
            &candidate_body,
            &mut field_proofs,
        );
        if !violations.is_empty() {
            let candidate_source = formal
                .iter()
                .find(|source| source.relative_path == candidate_unit.physical_path)
                .and_then(candidate_text_for)
                .unwrap_or_default();
            for offset in violations {
                let candidate_line =
                    source_line_for_unit_offset(candidate_source, candidate_unit, offset);
                let before_tokens = lex(&baseline_body).unwrap_or_default();
                let after_tokens = lex(&candidate_body).unwrap_or_default();
                let before_normalized =
                    normalized_token_stream(&before_tokens, 0..before_tokens.len());
                let after_normalized =
                    normalized_token_stream(&after_tokens, 0..after_tokens.len());
                body_differences.push(format!("{} [{}] {}: baseline line {}, candidate line {}, normalized token offset {}: baseline_tokens=[{}], candidate_tokens=[{}]", baseline_unit.physical_path, baseline_unit.module_path, baseline_unit.name, baseline_unit.line, candidate_line, offset, before_normalized, after_normalized));
            }
        }
    }
    eprintln!(
        "F-CHD12 normalized test-body differences: {}",
        body_differences.len()
    );
    for difference in &body_differences {
        eprintln!("F-CHD12-DIFF {difference}");
    }
    eprintln!(
        "F-CHD12 proven additive public defaults: {}",
        field_proofs.len()
    );
    for proof in &field_proofs {
        eprintln!("F-CHD12-FIELD {proof}");
    }
    let attr_changed_names: Vec<(&str, &str)> = formal_diff
        .attribute_changes
        .iter()
        .map(|item| (item.physical_path.as_str(), item.name.as_str()))
        .collect();
    assert_eq!(
        attr_changed_names,
        vec![
            (
                "crates/thala-daemon/src/objects_import.rs",
                "s11_6_import_fifo_bounded_by_timeout_and_rejected"
            ),
            (
                "crates/thala-daemon/src/wrapper.rs",
                "s11_6_job_env_is_whitelist_only"
            ),
            (
                "crates/thala-daemon/tests/wp14.rs",
                "wp14_container_driver_rejects_false_green_and_upgrade_contract_breaks"
            ),
            (
                "crates/thala-daemon/tests/wp14c_r12.rs",
                "c5_container_image_default_config_codex_argv_is_danger_full_access"
            ),
        ]
    );
    let condition_changed_names: Vec<(&str, &str)> = formal_diff
        .condition_changes
        .iter()
        .map(|item| (item.physical_path.as_str(), item.name.as_str()))
        .collect();
    assert_eq!(
        condition_changed_names,
        vec![
            (
                "crates/thala-daemon/src/installer/rooted.rs",
                "c9_adapter_refuses_in_directory_symlink_and_hardlink"
            ),
            (
                "crates/thala-daemon/src/installer/target.rs",
                "c9_ctl_target_done_reject_and_invalid_authority"
            ),
            (
                "crates/thala-daemon/src/installer/target.rs",
                "c9_ctl_target_smoke_query_timeout_terminates_subprocess"
            ),
            (
                "crates/thala-daemon/tests/capacity.rs",
                "c6_eight_claims_parallel_tick_budget"
            ),
            (
                "crates/thala-daemon/tests/common/launch_recovery.rs",
                "s11_7_launch_crash_subprocess_helper"
            ),
            (
                "crates/thala-daemon/tests/common/mod.rs",
                "ci_gate_runner_child_runs"
            ),
            (
                "crates/thala-daemon/tests/common/mod.rs",
                "ci_wrapper_child_runs_wrapper"
            ),
        ]
    );
    let missing_names: Vec<(&str, &str)> = formal_diff
        .missing
        .iter()
        .map(|item| (item.physical_path.as_str(), item.name.as_str()))
        .collect();
    assert_eq!(
        missing_names,
        vec![
            (
                "crates/thala-store/tests/migration.rs",
                "empty_database_migrates_to_user_version_5"
            ),
            (
                "crates/thala-store/tests/migration.rs",
                "shipped_migration_list_is_exactly_0001_0002_0003_0004_0005"
            ),
        ]
    );
    let rename_names: Vec<(&str, &str)> = formal_diff
        .rename_candidates
        .iter()
        .map(|item| (item.physical_path.as_str(), item.name.as_str()))
        .collect();
    assert_eq!(
        rename_names,
        vec![
            (
                "crates/thala-store/tests/migration.rs",
                "empty_database_migrates_to_latest_user_version"
            ),
            (
                "crates/thala-store/tests/migration.rs",
                "shipped_migration_list_is_exactly_0001_to_0009"
            ),
        ]
    );

    let external_ids = unit(
        &formal_units,
        "crates/thala-domain/src/m2_domain_type_tests/ids.rs",
        "",
        "m2_build_id_uses_candidate_and_integration_tree_contracts",
    );
    let ids_source = formal
        .iter()
        .find(|source| source.relative_path == external_ids.physical_path)
        .expect("ids external file");
    assert_eq!(
        external_ids.line,
        fn_line(
            &ids_source.baseline_text,
            "m2_build_id_uses_candidate_and_integration_tree_contracts"
        )
    );
    assert!(
        flattened_conditions(external_ids)
            .iter()
            .any(|conditions| conditions.iter().any(|item| item == "#[cfg(test)]")),
        "{:?}",
        external_ids.sources
    );
    assert!(
        external_ids.sources.iter().any(|chain| {
            chain.iter().any(|link| {
                link.path == "crates/thala-domain/src/ids.rs" && link.name == "m2_ids_wp1_tests"
            })
        }),
        "{:?}",
        external_ids.sources
    );

    let invalidation_prop = unit(
        &formal_units,
        "crates/thala-domain/tests/invalidation_matrix.rs",
        "",
        "s12_6_ledger_no_overspend_no_double_settle",
    );
    let invalidation_source = formal
        .iter()
        .find(|source| source.relative_path == invalidation_prop.physical_path)
        .expect("invalidation_matrix file");
    assert_eq!(
        invalidation_prop.line,
        fn_line(
            &invalidation_source.baseline_text,
            "s12_6_ledger_no_overspend_no_double_settle"
        )
    );
    assert!(invalidation_prop
        .tokens
        .contains("fns12_6_ledger_no_overspend_no_double_settle("));

    let github_isolated = unit(
        &formal_units,
        "crates/thala-daemon/src/github.rs",
        "tests",
        "c8_d3_restore_drains_forge_and_retries_inflight_response",
    );
    let github_source = formal
        .iter()
        .find(|source| source.relative_path == github_isolated.physical_path)
        .expect("github.rs file");
    assert_eq!(
        github_isolated.line,
        fn_line(
            &github_source.baseline_text,
            "c8_d3_restore_drains_forge_and_retries_inflight_response"
        )
    );
    assert_eq!(
        github_isolated.attributes,
        vec![
            "#[test]".to_owned(),
            "#[cfg(all(unix,feature=\"test-support\"))]".to_owned(),
        ]
    );
    assert!(
        flattened_conditions(github_isolated)
            .iter()
            .any(|conditions| conditions.iter().any(|item| item == "#[cfg(test)]")),
        "{:?}",
        github_isolated.sources
    );
    let property_formal = formal_units.iter().find(|item| {
        item.physical_path == "crates/thala-domain/src/next_step.rs"
            && item.name == "f_pi6_fallback_trace_selected_matches_next_step_derivation"
    });
    let property_formal = property_formal.expect("baseline proptest unit");
    assert!(property_formal
        .tokens
        .contains("fnf_pi6_fallback_trace_selected_matches_next_step_derivation("));
    let git_env = formal_units
        .iter()
        .find(|item| {
            item.physical_path == "crates/thala-git/src/git_env.rs"
                && item.module_path == "tests"
                && item.name == "isolated_git_command_removes_every_inherited_git_routing_variable"
        })
        .expect("git_env unit");
    assert!(
        git_env.sources.len() >= 2,
        "import sites were overwritten: {:?}",
        git_env.sources
    );
    let importers: std::collections::BTreeSet<&str> = git_env
        .sources
        .iter()
        .filter_map(|chain| {
            chain.iter().rev().find_map(|link| {
                (link.kind == "mod" && link.name == "git_env").then_some(link.path.as_str())
            })
        })
        .collect();
    assert!(
        importers.contains("crates/thala-git/src/cli.rs"),
        "{importers:?}"
    );
    assert!(
        importers.contains("crates/thala-git/tests/identity.rs"),
        "{importers:?}"
    );
}

#[test]
fn m5_chd12_inventory_preserves_collection_conditions_and_fails_closed() {
    let split = "\
mod left {\n\
    #[test]\n\
    fn shared() {}\n\
}\n\
mod right {\n\
    #[test]\n\
    fn shared() {}\n\
}\n\
";
    let split_units = inventory_files(&[("crates/demo/src/lib.rs", split)]).expect("split modules");
    assert_eq!(split_units.len(), 2, "{split_units:?}");
    assert!(split_units
        .iter()
        .any(|item| item.module_path == "left" && item.name == "shared"));
    assert!(split_units
        .iter()
        .any(|item| item.module_path == "right" && item.name == "shared"));

    let open = "\
#[cfg(test)]\n\
mod tests {\n\
    #[test]\n\
    fn kept() {}\n\
}\n\
";
    let shifted_open = "\
fn added_before_tests() {}\n\
\n\
#[cfg(test)]\n\
mod tests {\n\
    #[test]\n\
    fn kept() {}\n\
}\n\
";
    let narrowed = "\
#[cfg(test)]\n\
#[cfg(unix)]\n\
mod tests {\n\
    #[test]\n\
    fn kept() {}\n\
}\n\
";
    let open_units = inventory_files(&[("crates/demo/src/lib.rs", open)]).expect("open cfg");
    let shifted_units =
        inventory_files(&[("crates/demo/src/lib.rs", shifted_open)]).expect("shifted cfg");
    let shifted_diff = diff_inventories(&open_units, &shifted_units);
    assert!(
        shifted_diff.condition_changes.is_empty(),
        "line shift without cfg change must not report condition_changes: {shifted_diff:?}"
    );
    let narrowed_units =
        inventory_files(&[("crates/demo/src/lib.rs", narrowed)]).expect("narrowed cfg");
    let diff = diff_inventories(&open_units, &narrowed_units);
    assert!(diff.missing.is_empty(), "{diff:?}");
    assert!(diff.rename_candidates.is_empty(), "{diff:?}");
    assert_eq!(diff.condition_changes.len(), 1, "{diff:?}");
    assert_eq!(diff.condition_changes[0].name, "kept");
    assert!(!flattened_conditions(&open_units[0])
        .iter()
        .flatten()
        .any(|item| item == "#[cfg(unix)]"));
    assert!(flattened_conditions(&narrowed_units[0])
        .iter()
        .flatten()
        .any(|item| item == "#[cfg(unix)]"));

    let plain = "#[test]\nfn kept() {}\n";
    let body_only = "#[test]\nfn kept() { let facts = Facts { child_spawns: Vec::new() }; }\n";
    let ignored = "#[test]\n#[ignore]\nfn kept() {}\n";
    let plain_units = inventory_files(&[("crates/demo/tests/plain.rs", plain)]).expect("plain");
    let body_only_units =
        inventory_files(&[("crates/demo/tests/plain.rs", body_only)]).expect("body_only");
    let body_only_diff = diff_inventories(&plain_units, &body_only_units);
    assert!(
        body_only_diff.attribute_changes.is_empty(),
        "body-only edit without attribute change must not report attribute_changes: {body_only_diff:?}"
    );
    let ignored_units =
        inventory_files(&[("crates/demo/tests/plain.rs", ignored)]).expect("ignored");
    assert_eq!(
        ignored_units[0].attributes,
        vec!["#[test]".to_owned(), "#[ignore]".to_owned()]
    );
    let ignore_diff = diff_inventories(&plain_units, &ignored_units);
    assert!(ignore_diff.missing.is_empty(), "{ignore_diff:?}");
    assert_eq!(ignore_diff.attribute_changes.len(), 1, "{ignore_diff:?}");
    assert!(ignore_diff.condition_changes.is_empty(), "{ignore_diff:?}");

    let before = "#[test]\nfn old_name() {\n    assert_eq!(1, 1);\n}\n";
    let renamed = "#[test]\nfn new_name() {\n    assert_eq!(1, 1);\n}\n";
    let before_units = inventory_files(&[("crates/demo/tests/names.rs", before)]).expect("before");
    let renamed_units =
        inventory_files(&[("crates/demo/tests/names.rs", renamed)]).expect("renamed");
    let rename_diff = diff_inventories(&before_units, &renamed_units);
    assert_eq!(rename_diff.missing.len(), 1, "{rename_diff:?}");
    assert_eq!(rename_diff.missing[0].name, "old_name");
    assert_eq!(rename_diff.rename_candidates.len(), 1, "{rename_diff:?}");
    assert_eq!(rename_diff.rename_candidates[0].name, "new_name");
    assert!(rename_diff.attribute_changes.is_empty(), "{rename_diff:?}");
    assert_ne!(rename_diff.missing[0], rename_diff.rename_candidates[0]);

    let pair = "#[test]\nfn stays() {}\n#[test]\nfn goes() {}\n";
    let one = "#[test]\nfn stays() {}\n";
    let pair_units = inventory_files(&[("crates/demo/tests/pair.rs", pair)]).expect("pair");
    let one_units = inventory_files(&[("crates/demo/tests/pair.rs", one)]).expect("one");
    let delete_diff = diff_inventories(&pair_units, &one_units);
    assert_eq!(
        delete_diff
            .missing
            .iter()
            .map(|item| item.name.as_str())
            .collect::<Vec<_>>(),
        vec!["goes"]
    );
    assert!(delete_diff.rename_candidates.is_empty(), "{delete_diff:?}");

    let legacy = "#[test]\nfn legacy() {}\n";
    let with_m5 = "#[test]\nfn legacy() {}\n#[test]\nfn m5_added() {}\n";
    let legacy_units = inventory_files(&[("crates/demo/tests/legacy.rs", legacy)]).expect("legacy");
    assert!(legacy_units.iter().all(|item| item.name != "m5_added"));
    let with_m5_units = inventory_files(&[("crates/demo/tests/legacy.rs", with_m5)]).expect("m5");
    let added = diff_inventories(&legacy_units, &with_m5_units);
    assert!(added.missing.is_empty(), "{added:?}");
    assert!(
        added.rename_candidates.is_empty(),
        "M5 added test without any missing baseline unit must not be reported as rename_candidates: {added:?}"
    );
    assert!(legacy_units.iter().all(|item| item.name != "m5_added"));

    let shared = "#[test]\nfn shared_case() {}\n";
    let importer = "\
#[cfg(unix)]\n\
#[path = \"shared.rs\"]\n\
mod left;\n\
\n\
#[cfg(windows)]\n\
#[path = \"shared.rs\"]\n\
mod right;\n\
";
    let shared_units = inventory_files(&[
        ("crates/demo/src/lib.rs", importer),
        ("crates/demo/src/shared.rs", shared),
    ])
    .expect("two importers");
    assert_eq!(shared_units.len(), 1, "{shared_units:?}");
    assert_eq!(
        shared_units[0].sources.len(),
        2,
        "{:?}",
        shared_units[0].sources
    );
    let importer_names: std::collections::BTreeSet<&str> = shared_units[0]
        .sources
        .iter()
        .filter_map(|chain| {
            chain
                .iter()
                .find(|link| link.kind == "mod")
                .map(|link| link.name.as_str())
        })
        .collect();
    assert_eq!(
        importer_names,
        std::collections::BTreeSet::from(["left", "right"])
    );
    let cfg_text = flattened_conditions(&shared_units[0]);
    assert!(cfg_text
        .iter()
        .any(|conditions| conditions.iter().any(|item| item == "#[cfg(unix)]")));
    assert!(cfg_text
        .iter()
        .any(|conditions| conditions.iter().any(|item| item == "#[cfg(windows)]")));

    let unparsed = "fn helper() {}\ninclude!(not_a_literal());\n";
    let err = inventory_files(&[("crates/demo/src/lib.rs", unparsed)])
        .expect_err("unrecognized include must fail");
    let message = err.to_string();
    assert!(message.contains("crates/demo/src/lib.rs"), "{message}");
    assert!(message.contains(":2:"), "{message}");

    let broken_path = "#[path = name]\nmod foo;\n#[test]\nfn kept() {}\n";
    let err = inventory_files(&[("crates/demo/src/lib.rs", broken_path)])
        .expect_err("non-literal path must fail");
    let message = err.to_string();
    assert!(message.contains("crates/demo/src/lib.rs"), "{message}");
    assert!(message.contains(":1:"), "{message}");

    let unmatched = "mod tests {\n#[test]\nfn kept() {}\n";
    let err = inventory_files(&[("crates/demo/src/lib.rs", unmatched)])
        .expect_err("unmatched delimiter must fail");
    assert!(
        err.to_string().contains("crates/demo/src/lib.rs"),
        "{}",
        err
    );

    let empty = inventory_files(&[("crates/demo/src/lib.rs", "fn helper() {}\n")])
        .expect_err("zero units must fail");
    assert!(matches!(empty, InventoryError::Empty), "{empty}");
    let absent = inventory_files(&[]).expect_err("empty file set must fail");
    assert!(matches!(absent, InventoryError::Empty), "{absent}");

    let paren_proptest =
        "proptest! (\n    #[test]\n    fn hidden_prop(x in 0..2u8) {}\n);\n#[test]\nfn kept() {}\n";
    let err = inventory_files(&[("crates/demo/tests/prop.rs", paren_proptest)])
        .expect_err("non-brace proptest must fail closed");
    assert!(
        err.to_string().contains("crates/demo/tests/prop.rs:1:"),
        "{err}"
    );

    let non_fn_test = "#[test]\nconst NOT_A_FN: u8 = 1;\n#[test]\nfn kept() {}\n";
    let err = inventory_files(&[("crates/demo/tests/non_fn.rs", non_fn_test)])
        .expect_err("test attribute on non-function must fail closed");
    assert!(
        err.to_string().contains("crates/demo/tests/non_fn.rs"),
        "{err}"
    );
}

// CC9-4e: use the source, inventory and mechanical-default proofs from CC9-4a..d.
// The manifest is never consulted to decide which live units differ.
#[derive(Clone, Debug)]
struct AllowanceScanResult {
    baseline_units: Vec<TestUnit>,
    candidate_units: Vec<TestUnit>,
    exact_matches: usize,
    matched_units: usize,
    deviations: Vec<AllowanceDelta>,
    collections: BTreeMap<(String, String), String>,
    mechanical_field_proofs: usize,
}

fn scan_worktree_sources(
    root: &Path,
    baseline_revision: &str,
    renames: &HashMap<&str, &str>,
) -> Result<AllowanceScanResult, String> {
    let sources = load_crate_sources(root, baseline_revision)
        .map_err(|err| format!("failed to load crate sources: {err}"))?;
    let baseline = inventory_baseline_sources(&sources)
        .map_err(|err| format!("failed to inventory baseline sources: {err}"))?;
    if baseline.is_empty() {
        return Err("zero baseline units".to_owned());
    }
    let candidate = inventory_candidate_sources(root, &sources)
        .map_err(|err| format!("failed to inventory candidate sources: {err}"))?;
    let inventory = diff_inventories(&baseline, &candidate);
    let mut baseline_structs = Vec::new();
    let mut candidate_structs = Vec::new();
    let mut declarations = String::new();
    for source in &sources {
        baseline_structs.extend(struct_declarations(
            &source.baseline_text,
            &source.relative_path,
        ));
        if let Some(text) = candidate_text_for(source) {
            candidate_structs.extend(struct_declarations(text, &source.relative_path));
            declarations.push_str(text);
            declarations.push('\n');
        }
    }
    let defaults = default_types(&declarations, &candidate_structs);
    drop(declarations);
    let mut proofs = BTreeSet::new();
    let mut observed = Vec::new();
    let mut matched = BTreeSet::new();
    let mut exact_matches = 0;
    let mut collections = BTreeMap::new();
    let baseline_roots: BTreeSet<&str> = baseline
        .iter()
        .flat_map(|unit| unit.sources.iter())
        .filter_map(|chain| chain.first().map(|link| link.path.as_str()))
        .collect();
    let by_name = grouped_units(&candidate);
    for old in &baseline {
        let lookup = |name| {
            by_name
                .get(&(old.physical_path.as_str(), old.module_path.as_str(), name))
                .map(Vec::as_slice)
                .unwrap_or_default()
        };
        let exact = lookup(old.name.as_str());
        if exact.len() > 1 {
            return Err(format!(
                "ambiguous baseline unit {}:{}",
                old.physical_path, old.line
            ));
        }
        let new = if let Some(new) = exact.first() {
            exact_matches += 1;
            *new
        } else if let Some(&target_name) = renames.get(old.name.as_str()) {
            let renamed = lookup(target_name);
            if renamed.len() != 1 {
                return Err(format!(
                    "schema rename for {} must have exactly one live target",
                    old.name
                ));
            }
            renamed[0]
        } else {
            return Err(format!(
                "unmatched baseline unit {} [{}] {}:{}",
                old.physical_path, old.module_path, old.name, old.line
            ));
        };
        if !matched.insert((&new.physical_path, &new.module_path, &new.name)) {
            return Err(format!(
                "duplicate live unit match: {} {}",
                new.physical_path, new.name
            ));
        }
        let mut kinds = BTreeSet::new();
        if new.name != old.name {
            kinds.insert("rename".to_owned());
        }
        let violations = verified_additive_field_violations_with_declarations(
            &baseline_structs,
            &candidate_structs,
            &defaults,
            &test_body_tokens(old),
            &test_body_tokens(new),
            &mut proofs,
        );
        let collection_changed = inventory.condition_changes.iter().any(|unit| {
            unit.physical_path == new.physical_path
                && unit.module_path == new.module_path
                && unit.name == new.name
        });
        if !violations.is_empty() || old.attributes != new.attributes || collection_changed {
            kinds.insert("expectation".to_owned());
        }
        if !kinds.is_empty() {
            let delta = allowance_delta(
                &old.physical_path,
                &old.module_path,
                &old.name,
                &new.physical_path,
                &new.name,
                &kinds.iter().map(String::as_str).collect::<Vec<_>>(),
                &complete_unit_tokens(old),
                &complete_unit_tokens(new),
                old.line,
                new.line,
            );
            let collection = format!(
                "collection={}",
                serde_json::json!([
                    collection_signature(&old.sources, None),
                    collection_signature(&new.sources, Some(&baseline_roots))
                ])
            );
            collections.insert(
                (
                    delta.path.clone(),
                    qualified_unit(&delta.module_path, &delta.unit),
                ),
                collection.clone(),
            );
            eprintln!(
                "F-CHD12-LIVE {}",
                serde_json::json!({
                    "path": delta.path, "unit": qualified_unit(&delta.module_path, &delta.unit),
                    "candidate_path": delta.candidate_path,
                    "candidate_unit": qualified_unit(&delta.module_path, &delta.candidate_unit),
                    "kinds": delta.kinds, "before_tokens": delta.before_tokens, "after_tokens": delta.after_tokens,
                    "baseline_line": delta.baseline_line, "candidate_line": delta.candidate_line,
                    "collection_changed": collection_changed, "collection": collection
                })
            );
            observed.push(delta);
        }
    }
    eprintln!(
        "F-CHD12-SCAN baseline={} candidate={} exact_matches={} missing={} rename_candidates={} matched={} deviations={} mechanical_field_proofs={}",
        baseline.len(),
        candidate.len(),
        exact_matches,
        inventory.missing.len(),
        inventory.rename_candidates.len(),
        matched.len(),
        observed.len(),
        proofs.len()
    );
    for proof in &proofs {
        eprintln!("F-CHD12-MECHANICAL {proof}");
    }
    let matched_count = matched.len();
    let proofs_count = proofs.len();
    Ok(AllowanceScanResult {
        baseline_units: baseline,
        candidate_units: candidate,
        exact_matches,
        matched_units: matched_count,
        deviations: observed,
        collections,
        mechanical_field_proofs: proofs_count,
    })
}

fn verify_worktree_test_expectations(
    root: &Path,
    baseline_revision: &str,
    renames: &HashMap<&str, &str>,
    manifest_json: &str,
) -> Result<AllowanceScanResult, String> {
    let scan = scan_worktree_sources(root, baseline_revision, renames)?;
    compare_allowance_json(
        baseline_revision,
        &scan.deviations,
        &scan.baseline_units,
        manifest_json,
    )?;
    Ok(scan)
}

#[allow(clippy::type_complexity)]
fn live_allowance_deviations() -> (
    Vec<TestUnit>,
    Vec<AllowanceDelta>,
    BTreeMap<(String, String), String>,
) {
    let mut renames = HashMap::new();
    renames.insert(
        "empty_database_migrates_to_user_version_5",
        "empty_database_migrates_to_latest_user_version",
    );
    renames.insert(
        "shipped_migration_list_is_exactly_0001_0002_0003_0004_0005",
        "shipped_migration_list_is_exactly_0001_to_0009",
    );
    let result = scan_worktree_sources(
        &manifest_repository_root(),
        F_CHD12_BASELINE_REVISION,
        &renames,
    )
    .expect("load fixed F-CHD12 baseline and worktree");
    (result.baseline_units, result.deviations, result.collections)
}

#[test]
fn m5_chd12_allowed_manifest_matches_verified_live_deviations() {
    let (baseline, observed, collections) = live_allowance_deviations();
    let path = manifest_repository_root().join("crates/thala-store/tests/m5_chd12_allowed.json");
    let document =
        read_allowance_json(&path).expect("checked-in verified allowance manifest must exist");
    verify_live_allowance_provenance(&document, &collections);
    compare_allowance_json(F_CHD12_BASELINE_REVISION, &observed, &baseline, &document)
        .unwrap_or_else(|error| panic!("live F-CHD12 allowance mismatch: {error}"));
}

#[test]
fn m5_chd12_allowed_manifest_removal_exposes_corresponding_deviation() {
    let (baseline, observed, collections) = live_allowance_deviations();
    let path = manifest_repository_root().join("crates/thala-store/tests/m5_chd12_allowed.json");
    let document =
        read_allowance_json(&path).expect("checked-in verified allowance manifest must exist");
    verify_live_allowance_provenance(&document, &collections);
    compare_allowance_json(F_CHD12_BASELINE_REVISION, &observed, &baseline, &document)
        .expect("unmodified manifest must match the actual source first");
    let mut copy: serde_json::Value = serde_json::from_str(&document).expect("manifest JSON");
    for section in ["entries", "pending_owner_review"] {
        let entries = copy[section].as_array_mut().expect("manifest section");
        assert!(
            !entries.is_empty(),
            "removal must exercise a real {section} entry"
        );
        let removed = entries.remove(0);
        let error = compare_allowance_json(
            F_CHD12_BASELINE_REVISION,
            &observed,
            &baseline,
            &copy.to_string(),
        )
        .expect_err("removing a live allowance must expose that real deviation");
        assert!(error.contains("unlisted deviation"), "{error}");
        assert!(error.contains(removed["path"].as_str().unwrap()), "{error}");
        assert!(
            error.contains(
                removed["candidate_unit"]
                    .as_str()
                    .unwrap()
                    .rsplit("::")
                    .next()
                    .unwrap()
            ),
            "{error}"
        );
        copy[section]
            .as_array_mut()
            .unwrap()
            .insert(0, removed.clone());
        compare_allowance_json(
            F_CHD12_BASELINE_REVISION,
            &observed,
            &baseline,
            &copy.to_string(),
        )
        .expect("restoring only the memory copy must restore exact coverage");
        let remaining: Vec<_> = observed
            .iter()
            .filter(|delta| {
                delta.path != removed["path"].as_str().unwrap()
                    || qualified_unit(&delta.module_path, &delta.unit)
                        != removed["unit"].as_str().unwrap()
            })
            .cloned()
            .collect();
        assert_eq!(remaining.len() + 1, observed.len());
        let error = compare_allowance_json(
            F_CHD12_BASELINE_REVISION,
            &remaining,
            &baseline,
            &copy.to_string(),
        )
        .expect_err("approved and pending entries must both fail when stale");
        assert!(error.contains("stale allowance"), "{error}");
    }
    // Pending is a strict section, not a wildcard or a replacement for provenance.
    let mut malformed = copy.clone();
    malformed["pending_owner_review"] = serde_json::json!({});
    assert!(compare_allowance_json(
        F_CHD12_BASELINE_REVISION,
        &observed,
        &baseline,
        &malformed.to_string()
    )
    .is_err());
    malformed = copy.clone();
    malformed["pending_owner_review"][0]["authorization"]["locator"] =
        serde_json::json!("2026-11-06");
    assert!(compare_allowance_json(
        F_CHD12_BASELINE_REVISION,
        &observed,
        &baseline,
        &malformed.to_string()
    )
    .is_err());
    malformed = copy.clone();
    malformed["pending_owner_review"][0]["after_tokens"] = serde_json::json!("changed expectation");
    assert!(compare_allowance_json(
        F_CHD12_BASELINE_REVISION,
        &observed,
        &baseline,
        &malformed.to_string()
    )
    .is_err());
    assert_eq!(
        read_allowance_json(&path).unwrap(),
        document,
        "checked-in manifest must never be mutated"
    );
}

fn verify_live_allowance_provenance(
    document: &str,
    collections: &BTreeMap<(String, String), String>,
) {
    let value: serde_json::Value = serde_json::from_str(document).expect("allowance JSON");
    let root = manifest_repository_root();
    let mut commits = BTreeSet::new();
    for section in ["entries", "pending_owner_review"] {
        let Some(entries) = value.get(section) else {
            continue;
        };
        for entry in entries
            .as_array()
            .expect("allowance section must be an array")
        {
            let path = entry["path"].as_str().expect("entry path");
            let unit = entry["unit"].as_str().expect("entry unit");
            let locator = entry["authorization"]["locator"]
                .as_str()
                .expect("entry authorization locator");
            assert!(locator.contains("WP"), "missing WP for {path} [{unit}]");
            let entry_commits: Vec<_> = locator
                .split(|character: char| !character.is_ascii_hexdigit())
                .filter(|word| word.len() == 40)
                .collect();
            assert!(
                !entry_commits.is_empty(),
                "missing introducing commit for {path} [{unit}]"
            );
            commits.extend(entry_commits.into_iter().map(str::to_owned));
            let collection = collections
                .get(&(path.to_owned(), unit.to_owned()))
                .unwrap_or_else(|| panic!("stale collection provenance for {path} [{unit}]"));
            assert!(
                locator.contains(collection),
                "changed collection conditions for {path} [{unit}]"
            );
        }
    }
    for commit in commits {
        let output = git_output(&root, &["merge-base", "--is-ancestor", &commit, "HEAD"])
            .expect("verify introducing commit in actual candidate history");
        assert!(
            output.status.success(),
            "introducing commit is not in candidate history: {commit}"
        );
    }
}

#[test]
fn m5_chd12_m1_to_m4_tests_unchanged_after_next_step_changes() {
    let root = manifest_repository_root();
    let path = root.join("crates/thala-store/tests/m5_chd12_allowed.json");
    let document =
        read_allowance_json(&path).expect("checked-in verified allowance manifest must exist");
    let mut renames = HashMap::new();
    renames.insert(
        "empty_database_migrates_to_user_version_5",
        "empty_database_migrates_to_latest_user_version",
    );
    renames.insert(
        "shipped_migration_list_is_exactly_0001_0002_0003_0004_0005",
        "shipped_migration_list_is_exactly_0001_to_0009",
    );
    let scan =
        verify_worktree_test_expectations(&root, F_CHD12_BASELINE_REVISION, &renames, &document)
            .expect("live F-CHD12 scan and allowance verification must succeed");
    verify_live_allowance_provenance(&document, &scan.collections);

    assert!(
        !scan.baseline_units.is_empty(),
        "baseline units must be non-zero"
    );
    assert!(
        scan.candidate_units.len() >= scan.baseline_units.len(),
        "candidate inventory must cover all baseline units plus live additions"
    );
    assert_eq!(
        scan.matched_units,
        scan.baseline_units.len(),
        "every baseline unit must have a match or precise rename"
    );
    assert_eq!(
        scan.exact_matches + renames.len(),
        scan.matched_units,
        "every non-renamed unit must be an exact match"
    );
    eprintln!(
        "F-CHD12: baseline_units={} candidate_units={} exact_matches={} matched_units={} mechanical_field_proofs={} deviations={}",
        scan.baseline_units.len(),
        scan.candidate_units.len(),
        scan.exact_matches,
        scan.matched_units,
        scan.mechanical_field_proofs,
        scan.deviations.len()
    );
}

#[test]
fn m5_chd12_guard_reads_uncommitted_candidate_and_fails_without_baseline() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    init_fixture_repo(root);

    // 1. 基準 commit
    let base_code = "\
#[derive(Default)]
pub struct Facts {
    pub value: u32,
}

#[test]
fn legacy_unit() {
    let facts = Facts { value: 1 };
    assert_eq!(facts.value, 1);
}
";
    write_fixture_file(root, "crates/demo/src/lib.rs", base_code);
    commit_all(root, "baseline commit");
    run_fixture_git(root, &["tag", F_CHD12_BASELINE_REVISION]);

    // 2. 已 commit 的機械補欄位
    let mechanical_code = "\
#[derive(Default)]
pub struct Facts {
    pub value: u32,
    pub child_spawns: Vec<String>,
}

#[test]
fn legacy_unit() {
    let facts = Facts { value: 1, child_spawns: Vec::new() };
    assert_eq!(facts.value, 1);
}
";
    write_fixture_file(root, "crates/demo/src/lib.rs", mechanical_code);
    commit_all(root, "committed mechanical addition");

    let renames = HashMap::new();
    let empty_manifest = format!(r#"{{"baseline": "{F_CHD12_BASELINE_REVISION}", "entries": []}}"#);

    let scan_ok = verify_worktree_test_expectations(
        root,
        F_CHD12_BASELINE_REVISION,
        &renames,
        &empty_manifest,
    )
    .expect("committed mechanical addition must match baseline with no deviations");
    assert_eq!(scan_ok.baseline_units.len(), 1);
    assert_eq!(scan_ok.matched_units, 1);
    assert_eq!(scan_ok.deviations.len(), 0);
    assert!(scan_ok.mechanical_field_proofs > 0);

    // 3. 未 commit 期望竄改必被拒
    let tampered_code = "\
#[derive(Default)]
pub struct Facts {
    pub value: u32,
    pub child_spawns: Vec<String>,
}

#[test]
fn legacy_unit() {
    let facts = Facts { value: 1, child_spawns: Vec::new() };
    assert_eq!(facts.value, 2);
}
";
    write_fixture_file(root, "crates/demo/src/lib.rs", tampered_code);
    let tampered_err = verify_worktree_test_expectations(
        root,
        F_CHD12_BASELINE_REVISION,
        &renames,
        &empty_manifest,
    )
    .expect_err("uncommitted expectation tampering must be refused");
    assert!(
        tampered_err.contains("unlisted deviation"),
        "tampered expectation must trigger unlisted deviation error: {tampered_err}"
    );

    // 4. 恢復期望後通過
    write_fixture_file(root, "crates/demo/src/lib.rs", mechanical_code);
    let restored_scan = verify_worktree_test_expectations(
        root,
        F_CHD12_BASELINE_REVISION,
        &renames,
        &empty_manifest,
    )
    .expect("restoring expectation must pass");
    assert_eq!(restored_scan.deviations.len(), 0);

    // 5. 缺 baseline、空掃描、來源失敗均拒絕
    // 5a. 缺 baseline
    let missing_baseline_repo = tempfile::tempdir().expect("tempdir");
    init_fixture_repo(missing_baseline_repo.path());
    write_fixture_file(
        missing_baseline_repo.path(),
        "crates/demo/src/lib.rs",
        base_code,
    );
    commit_all(missing_baseline_repo.path(), "init without tag");
    let missing_base_err = verify_worktree_test_expectations(
        missing_baseline_repo.path(),
        F_CHD12_BASELINE_REVISION,
        &renames,
        &empty_manifest,
    )
    .expect_err("missing baseline must be refused");
    assert!(
        missing_base_err.contains("Missing baseline")
            || missing_base_err.contains("missing baseline")
            || missing_base_err.contains("not found")
            || missing_base_err.contains("failed to load crate sources"),
        "{missing_base_err}"
    );

    // 5b. 空掃描
    let empty_repo = tempfile::tempdir().expect("tempdir");
    init_fixture_repo(empty_repo.path());
    write_fixture_file(
        empty_repo.path(),
        "crates/demo/src/lib.rs",
        "pub fn helper() {}\n",
    );
    commit_all(empty_repo.path(), "no tests");
    run_fixture_git(empty_repo.path(), &["tag", F_CHD12_BASELINE_REVISION]);
    let empty_scan_err = verify_worktree_test_expectations(
        empty_repo.path(),
        F_CHD12_BASELINE_REVISION,
        &renames,
        &empty_manifest,
    )
    .expect_err("empty test scan must be refused");
    assert!(
        empty_scan_err.contains("zero baseline units")
            || empty_scan_err.contains("no test units")
            || empty_scan_err.contains("empty")
            || empty_scan_err.contains("Empty"),
        "{empty_scan_err}"
    );

    // 5c. 來源失敗
    let bad_source_repo = tempfile::tempdir().expect("tempdir");
    init_fixture_repo(bad_source_repo.path());
    let bad_path = bad_source_repo.path().join("crates/demo/src/lib.rs");
    std::fs::create_dir_all(bad_path.parent().unwrap()).unwrap();
    std::fs::write(&bad_path, [0xFF, 0xFE, b'f', b'n']).unwrap();
    commit_all(bad_source_repo.path(), "bad utf8");
    run_fixture_git(bad_source_repo.path(), &["tag", F_CHD12_BASELINE_REVISION]);
    let bad_source_err = verify_worktree_test_expectations(
        bad_source_repo.path(),
        F_CHD12_BASELINE_REVISION,
        &renames,
        &empty_manifest,
    )
    .expect_err("source failure must be refused");
    assert!(
        bad_source_err.contains("failed to load crate sources") || bad_source_err.contains("utf-8"),
        "{bad_source_err}"
    );

    // 6. fixture 再走清單外新偏差必拒、刪除清單條目使對應偏差必拒與過時條目必拒
    let deviation_code = "\
#[derive(Default)]
pub struct Facts {
    pub value: u32,
    pub child_spawns: Vec<String>,
}

#[test]
fn legacy_unit() {
    let facts = Facts { value: 1, child_spawns: Vec::new() };
    assert_eq!(facts.value, 99);
}
";
    write_fixture_file(root, "crates/demo/src/lib.rs", deviation_code);

    let unlisted_err = verify_worktree_test_expectations(
        root,
        F_CHD12_BASELINE_REVISION,
        &renames,
        &empty_manifest,
    )
    .expect_err("unlisted deviation must be refused");
    assert!(
        unlisted_err.contains("unlisted deviation"),
        "{unlisted_err}"
    );

    let scan_dev = scan_worktree_sources(root, F_CHD12_BASELINE_REVISION, &renames).unwrap();
    assert_eq!(scan_dev.deviations.len(), 1);
    let delta = &scan_dev.deviations[0];
    let authorized_manifest = format!(
        r#"{{
  "baseline": "{F_CHD12_BASELINE_REVISION}",
  "entries": [
    {{
      "path": "{}",
      "unit": "{}",
      "candidate_path": "{}",
      "candidate_unit": "{}",
      "kinds": ["expectation"],
      "authorization": {{
        "source": "ruling",
        "locator": "authorized_by=WP16-test-ruling 2026-11-06"
      }},
      "before_tokens": "{}",
      "after_tokens": "{}"
    }}
  ]
}}"#,
        delta.path,
        qualified_unit(&delta.module_path, &delta.unit),
        delta.candidate_path,
        qualified_unit(&delta.module_path, &delta.candidate_unit),
        delta
            .before_tokens
            .replace('\\', "\\\\")
            .replace('"', "\\\""),
        delta
            .after_tokens
            .replace('\\', "\\\\")
            .replace('"', "\\\"")
    );

    let dev_scan = verify_worktree_test_expectations(
        root,
        F_CHD12_BASELINE_REVISION,
        &renames,
        &authorized_manifest,
    )
    .expect("authorized deviation must pass");
    assert_eq!(dev_scan.deviations.len(), 1);

    let deleted_entry_err = verify_worktree_test_expectations(
        root,
        F_CHD12_BASELINE_REVISION,
        &renames,
        &empty_manifest,
    )
    .expect_err("removing manifest entry must refuse deviation");
    assert!(
        deleted_entry_err.contains("unlisted deviation"),
        "{deleted_entry_err}"
    );

    write_fixture_file(root, "crates/demo/src/lib.rs", mechanical_code);
    let stale_err = verify_worktree_test_expectations(
        root,
        F_CHD12_BASELINE_REVISION,
        &renames,
        &authorized_manifest,
    )
    .expect_err("stale manifest entry when code has no deviation must be refused");
    assert!(
        stale_err.contains("stale allowance"),
        "expected stale allowance error, got: {stale_err}"
    );
}

#[test]
fn m5_chd12_r41_layout_owner_helper_has_only_authorized_identity_delta() {
    let root = manifest_repository_root();
    let doc: serde_json::Value =
        serde_json::from_str(include_str!("m5_chd12_r41_layout_owner.json")).unwrap();
    assert_eq!(doc["baseline"], F_CHD12_BASELINE_REVISION);
    assert!(doc["authorization"]
        .as_str()
        .unwrap()
        .contains("owner R41 2026-11-15"));
    let path = "crates/thala-daemon/src/layout.rs";
    assert_eq!(doc["path"], path);
    let old = git_output(
        &root,
        &["show", &format!("{F_CHD12_BASELINE_REVISION}:{path}")],
    )
    .unwrap();
    assert!(old.status.success());
    let old = String::from_utf8(old.stdout).unwrap();
    let new = std::fs::read_to_string(root.join(path)).unwrap();
    fn helper(source: &str) -> &str {
        let start = source.find("    fn owner()").unwrap();
        let end = start + source[start..].find("\n    }").unwrap() + 6;
        &source[start..end]
    }
    for (actual, expected) in [
        (helper(&old), doc["before"].as_str().unwrap()),
        (helper(&new), doc["after"].as_str().unwrap()),
    ] {
        assert_eq!(
            canonical_unit_tokens(actual),
            canonical_unit_tokens(expected)
        );
    }
    assert_eq!(
        canonical_unit_tokens(helper(&new)),
        canonical_unit_tokens(
            "fn owner() -> (u32,u32) { crate::platform::unix::current_uid_gid() }"
        )
    );
}

#[test]
fn m5_chd12_inventory_reports_first_invalid_source_before_following_imports() {
    let root = "crates/demo/src/lib.rs";
    let unused = "crates/demo/src/unused.rs";
    let error = inventory_files(&[
        (root, "mod missing;"),
        (unused, "// 測試\r\nfn item() {\n]"),
        (root, ""),
    ])
    .unwrap_err();
    assert_eq!(
        error.to_string(),
        format!("{unused}:3: unmatched delimiter ']'")
    );

    let error = inventory_files(&[(root, ""), (root, "\n\"")]).unwrap_err();
    assert_eq!(
        error.to_string(),
        format!("{root}:2: lexer rejected the source")
    );
}

#[test]
fn m5_chd12_unfinished_input_cannot_prove_default() {
    let declarations = struct_declarations("#[derive(Default)] struct A {}", "demo.rs");
    let source = "impl Default for B {}";
    assert!(default_types(source, &declarations).contains("B"));
    assert_eq!(
        default_types(&format!("{source} /*"), &declarations),
        BTreeSet::from(["A".to_owned()])
    );
}
