#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn s8_4_persona_three_values() {
        assert_eq!(Persona::all().len(), 3);
    }
}
