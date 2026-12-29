use thala_store::facts;

const PROVIDERS: [ProviderKind; 5] = [
    ProviderKind::Anthropic,
    ProviderKind::Copilot,
    ProviderKind::Github,
    ProviderKind::GoogleVertex,
    ProviderKind::OpenAi,
];

// 舊版按 CLI 的讀取順序，將同一個 provider 的事件交給該版的冷卻推導。
fn previous_states(
    db: &Connection,
    cfg: &DaemonConfig,
    installed: u64,
    now: u64,
    envelope: &TrialEnvelopeRecord,
) -> Result<BTreeMap<ProviderKind, (u32, u64, u64)>, StoreError> {
    let events: Vec<_> = facts::load_provider_throttle_events(db)?
        .into_iter()
        .filter(|event| event.observed_unix >= installed)
        .collect();
    let successes = provider_successes(db, cfg, installed, now)?;
    let mut states = BTreeMap::new();
    for provider in PROVIDERS {
        let group = events.iter().filter(|e| e.provider == provider);
        states.insert(
            provider,
            previous_derive(
                group,
                successes.get(&provider).map_or(&[], Vec::as_slice),
                now,
                envelope,
            ),
        );
    }
    Ok(states)
}

// 接受 slice 的原始 API 會複製當前 provider 的事件。接受迭代器的版本直接借用。
fn derive_from_slice<'a>(
    group: impl Iterator<Item = &'a ProviderThrottleRecord>,
    successes: &[u64],
    now: u64,
    envelope: &TrialEnvelopeRecord,
) -> (u32, u64, u64) {
    derive_throttle_state(
        &group.cloned().collect::<Vec<_>>(),
        successes,
        now,
        envelope,
    )
}

fn read_provider(
    db: &Connection,
    cfg: &DaemonConfig,
    now: u64,
) -> Result<impl std::fmt::Debug, StoreError> {
    let mut envelope = throttle_envelope();
    envelope.max_consecutive_429 = (now % 7) as u32;
    let installed = now % 13;
    let states = provider_throttle_states(db, cfg, installed, now, &envelope);
    let report = throttles(db, installed);
    if states.is_err() {
        // 成功紀錄損壞只影響冷卻判斷。限流事件本身損壞時，附錄整組都要捨棄。
        assert_eq!(
            report.is_none(),
            facts::load_provider_throttle_events(db).is_err()
        );
    }
    let states = states?;
    Ok((
        PROVIDERS.map(|p| states.get(&p).copied().unwrap_or_default()),
        report.unwrap(),
    ))
}
