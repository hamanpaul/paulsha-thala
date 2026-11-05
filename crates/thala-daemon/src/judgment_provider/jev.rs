use std::collections::BTreeMap;

use serde_json::{json, Value};
use thala_domain::judgment_provider::{
    strict_endpoint_check, JudgmentEndpointRefusalReason, JudgmentModelRef, JudgmentOutboundRecord,
    JudgmentPayloadRefusalReason, JudgmentProviderRecord, JEV_ENDPOINT_HOST, JEV_ENDPOINT_PATHS,
};

const QUESTION_REVISION: &str = "m5-q-1";
const MAX_OUTBOUND_BYTES: usize = 8 * 1024;

fn curl_argv(
    proxy_port: u16,
    timeout_ms: u32,
    connect_timeout_ms: u32,
    body_path: &str,
    url: &str,
) -> Vec<String> {
    let timeout_secs = timeout_ms.div_ceil(1_000);
    let connect_timeout_secs = connect_timeout_ms.div_ceil(1_000);
    [
        "-q".to_owned(),
        "--proxy".to_owned(),
        format!("http://127.0.0.1:{proxy_port}"),
        "--proxytunnel".to_owned(),
        "--proto".to_owned(),
        "=https".to_owned(),
        "--proto-redir".to_owned(),
        "=https".to_owned(),
        "--max-redirs".to_owned(),
        "0".to_owned(),
        "--no-progress-meter".to_owned(),
        "--max-time".to_owned(),
        timeout_secs.to_string(),
        "--connect-timeout".to_owned(),
        connect_timeout_secs.to_string(),
        "-K".to_owned(),
        "-".to_owned(),
        "-w".to_owned(),
        "%{local_ip}:%{local_port} %{http_connect} %{http_code}".to_owned(),
        "--data-binary".to_owned(),
        format!("@{body_path}"),
        url.to_owned(),
    ]
    .into()
}

fn endpoint_url(record: &JudgmentProviderRecord) -> Result<String, JudgmentEndpointRefusalReason> {
    let url = match &record.endpoint_url {
        Some(url) => url.clone(),
        None => format!(
            "https://{}{}",
            JEV_ENDPOINT_HOST,
            JEV_ENDPOINT_PATHS.first().copied().unwrap_or_default()
        ),
    };
    strict_endpoint_check(record.kind, &url)?;
    Ok(url)
}

fn model_key(model: &JudgmentModelRef) -> Result<String, JudgmentPayloadRefusalReason> {
    let harness = serde_json::to_value(model.harness)
        .map_err(|_| JudgmentPayloadRefusalReason::PointNotSupported)?;
    let Some(harness) = harness.as_str() else {
        return Err(JudgmentPayloadRefusalReason::PointNotSupported);
    };
    Ok(format!("{harness}:{}", model.model))
}

fn question(kind: &str, instructions: &str, criteria: Option<Value>) -> Value {
    let mut question = serde_json::Map::new();
    question.insert("type".to_owned(), Value::String(kind.to_owned()));
    question.insert(
        "instructions".to_owned(),
        Value::String(instructions.to_owned()),
    );
    if let Some(criteria) = criteria {
        question.insert("criteria".to_owned(), criteria);
    }
    Value::Object(question)
}

