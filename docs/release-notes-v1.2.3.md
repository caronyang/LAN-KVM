# LAN-KVM 1.2.3

> Released 2026-12-16 · English | [繁體中文](#繁體中文)

## English

### Fix: clicks landing at the previous cursor position

Some clicks did nothing on the first try: an item in a foreground window (for example an
online Excel sheet) needed a second click to get focus, and a background window's title bar
needed two or three clicks to come to the front. This happened in both directions and looked
like the click was simply lost.

It was not packet loss, Windows activation, or hardware. The logs showed RTT 1-3 ms, no
`inject failed` / `SendInput failed`, and no sustained stalls. The problem was **ordering**:

- The master coalesces raw mouse motion and sends it every 4 ms, but sent a Button event
  immediately. The last raw motion could still be queued on the main thread while the Button
  packet was already on the wire, so the client injected the click at the *previous* cursor
  position.
- 1.2.2's button-mask recovery made it worse: a Motion packet could press a button before that
  packet's motion was applied, pressing at the old position again.

### What changed

- The master now flushes pending motion before every Button and Wheel event, waits 6 ms for
  the main thread to process queued raw input, flushes again, and only then sends the button.
  A click lands where the pointer is, not where it was.
- The client queues the Motion event before reconciling button state.
- The button mask is now **release-only**: it releases a held button after the mask has stayed
  "up" for 250 ms, so a lost up packet cannot leave a drag stuck, but it never presses a
  button. Presses come only from explicit Button packets sent after the motion.
- Explicit button events are de-duplicated; buttons already held when control starts are
  replayed as explicit events after the Switch.

### Install as administrator

Run `LAN-KVM-Setup-1.2.3.exe` **as administrator** (right-click → *Run as administrator*, or
accept the UAC prompt).

### Verified locally

- `cargo test --workspace` (16 app tests, 7 service tests) and
  `cargo clippy --workspace --all-targets -- -D warnings` pass.
- New tests cover button de-duplication and mask release-only behaviour.

### Files

```
LAN-KVM-Setup-1.2.3.exe
size   3,163,617 bytes
SHA256 D8945D1AA95F4C3833D701339BB2607FF80B9AABF5E0B0E2A6C41AD9554B780C
```

### How to test

1. Install 1.2.3 as administrator on both machines.
2. From A, control B. Click items in a foreground window (online Excel, Explorer, a browser)
   once: the item should get focus on the first click.
3. Open two overlapping windows; click the background window's title bar once: it should come
   to the front immediately. Repeat with several windows.
4. Drag a window or file selection for several seconds to confirm drags still work and are
   not released early.
5. Repeat the other direction (B controlling A) if the roles are reversed.

---

## 繁體中文

### 修正：點擊落在舊的游標位置

有些點擊第一次沒反應：前景視窗裡的項目（例如線上 Excel 的儲存格）要點第二次才取得 focus；
背景視窗的標題列要點 2～3 次才到前景。兩個方向都會發生，看起來像點擊被吃掉了。

這不是封包遺失、Windows 啟用行為或硬體問題。log 顯示 RTT 1–3 ms、沒有
`inject failed` / `SendInput failed`、沒有持續停頓。真正的原因是**送出順序**：

- 主控端把 raw mouse motion 每 4 ms 合併送出，但 Button 事件一收到就立刻送。最後一個
  移動可能還排在主執行緒的佇列中，Button 封包就已經到達被控端，於是點擊被注入在
  **上一個游標位置**。
- 1.2.2 的按鍵遮罩補按讓問題更明顯：Motion 封包會在該移動套用之前就先按下按鍵，又按在
  舊位置。

### 修改內容

- 主控端在每個 Button 與 Wheel 事件前先送出待送移動，等 6 ms 讓主執行緒處理排隊中的
  raw input，再送出一次移動，最後才送按鍵／滾輪。點擊會落在游標目前的位置。
- 被控端先把 Motion 事件排入注入佇列，再處理按鍵狀態。
- 按鍵遮罩改為**只負責放開**：遮罩連續 250 ms 顯示放開後，才釋放仍按住的按鍵，避免
  遺失 up 封包造成卡住；但不再由遮罩按下按鍵。按下只來自移動之後送出的明確 Button 封包。
- 明確的 Button 事件會去重；控制開始前就已按住的按鍵，會在 Switch 之後以明確事件重送。

### 請以系統管理員權限安裝

請**以系統管理員權限**執行 `LAN-KVM-Setup-1.2.3.exe`（右鍵 →「以系統管理員身分執行」，
或 UAC 按「是」）。

### 本機驗證

- `cargo test --workspace`（16 個 app 測試、7 個 service 測試）與
  `cargo clippy --workspace --all-targets -- -D warnings` 通過。
- 新增單元測試涵蓋明確按鍵去重與遮罩只放開的行為。

### 檔案

```
LAN-KVM-Setup-1.2.3.exe
size   3,163,617 bytes
SHA256 D8945D1AA95F4C3833D701339BB2607FF80B9AABF5E0B0E2A6C41AD9554B780C
```

### 測試方式

1. 兩台都**以系統管理員權限**安裝 1.2.3。
2. 從 A 控制 B，在前景視窗（線上 Excel、Explorer、瀏覽器）的項目上單擊一次：應該第一次
   就取得 focus。
3. 開兩個重疊視窗，對背景視窗標題列單擊一次：應立刻到前景。多試幾組視窗。
4. 在 B 拖拉視窗或選取檔案數秒：拖拉仍要順暢，不能被提前放開。
5. 若角色互換，反向（B 控制 A）再測一次。
