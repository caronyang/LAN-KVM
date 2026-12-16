# LAN-KVM 1.2.6

> Released 2026-12-16 · English | [繁體中文](#繁體中文)

## English

### What the 1.2.5 log proved

The 1.2.5 log from a LINE chat-list reproduction showed three clicks on the master, three
matching client `[click]` records (down + up for each, `b=1`, no loss, no duplicate rejection),
RTT 1-4 ms, `inject_fail=0`, and `late=0 hold=0` (no motion packet arrived around any of the
clicks). The first click was on a valid LINE chat-row rectangle (the row is 305x71, the click
was well inside it) and the cursor had been stationary for 90 ms. So the click was delivered and
injected correctly by our layer, yet the application did not act on it.

### What changed

- **Cleaner injected events**: client mouse and keyboard `SendInput` events now use
  `dwExtraInfo = 0` instead of a custom `LKVM` tag, so they look identical to hardware input to
  applications and framework input checks.
- **Injector desktop attachment**: the injector thread is now explicitly attached with
  `SetThreadDesktop` to the same input desktop as the worker on every desktop (not only
  Winlogon). `OpenInputDesktop` requests `DESKTOP_JOURNALPLAYBACK` first (falling back to the
  previous access mask if the desktop refuses it); Windows can silently ignore `SendInput` from
  a thread that is not on the active input desktop and lacks journal playback access.
- **Injection-time diagnostics**: every button event now logs `[inject]` from the actual
  injector thread right before `SendInput`, including the real cursor position, child/root
  window under the cursor, foreground window, foreground thread's active/focus/capture windows
  and GUI flags, the `SendInput` result and the error code. The existing `[click]` line on the
  receive thread records the same context fields (plus `seq`, `waited` and `since_move`).
  A future log will immediately separate:
  - click never reached the client / was deduplicated (no `[click]` or no `[inject]`),
  - injected at a different window/coordinate (`under`/`fg`/`active`/`capture` mismatch),
  - `SendInput` rejected (`ok=0 err=...`),
  - OS accepted the click (`ok=1`) but the application ignored it (`under` is the expected
    window, no capture mismatch).

### Install as administrator

Run `LAN-KVM-Setup-1.2.6.exe` **as administrator** (right-click → *Run as administrator*, or
accept the UAC prompt).

### Verified locally

- `cargo test --workspace` (16 app tests, 12 service tests) and
  `cargo clippy --workspace --all-targets -- -D warnings` pass.
- Release build smoke test reports version `1.2.6`.

### Files

```
LAN-KVM-Setup-1.2.6.exe
size   3,168,250 bytes
SHA256 AEE5EC9C7C4A474B2EF46C78E2857075D6B453712F5A3116570148EED0453D21
```

### How to test

1. Install 1.2.6 **as administrator** on both machines.
2. Repeat the LINE chat-list test (and the foreground Excel item / background title bar tests).
3. If a first click still fails, note the local time (`HH:MM:SS`) and collect logs. The new
   `[inject]` lines at the exact injection point will show the real cursor/window/focus/capture
   state and whether `SendInput` accepted the event, so the remaining cause can be pinpointed
   without guessing.

---

## 繁體中文

### 1.2.5 紀錄已證明的事

1.2.5 在 LINE 聊天列表重現的 log 顯示：主控端 3 次點擊、被控端 3 組對應的 `[click]` 紀錄
（每次都有 down + up，`b=1`，沒有遺失也沒有重複被拒）、RTT 1–4 ms、`inject_fail=0`，且
`late=0 hold=0`（點擊前後都沒有移動封包）。第一次點擊落在有效的 LINE 聊天列矩形內（該列
305×71，點擊位置在列內），游標在點擊前已靜止 90 ms。也就是說，LAN-KVM 已把點擊正確送達並
注入，但應用程式沒有反應。

### 修改內容

- **更乾淨的注入事件**：被控端滑鼠與鍵盤 `SendInput` 事件的 `dwExtraInfo` 改為 0（不再帶
  自訂 `LKVM` 標記），讓應用程式與框架的輸入檢查看到與硬體輸入相同的事件。
- **注入執行緒桌面附加**：注入執行緒現在在所有桌面（不再只有 Winlogon）都會以
  `SetThreadDesktop` 明確附加到與 worker 相同的作用中輸入桌面。`OpenInputDesktop` 會先要求
  `DESKTOP_JOURNALPLAYBACK`（桌面拒絕時退回原本的存取遮罩）；Windows 對不在作用中輸入桌面
  且沒有 journal playback 存取權的執行緒，會默默忽略 `SendInput`。
- **實際注入點診斷**：每個按鍵事件現在會在注入執行緒真正呼叫 `SendInput` 前記錄
  `[inject]`：實際游標位置、游標下的 child/root 視窗、前景視窗、前景執行緒的
  active／focus／capture 視窗與 GUI flags、`SendInput` 結果與錯誤碼。接收執行緒的
  `[click]` 行也記錄相同欄位（外加 `seq`、`waited`、`since_move`）。之後的 log 可以立即區分：
  - 點擊根本沒到被控端／被去重（沒有 `[click]` 或沒有 `[inject]`）；
  - 注入到不同視窗或座標（`under`／`fg`／`active`／`capture` 不符）；
  - `SendInput` 被拒（`ok=0 err=...`）；
  - OS 已接受點擊（`ok=1`）但應用程式忽略（`under` 是預期視窗、沒有 capture 不符）。

### 請以系統管理員權限安裝

請**以系統管理員權限**執行 `LAN-KVM-Setup-1.2.6.exe`（右鍵 →「以系統管理員身分執行」，
或 UAC 按「是」）。

### 本機驗證

- `cargo test --workspace`（16 個 app 測試、12 個 service 測試）與
  `cargo clippy --workspace --all-targets -- -D warnings` 通過。
- Release 建置的 smoke test 回報版本 `1.2.6`。

### 檔案

```
LAN-KVM-Setup-1.2.6.exe
size   3,168,250 bytes
SHA256 AEE5EC9C7C4A474B2EF46C78E2857075D6B453712F5A3116570148EED0453D21
```

### 測試方式

1. 兩台都**以系統管理員權限**安裝 1.2.6。
2. 重複 LINE 聊天列表測試（以及前景 Excel 項目／背景視窗標題列測試）。
3. 若第一次點擊仍失敗，請記下**本機時間（時:分:秒）**並收集紀錄。新的 `[inject]` 行是實際
   注入點狀態，可直接看出真正的游標／視窗／焦點／capture 狀態，以及 `SendInput` 是否接受
   該事件，不必再靠猜測。