fn request_body(
    record: &JudgmentProviderRecord,
    body: &JudgmentOutboundRecord,
) -> Result<Vec<u8>, JudgmentPayloadRefusalReason> {
    if record.question_revision != QUESTION_REVISION {
        return Err(JudgmentPayloadRefusalReason::PointNotSupported);
    }
    let state =
        serde_json::to_value(body).map_err(|_| JudgmentPayloadRefusalReason::PointNotSupported)?;
    let mut questions = BTreeMap::new();
    match body {
        JudgmentOutboundRecord::AgentModelSelection { eligible, .. } => {
            let mut criteria = BTreeMap::new();
            for model in eligible {
                let key = model_key(model)?;
                criteria.insert(key.clone(), key);
            }
            questions.insert(
                "pick",
                question(
                    "choice",
                    "依 persona 與可選模型，哪一個最適合擔任此角色",
                    Some(json!(criteria)),
                ),
            );
            questions.insert(
                "usage_over_budget",
                question(
                    "noul",
                    "此工作的 token 用量是否會超過所選模型的典型 job",
                    None,
                ),
            );
        }
        JudgmentOutboundRecord::SizingAndUsageForecast { .. } => {
            questions.insert(
                "size",
                question(
                    "score",
                    "依 task class、criteria 數量與 touched area 數量，評估工作的規模",
                    Some(json!(["極小", "小", "中", "大", "極大"])),
                ),
            );
            questions.insert(
                "usage_over_budget",
                question(
                    "noul",
                    "此工作的 token 用量是否會超過所選模型的典型 job",
                    None,
                ),
            );
        }
        JudgmentOutboundRecord::CostControlOptionEvaluation { options } => {
            let mut criteria = BTreeMap::new();
            for (index, (model, cost_micros)) in options.iter().enumerate() {
                let key = format!("opt{index}");
                criteria.insert(
                    key,
                    format!("{}，估算成本 {cost_micros} micros", model_key(model)?),
                );
            }
            questions.insert(
                "pick",
                question(
                    "choice",
                    "在品質足夠前提下，哪一個選項成本最合理",
                    Some(json!(criteria)),
                ),
            );
        }
        JudgmentOutboundRecord::ModelCapabilityEvidence { .. } => {
            questions.insert(
                "first_review_pass",
                question("noul", "此 builder 的產出是否會在第一次 review 通過", None),
            );
            questions.insert(
                "quality_level",
                question(
                    "score",
                    "依 quality 四項評分，評估整體品質水準",
                    Some(json!(["極低", "偏低", "中等", "偏高", "極高"])),
                ),
            );
        }
    }
    let request = json!({
        "model": record.model,
        "state": state,
        "questions": questions,
    });
    let bytes = serde_json::to_vec(&request)
        .map_err(|_| JudgmentPayloadRefusalReason::PointNotSupported)?;
    if bytes.len() > MAX_OUTBOUND_BYTES {
        return Err(JudgmentPayloadRefusalReason::TooLarge);
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use serde_json::{json, Value};
    use thala_domain::agent::HarnessKind;
    use thala_domain::judgment::QualificationKey;
    use thala_domain::judgment_provider::{
        JudgmentEndpointRefusalReason, JudgmentModelRef, JudgmentOutboundRecord,
        JudgmentPayloadRefusalReason, JudgmentProviderKind, JudgmentProviderRecord,
    };
    use thala_domain::persona::Persona;

    use super::{curl_argv, endpoint_url, request_body};

    fn record() -> JudgmentProviderRecord {
        JudgmentProviderRecord {
            provider_id: "jev".to_owned(),
            kind: JudgmentProviderKind::Jev,
            endpoint_url: None,
            model: "jev-latest".to_owned(),
            qualification: QualificationKey {
                model_rev: "m1".to_owned(),
                criteria_rev: "c1".to_owned(),
                schema_rev: "s1".to_owned(),
                domain: "test".to_owned(),
                dataset_rev: "d1".to_owned(),
            },
            question_revision: "m5-q-1".to_owned(),
            credential_file: "jev/key".to_owned(),
            points: BTreeSet::new(),
            timeout_ms: 2_001,
            connect_timeout_ms: 1_001,
            max_attempts: 2,
            max_calls_per_hour: 120,
            monthly_cost_cap_micros: Some(1),
            per_call_upper_bound_micros: 1,
        }
    }

    fn model(harness: HarnessKind, name: &str) -> JudgmentModelRef {
        JudgmentModelRef {
            harness,
            model: name.to_owned(),
        }
    }

    #[test]
    fn m5_wp14_jev_argv_exact_order() {
        let argv = curl_argv(
            39_443,
            2_001,
            1_001,
            "/tmp/body.json",
            "https://api.typesafe.ai/v1/systemone",
        );
        assert_eq!(
            argv,
            [
                "-q",
                "--proxy",
                "http://127.0.0.1:39443",
                "--proxytunnel",
                "--proto",
                "=https",
                "--proto-redir",
                "=https",
                "--max-redirs",
                "0",
                "--no-progress-meter",
                "--max-time",
                "3",
                "--connect-timeout",
                "2",
                "-K",
                "-",
                "-w",
                "%{local_ip}:%{local_port} %{http_connect} %{http_code}",
                "--data-binary",
                "@/tmp/body.json",
                "https://api.typesafe.ai/v1/systemone",
            ]
        );
        assert_eq!(argv.first().map(String::as_str), Some("-q"));
        assert_eq!(
            argv.iter().filter(|arg| arg.as_str() == "--proxy").count(),
            1
        );
        assert!(argv.iter().any(|arg| arg == "--proxytunnel"));
        for forbidden in [
            "--noproxy",
            "--preproxy",
            "--socks4",
            "--socks5",
            "--connect-to",
            "--resolve",
            "--unix-socket",
            "--interface",
            "--cacert",
            "--capath",
            "-k",
            "--insecure",
        ] {
            assert!(
                !argv.iter().any(|arg| arg == forbidden),
                "found {forbidden}"
            );
        }
    }

    #[test]
    fn m5_wp14_jev_endpoint_url_default_and_strict() {
        let mut provider = record();
        assert_eq!(
            endpoint_url(&provider).unwrap(),
            "https://api.typesafe.ai/v1/systemone"
        );
        provider.endpoint_url = Some("https://API.typesafe.ai/v1/systemone".to_owned());
        assert_eq!(
            endpoint_url(&provider),
            Err(JudgmentEndpointRefusalReason::HostNotAllowed)
        );
    }

    #[test]
    fn m5_wp14_jev_request_body_shape_per_point() {
        let examples = [
            (
                JudgmentOutboundRecord::AgentModelSelection {
                    persona: Persona::Builder,
                    eligible: vec![model(HarnessKind::Codex, "gpt-6.1-sol")],
                },
                vec![("pick", "choice"), ("usage_over_budget", "noul")],
            ),
            (
                JudgmentOutboundRecord::SizingAndUsageForecast {
                    task_class: None,
                    criteria_count: 3,
                    touched_area_count: 2,
                    missing_field_count: 0,
                    agent_models: vec![model(HarnessKind::Claude, "claude-haiku")],
                },
                vec![("size", "score"), ("usage_over_budget", "noul")],
            ),
            (
                JudgmentOutboundRecord::CostControlOptionEvaluation {
                    options: vec![
                        (model(HarnessKind::Codex, "gpt-6.1-sol"), 100),
                        (model(HarnessKind::Claude, "claude-haiku"), 50),
                    ],
                },
                vec![("pick", "choice")],
            ),
            (
                JudgmentOutboundRecord::ModelCapabilityEvidence {
                    builder: model(HarnessKind::Codex, "gpt-6.1-sol"),
                    reviewer: model(HarnessKind::Claude, "claude-haiku"),
                    quality: Some([4, 4, 3, 5]),
                    first_review_pass: true,
                },
                vec![("first_review_pass", "noul"), ("quality_level", "score")],
            ),
        ];

        for (state, expected_questions) in examples {
            let bytes = request_body(&record(), &state).unwrap();
            let request: Value = serde_json::from_slice(&bytes).unwrap();
            assert_eq!(
                request
                    .as_object()
                    .unwrap()
                    .keys()
                    .cloned()
                    .collect::<BTreeSet<_>>(),
                ["model", "questions", "state"]
                    .into_iter()
                    .map(str::to_owned)
                    .collect()
            );
            assert_eq!(request["model"], "jev-latest");
            assert_eq!(request["state"], serde_json::to_value(&state).unwrap());
            let questions = request["questions"].as_object().unwrap();
            assert_eq!(questions.len(), expected_questions.len());
            for (name, kind) in expected_questions {
                assert_eq!(questions[name]["type"], kind);
                assert!(questions[name]["instructions"].is_string());
                match kind {
                    "choice" => assert!(questions[name]["criteria"].is_object()),
                    "score" => assert!(questions[name]["criteria"].is_array()),
                    "noul" => assert!(questions[name].get("criteria").is_none()),
                    _ => unreachable!(),
                }
            }
            match &state {
                JudgmentOutboundRecord::AgentModelSelection { eligible, .. } => {
                    let expected = eligible
                        .iter()
                        .map(|model| {
                            (
                                format!("{}:{}", "codex", model.model),
                                Value::String(format!("{}:{}", "codex", model.model)),
                            )
                        })
                        .collect::<serde_json::Map<_, _>>();
                    assert_eq!(questions["pick"]["criteria"], Value::Object(expected));
                }
                JudgmentOutboundRecord::CostControlOptionEvaluation { options } => {
                    assert_eq!(
                        questions["pick"]["criteria"],
                        json!({
                            "opt0": "codex:gpt-6.1-sol，估算成本 100 micros",
                            "opt1": "claude:claude-haiku，估算成本 50 micros"
                        })
                    );
                    assert_eq!(options.len(), 2);
                }
                JudgmentOutboundRecord::SizingAndUsageForecast { .. }
                | JudgmentOutboundRecord::ModelCapabilityEvidence { .. } => {
                    let score = if questions.get("size").is_some() {
                        &questions["size"]
                    } else {
                        &questions["quality_level"]
                    };
                    assert_eq!(score["criteria"].as_array().unwrap().len(), 5);
                }
            }
        }

        let mut wrong_revision = record();
        wrong_revision.question_revision = "other".to_owned();
        assert_eq!(
            request_body(
                &wrong_revision,
                &JudgmentOutboundRecord::AgentModelSelection {
                    persona: Persona::Builder,
                    eligible: vec![model(HarnessKind::Codex, "gpt-6.1-sol")],
                }
            ),
            Err(JudgmentPayloadRefusalReason::PointNotSupported)
        );

        let large = JudgmentOutboundRecord::AgentModelSelection {
            persona: Persona::Builder,
            eligible: (0..200)
                .map(|index| {
                    model(
                        HarnessKind::Codex,
                        &format!("model-{index}-{}", "x".repeat(50)),
                    )
                })
                .collect(),
        };
        assert_eq!(
            request_body(&record(), &large),
            Err(JudgmentPayloadRefusalReason::TooLarge)
        );
    }
}
