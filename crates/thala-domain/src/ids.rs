#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn s7_4_reject_requires_reason() {
        assert!(NonEmptyString::new("").is_err());
    }
}
