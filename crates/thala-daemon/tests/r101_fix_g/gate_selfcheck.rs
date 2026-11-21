//! R101-G（F12，彩排 cohort #8）：builder prompt 必須帶本 claim 釘住的 gate 與其 how_to_execute。

use std::path::Path;

use thala_domain::facts::ClaimFacts;
use thala_domain::persona::Persona;
use thala_testkit::builders::ClaimFactsBuilder;

use super::super::build_prompt;

const HYGIENE_CMD: &str = "tools/r101g-hygiene --clippy --marker-r101g";
const SECTION: &str = "## Gate self-check";

fn prompt_for(facts: &ClaimFacts, persona: Persona) -> String {
    // fixture 沒有 planner stage；以 builder stage 改 persona 合成。
    let mut stage = facts
        .plan
        .as_ref()
        .unwrap()
        .stages
        .iter()
        .find(|s| s.persona == Persona::Builder)
        .unwrap()
        .clone();
    stage.persona = persona;
    build_prompt(
        facts,
        &stage,
        Path::new("/tmp/payload.json"),
        Path::new("/tmp/skills"),
        &[],
        false,
        "test",
        None,
    )
}

fn facts_with_hygiene() -> ClaimFacts {
    let mut facts = ClaimFactsBuilder::development_m3().build();
    let mut hygiene = facts.gates[0].clone();
    hygiene.id = "hygiene".into();
    hygiene.how_to_execute = HYGIENE_CMD.to_owned();
    hygiene.ship_required = true;
    facts
        .plan
        .as_mut()
        .unwrap()
        .gate_pins
        .push(thala_domain::plan::GatePin {
            gate: hygiene.id.clone(),
            revision: hygiene.revision,
        });
    facts.gates.push(hygiene);
    facts
}

#[test]
fn r101g_builder_prompt_lists_pinned_gates_with_how_to_execute() {
    let facts = facts_with_hygiene();
    let prompt = prompt_for(&facts, Persona::Builder);
    assert!(prompt.contains(SECTION), "{prompt}");
    assert!(prompt.contains(HYGIENE_CMD));
    assert!(prompt.contains("ship_required: true"));
    for pin in &facts.plan.as_ref().unwrap().gate_pins {
        let gate = facts
            .gates
            .iter()
            .find(|g| g.id == pin.gate && g.revision == pin.revision)
            .unwrap();
        assert!(prompt.contains(gate.how_to_execute.trim()));
    }
    assert!(prompt.contains("不得為它擴大修改範圍"));
    // 段落在 Output 與 Payload contract 之後，固定位置。
    assert!(prompt.find("## Payload contract").unwrap() < prompt.find(SECTION).unwrap());
}

#[test]
fn r101g_unpinned_gate_is_not_listed() {
    let mut facts = facts_with_hygiene();
    facts.gates.push({
        let mut g = facts.gates[0].clone();
        g.id = "unpinned-gate".into();
        g.how_to_execute = "tools/never-listed".to_owned();
        g
    });
    let prompt = prompt_for(&facts, Persona::Builder);
    assert!(!prompt.contains("tools/never-listed"));
}

#[test]
fn r101g_no_gate_pins_omits_section() {
    let mut facts = ClaimFactsBuilder::development_m3().build();
    facts.plan.as_mut().unwrap().gate_pins.clear();
    let prompt = prompt_for(&facts, Persona::Builder);
    assert!(!prompt.contains(SECTION));
}

#[test]
fn r101g_reviewer_and_planner_prompts_are_unchanged() {
    let facts = facts_with_hygiene();
    for persona in [Persona::Reviewer, Persona::Planner] {
        let prompt = prompt_for(&facts, persona);
        assert!(!prompt.contains(SECTION), "{persona:?}");
    }
}
