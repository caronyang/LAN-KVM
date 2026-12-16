# LAN-KVM 1.2.7

> Released 2026-12-16 · English | [繁體中文](#繁體中文)

## English

### A simpler, direct input path

1.2.2 fixed the old "unexplained click turns into a drag / stuck button" problem with a
release-only button mask plus a 250 ms grace. That protection is kept. Versions 1.2.3–1.2.6
then added successive timing layers to chase occasional first-click misses: a 4 ms sleep plus
flush in the master sender for every click, an 8 ms client click settle that also held
post-click motion, client sequence reordering, three button copies, and extra diagnostics.
Those layers were an over-correction: they made every click slower and more stateful, while
the 1.2.6 log showed the click reached the right window at the right position and `SendInput`
returned success. Mature open-source software KVMs (Deskflow, Lan Mouse) use the simpler
direct model instead.

### What changed

- **Strict FIFO capture on the master**: the low-level mouse hook now posts button and wheel
  events (`PostMessageW`) to the raw-input window instead of sending them directly. They share
  the same thread FIFO message queue as `WM_INPUT`, so every motion before a click is turned
  into a Motion event before the Button event. The sender only coalesces motion events that
  are already queued behind the current one and never sleeps or guesses.
- **Absolute pointer tracking**: the client reports its virtual-desktop bounds (`Screen`
  packet). The master tracks the remote pointer in absolute pixels and sends `MotionAbs`
  packets with absolute x/y plus the raw delta used for edge push-back. Motion bypasses the
  client's Windows pointer acceleration and does not depend on a delayed/lost motion packet
  being replayed.
- **Exact click anchor**: every Button packet carries the master's tracked absolute target
  (`FLAG_BUTTON_POS`). The client snaps the pointer to that exact point immediately before
  injecting the button (`SendInput` absolute move, with a `SetCursorPos` correction for any
  1 px normalization rounding). A delayed or lost motion packet can no longer shift a click.
- **No artificial client click delay**: removed `InputQueue`, the 8 ms `CLICK_SETTLE`, the
  zero-timeout socket peek, and click-move diagnostics from 1.2.5. Motion, Button, Key and
  Wheel are injected immediately; duplicate button copies are still ignored by sequence
  number.
- **Drag safety kept**: the release-only button mask (250 ms up-grace) is still carried in
  absolute motion flags, and held buttons/keys are released on control end, desktop switch,
  and exit. This keeps the 1.2.2 fix that stops clicks becoming drags.
- **Compatibility fallback**: if the client does not send `Screen` (an older client), the
  master keeps the 1.2.6 relative-motion behavior; a 1.2.7 client still accepts relative
  motion from an older master. Install 1.2.7 on both machines for the absolute path.

### Log changes

- Master: `[master] pointer mode=absolute bounds=...` or `relative`, `[master] client screen
  bounds ...`, and `[click] seq=... b=... down=... mode=abs/rel pos=(x, y)`.
- Client: `[click] seq=... b=... down=... target=(x, y)` or `target=rel`, `[inject] ...
  snap=ok/fail` when the cursor was corrected, and `[net] ... abs=<count>`.
- Removed the 1.2.5/1.2.6 `[click-move]`, `late/hold`, `pre/post` diagnostics that belonged
  to the removed timing layers.

### Install as administrator

Run `LAN-KVM-Setup-1.2.7.exe` **as administrator** (right-click → *Run as administrator*, or
accept the UAC prompt). Install it on both machines.

### Verified locally

- `cargo test --workspace` (16 app tests, 10 service tests, 5 platform tests, and the other
  workspace crates) and `cargo clippy --workspace --all-targets -- -D warnings` pass.
- Release build reports file/product version `1.2.7.0`; `installer\build.cmd` completed with
  `ISCC_EXIT=0`.
- Installer copied to the desktop and hash re-checked.

### Files

```
LAN-KVM-Setup-1.2.7.exe
size   3,166,986 bytes
SHA256 8CF80BD146291F98FCAC1A1A2585504DC9D4FC6E197D380C8F5CB907C80A565A
```

### How to test

1. Install 1.2.7 **as administrator** on both machines.
2. Click foreground items once (Excel cells, LINE chat rows, browser controls) including
   immediately after moving the pointer: the first click should act at once.
3. Click taskbar icons and window close buttons once each; they should respond on the first
   click when aimed at the icon/button.
4. Drag a window or file selection for several seconds: the drag must stay smooth and must
   not turn a click into a drag or drop early.
5. Take consecutive Snipping Tool captures: each new snip overlay should start and drag
   normally; if a drag starts while the previous overlay is still closing, wait for the new
   overlay (or press the snip hotkey again).
6. If a first click still fails, note the local time (`HH:MM:SS`) and collect logs. The
   master `[click] mode=abs pos=...` and client `[click] target=...` / `[inject]` lines will
   show the tracked target, the actual cursor, window state and `SendInput` result.

---

## 繁體中文

### 更簡單的直接輸入路徑

1.2.2 以「按鍵遮罩只負責放開＋250 ms grace」修好舊的「莫名單擊變拖拉／按鍵卡住」問題，
這個保護保留。但 1.2.3–1.2.6 為了追偶發第一次點擊失效，層層加上計時補償：主控端每次
點擊 `sleep 4 ms`＋flush、被控端 8 ms 點擊暫留（連點擊後的移動一起卡住）、依序號重排、
按鍵連送 3 份與更多診斷。這些是矯枉過正，讓每次點擊更慢、狀態更多；1.2.6 log 已顯示
按鍵到達正確視窗的正確位置且 `SendInput` 成功。成熟開源軟體 KVM（Deskflow、Lan Mouse）
採用的是更簡單的直接模型。

### 修改內容

- **主控端嚴格 FIFO 擷取**：低階滑鼠 hook 改以 `PostMessageW` 把按鍵／滾輪送到 raw
  input 視窗，與 `WM_INPUT` 共用同一執行緒 FIFO 訊息佇列；點擊前的所有移動一定先變成
  Motion 事件，Button 才進佇列。sender 只合併已在目前事件後面排隊的連續 Motion，不再
  sleep 或猜測等待。
- **絕對游標追蹤**：被控端回報虛擬桌面 bounds（`Screen` 封包）。主控端以絕對像素追蹤
  遠端游標，送出 `MotionAbs`（絕對 x/y＋邊界推回用的 raw 位移）。移動不受被控端
  Windows 滑鼠加速影響，也不必靠重播延遲或遺失的移動封包。
- **精確點擊定位**：每個 Button 封包帶主控端追蹤的絕對目標（`FLAG_BUTTON_POS`）；被控端
  注入前先校正游標到該點（絕對 `SendInput`，必要時 `SetCursorPos` 修正 1 px 正規化
  誤差）。移動封包延遲或遺失都不會再讓點擊偏掉。
- **移除被控端人工點擊延遲**：移除 1.2.5 的 `InputQueue`、8 ms `CLICK_SETTLE`、零逾時
  socket 預讀與 click-move 診斷；移動、按鍵、鍵盤、滾輪收到即注入，按鍵重複副本仍以
  序號忽略。
- **保留拖拉安全**：只負責放開的按鍵遮罩（250 ms up-grace）仍內嵌在絕對移動 flags；
  控制結束、桌面切換、退出時釋放按住的按鍵與按鍵。1.2.2 防止單擊變拖拉的修正保留。
- **相容退回**：被控端沒有送 `Screen`（舊版被控端）時主控端維持 1.2.6 的相對移動；
  1.2.7 被控端也可以接受舊主控端的相對移動。兩台都安裝 1.2.7 才走絕對座標路徑。

### log 變更

- 主控端：`[master] pointer mode=absolute bounds=...` 或 `relative`、
  `[master] client screen bounds ...`、`[click] seq=... b=... down=... mode=abs/rel pos=(x, y)`。
- 被控端：`[click] seq=... b=... down=... target=(x, y)` 或 `target=rel`、有校正時
  `[inject] ... snap=ok/fail`、`[net] ... abs=<次數>`。
- 移除屬於已移除計時層的 1.2.5／1.2.6 `[click-move]`、`late/hold`、`pre/post` 診斷。

### 請以系統管理員權限安裝

請**以系統管理員權限**執行 `LAN-KVM-Setup-1.2.7.exe`（右鍵 →「以系統管理員身分執行」，
或 UAC 按「是」），兩台都要安裝。

### 本機驗證

- `cargo test --workspace`（16 個 app 測試、10 個 service 測試、5 個 platform 測試與其他
  workspace crate 測試）與 `cargo clippy --workspace --all-targets -- -D warnings` 通過。
- Release 建置檔案／產品版本為 `1.2.7.0`；`installer\build.cmd` 完成且 `ISCC_EXIT=0`。
- 安裝檔已複製到桌面並重新核對 hash。

### 檔案

```
LAN-KVM-Setup-1.2.7.exe
size   3,166,986 bytes
SHA256 8CF80BD146291F98FCAC1A1A2585504DC9D4FC6E197D380C8F5CB907C80A565A
```

### 測試方式

1. 兩台都**以系統管理員權限**安裝 1.2.7。
2. 前景視窗項目（Excel 儲存格、LINE 聊天列、瀏覽器控制項）移動游標後立即點一次：
   第一次就要生效。
3. 分別點工作列圖示與視窗關閉按鈕一次：對準圖示／按鈕時第一次就要有反應。
4. 拖拉視窗或選取檔案數秒：拖拉要順暢，不能把單擊變成拖拉或提前放開。
5. 連續做螢幕截圖：每次新的截圖 overlay 都要能正常起始與拖拉；若在上一次 overlay 還在
   關閉時就開始拖，請等新 overlay 出現或再按一次截圖熱鍵。
6. 若第一次點擊仍失敗，請記下**本機時間（時:分:秒）**並收集 log。主控端
   `[click] mode=abs pos=...` 與被控端 `[click] target=...`／`[inject]` 會顯示追蹤目標、
   實際游標、視窗狀態與 `SendInput` 結果。
