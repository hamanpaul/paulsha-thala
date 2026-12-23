agy、copilot 的登入失敗持續停用至憑證內容更新或 daemon 重啟。收窄 agy 與 copilot 的登入失敗 marker；既有安裝的 daemon.json 不會自動更新，須手動移除 agy 的 403 並將 copilot 的「disabled by the owner」和「blocked: non-interactive」改為 config_invalid。
