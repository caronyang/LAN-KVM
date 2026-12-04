# LAN-KVM 1.2.0

> Released 2026-12-04 · English | [繁體中文](#繁體中文)

## English

### Install as administrator

Run `LAN-KVM-Setup-1.2.0.exe` **as administrator** (right-click → *Run as administrator*, or
accept the UAC prompt). Without elevation the SYSTEM service, the files under `Program Files`
and the Explorer right-click / SendTo entries cannot be installed, and the app may fail to
start. Silent installs must also be run from an elevated PowerShell or Command Prompt.

### What's new

A new explicit action, **Send with LAN-KVM**, moves a folder or a large file to the peer
without changing normal copy/paste:

- Right-click a file or folder → **Send with LAN-KVM**.
- Multi-select → right-click → **Send to** → **LAN-KVM**.
- The transfer starts when you choose the action; both ends show the always-on-top progress
  window.
- The receiver writes the bundle and puts it on its clipboard, then says
  **Folder received — Paste is ready now**.
- Streaming limits: 16 GB / 200,000 entries; a single 650 MB file works.
- Normal Ctrl+C / Ctrl+V is unchanged from 1.1.15: 128 MB / 200 flat files and 128 MB /
  5,000 entries for a folder.

### Why a separate action

Copying a folder locally should not start a multi-GB network transfer. Explorer's paste
cannot wait minutes for a download either: Windows only gives the clipboard owner a couple of
seconds to render `CF_HDROP`, and Explorer's paste does not consume virtual-file
`FileContents` streams. The practical split is therefore:

- **Normal clipboard**: unchanged, immediate, small.
- **Explicit send**: user-initiated, streamed, large, with progress and a clear completion
  state.

This is close to what Mouse Without Borders does for single files (it pre-copies one file up
to 100 MB), but the explicit action also handles folders and multi-GB selections.

### What changed

- The 1.1.17 chunk protocol (`TreeStart` / `TreeChunk` / `TreeEnd` / `TreeAbort`) is now used
  only by the explicit action. The normal clipboard watcher still sends the legacy `Files` /
  `Tree` frames.
- New `POST /api/send-tree` endpoint and `--send-to` command-line mode. Explorer and SendTo
  launch `lankvm-app.exe --send-to <paths>`; the process forwards the selection to the running
  tray app and exits. Multiple verb invocations inside 350 ms are coalesced into one transfer.
- Installer registers the classic context-menu verb for `Directory` and `*`, plus a SendTo
  shortcut. The menu label follows the installer language.
- The progress window (1.1.18) is reused for the explicit send and receive.
- **Bundle cleanup**: only the bundle currently referenced by the clipboard is kept. When the
  clipboard moves to text or a different file set, and at app startup, older bundles are
  deleted. A `.lankvm-partial` marker protects an in-progress transfer; stale partials are
  removed after an hour. Repeated sends therefore do not accumulate disk space, and the
  streaming path uses fixed 1 MiB chunks so memory does not grow with the file size.
- Normal clipboard compatibility is preserved: 1.2.0 still talks to 1.1.15 for text, images,
  files and the legacy tree frame. The explicit stream requires 1.2.0 on both machines.

### Verified locally

- `cargo test --workspace` (15 app tests, including the TCP loopback stream test with a
  2.5 MB multi-chunk file) and `cargo clippy --workspace --all-targets -- -D warnings` pass.
- The installer compiles with the new registry/SendTo entries.

### Files

```
LAN-KVM-Setup-1.2.0.exe
size   2,924,273 bytes
SHA256 2E8C14DF47DD8509157E8CADEBAAC1B2FFB28D2C7B48C48D8519B3FDEE051041
```

### How to test

1. Install 1.2.0 **as administrator** on **both** machines.
2. Right-click a folder (or a 650 MB single file) → **Send with LAN-KVM**.
3. Watch the progress window on both machines. When the receiver says **Folder received —
   Paste is ready now**, paste on that machine.
4. Repeat with a multi-selection via **Send to → LAN-KVM**.
5. Confirm normal Ctrl+C on a small file still behaves as before (no automatic large transfer).
6. Check `%LOCALAPPDATA%\LAN-KVM\clipboard\`: after the clipboard changes to text, the old
   bundle should be gone; only the current bundle remains.

---

## 繁體中文

### 請以系統管理員權限安裝

請**以系統管理員權限**執行 `LAN-KVM-Setup-1.2.0.exe`（右鍵 →「以系統管理員身分執行」，
或 UAC 按「是」）。沒有提權會無法安裝 SYSTEM 服務、`Program Files` 下的檔案，以及
Explorer 右鍵／SendTo 項目，程式也可能無法啟動。無聲安裝同樣要在已提權的
PowerShell／命令提示字元執行。

### 新功能

新增一個明確的動作 **以 LAN-KVM 傳送**，可以在不改一般複製／貼上的情況下，把資料夾或大型
單檔送到另一台：

- 在檔案或資料夾上按右鍵 → **以 LAN-KVM 傳送**。
- 多選 → 右鍵 → **傳送到** → **LAN-KVM**。
- 按下動作才開始傳輸；兩端都會顯示置頂進度視窗。
- 接收端寫完後把 bundle 放進剪貼簿，顯示 **資料夾已接收／現在可以貼上了**。
- 串流上限：16 GB／200,000 個項目；650 MB 單檔也可以。
- 一般 Ctrl+C／Ctrl+V 與 1.1.15 完全相同：128 MB／200 個平面檔案，目錄 128 MB／
  5,000 個項目。

### 為什麼要拆成獨立動作

在本機複製資料夾不應該自動觸發幾 GB 的網路傳輸；而 Explorer 的貼上也無法等待幾分鐘的
下載：Windows 只給剪貼簿 owner 一兩秒渲染 `CF_HDROP`，Explorer 的貼上也不吃虛擬檔案的
`FileContents` 串流。因此實務上的切法就是：

- **一般剪貼簿**：維持原樣、立即、小量。
- **明確傳送**：使用者主動、串流、大量，有進度與明確完成狀態。

這接近 Mouse Without Borders 對單檔的做法（它會先複製一個 ≤100 MB 的檔案），但我們的
明確動作另外支援資料夾與 GB 級選取。

### 修改內容

- 1.1.17 的分塊協定（`TreeStart`／`TreeChunk`／`TreeEnd`／`TreeAbort`）現在只由明確動作
  使用；一般剪貼簿 watcher 仍送舊的 `Files`／`Tree` frame。
- 新增 `POST /api/send-tree` 與 `--send-to` 命令列模式。Explorer／SendTo 會執行
  `lankvm-app.exe --send-to <paths>`，把選取轉給常駐 app 後結束。350 ms 內多次 verb
  呼叫會合併成一次傳輸。
- 安裝程式註冊 `Directory` 與 `*` 的傳統右鍵選單，以及 SendTo 捷徑；選單文字跟隨安裝
  精靈語言。
- 沿用 1.1.18 的進度視窗。
- **Bundle 清理**：只保留目前剪貼簿引用的那一份。剪貼簿換成文字或另一組檔案、以及程式
  啟動時，會刪除舊 bundle。`.lankvm-partial` 標記保護進行中的傳輸；超過一小時的殘留
  半成品會刪除。因此重複傳送不會累積硬碟空間，串流本身固定使用 1 MiB 區塊，記憶體不會
  隨檔案大小成長。
- 一般剪貼簿仍與 1.1.15 相容；明確串流需要兩台都是 1.2.0。

### 本機驗證

- `cargo test --workspace`（15 個 app 測試，含 2.5 MB 多 chunk 的 TCP loopback 串流測試）
  與 `cargo clippy --workspace --all-targets -- -D warnings` 通過。
- 安裝程式已包含新的右鍵／SendTo 註冊並可編譯。

### 檔案

```
LAN-KVM-Setup-1.2.0.exe
size   2,924,273 bytes
SHA256 2E8C14DF47DD8509157E8CADEBAAC1B2FFB28D2C7B48C48D8519B3FDEE051041
```

### 測試方式

1. 兩台都**以系統管理員權限**安裝 1.2.0。
2. 在資料夾（或 650 MB 單檔）按右鍵 → **以 LAN-KVM 傳送**。
3. 看兩端的進度視窗；接收端出現「資料夾已接收／現在可以貼上了」再貼。
4. 用多選 → **傳送到 → LAN-KVM** 再測一次。
5. 確認一般 Ctrl+C 小檔案仍維持原本行為（不會自動觸發大傳輸）。
6. 檢查 `%LOCALAPPDATA%\LAN-KVM\clipboard\`：剪貼簿換成文字後，舊 bundle 應被刪除，
   只留下目前這一份。
