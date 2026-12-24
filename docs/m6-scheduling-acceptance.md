# 動態調度驗收對照（M6 出關條件 X10）

本文件登記 `docs/m6-spec.md` §4.3（D1～D10）、§4.4（WP-B-INT）與 `docs/m6-design/wp-b0-dynamic-scheduling.md` 第 2～17 張的驗收由哪些測試證明，每一句只列主要的測試。

- 測試函式以 `git grep -nw "fn <名稱>" -- 'crates/*.rs'` 查檔案，都由 `ship_required` 的 integration gate 執行。
- E2E-1 是 `one_claim_through_guard_line_reassignment_and_policy_switches`，E2E-2 是 `full_subscription_slot_sends_the_second_claim_to_another_subscription`。
- 測試改名、刪除或斷言變少時，同一個變更要更新本表。
- 實作與設計文字不同的地方見設計 §13。

## 規格

| 需求 | 測試 |
| --- | --- |
| D1 三種策略，內容是資料 | `example_parses_and_all_three_profiles_resolve`、`invalid_inputs_are_rejected` |
| D1 執行期切換，紀錄可查 | `apply_activates_resends_and_switches_back` |
| D1 尚未預留：依新策略選模 | `derived_profile_switch_changes_builder_selection` |
| D1 已預留、未啟動：同一交易釋放並重選，寫明原因 | `weekly_16_old_and_new_5_reselects_without_double_deduction`、`reselect_crash_recovers_with_and_without_successor` |
| D1 啟動中、執行中：照原綁定 | `launch_pending_binding_survives_policy_switch`、E2E-1 |
| D2 到守門線不再派，寫明原因 | `guard_boundary_and_unknown`、`guard_boundaries_and_missing_values`、`other_model_quota_controls_guard_and_slots` |
| D2 格數分級，未設定時沿用固定值 | `remaining_30_pct_limits_to_two_and_60_pct_allows_three`、`without_active_policy_limit_is_unchanged` |
| D2 計入預留且不重複 | `design_example_r20_s6_q5_is_refused_by_selection_and_reservation`、`pending_ready_does_not_count_its_own_quota_twice`、`reserved_builder_is_not_replaced_because_of_its_own_reservation` |
| D2 跨過分級界線只影響尚未預留的 attempt | `shrinking_slots_keeps_existing_reservations_and_only_blocks_new_ones`、`shrunk_subscription_slots_keep_a` |
| D3 claude 的有效、無效輸入 | `d3_claude_fixture_event_parses_real_values_unchanged`、`s17_2_claude_rate_limit_event_parser_table` |
| D3 codex 的有效、無效輸入 | `d3_codex_fixture_variants_parse_real_values_unchanged`、`d3_codex_missing_or_invalid_fields_yield_no_window_and_keep_observation` |
| D3 agy 的有效、無效輸入 | `free_quota_parses_fixture_groups`、`free_quota_rejects_bad_responses`、`free_quota_agy_query_passes_the_shipped_wrapper` |
| D3 copilot 的有效、無效輸入 | `free_quota_parses_only_premium_remaining`、`free_quota_failures_and_invalid_credentials_are_unknown_and_cached` |
| D3 反例一與缺重置時間、反例二 | `s17_2_below_threshold_weekly_persists_until_reset`、`d3_counterexample_two_five_hour_low_remaining_still_dispatches` |
| D3 過期、新舊衝突 | `s17_2_quota_observation_expires_to_unknown_after_reset`、`older_quota_event_does_not_replace_newer_window_observation`、`free_quota_changed_and_older_observations` |
| D3 沒有派工時查得到四個訂閱 | `empty_subscriptions_have_explicit_unknown_fields`、`cli_reports_quotas_online_and_degraded` |
| D3 只用免費訊號 | `s11_12_zero_paid_calls_argv_subset_of_command_table` |
| D4 較早到期者先選 | `derived_selection_uses_expiry_order_and_records_it` |
| D4 其餘依策略規則，寫明依據 | `derived_expiry_rotation_and_remaining_are_replayable`、`selected_model_has_exactly_one_ordering_reason`、`dispatch_crash_keeps_rotation_and_frozen_binding` |
| D5 額度用盡（agy 實際輸出） | `agy_quota_and_throttle_diagnostics_drive_recovery`、E2E-1 |
| D5 額度用盡（codex 實際輸出） | `codex_usage_limit_reassigns_and_stops_codex_until_reset`、`usage_limit_message_decides_window_and_reset` |
| D5 額度過低、模型不可用或不符、容量滿 | `reassign_keeps_model_after_reservation`、`c5_launch_time_model_rejection_is_model_unavailable` |
| D5 訂閱滿格 | `slot_full_reassigns_to_available_subscription_and_records_reason`、E2E-2 |
| D5 語意失敗與 unknown 不換模型 | `semantic_failure_keeps_model_even_when_another_ranks_first`、`repair_reuses_the_producing_model_and_is_kept`、`unusable_original_model_reassigns_and_the_reserved_job_is_kept` |
| D5 重試上限不重置 | `alternating_models_stop_at_retry_limit`、`repeated_unavailable_and_capacity_exhaust_retry_limit` |
| D6 冷卻與恢復 | `m5_thr1_harvest_retry_after_filters_dispatch_until_deadline`、`waiting_first_blocks_and_waiting_second_is_excluded` |
| D6 認證失敗後停派，有 doctor 紀錄 | `harvest_crash_after_auth_failure_stops_the_subscription_once`、`login_required_auth_failure_preserves_supported_harnesses` |
| D6 憑證更新後恢復 | `login_required_poll_tracks_cached_content`、`login_required_poll_uses_credential_contents_for_agy_and_copilot`、`discovery_preserves_login_after_overrides_and_syncs_record` |
| D6 沒有付費探測 | `s11_12_periodic_discovery_reflects_logout` |
| D7 允許時宣告子 claim | `d7_valid_child_declaration_uses_existing_child_flow`、`d7_allowance_without_child_declaration_cannot_build` |
| D7 不允許時詢問，不進 build | `sizing_without_child_allowance_asks_before_review_or_build` |
| D8 各項數字與紀錄對得上 | `daily_cli_filters_attempts_and_replays_at_fixed_sequence`、`observed_api_cost_and_all_token_fields_are_summed`、`reselected_and_split_events_obey_boundaries_and_cutoff`、`policy_history_respects_boundaries_and_sequence` |
| D9 累積、可查詢 | `progress_counts_all_results_and_only_accepted_outputs`、`accepted_evidence_is_grouped_by_candidate_gate_and_review_stage`、`performance_without_policy_is_read_only` |
| D9 不改變選模順序 | `d9_metrics_do_not_change_selection` |
| D10 寫入時檢查，到期還原並留紀錄 | `expiry_is_refused_atomically_at_all_authorization_entries`、`cli_revision_expires_and_history_shows_the_restore` |
| D10 對各狀態 attempt 的影響 | `restore_crash_keeps_each_attempt_state` |
| D10 新增 harness 或模型 | `docs/scheduling-policy.md`「新增模型或 harness」 |
| WP-B-INT | E2E-1；C5 另見 `c5_observed_model_mismatch_is_contract_violation` |

