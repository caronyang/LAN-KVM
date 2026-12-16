# LAN-KVM 1.2.5

> Released 2026-12-16 · English | [繁體中文](#繁體中文)

## English

### Fix: remaining rare first-click misses

1.2.4's log showed the network was healthy (RTT 1-4 ms), no `inject failed` /
`SendInput failed`, and every button packet was received (the client received about three times
the master's button count, matching the three copies sent). The remaining misses came from how
the client applied motion around the 8 ms click delay:

- Every motion that arrived during the 8 ms settle window was applied **before** the click. That
  included motion the user made **after** clicking (already moving toward the next item), which
  pushed the click past its intended target.
- At the deadline, a Motion datagram that had already arrived could still be waiting in the
  socket buffer while the due Button was applied first.
- A stale button-mask grace could release a new explicit press early when the mask had already
  been "up" for a long time before the press.

### What changed

- **Sequence-ordered client input queue**: Motion, Button, Key and Wheel events are ordered by
  the master's packet sequence number. A Button is held for 8 ms; a Motion sent before the click
  (lower sequence) is applied before it even if it arrives late, while a Motion sent after the
  click (higher sequence) waits until the click has been injected and cannot shift it.
- Before a due click is applied, the client checks the socket with a zero-timeout `select` and
  reads any already-arrived datagrams so they are sequence-ordered first.
- `ButtonSync::button` marks an explicit press as an observed "down" sample, so a subsequent
  mask "up" starts a fresh 250 ms grace instead of using a stale timestamp.
- **Per-click diagnostics**: both sides now log `[click] seq=... b=... down=...`. The master logs
  `pre`/`post` motion flushes; the client logs the cursor position, wait time, time since the
  last motion, and foreground window handle/class. The client also logs the first motion applied
  within 80 ms after a click as `[click-move]`. The 5-second `[net]` line now reports `late`
  (pre-click motion ordered before a pending click) and `hold` (post-click motion held behind a
  click).

### Install as administrator

Run `LAN-KVM-Setup-1.2.5.exe` **as administrator** (right-click → *Run as administrator*, or
accept the UAC prompt).

### Verified locally

- `cargo test --workspace` (16 app tests, 12 service tests) and
  `cargo clippy --workspace --all-targets -- -D warnings` pass.
- New tests cover pre-click late motion ordered before the click, post-click motion held behind
  the click, and stale mask grace not releasing a fresh press.
- Release build smoke test reports version `1.2.5`.

### Files

```
LAN-KVM-Setup-1.2.5.exe
size   3,167,263 bytes
SHA256 2B121E067191DFBE2C3E1151457E8BDD0EBE37E7862142DFE4FB33B7B8C44A38
```

### How to test

1. Install 1.2.5 **as administrator** on both machines.
2. Repeat the previous test: click items in a foreground window (online Excel, Explorer, a
   browser) once; the item should get focus on the first click, including when moving quickly.
3. Open two overlapping windows; click the background window's title bar once; it should come
   to the front immediately. Repeat several times.
4. Drag a window or file selection for several seconds to confirm drags are still smooth and not
   released early.
5. If a first click still fails, note the approximate **local time (HH:MM:SS)** of the failed
   click and collect logs. The `[click]` lines on both machines and `[click-move]` on the client
   will show whether the click reached the client, where the cursor was, and whether motion
   happened right after it.

---

## 繁體中文

### 修正：剩餘的偶發第一次點擊失效

1.2.4 的 log 顯示網路正常（RTT 1–4 ms）、沒有 `inject failed`／`SendInput failed`，而且每個
按鍵封包都有收到（被控端收到的按鍵封包約為主控端按鍵數的 3 倍，符合連送 3 份）。剩下的
失效來自被控端在 8 ms 點擊暫留期間套用移動的方式：

- 暫留期間到達的每個移動都會在點擊**之前**套用，包括使用者點擊**之後**已經往下一項移動
  的移動封包，於是點擊被推到目標之外。
- 到達期限時，已經到達的移動封包可能還排在 socket 緩衝區中，卻先套用了到期的按鍵。
- 若按鍵遮罩在這次按下之前已經長時間維持「放開」，過期的 grace 計時器可能提前放開新的
  明確按下事件。

### 修改內容

- **被控端依序號排序輸入佇列**：移動、按鍵、鍵盤與滾輪事件改以主控端封包序號排序。按鍵
  事件暫留 8 ms；點擊前送出的移動（序號較小）即使較晚到達仍會排在點擊前套用，點擊後送出
  的移動（序號較大）則會等點擊注入後才套用，不會把點擊往前推。
- 按鍵到期前，被控端會用零逾時 `select` 檢查 socket，先讀完已經到達的封包再依序號排序。
- `ButtonSync::button` 會把明確的按下標記為已觀察到的「按下」樣本；之後遮罩若顯示放開，
  會重新起算 250 ms grace，不再沿用過期時間戳記。
- **逐次點擊診斷**：兩端都會記錄 `[click] seq=... b=... down=...`。主控端記錄 `pre`／`post`
  移動 flush；被控端記錄游標位置、等待時間、距上次移動的時間，以及前景視窗代號與 class。
  被控端也會把點擊後 80 ms 內套用的第一個移動記為 `[click-move]`。5 秒 `[net]` 行新增
  `late`（點擊前移動排在待送點擊前）與 `hold`（點擊後移動暫留在點擊後）。

### 請以系統管理員權限安裝

請**以系統管理員權限**執行 `LAN-KVM-Setup-1.2.5.exe`（右鍵 →「以系統管理員身分執行」，
或 UAC 按「是」）。

### 本機驗證

- `cargo test --workspace`（16 個 app 測試、12 個 service 測試）與
  `cargo clippy --workspace --all-targets -- -D warnings` 通過。
- 新增測試涵蓋：點擊前晚到的移動排在點擊前、點擊後的移動暫留在點擊後、過期的遮罩 grace
  不會放開新的按下。
- Release 建置的 smoke test 回報版本 `1.2.5`。

### 檔案

```
LAN-KVM-Setup-1.2.5.exe
size   3,167,263 bytes
SHA256 2B121E067191DFBE2C3E1151457E8BDD0EBE37E7862142DFE4FB33B7B8C44A38
```

### 測試方式

1. 兩台都**以系統管理員權限**安裝 1.2.5。
2. 重複上次的測試：前景視窗（線上 Excel、Explorer、瀏覽器）項目單擊一次，應第一次就
   取得 focus，快速移動游標後點擊也要正常。
3. 開兩個重疊視窗，對背景視窗標題列單擊一次，應立刻到前景；多試幾次。
4. 拖拉視窗或選取檔案數秒，確認拖拉仍順暢且不會提前放開。
5. 若第一次點擊仍失敗，請記下失敗當下的**本機時間（時:分:秒）**再收集紀錄。兩台的
   `[click]` 行與被控端的 `[click-move]` 可看出點擊是否有送到被控端、當下游標在哪裡，
   以及點擊後是否馬上有移動。
