use std::collections::BTreeMap;

use serde_json::{json, Value};
use thala_domain::judgment::{JudgmentPoint, JudgmentReply};
use thala_domain::judgment_provider::{
    normalize_provider_reply, strict_endpoint_check, JudgmentCallOutcomeKind,
    JudgmentEndpointRefusalReason, JudgmentModelRef, JudgmentOutboundRecord,
    JudgmentPayloadRefusalReason, JudgmentProviderRecord, JEV_ENDPOINT_HOST, JEV_ENDPOINT_PATHS,
};

const QUESTION_REVISION: &str = "m5-q-1";
const MAX_OUTBOUND_BYTES: usize = 8 * 1024;
const MAX_REPLY_BYTES: usize = 64 * 1024;

fn parse_write_out(s: &str) -> (Option<String>, Option<u16>, Option<u16>) {
    let mut fields = s.split_ascii_whitespace();
    let local_addr = fields.next().and_then(|field| {
        let (ip, port) = field.rsplit_once(':')?;
        let ip = ip.parse::<std::net::IpAddr>().ok()?;
        let port = port.parse::<u16>().ok()?;
        (port > 0).then(|| format!("{ip}:{port}"))
    });
    let http_connect = fields.next().and_then(parse_http_code);
    let http_code = fields.next().and_then(parse_http_code);
    if fields.next().is_some() {
        return (None, None, None);
    }
    (local_addr, http_connect, http_code)
}

fn parse_http_code(value: &str) -> Option<u16> {
    value
        .parse::<u16>()
        .ok()
        .filter(|code| (100..=599).contains(code))
}

fn valid_probabilities(value: &Value) -> Option<&serde_json::Map<String, Value>> {
    let probabilities = value.as_object()?;
    probabilities
        .values()
        .all(|value| {
            value
                .as_f64()
                .is_some_and(|probability| (0.0..=1.0).contains(&probability))
        })
        .then_some(probabilities)
}

type ClassifiedReply = (
    JudgmentCallOutcomeKind,
    JudgmentReply,
    Option<u16>,
    Option<String>,
    Option<u64>,
    Option<u64>,
    Option<String>,
);