## 設計第 2～17 張（上表沒有涵蓋的部分）

| 張．驗收 | 測試 |
| --- | --- |
| 2．1、2．3 | `digest_is_deterministic_and_field_sensitive`、`scheduling_policy_loads_validates_and_preserves_legacy` |
| 3 | `scheduling_candidates_intersect_shipped_support_and_roles`、`policy_rejects_unsupported_adapter_in_derived_selection`、`f_f10_content_compat_real_legacy_freeze` |
| 4．1、4．3 | `configured_reservation_quota_is_the_single_source_for_selection`、`guard_line_refuses_when_used_after_equals_g`、`unknown_quota_skips_every_numeric_comparison_and_is_marked` |
| 5 | `fixture_version_follows_shipped_versions`、`policy_versions_and_activation_are_idempotent`、`event_deduplication_filters_and_validation`、`witness_detects_direct_replace_and_insert`、`upgrade_preserves_selection_trace_and_old_rows` |
| 6 | `owner_disabled_and_tier_headroom_exclude_candidates`、`reviewer_guard_line_removes_builder_headroom`、`planner_judgment_cannot_adopt_excluded_model`、`judgment_receives_only_the_two_subscriptions_when_api_pi_is_authorized` |
| 7．2、7．3 | `global_or_workspace_full_waits_without_slot_reasons`、`stale_facts_after_policy_switch_create_no_job_then_reloaded_facts_dispatch` |
| 8a | `rotation_towards_b_keeps_a`、`policy_reactivated_after_reserve_supersedes_same_binding`、`authorization_revised_after_reserve_supersedes_same_binding`、`changed_input_still_supersedes_a` |
| 8b | `without_successor_only_releases_and_records_waiting`、`stale_requests_write_nothing`、`write_failure_while_dispatching_rolls_everything_back`、`resend_returns_same_successor_without_new_rows` |
| 9．3 | `mixed_failures_and_unstarted_ready_are_counted_per_stage` |
| 13．4、13．6 | `d7_revised_child_reference_uses_existing_child_flow`、`d7_allowance_without_declaration_answer_is_bound_to_digest` |
| 14．1、14．4 | `restore_never_overrides_a_concurrent_owner_revision`、`explicit_revision_after_restore_cancels_even_after_next_restore` |
| 16．1 | `failed_validation_apply_leaves_active_policy_unchanged` |
| 16．4 | 沒有專屬測試：monitor 的查詢種類（`MonitorQuery`）沒有寫入 |
| 17．1（§12.4） | 上表的崩潰測試，另加 `harvest_crash_collects_success_once`、`harvest_crash_after_quota_exhaustion_reassigns_once` |
| 17．2（§12.5） | `last_slot_same_model`、`last_slot_two_models_of_same_subscription`、`last_slot_across_subscriptions_dispatches_both`、`last_quota_same_model`、`last_quota_two_models_of_same_subscription`、`last_quota_across_subscriptions_dispatches_both`、`prepared_dispatch_races_policy_activation`、`prepared_dispatch_races_authorization_revision`、`begin_launch_races_policy_switch_and_reselect`、`begin_launch_with_uid_pool_races_policy_switch_and_reselect`、`reselect_same_old_with_different_successors`、`reselect_same_old_with_and_without_successor`、`reselect_same_old_with_both_successors_refused_by_quota`、`reselect_keeps_slot_against_other_claim_dispatch`、`successor_in_other_subscription_races_last_slot`、`successor_in_other_subscription_races_last_quota`；授權到期見 14．1 |
