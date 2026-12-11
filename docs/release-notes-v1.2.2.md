# LAN-KVM 1.2.2

> Released 2026-12-11 · English | [繁體中文](#繁體中文)

## English

### Fix: clicks turning into drags, and laggy movement on the controlled machine

Input travels over UDP, which does not retransmit. When a button-up packet was lost (or control
was released between the down and the up), the controlled machine kept the mouse button held.
Every later movement then became a drag, and moving felt sticky. The old release path freed
keyboard keys only, never mouse buttons.

### What changed

- Motion and ping packets now carry the master's pressed-button mask
  (`FLAG_BUTTON_STATE`; bits for left, right, middle, X1, X2).
- The master tracks the physical buttons in the hook, seeds them from `GetAsyncKeyState` when
  control starts (so a button held across the edge is respected), and clears them on release.
- The controlled machine presses immediately when the mask says a button is down (a lost
  down is replayed), but releases a button only after the mask has stayed "up" for 250 ms.
  A real drag keeps the button down the whole time, so it is never cut off.
- The injector (including the Winlogon helper) tracks the buttons it injected and releases
  them on control end, desktop switch and process exit.
- New unit test covers: immediate press, no release during a drag, release after the grace,
  and replay of a lost down.

### Install as administrator

Run `LAN-KVM-Setup-1.2.2.exe` **as administrator** (right-click → *Run as administrator*, or
accept the UAC prompt).

### Verified locally

- `cargo test --workspace` (16 app tests, 6 service tests) and
  `cargo clippy --workspace --all-targets -- -D warnings` pass.

### Files

```
LAN-KVM-Setup-1.2.2.exe
size   3,163,581 bytes
SHA256 238B727E0A255CFB60FA17B87D3282C8BFF7D0484F9DED467660723CCEF24B6F
```

### How to test

1. Install 1.2.2 as administrator on both machines.
2. From A, control B. Click many times in a row, then immediately move the pointer: it must
   never drag unless you keep the button held.
3. Drag a window or a file selection on B for several seconds: the drag must stay smooth and
   must not be released early.
4. If movement still stutters, collect logs on B (`session.log` has
   `[net] rx=… max_gap=…ms`) and on A (`[net]` line from the engine log).

---

## 繁體中文

### 修正：被控端單擊變拖拉、移動卡卡的

輸入走 UDP，沒有重傳。Button up 封包遺失（或在按下與放開之間控制權被收回）時，
被控端會一直停留在「按鍵按住」狀態，之後的每次移動都變成拖拉，感覺很黏。
舊的 Release 只釋放鍵盤按鍵，從來沒有釋放滑鼠按鍵。

### 修改內容

- Motion 與 Ping 封包現在會帶上主控端按下的按鍵遮罩（`FLAG_BUTTON_STATE`；
  左、右、中、X1、X2 各一個 bit）。
- 主控端在 hook 追蹤實體按鍵，控制開始時用 `GetAsyncKeyState` 補齊（跨邊界前就按住的鍵
  也會被尊重），結束控制時歸零。
- 被控端在遮罩顯示按下時立即補按（遺失的 down 會重送），但只有在遮罩連續 250 ms
  顯示「放開」後才釋放。正常拖拉全程都是按下，所以不會被瞬間打斷。
- injector（含 Winlogon helper）會追蹤自己注入的按鍵，在控制結束、桌面切換與程式退出時
  一律釋放。
- 新增單元測試：立即按下、拖拉中不釋放、超過 grace 才放開、遺失的 down 會補上。

### 請以系統管理員權限安裝

請**以系統管理員權限**執行 `LAN-KVM-Setup-1.2.2.exe`（右鍵 →「以系統管理員身分執行」，
或 UAC 按「是」）。

### 本機驗證

- `cargo test --workspace`（16 個 app 測試、6 個 service 測試）與
  `cargo clippy --workspace --all-targets -- -D warnings` 通過。

### 檔案

```
LAN-KVM-Setup-1.2.2.exe
size   3,163,581 bytes
SHA256 238B727E0A255CFB60FA17B87D3282C8BFF7D0484F9DED467660723CCEF24B6F
```

### 測試方式

1. 兩台都**以系統管理員權限**安裝 1.2.2。
2. 從 A 控制 B，連續單擊多次後立刻移動游標：除非一直按住按鍵，否則不應出現拖拉。
3. 在 B 拖拉視窗或選取檔案數秒：拖拉要順暢，不能被提前放開。
4. 若移動仍會卡，請在 B 收集紀錄（`session.log` 有 `[net] rx=… max_gap=…ms`），
   A 的 engine log 也有 `[net]` 統計行。