fn classify(
    exit_code: i32,
    write_out: &str,
    body_bytes: &[u8],
    timed_out: bool,
    point: JudgmentPoint,
    record: &JudgmentProviderRecord,
) -> ClassifiedReply {
    let (local_addr, http_connect, http_status) = parse_write_out(write_out);
    let failure = |outcome| {
        (
            outcome,
            JudgmentReply::Unavailable,
            http_status,
            local_addr.clone(),
            None,
            None,
            None,
        )
    };

    if timed_out {
        return failure(JudgmentCallOutcomeKind::Timeout);
    }
    if http_connect == Some(403) {
        return failure(JudgmentCallOutcomeKind::ProxyRefused);
    }
    let Some(status) = http_status.filter(|_| exit_code == 0) else {
        return failure(JudgmentCallOutcomeKind::TransportError);
    };
    if matches!(status, 429 | 529) {
        return failure(JudgmentCallOutcomeKind::RateLimited);
    }
    if !(200..300).contains(&status) {
        return failure(JudgmentCallOutcomeKind::HttpError);
    }

    let malformed = || failure(JudgmentCallOutcomeKind::MalformedReply);
    if body_bytes.len() > MAX_REPLY_BYTES {
        return malformed();
    }
    let Ok(root) = serde_json::from_slice::<Value>(body_bytes) else {
        return malformed();
    };
    let Some(root) = root.as_object() else {
        return malformed();
    };
    let Some(answers) = root.get("answers").and_then(Value::as_object) else {
        return malformed();
    };
    let question_types = match point {
        JudgmentPoint::AgentModelSelection => {
            &[("pick", "choice"), ("usage_over_budget", "noul")][..]
        }
        JudgmentPoint::SizingAndUsageForecast => {
            &[("size", "score"), ("usage_over_budget", "noul")][..]
        }
        JudgmentPoint::CostControlOptionEvaluation => &[("pick", "choice")][..],
        JudgmentPoint::ModelCapabilityEvidence => {
            &[("first_review_pass", "noul"), ("quality_level", "score")][..]
        }
        _ => return malformed(),
    };
    if answers.len() != question_types.len() {
        return malformed();
    }
    let mut normalized_answers = serde_json::Map::new();
    for (name, answer_kind) in question_types {
        let Some(answer) = answers.get(*name).and_then(Value::as_object) else {
            return malformed();
        };
        if answer.get("type").and_then(Value::as_str) != Some(*answer_kind) {
            return malformed();
        }
        let converted = match *answer_kind {
            "choice" => {
                let confidence = answer.get("confidence").and_then(Value::as_f64);
                let probabilities = answer.get("probabilities").and_then(valid_probabilities);
                match (
                    answer.get("choice").and_then(Value::as_str),
                    confidence.filter(|value| (0.0..=1.0).contains(value)),
                    probabilities,
                ) {
                    (Some(choice), Some(_), Some(_)) if !choice.is_empty() => Some(json!(choice)),
                    _ => None,
                }
            }
            "noul" => answer
                .get("noul")
                .and_then(Value::as_f64)
                .filter(|value| (0.0..=1.0).contains(value))
                .map(|value| json!(value >= 0.5)),
            "score" => {
                let confidence = answer.get("confidence").and_then(Value::as_f64);
                let valid_confidence = confidence.is_some_and(|value| (0.0..=1.0).contains(&value));
                let valid_score = answer.get("score").and_then(Value::as_f64).is_some();
                let valid_legend = answer.get("legend").and_then(Value::as_object).is_some();
                if !(valid_confidence && valid_score && valid_legend) {
                    None
                } else {
                    answer
                        .get("probabilities")
                        .and_then(valid_probabilities)
                        .and_then(|probabilities| {
                            probabilities
                                .iter()
                                .filter_map(|(key, value)| {
                                    Some((key.parse::<u64>().ok()?, value.as_f64()?))
                                })
                                .max_by(|left, right| left.1.total_cmp(&right.1))
                                .map(|(level, _)| json!(level))
                        })
                }
            }
            _ => None,
        };
        let Some(converted) = converted else {
            return malformed();
        };
        normalized_answers.insert((*name).to_owned(), converted);
    }
    let Ok(value) = serde_json::to_value(normalized_answers) else {
        return malformed();
    };
    let reply = JudgmentReply::Answer {
        value,
        qualification: record.qualification.clone(),
    };
    let Ok(normalized_body) = serde_json::to_vec(&reply) else {
        return malformed();
    };
    let (outcome, reply) = normalize_provider_reply(point, &record.qualification, &normalized_body);
    if outcome != JudgmentCallOutcomeKind::Answer {
        return (outcome, reply, http_status, local_addr, None, None, None);
    }
    let token = |name: &str| {
        root.get("usage")
            .and_then(Value::as_object)
            .and_then(|usage| usage.get(name))
            .and_then(Value::as_u64)
    };
    let reply_model = root.get("model").and_then(Value::as_str).map(str::to_owned);
    (
        outcome,
        reply,
        http_status,
        local_addr,
        token("input_tokens"),
        token("output_tokens"),
        reply_model,
    )
}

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
    use thala_domain::judgment::{JudgmentPoint, JudgmentReply, QualificationKey};
    use thala_domain::judgment_provider::{
        JudgmentCallOutcomeKind, JudgmentEndpointRefusalReason, JudgmentModelRef,
        JudgmentOutboundRecord, JudgmentPayloadRefusalReason, JudgmentProviderKind,
        JudgmentProviderRecord,
    };
    use thala_domain::persona::Persona;

    use super::{classify, curl_argv, endpoint_url, parse_write_out, request_body};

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
    fn m5_wp14_jev_classify_table() {
        let provider = record();
        let point = JudgmentPoint::AgentModelSelection;
        let native_reply = json!({
            "model": "jev-1.14.0",
            "usage": {"input_tokens": 433, "output_tokens": 75},
            "answers": {
                "pick": {"type": "choice", "choice": "codex:gpt-6.1-sol", "confidence": 0.88, "probabilities": {}},
                "usage_over_budget": {"type": "noul", "noul": 0.49}
            }
        });
        let body = serde_json::to_vec(&native_reply).unwrap();

        let (outcome, _, status, addr, input, output, model) =
            classify(7, ":0 000 000", &body, false, point, &provider);
        assert_eq!(outcome, JudgmentCallOutcomeKind::TransportError);
        assert_eq!(
            (status, addr, input, output, model),
            (None, None, None, None, None)
        );

        let (outcome, _, status, _, _, _, _) =
            classify(0, "127.0.0.1:43210 403 000", &body, false, point, &provider);
        assert_eq!(outcome, JudgmentCallOutcomeKind::ProxyRefused);
        assert_eq!(status, None);

        for status in [429, 529] {
            let output = format!("127.0.0.1:43210 200 {status}");
            let (outcome, _, http_status, _, _, _, _) =
                classify(0, &output, &body, false, point, &provider);
            assert_eq!(outcome, JudgmentCallOutcomeKind::RateLimited);
            assert_eq!(http_status, Some(status));
        }

        let (outcome, _, status, _, _, _, _) =
            classify(0, "127.0.0.1:43210 200 500", &body, false, point, &provider);
        assert_eq!(outcome, JudgmentCallOutcomeKind::HttpError);
        assert_eq!(status, Some(500));

        let (outcome, reply, status, addr, input, output, model) =
            classify(0, "127.0.0.1:43210 200 200", &body, false, point, &provider);
        assert_eq!(outcome, JudgmentCallOutcomeKind::Answer);
        assert!(matches!(reply, JudgmentReply::Answer { .. }));
        assert_eq!(status, Some(200));
        assert_eq!(addr.as_deref(), Some("127.0.0.1:43210"));
        assert_eq!((input, output), (Some(433), Some(75)));
        assert_eq!(model.as_deref(), Some("jev-1.14.0"));

        let too_large = vec![b' '; 64 * 1024 + 1];
        let (outcome, reply, ..) = classify(
            0,
            "127.0.0.1:43210 200 200",
            &too_large,
            false,
            point,
            &provider,
        );
        assert_eq!(outcome, JudgmentCallOutcomeKind::MalformedReply);
        assert_eq!(reply, JudgmentReply::Unavailable);

        let missing_usage = json!({
            "model": "jev-1.14.0",
            "answers": native_reply["answers"]
        });
        let missing_usage = serde_json::to_vec(&missing_usage).unwrap();
        let (outcome, _, _, _, input, output, _) = classify(
            0,
            "127.0.0.1:43210 200 200",
            &missing_usage,
            false,
            point,
            &provider,
        );
        assert_eq!(outcome, JudgmentCallOutcomeKind::Answer);
        assert_eq!((input, output), (None, None));

        let (outcome, ..) = classify(
            0,
            "127.0.0.1:43210 200 200",
            b"not-json",
            false,
            point,
            &provider,
        );
        assert_eq!(outcome, JudgmentCallOutcomeKind::MalformedReply);

        let missing_answers = br#"{"model":"jev-1.14.0","answers":{},"usage":{}}"#;
        let (outcome, ..) = classify(
            0,
            "127.0.0.1:43210 200 200",
            missing_answers,
            false,
            point,
            &provider,
        );
        assert_eq!(outcome, JudgmentCallOutcomeKind::MalformedReply);

        let wrong_title = json!({
            "model": "jev-1.14.0",
            "answers": {"wrong": native_reply["answers"]["pick"]},
            "usage": {"input_tokens": 433, "output_tokens": 75}
        });
        let wrong_title = serde_json::to_vec(&wrong_title).unwrap();
        let (outcome, ..) = classify(
            0,
            "127.0.0.1:43210 200 200",
            &wrong_title,
            false,
            point,
            &provider,
        );
        assert_eq!(outcome, JudgmentCallOutcomeKind::MalformedReply);

        let (outcome, ..) = classify(0, "127.0.0.1:43210 200 200", &body, true, point, &provider);
        assert_eq!(outcome, JudgmentCallOutcomeKind::Timeout);

        let (outcome, ..) = classify(7, "127.0.0.1:43210 200 200", &body, false, point, &provider);
        assert_eq!(outcome, JudgmentCallOutcomeKind::TransportError);

        assert_eq!(parse_write_out(":0 000 000"), (None, None, None));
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
