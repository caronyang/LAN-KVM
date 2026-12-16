# LAN-KVM 1.2.4

> Released 2026-12-16 · English | [繁體中文](#繁體中文)

## English

### Fix: residual first-click misses

1.2.3 made clicks land at the current pointer much more reliably, but repeated testing still
sometimes showed a first click doing nothing. The logs showed healthy RTT (1-4 ms), no
`inject failed` / `SendInput failed`, and no sustained stalls, so this was not hardware or
packet loss of motion. Two small timing gaps remained:

- After the master sent a Button packet, the last raw-input `WM_INPUT` could still be queued
  on the main thread; the remaining motion was sent a few milliseconds *after* the click, so
  the click was injected at the previous position.
- During a brief network hiccup a button packet could be lost. 1.2.3 no longer presses buttons
  from the recovery mask, so a lost press became a missing click.

### What changed

- The client now briefly holds explicit button events (**8 ms**) before injecting them. Any
  Motion packet that arrives in that window is applied first, so the click lands at the new
  cursor position. Key/Wheel events flush pending buttons in order; Switch/Release clear them.
- The master sends each button packet **three times** with the same sequence number. The
  client tracks the last applied button sequence and ignores duplicate or stale copies, so
  retransmission cannot create a ghost click or a stuck button.
- `flush_pending_motion` only updates the 4 ms motion timer when it actually sent motion.
  Motion still pending after a click is now sent on the next loop iteration instead of waiting
  for the coalescing tick.
- Diagnostic counters were added to the 5-second `[net]` lines: the master reports
  `btn/pre/post` (buttons sent, motion flushed before/after the settle wait) and the client
  reports `btnpkts/late` (button packets received, motions applied while a click was held).

### Install as administrator

Run `LAN-KVM-Setup-1.2.4.exe` **as administrator** (right-click → *Run as administrator*, or
accept the UAC prompt).

### Verified locally

- `cargo test --workspace` (16 app tests, 9 service tests) and
  `cargo clippy --workspace --all-targets -- -D warnings` pass.
- New tests cover button sequence de-duplication and the client click-settle window.

### Files

```
LAN-KVM-Setup-1.2.4.exe
size   3,164,092 bytes
SHA256 41DE1026134087E1D67107058AFCFA1ACD9844D3F1F3D0285C47D36355C630B0
```

### How to test

1. Install 1.2.4 as administrator on both machines.
2. Repeat the previous test: click items in a foreground window (online Excel, Explorer, a
   browser) once; the item should get focus on the first click.
3. Open two overlapping windows; click the background window's title bar once; it should come
   to the front immediately. Repeat several times.
4. Drag a window or file selection for several seconds to confirm drags are smooth and not
   released early.
5. If a first click still fails, collect logs: the `[net]` line now shows `btn/pre/post` and
   `btnpkts/late`, and the app/engine logs will show whether the click had late motion or was
   lost on the network.

---

## 繁體中文

### 修正：偶發的第一次點擊失效

1.2.3 讓點擊落在目前游標位置的成功率大幅提高，但反覆測試時偶爾還是會第一次點擊沒反應。
log 顯示 RTT 1–4 ms、沒有 `inject failed` / `SendInput failed`、沒有持續停頓，所以不是
硬體，也不是移動封包遺失。剩下兩個很小的時序缺口：

- 主控端送出 Button 封包後，最後一個 raw input `WM_INPUT` 可能還排在主執行緒佇列中；
  剩下的移動在點擊之後幾毫秒才送出，點擊就被注入在上一個位置。
- 網路短暫停頓時 Button 封包可能遺失。1.2.3 已不再用遮罩補按，遺失的按下就變成
  點擊沒反應。

### 修改內容

- 被控端把明確的按鍵事件暫留 **8 ms** 再注入；這段期間到達的 Motion 封包會先套用，
  點擊便落在新的游標位置。Key／Wheel 會先依序 flush 待送的按鍵；Switch／Release 會清除。
- 主控端把每個按鍵封包**連送 3 份**，共用同一個序號。被控端記錄最後套用的按鍵序號，
  忽略重複或過期的副本，因此重送不會造成幽靈點擊或卡住的按鍵。
- `flush_pending_motion` 只有在實際送出移動時才更新 4 ms 計時器。點擊後仍待送的移動會
  在下一個迴圈立刻送出，不再等合併週期。
- 5 秒 `[net]` 行加入診斷計數：主控端 `btn/pre/post`（送出按鍵數、等待前後 flush 的
  次數），被控端 `btnpkts/late`（收到按鍵封包數、按鍵暫留期間先套用的移動數）。

### 請以系統管理員權限安裝

請**以系統管理員權限**執行 `LAN-KVM-Setup-1.2.4.exe`（右鍵 →「以系統管理員身分執行」，
或 UAC 按「是」）。

### 本機驗證

- `cargo test --workspace`（16 個 app 測試、9 個 service 測試）與
  `cargo clippy --workspace --all-targets -- -D warnings` 通過。
- 新增測試涵蓋按鍵序號去重與被控端點擊暫留視窗。

### 檔案

```
LAN-KVM-Setup-1.2.4.exe
size   3,164,092 bytes
SHA256 41DE1026134087E1D67107058AFCFA1ACD9844D3F1F3D0285C47D36355C630B0
```

### 測試方式

1. 兩台都**以系統管理員權限**安裝 1.2.4。
2. 重複上次的測試：前景視窗（線上 Excel、Explorer、瀏覽器）項目單擊一次，應第一次就
   取得 focus。
3. 開兩個重疊視窗，對背景視窗標題列單擊一次，應立刻到前景；多試幾次。
4. 拖拉視窗或選取檔案數秒，確認拖拉順暢且不會提前放開。
5. 若第一次點擊仍失敗，請收集紀錄：`[net]` 行現在有 `btn/pre/post` 與 `btnpkts/late`，
   可看出點擊是否有晚到的移動或是在網路上遺失。
