use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Persona {
    Planner,
    Builder,
    Reviewer,
}

impl Persona {
    pub const fn all() -> &'static [Self; 3] {
        &[Self::Planner, Self::Builder, Self::Reviewer]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn s8_4_persona_three_values() {
        assert_eq!(
            Persona::all(),
            &[Persona::Planner, Persona::Builder, Persona::Reviewer]
        );
    }
}
