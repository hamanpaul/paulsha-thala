// TestPilot 只把這個測試加到兩份暫存 checkout 的 m5_wp14_tests 模組。
#[test]
fn testpilot_worker_history() {
    let mode = std::env::var("THALA_TESTPILOT_WORKER_HISTORY").unwrap();
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("state.db");
    let file = (mode != "append").then(|| thala_store::connection::open_path(&db).unwrap());
    let memory;
    let conn: &Connection = if let Some(store) = &file {
        store
    } else {
        memory = thala_store::connection::open_in_memory().unwrap();
        &memory
    };
    let facts = ClaimFactsBuilder::development_m3().build();
    write_claim_facts_fixture(conn, &facts).unwrap();
    let id = &facts.claim.id;
    let now = now_unix_ms();
    let env = worker_env(now);
    let rec = provider_record(1000, 1, 1_000_000);
    let qualification = rec.qualification.clone();
    let (fake, table) = fake_table(rec, Vec::new());
    let mut state = WorkerState::default();
    let run = |ordinal, state: &mut WorkerState| {
        worker_tick(
            conn,
            &table,
            &[sizing_input(id, ordinal, now / 1000 - 1)],
            state,
            &env,
        )
    };
    run(0, &mut state);
    let mut call = thala_store::facts::load_judgment_provider_calls(&conn)
        .unwrap()
        .remove(0);
    let mut result = thala_domain::capability::ShadowResultRecord {
        shadow: String::new(),
        provider_id: "jev".into(),
        final_call: String::new(),
        requested: qualification,
        reply: thala_domain::judgment::JudgmentReply::Unavailable,
        agrees: None,
        evaluated_unix: now / 1000,
        recorded_seq: Seq(0),
    };
    let check = |c: &Connection, n: u32| {
        for name in [
            "judgment_shadow_inputs",
            "judgment_shadow_results",
            "judgment_provider_calls",
        ] {
            assert_eq!(table_count(c, name), i64::from(n), "{name}");
        }
    };
    let mut add = |ordinal, payload: Option<&serde_json::Value>| {
        let mut input = sizing_input(id, ordinal, now / 1000 - 1);
        if let Some(payload) = payload {
            input.actual = payload.clone();
        }
        let stored = thala_store::write::record_shadow_input(conn, &input)
            .unwrap()
            .unwrap();
        call.shadow = stored.id.clone();
        result.shadow = stored.id;
        thala_store::write::record_judgment_shadow_result(conn, &call, &result).unwrap();
    };
    if mode == "append" {
        let mut ordinal = 1;
        for n in [32, 256, 1024, 4096] {
            while ordinal < n {
                add(ordinal, None);
                ordinal += 1;
            }
            let calls = fake.call_count();
            for round in 1..=11 {
                let start = std::time::Instant::now();
                let notices = run(ordinal, &mut state);
                let ns = start.elapsed().as_nanos();
                ordinal += 1;
                println!("TPWORK append-{n} {round} {ns} {}", notices.len());
            }
            assert_eq!(fake.call_count(), calls + 11);
            check(conn, ordinal);
        }
        return;
    }

    let payload = serde_json::json!({"message":"a".repeat(262144)});
    for ordinal in 1..512 {
        add(ordinal, Some(&payload));
    }
    drop(file);
    let worker = worker_connection(&db);
    let conn: &Connection = &worker;
    let empty = ProviderTable::for_test(Vec::new(), BTreeMap::new());
    let (table, env) = if mode == "removed" {
        (&empty, worker_env(now + 20_000_000))
    } else {
        (&table, env)
    };
    for round in 1..=3 {
        let start = std::time::Instant::now();
        let notices = worker_tick(conn, table, &[], &mut state, &env);
        let ns = start.elapsed().as_nanos();
        assert!(notices.is_empty(), "{notices:?}");
        assert_eq!(fake.call_count(), 1);
        check(conn, 512);
        println!("TPWORK {mode} {round} {ns} 0");
    }
}
