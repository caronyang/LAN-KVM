# LAN-KVM 1.1.18

> Released 2026-12-04 · English | [繁體中文](#繁體中文)

## English

### What's new

Folder transfers now show an **always-on-top progress window** in the bottom-right corner:

- while receiving: `Receiving folder — Received 1,024 / 3,680 MB`
- when done: `Folder received — Paste is ready now`, a short beep, and the window stays for
  9 seconds
- on failure: a red bar with `Folder receive failed — See app.log`

The sender shows the same window (`Sending folder — Sent …`) so both machines have a visible
signal. The window appears for transfers of 128 MB or more; smaller folders finish almost
instantly.

### Why 1.1.17 still looked unchanged

The 1.1.17 stream worked end to end. The collected log shows the receiver finishing after
220.7 seconds:

```
[01:44:07] clipboard tree: receiving 10835 files, 3499 dirs, 3679.7 MB -> ...
[01:45:51] clipboard tree: received 2050/3680 MB
[01:47:48] clipboard received: tree (10835 files, 3499 dirs, 3858415816 bytes) -> ...
           [DataObject, Shell IDList Array, CF_HDROP, ...] (applied in 220.7s)
```

The log was collected around 1.0 GB, before the transfer finished; pasting then still used the
previous clipboard (the installer). There was no visible countdown, so it was impossible to
tell when it became safe to paste. 1.1.18 fixes that.

### What changed

- New `progress.rs`: a borderless, topmost, non-activating window drawn with GDI. It shows a
  title, a detail line and a progress bar; failures use a red bar.
- Receive progress updates every 128 MB (sender and receiver), so the window moves every few
  seconds instead of every ~30 seconds.
- The completion message stays for 9 seconds and plays a short beep; the tray balloon is still
  shown for transfers of 512 MB or more.
- The window text follows the app language (`zh` / `en`).
- A hidden `--progress-test` flag renders a demo window, useful for support and for checking
  that notifications are visible on a given desktop.

### Verified locally

- The window renders correctly at the bottom-right of the work area (screenshot checked) with
  the title, byte counter and progress bar.
- `cargo test --workspace` and `cargo clippy --workspace --all-targets -- -D warnings` pass.
- The 1.1.17 streaming loopback test (nested tree with a 2.5 MB file) still passes.

### Files

```
LAN-KVM-Setup-1.1.18.exe
size   2,915,359 bytes
SHA256 1281B1D5210A806557CFEB790D19FB5EAA3374F030F7516716F2BFDA10D80F76
```

### How to test

1. Install 1.1.18 on **both** machines.
2. On B, copy the same large folder.
3. On A, watch the bottom-right window. Wait until it says **Folder received — Paste is ready
   now** (about 3–4 minutes for 3.7 GB), then paste.
4. The first paste should create the full tree, including empty folders.
5. If the window never appears, the transfer is under 128 MB or the app is not running; check
   `app.log` for `clipboard tree: receiving …`.

---

## 繁體中文

### 新功能

目錄傳送現在會在螢幕右下角顯示**置頂進度視窗**：

- 接收中：`正在接收資料夾 — 已接收 1,024 / 3,680 MB`
- 完成：`資料夾已接收 — 現在可以貼上了`，發出提示音，視窗停留 9 秒
- 失敗：紅色進度條與 `資料夾接收失敗 — 詳情請看 app.log`

傳送端也會顯示同一個視窗（`正在傳送資料夾 — 已傳送 …`），兩台都有明確指示。
128 MB 以上的傳送才會顯示；較小的目錄幾乎瞬間完成。

### 為什麼 1.1.17 看起來還是一樣

1.1.17 的串流其實完整成功。收集到的 log 顯示接收端在 220.7 秒後完成：

```
[01:44:07] clipboard tree: receiving 10835 files, 3499 dirs, 3679.7 MB -> ...
[01:45:51] clipboard tree: received 2050/3680 MB
[01:47:48] clipboard received: tree (10835 files, 3499 dirs, 3858415816 bytes) -> ...
           [DataObject, Shell IDList Array, CF_HDROP, ...] (applied in 220.7s)
```

log 是在約 1.0 GB 時收集的，傳送還沒結束；那時貼上當然還是上一個剪貼簿（安裝檔）。
因為沒有任何可見的進度，使用者無法知道什麼時候可以貼。1.1.18 補上這個指示。

### 修改內容

- 新增 `progress.rs`：用 GDI 繪製的無邊框、置頂、不搶焦點視窗，包含標題、說明與進度條；
  失敗時進度條變紅色。
- 傳送端與接收端每 128 MB 更新一次進度，視窗每隔幾秒就會動，而不是約 30 秒才跳一次。
- 完成訊息停留 9 秒並發出提示音；512 MB 以上仍會顯示系統匣通知。
- 視窗文字跟隨 app 語言（`zh` / `en`）。
- 隱藏的 `--progress-test` 參數會顯示測試視窗，方便確認通知在該桌面是否可見。

### 本機驗證

- 已用螢幕截圖確認視窗在右下角工作區內正確顯示標題、位元組計數與進度條。
- `cargo test --workspace` 與 `cargo clippy --workspace --all-targets -- -D warnings` 通過。
- 1.1.17 的串流 loopback 測試（含 2.5 MB 檔案）仍通過。

### 檔案

```
LAN-KVM-Setup-1.1.18.exe
size   2,915,359 bytes
SHA256 1281B1D5210A806557CFEB790D19FB5EAA3374F030F7516716F2BFDA10D80F76
```

### 測試方式

1. 兩台都安裝 1.1.18。
2. 在 B 複製同一個大型目錄。
3. 在 A 看右下角視窗，等到出現 **資料夾已接收 — 現在可以貼上了**（3.7 GB 約 3–4 分鐘）
   再貼上。
4. 第一次貼上應建立完整目錄樹，包含空目錄。
5. 若視窗一直沒出現，代表目錄小於 128 MB 或 app 沒在執行；可看 `app.log` 的
   `clipboard tree: receiving …`。
