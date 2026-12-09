# LAN-KVM 1.2.1

> Released 2026-12-09 · English | [繁體中文](#繁體中文)

## English

### Fix: normal folder copy did nothing in 1.2.0

Copying a normal-sized folder with Ctrl+C in 1.2.0 produced no transfer at all. The log showed:

```
clipboard files: skipping non-file C:\...\normal-folder
clipboard skipped: no readable files
```

The whole-tree frame builder from 1.1.15 had been removed when folder transfer was rewritten as
a stream in 1.1.17, so the normal clipboard path no longer knew how to package a directory.

### What changed

- Restored the 1.1.15-compatible whole-tree path (`Frame::Tree`) for normal copy/paste, with the
  original limits: 128 MB / 5,000 entries.
- `Send with LAN-KVM` still uses the chunked stream (up to 16 GB) and is unaffected.
- Added a unit test that a folder becomes a `Tree` frame while a plain file stays a `Files`
  frame, so this path cannot silently disappear again.

### Install as administrator

Run `LAN-KVM-Setup-1.2.1.exe` **as administrator** (right-click → *Run as administrator*, or
accept the UAC prompt). Without elevation the SYSTEM service, the files under `Program Files`
and the Explorer right-click / SendTo entries cannot be installed.

### Verified locally

- `cargo test --workspace` (16 app tests) and
  `cargo clippy --workspace --all-targets -- -D warnings` pass.
- Copying a folder to the clipboard now produces a `Tree` frame again.

### Files

```
LAN-KVM-Setup-1.2.1.exe
size   2,925,338 bytes
SHA256 D3D26B38BE4B95FED2169F08698B936EDF4A4C34983D1864D16155E26BCCCD6D
```

### How to test

1. Install 1.2.1 as administrator on both machines.
2. Copy a normal folder (a few MB) with Ctrl+C on one machine, paste on the other.
3. The folder and its files should arrive as before.
4. Optionally repeat with `Send with LAN-KVM` for a large folder.

---

## 繁體中文

### 修正：1.2.0 一般複製目錄完全沒反應

在 1.2.0 用 Ctrl+C 複製一般大小的資料夾時，完全不會傳送。log 顯示：

```
clipboard files: skipping non-file C:\...\normal-folder
clipboard skipped: no readable files
```

1.1.17 把目錄傳送改寫成串流時，移除了 1.1.15 的整包 tree 建置器，導致一般剪貼簿路徑
不再知道如何處理目錄。

### 修改內容

- 恢復 1.1.15 相容的整包 `Frame::Tree` 路徑，維持原本限制：128 MB／5,000 個項目。
- 「以 LAN-KVM 傳送」仍使用分塊串流（最高 16 GB），不受影響。
- 新增單元測試：目錄必須產生 `Tree` frame、單一檔案維持 `Files` frame，避免再次漏掉。

### 請以系統管理員權限安裝

請**以系統管理員權限**執行 `LAN-KVM-Setup-1.2.1.exe`（右鍵 →「以系統管理員身分執行」，
或 UAC 按「是」）。沒有提權會無法安裝 SYSTEM 服務、`Program Files` 下的檔案，以及
Explorer 右鍵／SendTo 項目。

### 本機驗證

- `cargo test --workspace`（16 個 app 測試）與
  `cargo clippy --workspace --all-targets -- -D warnings` 通過。
- 複製目錄到剪貼簿後會再次產生 `Tree` frame。

### 檔案

```
LAN-KVM-Setup-1.2.1.exe
size   2,925,338 bytes
SHA256 D3D26B38BE4B95FED2169F08698B936EDF4A4C34983D1864D16155E26BCCCD6D
```

### 測試方式

1. 兩台都**以系統管理員權限**安裝 1.2.1。
2. 在其中一台用 Ctrl+C 複製一個一般大小的資料夾（幾 MB），到另一台貼上。
3. 資料夾與內容應如往常送達。
4. 可再用「以 LAN-KVM 傳送」測一次大型目錄。
