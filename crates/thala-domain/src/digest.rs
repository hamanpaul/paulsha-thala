#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canonical_json_sorts_object_keys() {
        let value = serde_json::json!({"z": 1, "a": 2});
        assert_eq!(canonical_json(&value), br#"{"a":2,"z":1}"#);
    }

    #[test]
    fn canonical_json_preserves_newline_bytes_in_string_values() {
        let lf = "first\nsecond";
        let crlf = "first\r\nsecond";

        let lf_json = canonical_json(&lf);
        let crlf_json = canonical_json(&crlf);

        assert_eq!(serde_json::from_slice::<String>(&lf_json).unwrap(), lf);
        assert_eq!(serde_json::from_slice::<String>(&crlf_json).unwrap(), crlf);
        assert_ne!(lf_json, crlf_json);
    }
}
