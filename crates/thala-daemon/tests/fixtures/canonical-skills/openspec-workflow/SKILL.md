---
name: openspec-workflow
description: 用 OpenSpec 做規格驅動開發：在含 openspec/ 的 repo 建立 change、撰寫 proposal、spec delta 與 tasks，驗證後實作，合併後 archive 回主規格。用於「開 OpenSpec change」「寫 proposal／spec delta」「openspec validate」「openspec archive」等要求。
---

# openspec-workflow

本 skill 只描述流程。`openspec` CLI 是外部工具（npm 套件 `@fission-ai/openspec`，由執行環境以絕對路徑提供），不屬於本 skill 內容；工具版本變更屬環境變更。本文驗證所用版本是 `openspec` 1.4.1（2026-10-11）。

## 何時使用

- repo 根目錄有 `openspec/`：功能變更、行為變更或架構決策都先開 change，再實作。
- repo 沒有 `openspec/`：只有 repo owner 要求時才執行 `openspec init`，不要自行導入。
- 純錯字、格式或不改行為的重構不需要 change。

## 目錄結構

```
openspec/
  config.yaml                     # schema 與專案設定
  specs/<capability>/spec.md      # 主規格：目前已上線的行為
  changes/<change-id>/
    proposal.md                   # 為什麼、改什麼、影響範圍
    tasks.md                      # 實作清單（- [ ] 逐項勾選）
    design.md                     # 選用：技術決策與取捨
    specs/<capability>/spec.md    # spec delta
  changes/archive/                # 已完成的 change（不要再修改）
```

## 流程

1. **看現況**：`openspec list`（進行中的 change）、`openspec list --specs`（主規格）、`openspec show <item>`（內容；`--json` 取結構化輸出）。
2. **建立 change**：`openspec new change <change-id>`。change id 用 kebab-case 動詞開頭，例如 `add-retry-budget`。
3. **撰寫內容**：
   - `proposal.md`：Why（問題與動機）、What Changes（條列變更，破壞性變更標 **BREAKING**）、Impact（受影響的 spec 與程式）。
   - spec delta：用 `## ADDED Requirements`、`## MODIFIED Requirements`、`## REMOVED Requirements`、`## RENAMED Requirements` 分節。每條 `### Requirement: <名稱>` 用 SHALL／MUST 敘述，並至少有一個 `#### Scenario: <名稱>`（WHEN／THEN 條列）。MODIFIED 要貼上修改後的完整 Requirement，不能只寫差異。
   - `tasks.md`：可驗證的小步驟，含測試。
   - 需要提示時用 `openspec instructions <artifact> --change <change-id>` 取得該 artifact 的撰寫說明，`openspec status --change <change-id>` 看完成度。
4. **驗證**：`openspec validate <change-id> --strict`。全 repo 用 `openspec validate --all`，CI 或腳本加 `--no-interactive`、`--json`。
5. **實作**：照 `tasks.md` 逐項完成並勾選；實作與 spec delta 不一致時，先改 spec delta 再改程式。
6. **archive**：變更合併、上線後執行 `openspec archive <change-id> --yes`，把 delta 併入 `openspec/specs/`，change 移到 `changes/archive/`。只動工具、文件且不改規格時，加 `--skip-specs`。

## 規則

- 一個 change 只處理一件事；不相關的變更分開開 change。
- 不修改 `changes/archive/` 下的內容；要修正已上線的行為，就開新的 change。
- 提交前 `openspec validate` 必須通過。
- spec 寫的是可觀察的行為與約束，不寫實作細節。
