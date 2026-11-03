#[derive(Clone, Debug)]
struct Token {
    text: String,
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

fn lex(source: &str) -> Result<Vec<Token>, usize> {
    let bytes = source.as_bytes();
    let mut tokens = Vec::new();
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
                tokens.push(Token {
                    text: source[start..cursor].to_owned(),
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
            tokens.push(Token {
                text: source[start..cursor].to_owned(),
                start,
            });
            continue;
        }

        let byte_char = bytes[cursor] == b'b' && bytes.get(cursor + 1) == Some(&b'\'');
        if byte_char || bytes[cursor] == b'\'' {
            let quote = if byte_char { cursor + 1 } else { cursor };
            if let Some(end) = char_literal_end(bytes, quote) {
                cursor = end;
                tokens.push(Token {
                    text: source[start..cursor].to_owned(),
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
        tokens.push(Token {
            text: source[start..cursor].to_owned(),
            start,
        });
    }
    Ok(tokens)
}

fn char_literal_end(bytes: &[u8], quote: usize) -> Option<usize> {
    let after = quote + 1;
    if bytes.get(after) == Some(&b'\\') {
        let mut cursor = after + 1;
        while cursor < bytes.len() {
            if bytes[cursor] == b'\\' {
                cursor = (cursor + 2).min(bytes.len());
            } else if bytes[cursor] == b'\'' {
                return Some(cursor + 1);
            } else {
                cursor += 1;
            }
        }
        return None;
    }
    std::str::from_utf8(bytes.get(after..)?)
        .ok()?
        .chars()
        .next()
        .and_then(|ch| {
            let end = after + ch.len_utf8();
            (bytes.get(end) == Some(&b'\'')).then_some(end + 1)
        })
}

fn delimiter_pairs(tokens: &[Token]) -> Result<Vec<Option<usize>>, usize> {
    let mut pairs = vec![None; tokens.len()];
    let mut stack: Vec<(usize, &str)> = Vec::new();
    for (index, token) in tokens.iter().enumerate() {
        match token.text.as_str() {
            "{" | "(" | "[" => stack.push((index, token.text.as_str())),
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
    tokens[range]
        .iter()
        .map(|token| token.text.as_str())
        .collect()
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
                let name = tokens[start].text.as_str();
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

fn significant_tokens(
    source_tokens: &[Token],
    pairs: &[Option<usize>],
    ignored: &[bool],
) -> Vec<(String, usize)> {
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
        significant.push((token.text.clone(), token.start));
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
